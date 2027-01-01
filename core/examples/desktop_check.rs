//! Records the desktop through the whole engine, with the stand-in game open, pressing the real shortcut path.
//! desktop_check <empty folder> [win10] [monitor number]
use clippy_core::{capture::{init_thread, monitors, TEST_BUILD}, engine::*, export, hotkeys::Action, settings::*};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::*;

fn main() {
    init_thread();
    let args: Vec<String> = std::env::args().collect();
    let win10 = args.iter().any(|a| a == "win10");
    TEST_BUILD.store(if win10 { 19045 } else { 0 }, std::sync::atomic::Ordering::Relaxed);
    let _ = unsafe { windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let dir = PathBuf::from(&args[1]);
    std::fs::create_dir_all(&dir).unwrap();
    let all = monitors::all();
    println!("monitors: {:?}", all.iter().map(|m| &m.name).collect::<Vec<_>>());
    let n: usize = args.iter().skip(2).find_map(|a| a.parse().ok()).unwrap_or(0);
    let s = Settings { clip_seconds: 10, mic: false, sound: false, desktop_monitor: all[n].id.clone(), clips_dir: dir.join("clips"), hotkey_clip: "Ctrl+Alt+Shift+F23".into(), hotkey_record: "Ctrl+Alt+Shift+F22".into(), hotkey_desktop: "Ctrl+Alt+Shift+F21".into(), ..Default::default() };
    let (tx, rx) = mpsc::channel();
    let e = Engine::start(s, &dir.join("catalog.json"), move |ev| drop(tx.send(ev)));
    let saved = |what: &str| loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Saved(p)) => {
                println!("{what}: {} | {:?}", p.display(), export::inspect(&p).unwrap());
                return;
            }
            Ok(_) => {}
            Err(_) => panic!("{what}: nothing saved, {:?}", e.state()),
        }
    };
    let wait = |what: &str, f: &dyn Fn(&State) -> bool| {
        let t = Instant::now();
        while !f(&e.state()) {
            assert!(t.elapsed() < Duration::from_secs(8), "{what}: {:?}", e.state());
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("{what} after {} ms", t.elapsed().as_millis());
    };
    std::thread::sleep(Duration::from_secs(3));
    assert!(!e.state().desktop, "never starts by itself");
    let mut game = std::process::Command::new(std::env::current_exe().unwrap().with_file_name("fake_game.exe")).args(["fullscreen", "40"]).spawn().unwrap();
    wait("game noticed", &|s| s.game.is_some());
    std::thread::sleep(Duration::from_secs(1));
    e.press(Action::Record);
    wait("game recording", &|s| s.recording_since.is_some());
    std::thread::sleep(Duration::from_secs(2));
    e.press(Action::Desktop);
    wait("desktop recording", &|s| s.desktop && s.recording_since.is_some());
    saved("game recording was kept");
    std::thread::sleep(Duration::from_secs(4));
    // Alt-tabbing and minimising the game must not pause this one.
    unsafe {
        let _ = ShowWindow(FindWindowW(w!("ClippyFakeGame"), None).unwrap(), SW_MINIMIZE);
    }
    std::thread::sleep(Duration::from_secs(2));
    unsafe {
        let _ = ShowWindow(FindWindowW(w!("ClippyFakeGame"), None).unwrap(), SW_RESTORE);
    }
    e.press(Action::Clip);
    saved("clip during it");
    std::thread::sleep(Duration::from_secs(1));
    assert!(e.state().desktop, "still going: {:?}", e.state());
    e.press(Action::Desktop);
    saved("desktop recording");
    wait("back to the game", &|s| !s.desktop && s.game.as_deref().is_some_and(|g| g != "Desktop") && s.recording_since.is_none());
    println!("warnings {:?}", e.state().warnings);
    std::thread::sleep(Duration::from_secs(1));
    // A game closing must not end a desktop recording, and the record shortcut must stop it too.
    e.press(Action::Desktop);
    wait("desktop again", &|s| s.desktop);
    game.kill().unwrap();
    game.wait().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert!(e.state().desktop);
    e.press(Action::Record);
    saved("stopped with the record shortcut");
    std::thread::sleep(Duration::from_secs(3));
    println!("at rest: {:?}", e.state());
    e.quit();
}
