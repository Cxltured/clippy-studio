//! What each way of capturing costs a heavy game. cost <none|win11|win10|desktop|desktop10> <game exe> [seconds]
use clippy_core::capture::{init_thread, session::Session, TEST_BUILD};
use clippy_core::settings::Settings;
use std::time::Duration;
use windows::core::w;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::WindowsAndMessaging::*;

fn cpu_ms() -> f64 {
    unsafe {
        let (mut a, mut b, mut k, mut u) = Default::default();
        GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u).unwrap();
        [k, u].iter().map(|t| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 10_000.0).sum()
    }
}

fn main() {
    init_thread();
    let a: Vec<String> = std::env::args().collect();
    let secs: f64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(10.0);
    TEST_BUILD.store(if a[1].ends_with("10") { 19045 } else { 22631 }, std::sync::atomic::Ordering::Relaxed);
    let mut game = std::process::Command::new(&a[2]).args([secs.to_string(), "1200".into()]).args(a.iter().skip(4)).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let hwnd = unsafe { FindWindowW(w!("ClippyGpuGame"), None).unwrap() };
    if a.iter().any(|x| x == "undermouse") {
        unsafe {
            let mut p = Default::default();
            GetCursorPos(&mut p).unwrap();
            SetWindowPos(hwnd, None, p.x - 960, p.y - 540, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
        }
    }
    let mut settings = Settings { mic: false, game_audio: false, ..Default::default() };
    // CLIPPY_HOLD: ms to hold the main picture back.
    settings.main_delay = std::env::var("CLIPPY_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    // CLIPPY_LAYERS: a folder with layer-1.bmp. Adds that image, and the stand-in card when CLIPPY_FAKE_CARD names its video.
    if let Some(dir) = std::env::var_os("CLIPPY_LAYERS") {
        use clippy_core::settings::{Blend, Feed, Input, Layer};
        // CLIPPY_CUT: a colour to cut out of both.
        let blend = std::env::var("CLIPPY_CUT").map(|cut| Blend { clear: 20, cut, cut_reach: 20, cut_soft: 20 }).unwrap_or_default();
        clippy_core::capture::compose::set_folder(std::path::Path::new(&dir));
        let mut add = |key, x, feed| settings.layers.push(Layer { key, on: true, x, y: 0.7, w: 0.28, h: 0.28, blend: blend.clone(), input: Input { feed, sound: String::new(), volume: 100 } });
        add(1, 0.02, Feed::Image { file: "layer-1.bmp".into(), name: "Logo".into() });
        #[cfg(feature = "fake-device")]
        if let Some(card) = std::env::var_os("CLIPPY_FAKE_CARD") {
            *clippy_core::capture::device::FAKE.lock().unwrap() = Some(card.into());
            add(2, 0.7, Feed::Device { id: clippy_core::capture::device::FAKE_ID.into(), name: "Test Capture Card".into() });
        }
    }
    let file = std::env::temp_dir().join("clippy-cost.mp4");
    let s = match a[1].as_str() {
        "none" => None,
        d if d.starts_with("desktop") => Some(Session::desktop(clippy_core::capture::monitors::choose("").unwrap(), &file, &settings).unwrap()),
        _ => Some(Session::start(hwnd, game.id(), &settings).unwrap()),
    };
    std::thread::sleep(Duration::from_millis(1500));
    let (c, t) = (cpu_ms(), std::time::Instant::now());
    std::thread::sleep(Duration::from_secs_f64(secs - 5.0));
    let cores = std::thread::available_parallelism().unwrap().get() as f64;
    println!("  {}: Clippy CPU {:.2}% of the PC, pictures/skipped {:?}", a[1], (cpu_ms() - c) / t.elapsed().as_millis() as f64 / cores * 100.0, s.as_ref().map(|s| s.stats()));
    game.wait().unwrap();
    drop(s);
    let _ = std::fs::remove_file(file);
}
