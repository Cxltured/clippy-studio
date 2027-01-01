//! Checks that sources are held back by exactly as much as asked, picture and sound, with the stand-in game's beat.
//! Needs --features fake-device, and the fake_game example built.   sync_check <empty folder> <card video.mp4>
use clippy_core::capture::{device, init_thread, mux::pcm_type};
use clippy_core::{engine::*, hotkeys::Action, settings::*};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::*;

/// When the white band appears in the main picture and in the window on top of it, in ms.
fn bands(p: &Path) -> [Vec<f64>; 2] {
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
        let (mut out, mut was) = ([vec![], vec![]], [true; 2]);
        loop {
            let (mut f, mut ts, mut s) = (0, 0, None);
            r.ReadSample(0xFFFF_FFFC, 0, None, Some(&mut f), Some(&mut ts), Some(&mut s)).unwrap();
            if let Some(s) = s {
                let b = s.ConvertToContiguousBuffer().unwrap();
                let (mut p, mut n) = (std::ptr::null_mut(), 0);
                b.Lock(&mut p, None, Some(&mut n)).unwrap();
                let px = std::slice::from_raw_parts(p, n as usize);
                for (i, (x, y)) in [(0.3, 0.2), (0.8, 0.58)].into_iter().enumerate() {
                    let white = px[((y * h as f64) as usize * w + (x * w as f64) as usize) * 4] > 150;
                    if white && !std::mem::replace(&mut was[i], white) {
                        out[i].push(ts as f64 / 10_000.0);
                    }
                    was[i] = white;
                }
                b.Unlock().unwrap();
            }
            if f & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return out;
            }
        }
    }
}

/// When each beep starts, in ms.
fn beeps(p: &Path) -> Vec<f64> {
    unsafe {
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(p), None).unwrap();
        r.SetCurrentMediaType(0xFFFF_FFFD, None, &pcm_type().unwrap()).unwrap();
        let (mut out, mut quiet, mut pos) = (vec![], 0, 0i64);
        loop {
            let (mut f, mut s) = (0, None);
            r.ReadSample(0xFFFF_FFFD, 0, None, Some(&mut f), None, Some(&mut s)).unwrap();
            if let Some(s) = s {
                let b = s.ConvertToContiguousBuffer().unwrap();
                let (mut p, mut n) = (std::ptr::null_mut(), 0);
                b.Lock(&mut p, None, Some(&mut n)).unwrap();
                for x in std::slice::from_raw_parts(p.cast::<i16>(), n as usize / 2).chunks_exact(2) {
                    if x[0].unsigned_abs() > 150 {
                        if quiet > 24_000 {
                            out.push(pos as f64 / 48.0);
                        }
                        quiet = 0;
                    } else {
                        quiet += 1;
                    }
                    pos += 1;
                }
                b.Unlock().unwrap();
            }
            if f & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return out;
            }
        }
    }
}

/// How much later `b` happens than `a`, in the middle of all pairs. The beat is a second long.
fn later(a: &[f64], b: &[f64]) -> f64 {
    let mut all: Vec<f64> = a.iter().filter_map(|a| b.iter().map(|b| b - a).min_by(|x, y| x.abs().total_cmp(&y.abs()))).collect();
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 2).copied().unwrap_or(f64::NAN)
}

fn main() {
    init_thread();
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&a[1]);
    std::fs::create_dir_all(&dir).unwrap();
    *device::FAKE.lock().unwrap() = Some(PathBuf::from(&a[2]));
    let input = |feed: Feed| Input { feed, sound: String::new(), volume: 100 };
    let layer = |key, feed: Feed, x, y| Layer { key, on: true, x, y, w: 0.4, h: 0.4, blend: Blend::default(), input: input(feed) };
    let window = Feed::Window { exe: "fake_game.exe".into(), title: "Fake Game".into() };
    let card = Feed::Device { id: device::FAKE_ID.into(), name: "Test Capture Card".into() };
    let s0 = Settings { clip_seconds: 10, mic: false, clips_dir: dir.join("clips"), hotkey_clip: "Ctrl+Alt+Shift+F23".into(), hotkey_record: "Ctrl+Alt+Shift+F22".into(), hotkey_desktop: "Ctrl+Alt+Shift+F21".into(), sound: false, added_games: vec!["fake_game.exe".into()], layers: vec![layer(1, window, 0.55, 0.5)], ..Default::default() };
    let (tx, rx) = mpsc::channel();
    let e = Engine::start(s0.clone(), &dir.join("catalog.json"), move |ev| drop(tx.send(ev)));
    let mut game = std::process::Command::new(std::env::current_exe().unwrap().with_file_name("fake_game.exe")).args(["window", "85", "beat"]).spawn().unwrap();
    let t = Instant::now();
    while e.state().since.is_none() && t.elapsed().as_secs() < 8 {
        std::thread::sleep(Duration::from_millis(30));
    }
    if e.state().since.is_none() {
        let _ = game.kill();
        println!("NOT RUN: the stand-in game isn't in front");
        std::process::exit(99);
    }
    let save = |act| {
        e.press(act);
        loop {
            match rx.recv_timeout(Duration::from_secs(12)) {
                Ok(Event::Saved(p)) => return p,
                Ok(_) => {}
                Err(_) => panic!("nothing saved, {:?}", e.state()),
            }
        }
    };
    let record = |s: Settings| {
        e.apply(s);
        std::thread::sleep(Duration::from_millis(2000));
        e.press(Action::Record);
        std::thread::sleep(Duration::from_millis(5500));
        save(Action::Record)
    };
    let mut bad = 0;
    let mut check = |what: &str, got: f64, want: f64, room: f64| {
        let ok = (got - want).abs() <= room;
        println!("{} {what}: {got:.1} ms, wanted {want:.1}", if ok { "ok  " } else { "FAIL" });
        bad += !ok as i32;
    };
    let file = record(s0.clone());
    let ([main, top], sound) = (bands(&file), beeps(&file));
    println!("     {} flashes, {} on top, {} beeps", main.len(), top.len(), sound.len());
    check("nothing set, nothing held back", later(&top, &main), 0.0, 17.0);
    let usual = later(&main, &sound);
    for ms in [300, 120, 45] {
        let file = record(Settings { late: [("window:fake_game.exe".to_string(), ms)].into(), ..s0.clone() });
        let [main, top] = bands(&file);
        check(&format!("window {ms} ms late: the game waits"), later(&top, &main), ms as f64, 17.0);
        check("    and so does its sound", later(&main, &beeps(&file)) - usual, 0.0, 20.0);
    }
    e.apply(Settings { main_delay: 200, ..s0.clone() });
    std::thread::sleep(Duration::from_millis(6000));
    let file = save(Action::Clip);
    let [main, top] = bands(&file);
    check("200 ms set by hand, in a clip", later(&top, &main), 200.0, 17.0);
    check("    and its sound", later(&main, &beeps(&file)) - usual, 0.0, 20.0);
    let both = Settings { layers: [s0.layers.clone(), vec![layer(2, card, 0.05, 0.5)]].concat(), late: [("device:fake-card".to_string(), 250)].into(), ..s0.clone() };
    let [main, top] = bands(&record(both));
    check("a card 250 ms late: game and window wait alike", later(&top, &main), 0.0, 17.0);
    let [main, top] = bands(&record(s0));
    check("back to nothing held", later(&top, &main), 0.0, 17.0);
    let _ = game.kill();
    e.quit();
    println!("{}", if bad == 0 { "all good".into() } else { format!("{bad} failed") });
    std::process::exit(bad);
}
