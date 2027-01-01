//! Checks the Windows 10 way of capturing: which way is picked, and that nothing but the game is ever kept.
//! Covers the stand-in game with a bright pink window, in front and not in front. Saves nothing.
use clippy_core::capture::{d3d::Gpu, init_thread, screen::{Capture, Target}, wgc::Frame, TEST_BUILD};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn white(gpu: &Gpu, f: &Frame) -> usize {
    pixels(gpu, f).iter().filter(|p| p[0] > 240 && p[1] > 240 && p[2] > 240).count()
}

/// (pink pixels, game-blue pixels) inside the part that would be recorded.
fn count(gpu: &Gpu, f: &Frame) -> (usize, usize) {
    let p = pixels(gpu, f);
    (p.iter().filter(|p| p[0] > 200 && p[1] < 60 && p[2] > 200).count(), p.iter().filter(|p| p[..3] == [0x40, 0x20, 0x10]).count())
}

fn pixels(gpu: &Gpu, f: &Frame) -> Vec<[u8; 4]> {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        f.texture.GetDesc(&mut d);
        (d.Usage, d.BindFlags, d.MiscFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut t = None;
        gpu.device.CreateTexture2D(&d, None, Some(&mut t)).unwrap();
        let t = t.unwrap();
        gpu.ctx.CopyResource(&t, &f.texture);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.ctx.Map(&t, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        let mut out = vec![];
        for y in f.crop.top.max(0)..f.crop.bottom.min(d.Height as i32) {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(y as usize * m.RowPitch as usize).cast::<[u8; 4]>(), d.Width as usize);
            out.extend_from_slice(&row[f.crop.left.max(0) as usize..f.crop.right.min(d.Width as i32) as usize]);
        }
        gpu.ctx.Unmap(&t, 0);
        out
    }
}

fn main() {
    init_thread();
    let _ = unsafe { windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let gpu = Gpu::new().unwrap();
    let game = std::env::current_exe().unwrap().with_file_name("fake_game.exe");
    let mut child = std::process::Command::new(game).args(["window", "55", "silent"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    unsafe {
        let hwnd = FindWindowW(w!("ClippyFakeGame"), None).unwrap();
        for (name, build) in [("this PC, as it is", 0), ("Windows 11", 22631), ("Windows 10", 19045)] {
            TEST_BUILD.store(build, Ordering::Relaxed);
            let c = Capture::new(&gpu, Target::Window(hwnd.0 as isize), 60).unwrap();
            println!("{name}: {}", if c.is_screen() { "records the screen" } else { "records the game's window" });
        }
        let inst = GetModuleHandleW(None).unwrap();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), hbrBackground: CreateSolidBrush(COLORREF(0x00FF00FF)), lpszClassName: w!("ClippyPink"), ..Default::default() });
        let pink = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, w!("ClippyPink"), w!("Private"), WS_POPUP, 500, 300, 500, 400, None, None, Some(inst.into()), None).unwrap();
        // Whole monitors: a pink window must be seen on its own monitor and on no other, both ways.
        let all = clippy_core::capture::monitors::all();
        for build in [22631, 19045] {
            TEST_BUILD.store(build, Ordering::Relaxed);
            for on in &all {
                let _ = SetWindowPos(pink, None, (on.area.left + on.area.right) / 2 - 100, (on.area.top + on.area.bottom) / 2 - 100, 200, 200, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                let _ = windows::Win32::Graphics::Gdi::UpdateWindow(pink);
                std::thread::sleep(Duration::from_millis(250));
                let seen: Vec<String> = all
                    .iter()
                    .map(|m| {
                        let mut c = Capture::new(&gpu, Target::Monitor(m.clone()), 60).unwrap();
                        let t = Instant::now();
                        let mut last = None;
                        while t.elapsed() < Duration::from_millis(250) {
                            if let Some(f) = c.latest().unwrap() {
                                last = Some(count(&gpu, &f).0);
                            }
                            std::thread::sleep(Duration::from_millis(8));
                        }
                        format!("{}{}", last.map_or("no picture".into(), |n| n.to_string()), if c.is_screen() { " (screen)" } else { "" })
                    })
                    .collect();
                println!("build {build}, pink on {:?}: {seen:?}", on.name);
            }
        }
        let _ = ShowWindow(pink, SW_HIDE);
        let _ = SetWindowPos(pink, None, 500, 300, 500, 400, SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = SetForegroundWindow(hwnd);
        std::thread::sleep(Duration::from_millis(300));
        let mut c = Capture::new(&gpu, Target::Window(hwnd.0 as isize), 60).unwrap();
        let run = |c: &mut Capture, what: &str, ms: u64| {
            let (t, mut kept, mut leaks, mut blue) = (Instant::now(), 0, 0, 0);
            while t.elapsed() < Duration::from_millis(ms) {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                if let Some(f) = c.latest().unwrap() {
                    let (p, b) = count(&gpu, &f);
                    kept += 1;
                    leaks += (p > 0) as usize;
                    blue = b;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            println!("{what}: kept {kept} pictures, {leaks} with something private in them, {blue} game pixels in the last");
        };
        run(&mut c, "game showing", 1500);
        for _ in 0..4 {
            let _ = ShowWindow(pink, SW_SHOW);
            let _ = SetForegroundWindow(pink);
            run(&mut c, "  covered", 700);
            let _ = ShowWindow(pink, SW_HIDE);
            run(&mut c, "  uncovered", 700);
        }
        let _ = ShowWindow(hwnd, SW_MINIMIZE);
        run(&mut c, "minimised", 800);
        let _ = ShowWindow(hwnd, SW_RESTORE);
        run(&mut c, "restored", 1000);
        // Puts the game under the mouse, wherever that is, rather than moving the mouse.
        let mut at = POINT::default();
        GetCursorPos(&mut at).unwrap();
        SetWindowPos(hwnd, None, at.x - 400, at.y - 320, 900, 600, SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
        run(&mut c, "moved under the mouse", 1200);
        GetCursorPos(&mut at).unwrap();
        let (t, mut seen, mut n) = (Instant::now(), 0, 0);
        while t.elapsed() < Duration::from_millis(900) {
            if let Some(f) = c.latest().unwrap() {
                let mut o = POINT::default();
                let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut o);
                let (x, y) = (at.x - o.x + f.crop.left, at.y - o.y + f.crop.top);
                let around = Frame::monitor(f.texture.clone(), RECT { left: x, top: y, right: x + 12, bottom: y + 20 }, None);
                n += 1;
                seen += (white(&gpu, &around) > 15) as usize;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        println!("mouse pointer visible in {seen} of {n} pictures");
        child.kill().unwrap();
        let _ = child.wait();
        run(&mut c, "game closed", 500);
    }
}
