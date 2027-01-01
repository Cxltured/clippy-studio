//! One game or other source being watched, or one monitor being recorded: picture and sound go into the replay buffer, and into a recording when one is on.
use super::audio::{default_microphone, listen, Source};
use super::compose::{Composer, Wanted};
use super::d3d::{Gpu, Scaler};
use super::encoder::{sequence_header, Encoder, MAX_IN_FLIGHT};
use super::hold::Line;
use super::mux::{Mp4Writer, VideoInfo};
use super::monitors::Monitor;
use super::screen::{Capture, Target};
use super::{init_thread, now};
use crate::ring::{AudioTimeline, Packet, PacketRing, SAMPLE_RATE, SECOND};
use crate::settings::{Feed, Holds, Input, Settings};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::System::Threading::*;

/// How long sound may arrive after the picture it belongs to.
const SOUND_DELAY: Duration = Duration::from_millis(250);

struct Shared {
    settings: Settings,
    header: OnceLock<Vec<u8>>,
    ring: Mutex<PacketRing>,
    sound: Arc<Mutex<AudioTimeline>>,
    recorder: Mutex<Option<mpsc::Sender<Packet>>>,
    frames: AtomicU64,
    skipped: AtomicU64,
    warnings: Mutex<Vec<(Source, String)>>,
    failed: Mutex<Option<String>>,
    layers: Arc<Wanted>,
    /// How long the main picture, and the microphone, are held back for a source that runs late. In ms.
    hold: AtomicU32,
    live: AtomicU32,
}

/// One sound being listened to.
struct Heard {
    source: Source,
    volume: Arc<AtomicU32>,
    hold: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

pub struct Session {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    recording: Option<Recording>,
    epoch: i64,
    /// The sounds of the main picture, and the microphone.
    main: Vec<(Source, u32)>,
    /// The chosen source, or `None` for a game or the desktop.
    feed: Option<Feed>,
    heard: Vec<Heard>,
}

struct Recording {
    path: PathBuf,
    started: i64,
    thread: JoinHandle<Result<f64, String>>,
}

fn microphone(s: &Settings) -> Option<(Source, u32)> {
    s.mic.then(|| (Source::Mic(s.mic_device.clone()), 100))
}

/// The sound that comes with a source, if it's wanted.
fn sound_of(i: &Input) -> Option<(Source, u32)> {
    if i.sound.is_empty() {
        return None;
    }
    match &i.feed {
        Feed::Device { name, .. } => Some((Source::Input { id: i.sound.clone(), name: name.clone() }, i.volume)),
        Feed::Window { exe, .. } => Some((Source::App(exe.clone()), i.volume)),
        _ => None,
    }
}

/// Everything to listen to, each thing once: what, how loud, and how long to hold it back.
fn sounds(main: &[(Source, u32)], s: &Settings, holds: &Holds, default_mic: Option<&str>) -> Vec<(Source, u32, u32)> {
    let hold = |src: &Source| if matches!(src, Source::Mic(_) | Source::Friends) { holds.live } else { holds.main };
    let mut all: Vec<_> = main.iter().map(|(src, vol)| (src.clone(), *vol, hold(src))).collect();
    let mic = if s.mic_device.is_empty() { default_mic.unwrap_or_default() } else { &s.mic_device };
    for ((src, vol), hold) in s.layers.iter().zip(&holds.layers).filter(|(l, _)| l.on).filter_map(|(l, h)| Some((sound_of(&l.input)?, *h))) {
        let twice = match &src {
            Source::Input { id, .. } => s.mic && id == mic || all.iter().any(|a| matches!(&a.0, Source::Input { id: other, .. } if other == id)),
            // A desktop recording already hears every program.
            _ => all.iter().any(|a| a.0 == src || a.0 == Source::Speakers),
        };
        if !twice {
            all.push((src, vol, hold));
        }
    }
    all
}

impl Session {
    pub fn start(hwnd: HWND, pid: u32, settings: &Settings) -> Result<Self, String> {
        let s = settings;
        let sound = [s.game_audio.then_some((Source::Game(pid), 100)), microphone(s), s.friends.then_some((Source::Friends, 100))];
        Self::begin(Target::Window(hwnd.0 as isize), None, sound.into_iter().flatten().collect(), settings)
    }

