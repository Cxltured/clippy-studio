//! Runs the real engine with a stand-in game and a stand-in capture card, and measures the finished clips.
//! Needs --features fake-device, and the fake_game example built.   sources_check <empty folder> <card video.mp4>
use clippy_core::capture::{device, init_thread};
use clippy_core::{engine::*, export, hotkeys::Action, settings::*};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

/// The picture `t` seconds in, as a function from a place (0 to 1) to its colour.
fn frame(p: &Path, t: f64) -> impl Fn(f64, f64) -> [i32; 3] {
    unsafe {
        let mut a = None;
        MFCreateAttributes(&mut a, 1).unwrap();
        let a = a.unwrap();
        a.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).unwrap();
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(p), &a).unwrap();
        let m = MFCreateMediaType().unwrap();
        m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).unwrap();
        m.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).unwrap();
        r.SetCurrentMediaType(0xFFFF_FFFC, None, &m).unwrap();
        let size = r.GetCurrentMediaType(0xFFFF_FFFC).unwrap().GetUINT64(&MF_MT_FRAME_SIZE).unwrap();
        let (w, h) = ((size >> 32) as usize, size as u32 as usize);
        r.SetCurrentPosition(&Default::default(), &PROPVARIANT::from((t * 1e7) as i64)).unwrap();
        loop {
            let (mut f, mut ts, mut s) = (0, 0, None);
            r.ReadSample(0xFFFF_FFFC, 0, None, Some(&mut f), Some(&mut ts), Some(&mut s)).unwrap();
            assert!(f & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 == 0, "no picture at {t}");
            let Some(s) = s.filter(|_| ts as f64 >= t * 1e7 - 1e5) else { continue };
            let b = s.ConvertToContiguousBuffer().unwrap();
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n)).unwrap();
            let px = std::slice::from_raw_parts(p, n as usize).to_vec();
            b.Unlock().unwrap();
            return move |x: f64, y: f64| {
                let i = (((y * h as f64) as usize).min(h - 1) * w + ((x * w as f64) as usize).min(w - 1)) * 4;
                [px[i + 2] as i32, px[i + 1] as i32, px[i] as i32]
            };
        }
    }
}

/// The loudest sound in a clip, apart from its ends.
fn loudest(p: &Path) -> i32 {
    unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(p), None).unwrap();
        r.SetCurrentMediaType(0xFFFF_FFFD, None, &clippy_core::capture::mux::pcm_type().unwrap()).unwrap();
        let mut all: Vec<i16> = vec![];
        loop {
            let (mut f, mut s) = (0, None);
            r.ReadSample(0xFFFF_FFFD, 0, None, Some(&mut f), None, Some(&mut s)).unwrap();
            if let Some(s) = s {
                let b = s.ConvertToContiguousBuffer().unwrap();
                let (mut p, mut n) = (std::ptr::null_mut(), 0);
                b.Lock(&mut p, None, Some(&mut n)).unwrap();
                all.extend(std::slice::from_raw_parts(p.cast::<i16>(), n as usize / 2));
                b.Unlock().unwrap();
            }
            if f & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                let cut = all.len() / 4;
                return all[cut..all.len() - cut].iter().map(|x| (*x as i32).abs()).max().unwrap_or(0);
            }
        }
    }
}

fn near(a: [i32; 3], b: [i32; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 26)
}

