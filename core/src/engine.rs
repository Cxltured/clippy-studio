//! Runs everything: notices games, starts and stops capture, answers the shortcuts, keeps to the storage limit.
use crate::capture::{compose, device, init_thread, monitors, screen::Target, session::Session};
use crate::catalog::{plan_cleanup, Catalog, Clip};
use crate::detect::{classify::classify, library::Library, watch};
use crate::hotkeys::{Action, Hotkey, Hotkeys};
use crate::settings::{Feed, Input, Settings, WhenFull};
use crate::shell;
use crate::toast::{self, Tone};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::HWND;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct State {
    pub game: Option<String>,
    pub exe: Option<String>,
    /// Unix milliseconds when the replay buffer started filling.
    pub since: Option<u64>,
    pub recording_since: Option<u64>,
    /// A whole monitor is being recorded, not a game.
    pub desktop: bool,
    /// A source was chosen instead of games, and this is its name.
    pub source: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Event {
    State(State),
    Saved(PathBuf),
    Library,
}

enum Cmd {
    Press(Action),
    Apply(Box<Settings>, mpsc::Sender<Vec<String>>),
    PauseKeys(bool),
    Notice(String),
    Quit(mpsc::Sender<()>),
}

type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

/// A handle that can be cloned freely.
#[derive(Clone)]
pub struct Engine {
    tx: mpsc::Sender<Cmd>,
    state: Arc<Mutex<State>>,
    pub catalog: Arc<Mutex<Catalog>>,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

impl Engine {
    pub fn start(settings: Settings, catalog_file: &Path, on_event: impl Fn(Event) + Send + Sync + 'static) -> Self {
        compose::set_folder(catalog_file.parent().unwrap_or(Path::new(".")));
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(State::default()));
        let catalog = Arc::new(Mutex::new(Catalog::load(catalog_file)));
        let e = Self { tx: tx.clone(), state: state.clone(), catalog: catalog.clone() };
        std::thread::Builder::new()
            .name("clippy-engine".into())
            .spawn(move || {
                init_thread();
                clear_leftovers(&settings.clips_dir);
                std::thread::spawn(|| {
                    init_thread();
                    crate::capture::wgc::hide_outline();
                });
                let keys_tx = tx.clone();
                let keys = Hotkeys::start(move |a| drop(keys_tx.send(Cmd::Press(a))));
                Worker {
                    library: Library::scan(), scanned: Instant::now(), settings, tx, keys, state, catalog, on_event: Arc::new(on_event),
                    active: None, rival: false, key_trouble: vec![], notice: None, desktop_trouble: None, retry_after: None, last_save: None, last_desktop: None, last_check: Instant::now(),
                }
                .run(rx)
            })
            .expect("start engine");
        e
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    pub fn press(&self, a: Action) {
        let _ = self.tx.send(Cmd::Press(a));
    }

    /// Returns what went wrong with the shortcuts, if anything.
    pub fn apply(&self, s: Settings) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send(Cmd::Apply(Box::new(s), tx));
        rx.recv_timeout(Duration::from_secs(10)).unwrap_or_default()
    }

    /// Lets the settings screen hear a key that is already a shortcut.
    pub fn pause_keys(&self, paused: bool) {
        let _ = self.tx.send(Cmd::PauseKeys(paused));
    }

    /// Finishes any recording, then stops.
    pub fn quit(&self) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Quit(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(20));
        }
    }
}

#[derive(Clone, PartialEq)]
enum Kind {
    Game,
    Desktop,
    Source(Input),
}

struct Active {
    /// 0 when it isn't a window.
    hwnd: isize,
    kind: Kind,
    name: String,
    exe: String,
    /// Empty until the first picture, which a capture card takes a moment to send.
    since: Option<u64>,
    recording_since: Option<u64>,
    session: Session,
}

impl Active {
    fn desktop(&self) -> bool {
        self.kind == Kind::Desktop
    }
}

const DESKTOP: &str = "Desktop";

struct Worker {
    library: Library,
    scanned: Instant,
    settings: Settings,
    tx: mpsc::Sender<Cmd>,
    keys: Hotkeys,
    /// The normal Clippy is open and has the shortcuts. They're taken over once it's gone.
    rival: bool,
    state: Arc<Mutex<State>>,
    catalog: Arc<Mutex<Catalog>>,
    on_event: OnEvent,
    active: Option<Active>,
    key_trouble: Vec<String>,
    notice: Option<String>,
    /// Kept apart, so a game starting right after doesn't wipe it.
    desktop_trouble: Option<String>,
    /// A window that couldn't be captured, left alone until this time.
    retry_after: Option<(isize, Instant)>,
    last_save: Option<Instant>,
    last_desktop: Option<Instant>,
    last_check: Instant,
}