    /// A capture card, window or monitor chosen as the main picture.
    pub fn source(target: Target, input: &Input, settings: &Settings) -> Result<Self, String> {
        let mut sound: Vec<_> = match (&input.feed, input.sound.is_empty()) {
            (Feed::Monitor { .. }, false) => vec![(Source::Speakers, input.volume), (Source::Calls, input.volume)],
            _ => sound_of(input).into_iter().collect(),
        };
        // Its microphone may be the very one that's chosen. Once is enough.
        let mic = if settings.mic_device.is_empty() { default_microphone().unwrap_or_default() } else { settings.mic_device.clone() };
        if settings.mic && !matches!(sound.first(), Some((Source::Input { id, .. }, _)) if *id == mic) {
            sound.extend(microphone(settings));
        }
        if settings.friends && !matches!(input.feed, Feed::Monitor { .. }) {
            sound.push((Source::Friends, 100));
        }
        Self::begin(target, Some(input.feed.clone()), sound, settings)
    }

    /// Everything on a monitor and everything the PC plays, until told to stop.
    pub fn desktop(monitor: Monitor, path: &Path, settings: &Settings) -> Result<Self, String> {
        let sound = [(Source::Speakers, 100), (Source::Calls, 100)].into_iter().chain(microphone(settings)).collect();
        let mut s = Self::begin(Target::Monitor(monitor), None, sound, settings)?;
        // The first picture has to come through the encoder before a file can start.
        for _ in 0..150 {
            if s.shared.header.get().is_some() {
                break;
            }
            if let Some(why) = s.failed() {
                return Err(why);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if s.shared.header.get().is_none() {
            return Err("Windows isn't giving Clippy a picture of that monitor.".into());
        }
        s.start_recording(path)?;
        Ok(s)
    }

    fn begin(target: Target, feed: Option<Feed>, main: Vec<(Source, u32)>, settings: &Settings) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            settings: settings.clone(),
            header: OnceLock::new(),
            ring: Mutex::new(PacketRing::new(settings.clip_seconds)),
            sound: Arc::new(Mutex::new(AudioTimeline::new(settings.clip_seconds + 6))),
            recorder: Mutex::new(None),
            frames: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            warnings: Mutex::new(vec![]),
            failed: Mutex::new(None),
            layers: Arc::default(),
            hold: AtomicU32::new(0),
            live: AtomicU32::new(0),
        });
        shared.line_up(settings, &settings.holds(feed.as_ref()));
        let stop = Arc::new(AtomicBool::new(false));
        let epoch = now();
        let mut threads = vec![];

        let (tx, rx) = mpsc::channel();
        let (sh, st) = (shared.clone(), stop.clone());
        threads.push(
            std::thread::Builder::new()
                .name("clippy-video".into())
                .spawn(move || {
                    init_thread();
                    if let Err(e) = video_loop(target, epoch, &sh, &st, &tx) {
                        let text = friendly(&e);
                        *sh.failed.lock().unwrap() = Some(text.clone());
                        let _ = tx.send(Err(text));
                    }
                })
                .map_err(|e| e.to_string())?,
        );
        let mut session = Self { shared, stop, threads, recording: None, epoch, main, feed, heard: vec![] };
        rx.recv_timeout(Duration::from_secs(8)).unwrap_or_else(|_| Err("The capture took too long to start.".into()))?;

        session.tune(settings);
        Ok(session)
    }

    /// Takes in changes to the sources on top, picture and sound, without stopping anything.
    pub fn tune(&mut self, settings: &Settings) {
        let holds = settings.holds(self.feed.as_ref());
        self.shared.line_up(settings, &holds);
        let mic = (settings.mic && settings.mic_device.is_empty() && settings.layers.iter().any(|l| l.on && !l.input.sound.is_empty())).then(default_microphone).flatten();
        let want = sounds(&self.main, settings, &holds, mic.as_deref());
        self.heard.retain(|h| {
            let keep = want.iter().any(|w| w.0 == h.source);
            if !keep {
                h.stop.store(true, Ordering::Relaxed);
            }
            keep
        });
        for (source, percent, hold) in want {
            if let Some(h) = self.heard.iter().find(|h| h.source == source) {
                h.volume.store(percent, Ordering::Relaxed);
                h.hold.store(hold, Ordering::Relaxed);
                continue;
            }
            let h = Heard { source: source.clone(), volume: Arc::new(AtomicU32::new(percent)), hold: Arc::new(AtomicU32::new(hold)), stop: Arc::default() };
            let sh = self.shared.clone();
            let warn = Arc::new(move |src: Source, text: Option<String>| {
                let mut w = sh.warnings.lock().unwrap();
                w.retain(|(s, _)| *s != src);
                w.extend(text.map(|t| (src, t)));
            });
            self.threads.retain(|t| !t.is_finished());
            self.threads.extend(listen(source, self.shared.sound.clone(), self.epoch, h.stop.clone(), h.volume.clone(), h.hold.clone(), warn));
            self.heard.push(h);
        }
    }