fn main() {
    init_thread();
    let a: Vec<String> = std::env::args().collect();
    if a[1] == "stand-in" {
        return std::thread::sleep(Duration::from_secs(20));
    }
    let (dir, card) = (PathBuf::from(&a[1]), PathBuf::from(&a[2]));
    std::fs::create_dir_all(&dir).unwrap();
    // Half see-through red on the left, nothing at all on the right.
    let (w, h) = (64u32, 64u32);
    let mut bmp = b"BM".to_vec();
    for n in [14 + 124 + w * h * 4, 0, 138, 124, w, h, 1 | 32 << 16, 3, 0, 0, 0, 0, 0, 0xFF0000, 0xFF00, 0xFF, 0xFF000000, 0x73524742] {
        bmp.extend(n.to_le_bytes());
    }
    bmp.resize(138, 0);
    for i in 0..w * h {
        bmp.extend(if i % w < w / 2 { [0, 0, 255, 128] } else { [0, 255, 0, 0] });
    }
    std::fs::write(dir.join("layer-1.bmp"), &bmp).unwrap();
    // A solid white image with a dark square in the middle, as a logo saved without see-through parts.
    for i in 0..(w * h) as usize {
        let inside = [i as u32 % w, i as u32 / w].iter().all(|v| (16..48).contains(v));
        bmp[138 + i * 4..][..4].copy_from_slice(&if inside { [60, 30, 120, 255] } else { [255; 4] });
    }
    std::fs::write(dir.join("layer-2.bmp"), bmp).unwrap();
    *device::FAKE.lock().unwrap() = Some(card.clone());

    let mut bad = 0;
    let mut check = |what: &str, ok: bool, more: String| {
        println!("{} {what}{}", if ok { "ok  " } else { "FAIL" }, if ok && more.len() > 60 { String::new() } else { format!("  {more}") });
        bad += !ok as i32;
    };
    let card_feed = Feed::Device { id: device::FAKE_ID.into(), name: "Test Capture Card".into() };
    let input = |feed: Feed| Input { feed, sound: String::new(), volume: 100 };
    let layer = |id, feed: Feed, x, y, w, h| Layer { key: id, on: true, x, y, w, h, blend: Blend::default(), input: input(feed) };
    let s0 = Settings { clip_seconds: 10, mic: false, clips_dir: dir.join("clips"), hotkey_clip: "Ctrl+Alt+Shift+F23".into(), hotkey_record: "Ctrl+Alt+Shift+F22".into(), hotkey_desktop: "Ctrl+Alt+Shift+F21".into(), sound: false, added_games: vec!["fake_game.exe".into()], ..Default::default() };
    let (tx, rx) = mpsc::channel();
    let e = Engine::start(s0.clone(), &dir.join("catalog.json"), move |ev| drop(tx.send(ev)));
    let wait = |what: &str, secs: u64, f: &dyn Fn() -> bool| {
        let t = Instant::now();
        while !f() && t.elapsed() < Duration::from_secs(secs) {
            std::thread::sleep(Duration::from_millis(30));
        }
        if !f() {
            println!("     gave up waiting: {what}, {:?}", e.state());
        }
    };
    let save = |act: Action| {
        e.press(act);
        loop {
            match rx.recv_timeout(Duration::from_secs(12)) {
                Ok(Event::Saved(p)) => return p,
                Ok(_) => {}
                Err(_) => panic!("nothing saved, {:?}", e.state()),
            }
        }
    };
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    let mut game = std::process::Command::new(std::env::current_exe().unwrap().with_file_name("fake_game.exe")).args(["window", "75"]).spawn().unwrap();
    wait("the game", 8, &|| e.state().since.is_some());
    if e.state().since.is_none() {
        let _ = game.kill();
        let front = clippy_core::detect::watch::foreground_app().map(|a| a.exe);
        println!("NOT RUN: the stand-in game isn't in front, {front:?} is");
        std::process::exit(99);
    }
    let (blue, red, green) = ([16, 32, 64], [255, 0, 0], [0, 255, 0]);

    // The card's own colours, read from its file the same way the clips are.
    let c = frame(&card, 1.0);
    let plain = [c(0.25, 0.25), c(0.75, 0.25), c(0.25, 0.75), c(0.75, 0.75)];
    println!("     the card shows {plain:?}");

    // Everything at once, switched on while a recording runs.
    e.press(Action::Record);
    pause(2500);
    let all = vec![layer(1, card_feed.clone(), 0.7, 0.7, 0.28, 0.28), layer(2, Feed::Image { file: "layer-1.bmp".into(), name: "Logo".into() }, 0.1, 0.1, 0.2, 0.2), layer(3, Feed::Window { exe: "closed.exe".into(), title: "Gone".into() }, 0.4, 0.4, 0.1, 0.1)];
    e.apply(Settings { layers: all.clone(), ..s0.clone() });
    pause(4000);
    let said = e.state().warnings;
    check("says which source is missing", said == ["Gone isn't open."], format!("{said:?}"));
    // Move the card to the left, as a drag does, then hide everything.
    let mut moved = all.clone();
    (moved[0].x, moved[0].y, moved[0].w, moved[0].h) = (0.1, 0.5, 0.4, 0.4);
    e.apply(Settings { layers: moved, ..s0.clone() });
    pause(2500);
    e.apply(s0.clone());
    pause(2000);
    let rec = save(Action::Record);
    let info = export::inspect(&rec).unwrap();
    check("the recording never stopped", (10.3..12.5).contains(&info.seconds) && (info.width, info.height) == (1920, 1080), format!("{info:?}"));
    let quarters = |f: &dyn Fn(f64, f64) -> [i32; 3], x: f64, y: f64, w: f64, h: f64| [f(x + w * 0.25, y + h * 0.25), f(x + w * 0.75, y + h * 0.25), f(x + w * 0.25, y + h * 0.75), f(x + w * 0.75, y + h * 0.75)];
    let same = |a: [[i32; 3]; 4], b: [[i32; 3]; 4]| a.iter().zip(b).all(|(a, b)| near(*a, b));
    let f = frame(&rec, 1.0);
    check("starts as just the game", near(f(0.84, 0.84), blue) && near(f(0.15, 0.2), blue) && near(f(0.002, 0.5), red) && near(f(0.998, 0.5), green), format!("{:?}", f(0.84, 0.84)));
    let f = frame(&rec, 5.5);
    let q = quarters(&f, 0.7, 0.7, 0.28, 0.28);
    check("the card is on top, right way up and in true colours", same(q, plain), format!("{q:?}"));
    check("only inside its box", near(f(0.69, 0.84), blue) && near(f(0.84, 0.69), blue) && near(f(0.985, 0.84), blue), format!("{:?}", [f(0.69, 0.84), f(0.84, 0.69), f(0.985, 0.84)]));
    let mix = [(255 + 16) / 2, 16, 32];
    check("half see-through image lets half the game through", near(f(0.15, 0.2), mix), format!("{:?} wants {mix:?}", f(0.15, 0.2)));
    check("fully see-through parts show the game", near(f(0.25, 0.2), blue), format!("{:?}", f(0.25, 0.2)));
    check("the game around them is untouched", near(f(0.002, 0.5), red) && near(f(0.998, 0.5), green), String::new());
    let f = frame(&rec, 8.3);
    let q = quarters(&f, 0.1, 0.5, 0.4, 0.4);
    check("moved and resized while recording", same(q, plain) && near(f(0.84, 0.84), blue), format!("{q:?}"));
    let f = frame(&rec, info.seconds - 0.7);
    check("hidden again leaves no trace", near(f(0.3, 0.6), blue) && near(f(0.15, 0.2), blue) && near(f(0.84, 0.84), blue), format!("{:?}", f(0.3, 0.6)));

    // Backgrounds left out, and layers that are half see-through. Plain first, then changed while recording.
    let game_window = Feed::Window { exe: "fake_game.exe".into(), title: "Fake Game".into() };
    let logo = Feed::Image { file: "layer-2.bmp".into(), name: "Logo".into() };
    let mixed = vec![layer(11, card_feed.clone(), 0.05, 0.05, 0.4, 0.4), layer(12, card_feed.clone(), 0.55, 0.05, 0.4, 0.4), layer(13, logo, 0.05, 0.55, 0.2, 0.3), layer(14, card_feed.clone(), 0.55, 0.55, 0.4, 0.4), layer(15, game_window.clone(), 0.55, 0.55, 0.4, 0.4)];
    e.apply(Settings { layers: mixed.clone(), ..s0.clone() });
    pause(2500);
    e.press(Action::Record);
    pause(2000);
    let hex = |c: [i32; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let mut cut = mixed;
    cut[0].blend = Blend { cut: hex(plain[0]), cut_reach: 15, cut_soft: 10, clear: 0 };
    cut[1].blend = Blend { clear: 50, ..Default::default() };
    cut[2].blend = Blend { cut: "#ffffff".into(), cut_reach: 10, cut_soft: 40, clear: 0 };
    cut[4].blend = Blend { cut: hex(blue), cut_reach: 15, cut_soft: 10, clear: 0 };
    e.apply(Settings { layers: cut, ..s0.clone() });
    pause(3000);
    let rec2 = save(Action::Record);
    let f = frame(&rec2, 1.0);
    check("without it, a logo keeps its white box", near(f(0.07, 0.58), [255; 3]) && near(f(0.15, 0.7), [120, 30, 60]), format!("{:?}", [f(0.07, 0.58), f(0.15, 0.7)]));
    let f = frame(&rec2, 4.0);
    check("the white box is gone and the logo stays", near(f(0.07, 0.58), blue) && near(f(0.15, 0.7), [120, 30, 60]), format!("{:?}", [f(0.07, 0.58), f(0.15, 0.7)]));
    let q = quarters(&f, 0.05, 0.05, 0.4, 0.4);
    check("a colour is left out of a card, and only that one", same(q, [blue, plain[1], plain[2], plain[3]]), format!("{q:?}"));
    let half = plain.map(|c| [0, 1, 2].map(|i| (c[i] + blue[i]) / 2));
    let q = quarters(&f, 0.55, 0.05, 0.4, 0.4);
    check("a card at half shows half the game", same(q, half), format!("{q:?} wants {half:?}"));
    let q = quarters(&f, 0.55, 0.55, 0.4, 0.4);
    check("a colour is left out of a window, with the card behind it", same(q, plain) && near(f(0.5512, 0.75), red), format!("{q:?} {:?}", f(0.5512, 0.75)));
    e.apply(s0.clone());
    pause(800);

    // The card as the main picture, with the game's window on top.
    let s2 = Settings { main: Some(input(card_feed.clone())), layers: vec![Layer { input: Input { sound: "on".into(), volume: 200, ..input(game_window.clone()) }, ..layer(9, game_window, 0.0, 0.0, 0.5, 0.5) }], ..s0.clone() };
    e.apply(s2.clone());
    wait("the card", 10, &|| e.state().since.is_some());
    let st = e.state();
    check("switches to the card", st.game.as_deref() == Some("Test Capture Card") && st.exe.is_none(), format!("{st:?}"));
    pause(4000);
    let clip = save(Action::Clip);
    let f = frame(&clip, 2.0);
    check("a clip of the card", near(f(0.75, 0.75), plain[3]) && near(f(0.75, 0.25), plain[1]) && near(f(0.25, 0.75), plain[2]), format!("{:?}", f(0.75, 0.75)));
    check("with the game's window in the corner", near(f(0.1, 0.05), blue) && near(f(0.0015, 0.25), red), format!("{:?}", [f(0.1, 0.05), f(0.0015, 0.25)]));
    let (loud, normal) = (loudest(&clip), loudest(&rec));
    check("hears the window on top, at the volume set", normal > 30 && (loud as f64 / normal as f64 - 2.0).abs() < 0.15, format!("{normal} as a game, {loud} at 200%"));
    check("is filed under the card's name", clip.parent().unwrap().ends_with("Test Capture Card"), format!("{clip:?}"));

    // The Sources screen looks at the same device while it's being recorded.
    let (mut shown, t) = (0, Instant::now());
    while t.elapsed() < Duration::from_secs(2) {
        match device::look(device::FAKE_ID, "Test Capture Card") {
            device::Look::New(w, h, px) => {
                shown += 1;
                let at = ((h * 3 / 4 * w + w * 3 / 4) * 4) as usize;
                let got = [px[at] as i32, px[at + 1] as i32, px[at + 2] as i32];
                if shown == 1 {
                    check("live view has true colours", (w, h) == (480, 270) && near(got, plain[3]), format!("{w}x{h} {got:?}"));
                }
            }
            device::Look::Trouble(t) => panic!("{t}"),
            device::Look::Same => {}
        }
        pause(50);
    }
    check("live view moves", shown > 20, format!("{shown} pictures in 2 s"));

    // Pull the plug, then put it back.
    e.press(Action::Record);
    pause(1500);
    *device::FAKE.lock().unwrap() = Some(dir.join("unplugged"));
    wait("it to notice", 25, &|| e.state().game.is_none());
    let mut kept = None;
    while let Ok(ev) = rx.recv_timeout(Duration::from_secs(4)) {
        if let Event::Saved(p) = ev {
            kept = Some(p);
            break;
        }
    }
    check("unplugging keeps the recording so far", kept.as_ref().is_some_and(|p| export::inspect(p).unwrap().seconds > 1.0), format!("{kept:?}"));
    check("and says why", e.state().warnings.iter().any(|w| w.contains("isn't connected")), format!("{:?}", e.state().warnings));
    *device::FAKE.lock().unwrap() = Some(card.clone());
    wait("it to come back", 20, &|| e.state().since.is_some());
    check("plugging it back in starts again", e.state().since.is_some(), format!("{:?}", e.state()));

    // Back to games.
    e.apply(s0.clone());
    wait("the game again", 8, &|| e.state().game.as_deref() != Some("Test Capture Card"));
    check("going back to games lets the card go", e.state().source.is_none() && e.state().game.as_deref() != Some("Test Capture Card"), format!("{:?}", e.state()));
    let _ = game.kill();
    let _ = game.wait();

    // The normal Clippy is open and has the shortcuts, until it's quit.
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let other = dir.join("clippy-stand-in.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &other).unwrap();
    let mut other = std::process::Command::new(other).arg("stand-in").spawn().unwrap();
    unsafe { RegisterHotKey(None, 1, MOD_CONTROL | MOD_ALT | MOD_SHIFT, VK_F20.0 as u32) }.unwrap();
    let refused = e.apply(Settings { hotkey_clip: "Ctrl+Alt+Shift+F20".into(), auto_capture: false, ..s0 });
    check("says Clippy has the shortcuts", refused.len() == 1 && e.state().warnings.iter().any(|w| w.starts_with("Clippy is open too")), format!("{refused:?} {:?}", e.state().warnings));
    unsafe { UnregisterHotKey(None, 1) }.unwrap();
    let _ = other.kill();
    let _ = other.wait();
    wait("the shortcuts", 6, &|| e.state().warnings.is_empty());
    let still_free = unsafe { RegisterHotKey(None, 1, MOD_CONTROL | MOD_ALT | MOD_SHIFT, VK_F20.0 as u32) }.is_ok();
    check("and takes them over once it's gone", e.state().warnings.is_empty() && !still_free, format!("{:?}", e.state().warnings));
    e.quit();
    println!("{}", if bad == 0 { "all good".into() } else { format!("{bad} failed") });
    std::process::exit(bad);
}