/// The normal version, which has the same shortcuts. Tests have their own stand-in, as the real one may be running.
const CLIPPY: &str = if cfg!(feature = "fake-device") { "clippy-stand-in.exe" } else { "clippy.exe" };

impl Worker {
    fn run(mut self, rx: mpsc::Receiver<Cmd>) {
        self.set_keys();
        self.look();
        self.publish();
        let mut next = Instant::now() + Duration::from_secs(2);
        loop {
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Cmd::Press(Action::Clip)) => self.save_clip(),
                Ok(Cmd::Press(Action::Record)) => self.toggle_recording(),
                Ok(Cmd::Press(Action::Desktop)) => self.toggle_desktop(),
                Ok(Cmd::Apply(s, reply)) => drop(reply.send(self.apply(*s))),
                Ok(Cmd::PauseKeys(true)) => {
                    self.rival = false;
                    self.keys.set([None; 3]);
                }
                Ok(Cmd::PauseKeys(false)) => self.set_keys(),
                Ok(Cmd::Notice(n)) => self.notice = Some(n),
                Ok(Cmd::Quit(done)) => {
                    self.end();
                    let _ = done.send(());
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.rival && crate::detect::watch::app_pid(CLIPPY).is_none() {
                        self.set_keys();
                    }
                    self.look();
                    self.watch_recording();
                    next = Instant::now() + Duration::from_secs(2);
                }
                Err(_) => return,
            }
            self.publish();
        }
    }

    fn set_keys(&mut self) {
        let k = |s: &str| Hotkey::parse(s).ok();
        self.key_trouble = self.keys.set([k(&self.settings.hotkey_clip), k(&self.settings.hotkey_record), k(&self.settings.hotkey_desktop)]);
        self.rival = !self.key_trouble.is_empty() && crate::detect::watch::app_pid(CLIPPY).is_some();
    }

    fn apply(&mut self, s: Settings) -> Vec<String> {
        let old = std::mem::replace(&mut self.settings, s);
        self.notice = None;
        self.desktop_trouble = None;
        self.set_keys();
        let s = &self.settings;
        let same_capture = (old.clip_seconds, old.height, old.fps, old.bitrate_mbps, old.game_audio, old.mic, old.friends, &old.mic_device, &old.main)
            == (s.clip_seconds, s.height, s.fps, s.bitrate_mbps, s.game_audio, s.mic, s.friends, &s.mic_device, &s.main);
        // New quality or sound choices need a fresh session. Never cut a recording short for it.
        let recording = self.active.as_ref().is_some_and(|a| a.recording_since.is_some());
        let unwanted = self.active.as_ref().is_some_and(|a| !a.desktop() && (!s.auto_capture || s.ignored_apps.contains(&a.exe)));
        if unwanted || (!same_capture && !recording) {
            self.end();
            self.look();
        } else if let Some(a) = &mut self.active {
            a.session.tune(&self.settings);
        }
        tidy(&self.catalog, &self.settings, 0, &self.on_event);
        self.key_trouble.clone()
    }

    /// Checks which window is in front and starts or stops accordingly.
    fn look(&mut self) {
        if let Some(a) = &self.active {
            if let Some(why) = a.session.failed() {
                if a.desktop() {
                    self.desktop_trouble = Some(format!("Stopped recording your desktop. {why}"));
                } else {
                    self.notice = Some(format!("Stopped capturing {}: {why}", a.name));
                    self.retry_after = Some((a.hwnd, Instant::now() + Duration::from_secs(15)));
                }
                self.end();
            } else if a.hwnd != 0 && !watch::window_exists(a.hwnd) {
                self.end();
            }
        }
        if !self.settings.auto_capture {
            return;
        }
        if let Some(main) = self.settings.main.clone() {
            return self.look_for_source(main);
        }
        if self.active.as_ref().is_some_and(|a| matches!(a.kind, Kind::Source(_)) && a.recording_since.is_none()) {
            self.end();
        }
        let Some(app) = watch::foreground_app() else { return };
        if self.active.as_ref().is_some_and(|a| a.hwnd == app.hwnd || a.recording_since.is_some()) {
            return;
        }
        if self.retry_after.is_some_and(|(h, t)| h == app.hwnd && Instant::now() < t) {
            return;
        }
        let mut name = classify(&app, &self.library, &self.settings);
        if name.is_none() && self.scanned.elapsed() > Duration::from_secs(120) {
            self.library = Library::scan();
            self.scanned = Instant::now();
            name = classify(&app, &self.library, &self.settings);
        }
        let Some(name) = name else { return };
        self.end();
        match Session::start(HWND(app.hwnd as _), app.pid, &self.settings) {
            Ok(session) => {
                self.notice = None;
                self.active = Some(Active { hwnd: app.hwnd, kind: Kind::Game, name, exe: app.exe, since: Some(now_ms()), recording_since: None, session });
            }
            Err(why) => {
                self.notice = Some(format!("Can't capture {name}: {why}"));
                self.retry_after = Some((app.hwnd, Instant::now() + Duration::from_secs(30)));
            }
        }
    }

    /// Starts on the chosen source as soon as it's there. Asking Windows what is plugged in every few seconds costs next to nothing.
    fn look_for_source(&mut self, main: Input) {
        if let Some(a) = &mut self.active {
            if a.kind == Kind::Source(main.clone()) {
                if a.since.is_none() && a.session.stats().0 > 0 {
                    a.since = Some(now_ms());
                }
                return;
            }
            if a.recording_since.is_some() {
                return;
            }
        }
        self.end();
        if self.retry_after.is_some_and(|(h, t)| h == 0 && Instant::now() < t) {
            return;
        }
        let target = match &main.feed {
            Feed::Device { id, name } => device::all().iter().any(|d| d.0 == *id).then(|| Target::Device { id: id.clone(), name: name.clone(), height: self.settings.height }),
            Feed::Window { exe, title } => compose::find_window(exe, title).map(|w| Target::Window(w.hwnd)),
            Feed::Monitor { id, .. } => monitors::all().into_iter().find(|m| m.id == *id).map(Target::Monitor),
            Feed::Image { .. } => None,
        };
        let Some(target) = target else { return };
        let (hwnd, name) = (if let Target::Window(h) = target { h } else { 0 }, main.feed.name());
        match Session::source(target, &main, &self.settings) {
            Ok(session) => {
                self.notice = None;
                self.active = Some(Active { hwnd, kind: Kind::Source(main), name, exe: String::new(), since: None, recording_since: None, session });
            }
            Err(why) => {
                self.notice = Some(format!("Can't capture {name}: {why}"));
                self.retry_after = Some((0, Instant::now() + Duration::from_secs(10)));
            }
        }
    }

    fn nothing_yet(&self) -> (String, String) {
        match &self.settings.main {
            Some(m) => (format!("{} isn't ready", m.feed.name()), m.feed.missing()),
            None => ("No game open".into(), "Clippy starts when it sees a game open.".into()),
        }
    }

    fn end(&mut self) {
        if self.active.is_some() {
            self.stop_recording();
            self.active = None;
        }
    }

    fn new_file(&self, game: &str) -> Result<PathBuf, String> {
        let dir = self.settings.clips_dir.join(shell::safe_name(game));
        std::fs::create_dir_all(&dir).map_err(|e| format!("Can't use the clips folder: {e}"))?;
        let base = format!("{} {}", shell::safe_name(game), shell::time_stamp());
        Ok((1..).map(|n| dir.join(if n == 1 { format!("{base}.mp4") } else { format!("{base} ({n}).mp4") })).find(|p| !p.exists()).unwrap())
    }

    /// Whether `bytes` more may be written, after making room if that's allowed.
    fn room_for(&self, bytes: u64) -> Result<(), String> {
        let s = &self.settings;
        if shell::free_space(&s.clips_dir).is_some_and(|f| f < bytes + 1_000_000_000) {
            return Err("Your drive is almost full. Free up some space first.".into());
        }
        if s.when_full == WhenFull::Stop && self.catalog.lock().unwrap().used() + bytes > s.storage_limit_bytes() {
            return Err(format!("Clippy has used its {} GB. Delete clips or raise the limit in settings.", s.storage_limit_gb));
        }
        Ok(())
    }

    fn popup(&self, title: &str, detail: &str, tone: Tone) {
        toast::show(style(&self.settings), self.avoid(), title, detail, tone);
    }

    /// The window whose screen popups must stay off. During a desktop recording that's whatever is in front.
    fn avoid(&self) -> Option<isize> {
        let a = self.active.as_ref()?;
        if a.hwnd == 0 { watch::foreground_app().map(|f| f.hwnd) } else { Some(a.hwnd) }
    }

    /// Records a whole monitor until pressed again. Only one capture runs at a time, so this costs no more than a game does.
    fn toggle_desktop(&mut self) {
        if self.last_desktop.is_some_and(|t| t.elapsed() < Duration::from_millis(700)) {
            return;
        }
        if self.active.as_ref().is_some_and(|a| a.desktop()) {
            self.end();
            self.look();
        } else {
            self.desktop_trouble = None;
            if let Err(why) = self.start_desktop() {
                self.popup("Recording didn't start", &why, Tone::Problem);
                self.desktop_trouble = Some(format!("Your desktop isn't being recorded. {why}"));
                self.look();
            }
        }
        // Counted from the end, since starting takes a moment and a bouncing key waits its turn.
        self.last_desktop = Some(Instant::now());
    }

    fn start_desktop(&mut self) -> Result<(), String> {
        let path = self.room_for(200_000_000).and_then(|_| self.new_file(DESKTOP))?;
        let monitor = monitors::choose(&self.settings.desktop_monitor).ok_or("No monitor found.")?;
        // Saves a game recording first, if there is one.
        self.end();
        let session = Session::desktop(monitor, &path, &self.settings)?;
        let now = now_ms();
        self.active = Some(Active { hwnd: 0, kind: Kind::Desktop, name: DESKTOP.into(), exe: String::new(), since: Some(now), recording_since: Some(now), session });
        let stop = format!("{} to stop", self.settings.hotkey_desktop);
        self.popup("Recording your desktop", &stop, Tone::Recording);
        Ok(())
    }

    fn save_clip(&mut self) {
        // One press can arrive twice from a bouncing key.
        if self.last_save.is_some_and(|t| t.elapsed() < Duration::from_millis(700)) {
            return;
        }
        self.last_save = Some(Instant::now());
        let Some(a) = &self.active else {
            let (title, why) = self.nothing_yet();
            return self.popup(&title, &why, Tone::Problem);
        };
        let s = &self.settings;
        let guess = s.clip_seconds as u64 * s.bitrate_mbps as u64 * 125_000;
        let path = match self.room_for(guess).and_then(|_| self.new_file(&a.name)) {
            Ok(p) => p,
            Err(e) => return self.popup("Clip not saved", &e, Tone::Problem),
        };
        let job = a.session.save_clip(&path);
        self.collect(job, path, a.name.clone(), false);
    }

    fn toggle_recording(&mut self) {
        if self.active.as_ref().is_some_and(|a| a.desktop()) {
            return self.toggle_desktop();
        }
        if self.active.as_ref().is_some_and(|a| a.recording_since.is_some()) {
            return self.stop_recording();
        }
        let Some(name) = self.active.as_ref().map(|a| a.name.clone()) else {
            let (title, why) = self.nothing_yet();
            return self.popup(&title, &why, Tone::Problem);
        };
        let r = self.room_for(200_000_000).and_then(|_| self.new_file(&name));
        let a = self.active.as_mut().unwrap();
        match r.and_then(|p| a.session.start_recording(&p)) {
            Ok(()) => {
                a.recording_since = Some(now_ms());
                let stop = format!("{} to stop", self.settings.hotkey_record);
                self.popup("Recording", &stop, Tone::Recording);
            }
            Err(e) => self.popup("Recording didn't start", &e, Tone::Problem),
        }
    }

    fn stop_recording(&mut self) {
        let Some(a) = &mut self.active else { return };
        a.recording_since = None;
        let name = a.name.clone();
        if let Some((path, job)) = a.session.stop_recording() {
            self.collect(job, path, name, true);
        }
    }

    /// Keeps a long recording inside the storage limit.
    fn watch_recording(&mut self) {
        if self.last_check.elapsed() < Duration::from_secs(10) {
            return;
        }
        self.last_check = Instant::now();
        let Some((path, _)) = self.active.as_ref().and_then(|a| a.session.recording()) else { return };
        let size = std::fs::metadata(crate::capture::mux::partial_path(path)).map(|m| m.len()).unwrap_or(0);
        let fits = match self.settings.when_full {
            WhenFull::RemoveOldest => tidy(&self.catalog, &self.settings, size, &self.on_event),
            WhenFull::Stop => true,
        };
        let why = match self.room_for(size) {
            Err(e) => Some(e),
            Ok(()) if !fits => Some(format!("It reached your {} GB limit.", self.settings.storage_limit_gb)),
            Ok(()) => None,
        };
        if let Some(why) = why {
            let text = Some(format!("Recording stopped. {why}"));
            if self.active.as_ref().is_some_and(|a| a.desktop()) {
                self.end();
                self.desktop_trouble = text;
            } else {
                self.stop_recording();
                self.notice = text;
            }
            self.popup("Recording stopped", &why, Tone::Problem);
        }
    }

    /// Waits for a file to finish on its own thread, then lists it.
    fn collect(&self, job: std::thread::JoinHandle<Result<f64, String>>, path: PathBuf, game: String, recording: bool) {
        let (catalog, settings, on_event, tx) = (self.catalog.clone(), self.settings.clone(), self.on_event.clone(), self.tx.clone());
        // Only avoid the game's screen while the game is still open.
        let hwnd = self.avoid().filter(|h| watch::window_exists(*h));
        std::thread::spawn(move || {
            let what = if recording { "Recording" } else { "Clip" };
            match job.join().unwrap_or_else(|_| Err("Something went wrong while saving.".into())) {
                Ok(seconds) => {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let _ = catalog.lock().unwrap().add(Clip { path: path.clone(), game: game.clone(), created: now_ms(), seconds, size, starred: false, recording });
                    toast::show(style(&settings), hwnd, &format!("{what} saved"), &format!("{game}, {}", crate::export::length(seconds.round() as u32)), Tone::Saved);
                    on_event(Event::Saved(path));
                    if !tidy(&catalog, &settings, 0, &on_event) {
                        let _ = tx.send(Cmd::Notice(format!("Clippy is over its {} GB and only starred or brand new clips are left. Delete some or raise the limit.", settings.storage_limit_gb)));
                    }
                }
                Err(e) => {
                    toast::show(style(&settings), hwnd, &format!("{what} not saved"), &e, Tone::Problem);
                    let _ = tx.send(Cmd::Notice(format!("{what} not saved. {e}")));
                }
            }
        });
    }

    fn publish(&mut self) {
        let mut warnings = if self.rival { vec!["Clippy is open too, and it's using the shortcuts. Quit it from its tray icon.".into()] } else { self.key_trouble.clone() };
        warnings.extend(self.notice.clone());
        warnings.extend(self.desktop_trouble.clone());
        warnings.extend(self.active.iter().flat_map(|a| a.session.warnings()));
        let new = State {
            game: self.active.as_ref().map(|a| a.name.clone()),
            exe: self.active.as_ref().filter(|a| a.kind == Kind::Game).map(|a| a.exe.clone()),
            desktop: self.active.as_ref().is_some_and(|a| a.desktop()),
            source: self.settings.main.as_ref().map(|m| m.feed.name()),
            since: self.active.as_ref().and_then(|a| a.since),
            recording_since: self.active.as_ref().and_then(|a| a.recording_since),
            warnings,
        };
        let mut s = self.state.lock().unwrap();
        if *s != new {
            *s = new.clone();
            drop(s);
            (self.on_event)(Event::State(new));
        }
    }
}