    pub fn warnings(&self) -> Vec<String> {
        let sound = self.shared.warnings.lock().unwrap();
        let mut all: Vec<String> = sound.iter().filter(|(s, _)| self.heard.iter().any(|h| h.source == *s)).map(|(_, t)| t.clone()).collect();
        for t in self.shared.layers.trouble() {
            if !all.contains(&t) {
                all.push(t);
            }
        }
        all
    }

    /// Set when capture stopped working part-way.
    pub fn failed(&self) -> Option<String> {
        self.shared.failed.lock().unwrap().clone()
    }

    /// (pictures encoded, pictures skipped because the graphics card was busy)
    pub fn stats(&self) -> (u64, u64) {
        (self.shared.frames.load(Ordering::Relaxed), self.shared.skipped.load(Ordering::Relaxed))
    }

    /// Takes the buffer and writes it on another thread. The result is the clip's length in seconds.
    pub fn save_clip(&self, path: &Path) -> JoinHandle<Result<f64, String>> {
        let now = self.shared.clone();
        let take = move || now.ring.lock().unwrap().last(now.settings.clip_seconds);
        let (sh, path) = (self.shared.clone(), path.to_path_buf());
        let held = sh.live.load(Ordering::Relaxed);
        let taken = (held == 0).then(&take);
        std::thread::spawn(move || {
            init_thread();
            crate::yield_to_game();
            // What happened just before the key was pressed is still waiting for a late source.
            let packets = taken.unwrap_or_else(|| {
                std::thread::sleep(Duration::from_millis(held as u64));
                take()
            });
            let (Some(first), Some(last)) = (packets.first(), packets.last()) else {
                return Err("Nothing recorded yet. Give it a second after the game opens.".into());
            };
            std::thread::sleep(SOUND_DELAY);
            let (base, end) = (first.pts, last.pts + last.dur);
            let w = Mp4Writer::new(&path, &sh.info()?).map_err(|e| friendly(&e))?;
            let mut done = 0;
            for p in &packets {
                w.video(p, base).map_err(|e| friendly(&e))?;
                done = sh.write_sound(&w, base, done, p.pts + p.dur)?;
            }
            w.finish().map_err(|e| friendly(&e))?;
            Ok((end - base) as f64 / SECOND as f64)
        })
    }

    pub fn recording(&self) -> Option<(&Path, f64)> {
        self.recording.as_ref().map(|r| (r.path.as_path(), (now() - r.started) as f64 / SECOND as f64))
    }

    pub fn start_recording(&mut self, path: &Path) -> Result<(), String> {
        if self.recording.is_some() {
            return Ok(());
        }
        let info = self.shared.info()?;
        let (tx, rx) = mpsc::channel::<Packet>();
        let (sh, target) = (self.shared.clone(), path.to_path_buf());
        let thread = std::thread::spawn(move || {
            init_thread();
            let w = Mp4Writer::new(&target, &info).map_err(|e| friendly(&e))?;
            let delay = SOUND_DELAY.as_nanos() as i64 / 100;
            let (mut base, mut end, mut done) = (None, 0, 0);
            for p in rx {
                if base.is_none() && !p.key {
                    continue;
                }
                let b = *base.get_or_insert(p.pts);
                w.video(&p, b).map_err(|e| friendly(&e))?;
                end = p.pts + p.dur;
                // In fifths of a second, once late sound has had time to arrive.
                if (end - delay - b) * SAMPLE_RATE / SECOND - done > SAMPLE_RATE / 5 {
                    done = sh.write_sound(&w, b, done, end - delay)?;
                }
            }
            let Some(b) = base else { return Err("The recording was too short to save.".into()) };
            std::thread::sleep(SOUND_DELAY);
            sh.write_sound(&w, b, done, end)?;
            w.finish().map_err(|e| friendly(&e))?;
            Ok((end - b) as f64 / SECOND as f64)
        });
        let mut recorder = self.shared.recorder.lock().unwrap();
        // Begin with what is already buffered since the last keyframe, so the first moment is not lost.
        for p in self.shared.ring.lock().unwrap().last(0) {
            let _ = tx.send(p);
        }
        *recorder = Some(tx);
        drop(recorder);
        self.recording = Some(Recording { path: path.into(), started: now(), thread });
        Ok(())
    }

