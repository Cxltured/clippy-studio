//! A stand-in game for testing: a moving bar, a frame counter and a quiet 440 Hz tone.
//! fake_game [fullscreen|window] [seconds] [silent|beat]   beat: a white band and a beep, both for 100 ms each second
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_LOOP, SND_MEMORY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn tone(beat: bool) -> Vec<u8> {
    let n = 48_000u32;
    let mut v = b"RIFF".to_vec();
    v.extend((36 + n * 2).to_le_bytes());
    v.extend(b"WAVEfmt ");
    v.extend(16u32.to_le_bytes());
    for x in [1u16, 1] {
        v.extend(x.to_le_bytes());
    }
    v.extend(48_000u32.to_le_bytes());
    v.extend(96_000u32.to_le_bytes());
    v.extend([2, 0, 16, 0]);
    v.extend(b"data");
    v.extend((n * 2).to_le_bytes());
    for i in 0..n {
        let loud = if beat { if i < 4800 { 3000.0 } else { 0.0 } } else { 500.0 };
        v.extend((((i as f64 * 440.0 / 48_000.0 * std::f64::consts::TAU).sin() * loud) as i16).to_le_bytes());
    }
    v
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let full = args.get(1).is_some_and(|a| a == "fullscreen");
    let secs: u64 = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(20);
    let beat = args.iter().any(|a| a == "beat");
    let wav = tone(beat);
    let noisy = args.iter().any(|a| a == "noisy");
    let (mut px, mut seed) = (vec![0u32; 480 * 270], 7u32);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: w!("ClippyFakeGame"), hCursor: LoadCursorW(None, IDC_ARROW).unwrap(), ..Default::default() };
        RegisterClassW(&wc);
        let (style, x, y, ww, hh) = if full {
            (WS_POPUP, 0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
        } else {
            (WS_OVERLAPPEDWINDOW, 200, 120, 1296, 759)
        };
        let h = CreateWindowExW(Default::default(), w!("ClippyFakeGame"), w!("Fake Game"), style | WS_VISIBLE, x, y, ww, hh, None, None, Some(inst.into()), None).unwrap();
        let _ = SetForegroundWindow(h);
        if !args.iter().any(|a| a == "silent") {
            let _ = PlaySoundW(windows::core::PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_LOOP);
        }
        let start = std::time::Instant::now();
        let (mut frame, mut msg) = (0u32, MSG::default());
        'run: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if start.elapsed().as_secs() >= secs {
                break;
            }
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            let dc = GetDC(Some(h));
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, r.right.max(1), r.bottom.max(1));
            let old = SelectObject(mem, bmp.into());
            let fill = |rc: RECT, c: u32| {
                let b = CreateSolidBrush(COLORREF(c));
                FillRect(mem, &rc, b);
                let _ = DeleteObject(b.into());
            };
            fill(r, 0x0040_2010);
            // Red at the far left edge and green at the far right show whether anything is cut off.
            fill(RECT { right: 12, ..r }, 0x0000_00FF);
            fill(RECT { left: r.right - 12, ..r }, 0x0000_FF00);
            let x = (frame * 8) as i32 % r.right.max(1);
            fill(RECT { left: x, top: r.bottom / 2 - 60, right: x + 60, bottom: r.bottom / 2 + 60 }, 0x0000_C8FF);
            if beat && start.elapsed().subsec_millis() < 100 {
                fill(RECT { left: 12, top: 0, right: r.right - 12, bottom: r.bottom / 4 }, 0x00FF_FFFF);
            }
            if noisy {
                // Hard-to-compress moving speckle, like foliage or rain.
                for p in px.iter_mut() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *p = seed >> 9 & 0x003F3F3F;
                }
                let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: 480, biHeight: 270, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
                StretchDIBits(mem, 12, 120, r.right - 24, r.bottom / 2, 0, 0, 480, 270, Some(px.as_ptr().cast()), &bi, DIB_RGB_COLORS, SRCCOPY);
            }
            let t: Vec<u16> = format!("frame {frame}  {:.1}s", start.elapsed().as_secs_f32()).encode_utf16().collect();
            let _ = TextOutW(mem, 60, 60, &t);
            let _ = BitBlt(dc, 0, 0, r.right, r.bottom, Some(mem), 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(Some(h), dc);
            let _ = DwmFlush();
            frame += 1;
        }
        let _ = PlaySoundW(None, None, Default::default());
    }
}