/// Removes half-written files from a crash or power cut. They can't be played.
fn clear_leftovers(clips: &Path) -> usize {
    let files = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    let half = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".partial.mp4"));
    files(clips).iter().filter(|p| p.is_dir()).flat_map(|d| files(d)).filter(half).filter(|p| std::fs::remove_file(p).is_ok()).count()
}

fn style(s: &Settings) -> toast::Style {
    toast::Style { popup: s.popup, over_game: s.popup_over_game, sound: s.sound, light: s.is_light(), animate: s.animations }
}

/// Moves the oldest unstarred clips to the Recycle Bin until everything fits. False if it still doesn't.
pub fn tidy(catalog: &Mutex<Catalog>, s: &Settings, incoming: u64, on_event: &OnEvent) -> bool {
    let mut c = catalog.lock().unwrap();
    c.refresh();
    let plan = plan_cleanup(c.clips(), s.storage_limit_bytes(), incoming);
    if s.when_full == WhenFull::Stop || plan.remove.is_empty() {
        return plan.fits || s.when_full == WhenFull::Stop;
    }
    let mut fits = plan.fits;
    for p in &plan.remove {
        match shell::recycle(p) {
            Ok(bin) => drop(c.recycled(p, bin, now_ms())),
            Err(_) => fits = false,
        }
    }
    drop(c);
    on_event(Event::Library);
    fits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_half_written_files_are_cleared() {
        let root = std::env::temp_dir().join(format!("clippy-left-{}", std::process::id()));
        let game = root.join("Game");
        std::fs::create_dir_all(&game).unwrap();
        for f in ["a.partial.mp4", "b.mp4", "partial.mp4", "notes.txt"] {
            std::fs::write(game.join(f), b"x").unwrap();
        }
        assert_eq!(clear_leftovers(&root), 1);
        assert_eq!(std::fs::read_dir(&game).unwrap().count(), 3);
        assert_eq!(clear_leftovers(Path::new("C:\\not\\here")), 0);
        std::fs::remove_dir_all(root).unwrap();
    }
}