    /// Finishes the file. Join the handle for its length.
    pub fn stop_recording(&mut self) -> Option<(PathBuf, JoinHandle<Result<f64, String>>)> {
        self.shared.recorder.lock().unwrap().take();
        self.recording.take().map(|r| (r.path, r.thread))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.heard.iter().for_each(|h| h.stop.store(true, Ordering::Relaxed));
        self.shared.recorder.lock().unwrap().take();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        if let Some(r) = self.recording.take() {
            let _ = r.thread.join();
        }
    }
}

impl Shared {
    fn line_up(&self, s: &Settings, holds: &Holds) {
        self.hold.store(holds.main, Ordering::Relaxed);
        self.live.store(holds.live, Ordering::Relaxed);
        self.layers.set(&s.layers, &holds.layers);
    }

    fn info(&self) -> Result<VideoInfo, String> {
        let s = &self.settings;
        Ok(VideoInfo {
            width: s.width(),
            height: s.height,
            fps: s.fps,
            bitrate: s.bitrate_mbps * 1_000_000,
            audio_kbps: 160,
            header: self.header.get().cloned().ok_or("Nothing recorded yet. Give it a second after the game opens.")?,
        })
    }

    /// Writes sound from frame `done` of the file up to time `until`; returns the new position.
    fn write_sound(&self, w: &Mp4Writer, base: i64, done: i64, until: i64) -> Result<i64, String> {
        let target = (until - base) * SAMPLE_RATE / SECOND;
        if target <= done {
            return Ok(done);
        }
        let pcm = self.sound.lock().unwrap().read(base * SAMPLE_RATE / SECOND + done, (target - done) as usize);
        w.audio(done, &pcm).map_err(|e| friendly(&e))?;
        Ok(target)
    }
}

pub fn friendly(e: &windows::core::Error) -> String {
    let m = e.message();
    if m.is_empty() { format!("Windows reported error {:#010x}.", e.code().0) } else { m }
}

