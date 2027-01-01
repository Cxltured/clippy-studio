//! The little "Clip saved" message. An ordinary see-through desktop window that never takes focus.
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, Result, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Saved,
    Recording,
    Problem,
}

static LATEST: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
pub struct Style {
    pub popup: bool,
    pub over_game: bool,
    pub sound: bool,
    pub light: bool,
    pub animate: bool,
}

/// Tells the player something, without drawing on the game's screen unless they allowed it.
/// `game` is the game's window. A newer message replaces an older one.
pub fn show(style: Style, game: Option<isize>, title: &str, detail: &str, tone: Tone) {
    if style.sound {
        chime(tone);
    }
    if !style.popup {
        return;
    }
    let id = LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    let (title, detail) = (title.to_string(), detail.to_string());
    let _ = std::thread::Builder::new().name("clippy-popup".into()).spawn(move || unsafe {
        let _ = run(id, style.light, style.animate, game.filter(|_| !style.over_game), &title, &detail, tone);
    });
}

const W: f32 = 320.0;
const H: f32 = 72.0;

fn rgb(c: u32, a: f32) -> D2D1_COLOR_F {
    let f = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a }
}

/// A screen the game isn't on. `None` when there's only one.
unsafe fn other_screen(game: isize) -> Option<HMONITOR> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<HMONITOR>)).push(m);
        true.into()
    }
    let mut all: Vec<HMONITOR> = vec![];
    let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut all as *mut _ as isize));
    let used = MonitorFromWindow(HWND(game as _), MONITOR_DEFAULTTOPRIMARY);
    all.into_iter().find(|m| *m != used)
}

/// Two soft notes, up for good news and down for a problem. Not heard in clips, which only record the game and mic.
fn chime(tone: Tone) {
    use std::sync::OnceLock;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    static WAVS: OnceLock<[Vec<u8>; 3]> = OnceLock::new();
    let wavs = WAVS.get_or_init(|| [wav(&[659.3, 987.8]), wav(&[587.3]), wav(&[392.0, 293.7])]);
    let w = &wavs[match tone { Tone::Saved => 0, Tone::Recording => 1, Tone::Problem => 2 }];
    unsafe {
        let _ = PlaySoundW(windows::core::PCWSTR(w.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}

fn wav(notes: &[f32]) -> Vec<u8> {
    const RATE: u32 = 44_100;
    let gap = RATE as usize / 11;
    let len = gap * (notes.len() - 1) + RATE as usize / 4;
    let mut pcm = vec![0f32; len];
    for (n, hz) in notes.iter().enumerate() {
        for (i, s) in pcm[n * gap..].iter_mut().enumerate() {
            let t = i as f32 / RATE as f32;
            *s += (t * hz * std::f32::consts::TAU).sin() * (t * 400.0).min(1.0) * (-t * 18.0).exp() * 0.12;
        }
    }
    let size = len as u32 * 2;
    let mut v = b"RIFF".to_vec();
    v.extend((36 + size).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    v.extend([1, 0, 1, 0]);
    v.extend(RATE.to_le_bytes());
    v.extend((RATE * 2).to_le_bytes());
    v.extend([2, 0, 16, 0]);
    v.extend(b"data");
    v.extend(size.to_le_bytes());
    v.extend(pcm.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
    v
}

unsafe fn run(id: u32, light: bool, moves: bool, avoid: Option<isize>, title: &str, detail: &str, tone: Tone) -> Result<()> {
    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let inst = GetModuleHandleW(None)?;
    let class = w!("ClippyPopup");
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
    let monitor = match avoid {
        Some(game) => match other_screen(game) {
            Some(m) => m,
            None => return Ok(()),
        },
        None => MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY),
    };
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(monitor, &mut mi);
    let (mut dpi, mut dpi_y) = (96, 96);
    let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
    let k = dpi as f32 / 96.0;
    let (pw, ph) = ((W * k) as i32, (H * k) as i32);

    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class, w!(""), WS_POPUP, 0, 0, pw, ph, None, None, Some(inst.into()), None,
    )?;
    let dc = CreateCompatibleDC(None);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: pw, biHeight: -ph, biPlanes: 1, biBitCount: 32, ..Default::default() },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
    let old = SelectObject(dc, bmp.into());
    let painted = paint(dc, pw, ph, k, title, detail, tone, light);
    if painted.is_ok() {
        animate(hwnd, dc, id, moves, &mi.rcMonitor, pw, ph, k);
    }
    SelectObject(dc, old);
    let _ = DeleteObject(bmp.into());
    let _ = DeleteDC(dc);
    let _ = DestroyWindow(hwnd);
    painted
}

unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

unsafe fn paint(dc: HDC, pw: i32, ph: i32, k: f32, title: &str, detail: &str, tone: Tone, light: bool) -> Result<()> {
    let (ground, edge, ink, quiet) = if light { (0xFFFFFF, 0xC8C8C8, 0x000000, 0x5C5C5C) } else { (0x000000, 0x3A3A3A, 0xFFFFFF, 0xA6A6A6) };
    let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
    let rt = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0 * k,
        dpiY: 96.0 * k,
        ..Default::default()
    })?;
    let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
    let font = |name, weight, size| write.CreateTextFormat(name, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"));
    let big = font(w!("Bahnschrift"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 17.0)?;
    let small = font(w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_NORMAL, 12.5)?;
    for f in [&big, &small] {
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let sign = write.CreateEllipsisTrimmingSign(f)?;
        f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign)?;
    }
    rt.BindDC(dc, &RECT { left: 0, top: 0, right: pw, bottom: ph })?;
    rt.BeginDraw();
    rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    rt.Clear(Some(&rgb(0, 0.0)));
    let brush = |c, a| rt.CreateSolidColorBrush(&rgb(c, a), None);
    let accent = brush(ink, 1.0)?;
    let card = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.5, top: 0.5, right: W - 0.5, bottom: H - 0.5 }, radiusX: 10.0, radiusY: 10.0 };
    rt.FillRoundedRectangle(&card, &brush(ground, 0.98)?);
    rt.DrawRoundedRectangle(&card, &brush(edge, 1.0)?, 1.0, None);
    // Saved: a strip of ruler ticks, as in the app. Recording: a dot. Problem: an exclamation mark.
    let shape = |l: f32, t: f32, r: f32, b: f32, round: f32| rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: l, top: t, right: r, bottom: b }, radiusX: round, radiusY: round }, &accent);
    match tone {
        Tone::Recording => shape(15.0, 30.0, 27.0, 42.0, 6.0),
        Tone::Problem => {
            shape(19.0, 23.0, 23.0, 40.0, 1.5);
            shape(18.5, 44.0, 23.5, 49.0, 2.5);
        }
        Tone::Saved => {}
    }
    for i in 0..if tone == Tone::Saved { 7 } else { 0 } {
        let y = 15.0 + i as f32 * 7.0;
        let len = if i % 3 == 0 { 14.0 } else { 8.0 };
        rt.FillRectangle(&D2D_RECT_F { left: 14.0, top: y, right: 14.0 + len, bottom: y + 2.0 }, &accent);
    }
    let text = |s: &str, f: &IDWriteTextFormat, top: f32, c| -> Result<()> {
        let u: Vec<u16> = s.encode_utf16().collect();
        rt.DrawText(&u, f, &D2D_RECT_F { left: 42.0, top, right: W - 14.0, bottom: top + 24.0 }, &brush(c, 1.0)?, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        Ok(())
    };
    text(title, &big, 13.0, ink)?;
    text(detail, &small, 38.0, quiet)?;
    rt.EndDraw(None, None)
}

