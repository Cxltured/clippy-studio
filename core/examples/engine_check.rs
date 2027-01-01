//! Runs the whole engine against the stand-in game: detection, clip, recording, storage limit, trim, Discord export.
//! engine_check <empty folder>
use clippy_core::{engine::*, export, hotkeys::Action, settings::*, shell};
use std::path::PathBuf;
use std::sync::{atomic::AtomicBool, mpsc};
use std::time::{Duration, Instant};

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let s = Settings { clip_seconds: 12, mic: false, clips_dir: dir.join("clips"), hotkey_clip: "Ctrl+Alt+Shift+F23".into(), hotkey_record: "Ctrl+Alt+Shift+F22".into(), ..Default::default() };
    let (tx, rx) = mpsc::channel();
    let e = Engine::start(s.clone(), &dir.join("catalog.json"), move |ev| drop(tx.send(ev)));
    std::thread::sleep(Duration::from_millis(500));
    println!("before the game: {:?}", e.state().game);
    let mut game = std::process::Command::new(std::env::current_exe().unwrap().with_file_name("fake_game.exe")).args(["fullscreen", "45", "noisy"]).spawn().unwrap();
    let t = Instant::now();
    while e.state().game.is_none() && t.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("noticed {:?} after {:?}", e.state().game, t.elapsed());
    let saved = |what: &str| loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Event::Saved(p)) => {
                println!("{what}: {:?}, {:?}", p.file_name().unwrap(), export::inspect(&p).unwrap());
                return p;
            }
            Ok(_) => {}
            Err(_) => panic!("{what}: nothing saved, {:?}", e.state()),
        }
    };
    std::thread::sleep(Duration::from_secs(13));
    e.press(Action::Clip);
    let clip = saved("clip");
    e.press(Action::Record);
    std::thread::sleep(Duration::from_secs(3));
    println!("recording: {}", e.state().recording_since.is_some());
    e.press(Action::Record);
    let rec = saved("recording");
    game.kill().unwrap();
    game.wait().unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    println!("after the game: {:?}", e.state());

    let never = AtomicBool::new(false);
    for (a, b, mb, name) in [(0.0, 12.0, 20, "fit20.mp4"), (2.5, 7.25, 20, "trim.mp4"), (0.0, 12.0, 3, "fit3.mp4")] {
        let t = Instant::now();
        let out = dir.join(name);
        let p = export::shrink(&clip, &out, a, b, mb, &never, &|_| {});
        println!("{name} ({a}..{b} into {mb} MB): {p:?}\n  {:.2} MB, {:?}, took {:?}", std::fs::metadata(&out).map_or(0, |m| m.len()) as f64 / 1e6, export::inspect(&out), t.elapsed());
    }
    println!("clipboard: {:?}", std::env::args().any(|a| a == "clipboard").then(|| shell::copy_file(&dir.join("trim.mp4"))));
    println!("thumbnail: {:?}", shell::thumbnail(&clip, 480, 270).map(|t| (t.0, t.1, t.2.iter().any(|b| *b != 0 && *b != 255))));

    // A limit of nothing: the older clip must go, the newest must stay.
    e.apply(Settings { storage_limit_gb: 0, ..s });
    println!("over the limit: older gone {}, newest kept {}", !clip.exists(), rec.exists());
    e.quit();
}