fn video_loop(target: Target, epoch: i64, sh: &Arc<Shared>, stop: &AtomicBool, ready: &mpsc::Sender<Result<(), String>>) -> windows::core::Result<()> {
    let s = &sh.settings;
    let size = (s.width(), s.height);
    let gpu = Gpu::shared()?;
    let mut scaler = Scaler::new(&gpu, size)?;
    let sink = sh.clone();
    let encoder = Encoder::new(&gpu, size.0, size.1, s.fps, s.bitrate_mbps * 1_000_000, move |p| {
        if p.key {
            if let Some(h) = sequence_header(&p.data) {
                let _ = sink.header.set(h);
            }
        }
        sink.frames.fetch_add(1, Ordering::Relaxed);
        // Held across both, so a recording that starts now neither misses nor repeats a picture.
        let recorder = sink.recorder.lock().unwrap();
        if let Some(r) = &*recorder {
            let _ = r.send(p.clone());
        }
        sink.ring.lock().unwrap().push(p);
    })?;
    let pool = (0..MAX_IN_FLIGHT + 2)
        .map(|_| gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER))
        .collect::<windows::core::Result<Vec<_>>>()?;
    let mut capture = Capture::new(&gpu, target, s.fps)?;
    let mut composer = Composer::new(gpu.clone(), size, s.fps, sh.layers.clone());
    // The main picture on its own, kept only while something is drawn on top of it.
    let mut base: Option<ID3D11Texture2D> = None;
    // And the ones after it, while it's held back for a source that runs late.
    let mut line: Line<ID3D11Texture2D> = Line::default();
    let _ = ready.send(Ok(()));

    let step = SECOND / s.fps as i64;
    let timer = Timer::new()?;
    let (mut tick, mut slot, mut have) = ((now() - epoch) / step + 1, 0, false);
    while !stop.load(Ordering::Relaxed) {
        timer.sleep(epoch + tick * step - now());
        // After a long stall, carry on from now rather than rushing to catch up.
        tick = tick.max((now() - epoch) / step);
        if encoder.ready() {
            let (at, hold) = (tick * step, sh.hold.load(Ordering::Relaxed) as i64 * SECOND / 1000);
            let mut redraw = composer.sync();
            if (composer.active() || hold > 0) && base.is_none() {
                let clean = gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?;
                if have {
                    unsafe { gpu.ctx.CopyResource(&clean, &pool[slot]) };
                }
                base = Some(clean);
            }
            let new = capture.latest()?;
            if let Some(clean) = &mut base {
                match &new {
                    Some(f) if hold > 0 => {
                        let t = match line.spare() {
                            Some(t) => t,
                            // Out of graphics memory: a shorter delay beats no clip.
                            None => gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET).or_else(|e| line.oldest().ok_or(e))?,
                        };
                        scaler.blit(&f.texture, f.slice, f.crop, &t)?;
                        line.push(at, t);
                    }
                    Some(f) => {
                        line.clear();
                        scaler.blit(&f.texture, f.slice, f.crop, clean)?;
                        (have, redraw) = (true, true);
                    }
                    None => {}
                }
                if let Some(t) = line.due(at + step / 2, hold) {
                    line.give_back(std::mem::replace(clean, t));
                    (have, redraw) = (true, true);
                }
                redraw |= composer.update(at);
                if have && redraw {
                    slot = (slot + 1) % pool.len();
                    composer.draw(clean, &pool[slot])?;
                }
                if !composer.active() && hold == 0 && line.is_empty() {
                    base = None;
                    line.clear();
                }
            } else if let Some(f) = &new {
                slot = (slot + 1) % pool.len();
                scaler.blit(&f.texture, f.slice, f.crop, &pool[slot])?;
                have = true;
            }
            drop(new);
            if have {
                encoder.submit(&pool[slot], tick * step, step)?;
            }
        } else if have {
            sh.skipped.fetch_add(1, Ordering::Relaxed);
        }
        tick += 1;
    }
    Ok(())
}

/// Sleeps accurately without spinning or raising the timer rate for the whole PC.
struct Timer(windows::Win32::Foundation::HANDLE);

impl Timer {
    fn new() -> windows::core::Result<Self> {
        unsafe { CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0).map(Self) }
    }

    fn sleep(&self, hundred_ns: i64) {
        if hundred_ns > 0 {
            unsafe {
                if SetWaitableTimer(self.0, &-hundred_ns, 0, None, None, false).is_ok() {
                    WaitForSingleObject(self.0, 1000);
                }
            }
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Layer;

    #[test]
    fn nothing_is_heard_twice() {
        let layer = |id, on, feed: Feed, sound: &str| Layer { key: id, on, x: 0.0, y: 0.0, w: 0.2, h: 0.2, blend: Default::default(), input: Input { feed, sound: sound.into(), volume: 70 } };
        let card = |id: &str| Feed::Device { id: id.into(), name: "Card".into() };
        let chat = Feed::Window { exe: "chat.exe".into(), title: "Chat".into() };
        let s = Settings {
            layers: vec![layer(1, true, card("a"), "in-a"), layer(2, true, card("b"), "in-a"), layer(3, true, card("c"), "my-mic"), layer(4, true, card("d"), ""), layer(5, false, card("e"), "in-e"), layer(6, true, chat, "on")],
            ..Default::default()
        };
        let card_sound = (Source::Input { id: "in-a".into(), name: "Card".into() }, 70, 0);
        // The card is late, so the game, the mic and the chat all wait for it.
        let s = Settings { late: [("device:a".to_string(), 90)].into(), ..s };
        let heard = |main: &[(Source, u32)]| sounds(main, &s, &s.holds(None), Some("my-mic"));
        let game = [(Source::Game(1), 100), (Source::Mic(String::new()), 100)];
        assert_eq!(heard(&game), [(Source::Game(1), 100, 90), (Source::Mic(String::new()), 100, 90), card_sound.clone(), (Source::App("chat.exe".into()), 70, 90)]);
        assert_eq!(heard(&[(Source::Speakers, 100)]), [(Source::Speakers, 100, 90), card_sound], "the PC's sound already has the chat in it");
    }
}