unsafe fn animate(hwnd: HWND, dc: HDC, id: u32, moves: bool, screen: &RECT, pw: i32, ph: i32, k: f32) {
    let zero = POINT::default();
    let (enter, hold, leave) = (0.28f32, 2.4f32, 0.22f32);
    let start = Instant::now();
    let mut left_at: Option<f32> = None;
    let mut shown = false;
    loop {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
        let t = start.elapsed().as_secs_f32();
        if left_at.is_none() && (t > enter + hold || LATEST.load(Ordering::SeqCst) != id) {
            left_at = Some(t);
        }
        // Quick start, soft landing.
        let show = match left_at {
            Some(l) => 1.0 - ((t - l) / leave).min(1.0).powi(2),
            None => 1.0 - (1.0 - (t / enter).min(1.0)).powi(4),
        };
        if left_at.is_some() && show <= 0.0 {
            return;
        }
        let slide = if moves { ((1.0 - show) * 36.0 * k) as i32 } else { 0 };
        let at = POINT { x: screen.right - pw - (20.0 * k) as i32 + slide, y: screen.top + (20.0 * k) as i32 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: (show * 255.0) as u8, AlphaFormat: AC_SRC_ALPHA as u8, BlendFlags: 0 };
        let _ = UpdateLayeredWindow(hwnd, None, Some(&at), Some(&SIZE { cx: pw, cy: ph }), Some(dc), Some(&zero), COLORREF(0), Some(&blend), ULW_ALPHA);
        if !shown {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            shown = true;
        }
        let moving = t < enter || left_at.is_some();
        std::thread::sleep(Duration::from_millis(if moving { 8 } else { 60 }));
    }
}
