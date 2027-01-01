use crate::hotkeys::Hotkey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenFull {
    RemoveOldest,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Fills the window; edges may be cut off.
    Cover,
    /// Shows all of it; bars may be left.
    Contain,
}

/// Something that gives a picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Feed {
    /// A capture card or webcam.
    Device { id: String, name: String },
    Window { exe: String, title: String },
    Monitor { id: String, name: String },
    /// A file in Clippy's own data folder, and what it was called.
    Image { file: String, name: String },
}

impl Feed {
    pub fn name(&self) -> String {
        match self {
            Feed::Device { name, .. } | Feed::Image { name, .. } => name.clone(),
            Feed::Window { exe, title } => if title.is_empty() { exe.clone() } else { title.chars().take(60).collect() },
            Feed::Monitor { name, .. } => name.split(',').next().unwrap_or("Monitor").into(),
        }
    }

    /// What its delay is remembered by. Images and monitors have none.
    pub fn key(&self) -> Option<String> {
        match self {
            Feed::Device { id, .. } => Some(format!("device:{id}")),
            Feed::Window { exe, .. } => Some(format!("window:{exe}")),
            _ => None,
        }
    }

    /// What to say while it isn't there.
    pub fn missing(&self) -> String {
        match self {
            Feed::Window { .. } => format!("{} isn't open.", self.name()),
            _ => format!("{} isn't connected.", self.name()),
        }
    }
}

fn full() -> u32 {
    100
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Input {
    #[serde(flatten)]
    pub feed: Feed,
    /// Empty for no sound. For a device, Windows' id for the sound input to use; for a window, anything.
    #[serde(default)]
    pub sound: String,
    #[serde(default = "full")]
    pub volume: u32,
}

/// How a layer mixes with what's behind it. All zero leaves it as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blend {
    /// How see-through all of it is, in percent.
    pub clear: u32,
    /// The background colour to leave out, like a green screen, as "#rrggbb". Empty keeps everything.
    pub cut: String,
    /// How far from that colour still counts as background, and how gently it fades out after that, in percent.
    pub cut_reach: u32,
    pub cut_soft: u32,
}

impl Blend {
    /// Nothing behind it can show, so it can simply be copied.
    pub fn is_plain(&self) -> bool {
        self.clear == 0 && self.cut.is_empty()
    }

    /// The colour to leave out: red, green and blue, 0 to 1.
    pub fn colour(&self) -> Option<[f32; 3]> {
        let hex = self.cut.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let n = u32::from_str_radix(hex, 16).ok()?;
        Some([16, 8, 0].map(|s| (n >> s & 255) as f32 / 255.0))
    }
}

/// A source on top of the main picture. Its place and size are parts of the whole frame, 0 to 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub key: u64,
    pub on: bool,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(flatten)]
    pub blend: Blend,
    #[serde(flatten)]
    pub input: Input,
}

pub const MOST_LAYERS: usize = 8;
/// In ms. Every picture held back takes graphics memory.
pub const MOST_DELAY: u32 = 1000;

/// How long to hold each thing back, in ms, so it all lines up with whatever runs latest.
#[derive(Debug, PartialEq)]
pub struct Holds {
    /// The main picture and its own sound.
    pub main: u32,
    /// What happens in the room right now: the microphone and friends' voices.
    pub live: u32,
    /// In the order of `Settings::layers`.
    pub layers: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// What to clip instead of games.
    pub main: Option<Input>,
    /// Drawn in this order, so the last one is in front.
    pub layers: Vec<Layer>,
    /// How late sources run, in ms, by `Feed::key`. Kept when a source is removed, so a card is only measured once.
    pub late: BTreeMap<String, u32>,
    /// Holds the main picture back this much more, in ms.
    pub main_delay: u32,
    pub theme: Theme,
    /// Clippy's own switch: many people turn Windows' animations off for speed, not for comfort.
    pub animations: bool,
    /// When the background picture was chosen, which is also in its file name. 0 for none.
    pub background: u64,
    /// It moves: made from a GIF or video.
    pub background_video: bool,
    pub background_fit: Fit,
    /// In percent, from 100.
    pub background_zoom: u32,
    /// Which part shows, in percent from the left and from the top.
    pub background_x: u32,
    pub background_y: u32,
    /// How strongly it shows, in percent. Kept low enough that text stays readable.
    pub background_strength: u32,
    pub auto_capture: bool,
    pub clip_seconds: u32,
    /// Output height; width follows as 16:9.
    pub height: u32,
    pub fps: u32,
    pub bitrate_mbps: u32,
    pub game_audio: bool,
    pub mic: bool,
    /// Windows' id for the chosen microphone; empty follows the Windows default.
    pub mic_device: String,
    pub friends: bool,
    pub hotkey_clip: String,
    pub hotkey_record: String,
    pub hotkey_desktop: String,
    /// Windows' id for the monitor to record; empty means the main one.
    pub desktop_monitor: String,
    pub clips_dir: PathBuf,
    pub storage_limit_gb: u32,
    pub when_full: WhenFull,
    pub discord_limit_mb: u32,
    /// On-screen messages. Off by default: nobody wants "Clip saved" in the middle of a fight.
    pub popup: bool,
    /// Allow the popup on the screen the game is on. Off by default: it can cost frames.
    pub popup_over_game: bool,
    pub sound: bool,
    /// Lower-case exe names.
    pub added_games: Vec<String>,
    pub ignored_apps: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
        Self {
            main: None,
            layers: vec![],
            late: BTreeMap::new(),
            main_delay: 0,
            theme: Theme::System,
            animations: true,
            background: 0,
            background_video: false,
            background_fit: Fit::Cover,
            background_zoom: 100,
            background_x: 50,
            background_y: 50,
            background_strength: 35,
            auto_capture: true,
            clip_seconds: 30,
            height: 1080,
            fps: 60,
            bitrate_mbps: 16,
            game_audio: true,
            mic: true,
            mic_device: String::new(),
            friends: false,
            hotkey_clip: "Alt+F10".into(),
            hotkey_record: "Alt+F9".into(),
            // Three keys, so a private screen is never recorded by a slip of the hand.
            hotkey_desktop: "Ctrl+Alt+F9".into(),
            desktop_monitor: String::new(),
            clips_dir: home.join("Videos").join("Clippy Studio"),
            storage_limit_gb: 50,
            when_full: WhenFull::RemoveOldest,
            discord_limit_mb: 20,
            popup: false,
            popup_over_game: false,
            sound: true,
            added_games: vec![],
            ignored_apps: vec![],
        }
    }
}

impl Settings {
    /// A missing or damaged file gives the defaults.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .unwrap_or_default()
            .sanitized()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Write beside it, then swap, so a crash can't leave half a file.
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)
    }

    pub fn sanitized(mut self) -> Self {
        let d = Settings::default();
        self.clip_seconds = self.clip_seconds.clamp(10, 120);
        if ![720, 1080, 1440, 2160].contains(&self.height) {
            self.height = d.height;
        }
        if ![30, 60, 120].contains(&self.fps) {
            self.fps = d.fps;
        }
        self.bitrate_mbps = self.bitrate_mbps.clamp(4, 50);
        self.storage_limit_gb = self.storage_limit_gb.clamp(1, 4000);
        self.background_strength = self.background_strength.clamp(10, 50);
        self.background_zoom = self.background_zoom.clamp(100, 300);
        self.background_x = self.background_x.min(100);
        self.background_y = self.background_y.min(100);
        if ![20, 50, 500].contains(&self.discord_limit_mb) {
            self.discord_limit_mb = d.discord_limit_mb;
        }
        if self.clips_dir.as_os_str().is_empty() || !self.clips_dir.is_absolute() {
            self.clips_dir = d.clips_dir;
        }
        match (Hotkey::parse(&self.hotkey_clip), Hotkey::parse(&self.hotkey_record)) {
            (Ok(a), Ok(b)) if a != b => {
                self.hotkey_clip = a.to_string();
                self.hotkey_record = b.to_string();
            }
            _ => {
                self.hotkey_clip = d.hotkey_clip;
                self.hotkey_record = d.hotkey_record;
            }
        }
        // Never let the newer shortcut take a key someone already uses for clips.
        let taken = [self.hotkey_clip.clone(), self.hotkey_record.clone()];
        let wanted = Hotkey::parse(&self.hotkey_desktop).map(|k| k.to_string()).unwrap_or_default();
        self.hotkey_desktop = [&wanted, &d.hotkey_desktop, "Ctrl+Alt+F10", "Ctrl+Alt+F8"].into_iter().find(|k| !k.is_empty() && !taken.iter().any(|t| t == k)).unwrap().into();
        let volume = |i: &mut Input| i.volume = i.volume.min(200);
        // An image alone isn't something to clip.
        self.main = self.main.filter(|m| !matches!(m.feed, Feed::Image { .. }));
        self.main.iter_mut().for_each(volume);
        let mut seen = vec![];
        self.layers.retain(|l| {
            let new = !seen.contains(&l.key);
            seen.push(l.key);
            // Only Clippy's own copies, never a path to somewhere else.
            let own = !matches!(&l.input.feed, Feed::Image { file, .. } if !file.starts_with("layer-") || file.contains(['/', '\\', ':']));
            new && own && [l.x, l.y, l.w, l.h].iter().all(|v| v.is_finite())
        });
        self.layers.truncate(MOST_LAYERS);
        for l in &mut self.layers {
            volume(&mut l.input);
            (l.w, l.h) = (l.w.clamp(0.04, 1.0), l.h.clamp(0.04, 1.0));
            (l.x, l.y) = (l.x.clamp(0.0, 1.0 - l.w), l.y.clamp(0.0, 1.0 - l.h));
            let b = &mut l.blend;
            // All the way would be the same as switching it off, but harder to find again.
            (b.clear, b.cut_reach, b.cut_soft) = (b.clear.min(95), b.cut_reach.min(100), b.cut_soft.min(100));
            if b.colour().is_none() {
                b.cut.clear();
            }
        }
        self.main_delay = self.main_delay.min(MOST_DELAY);
        self.late.retain(|_, ms| *ms > 0);
        self.late.values_mut().for_each(|ms| *ms = (*ms).min(MOST_DELAY));
        for list in [&mut self.added_games, &mut self.ignored_apps] {
            for n in list.iter_mut() {
                *n = n.trim().to_lowercase();
            }
            list.retain(|n| !n.is_empty());
            list.sort();
            list.dedup();
        }
        self
    }

    /// `main` is the source being clipped, or `None` for a game or the desktop.
    pub fn holds(&self, main: Option<&Feed>) -> Holds {
        let late = |f: &Feed| f.key().and_then(|k| self.late.get(&k).copied()).unwrap_or(0);
        let own = main.map_or(0, late);
        let behind = self.layers.iter().filter(|l| l.on).map(|l| late(&l.input.feed)).fold(own, u32::max);
        let live = (behind + self.main_delay).min(MOST_DELAY);
        // Delaying the main picture by hand leaves the sources on top alone. The mic goes with what it talks about.
        Holds { main: live.saturating_sub(own), live, layers: self.layers.iter().map(|l| behind - late(&l.input.feed).min(behind)).collect() }
    }

    pub fn is_light(&self) -> bool {
        match self.theme {
            Theme::System => crate::shell::windows_is_light(),
            t => t == Theme::Light,
        }
    }

    /// The background picture's file, inside Clippy's own data folder.
    pub fn background_file(&self, data: &Path) -> Option<PathBuf> {
        (self.background != 0).then(|| data.join(format!("background-{}.{}", self.background, if self.background_video { "mp4" } else { "jpg" })))
    }

    pub fn width(&self) -> u32 {
        self.height * 16 / 9
    }

    pub fn storage_limit_bytes(&self) -> u64 {
        self.storage_limit_gb as u64 * 1_000_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_file_gives_defaults() {
        let p = std::env::temp_dir().join(format!("clippy-bad-{}.json", std::process::id()));
        std::fs::write(&p, b"{ not json").unwrap();
        assert_eq!(Settings::load(&p), Settings::default().sanitized());
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn saves_and_loads() {
        let p = std::env::temp_dir().join(format!("clippy-ok-{}.json", std::process::id()));
        let s = Settings { storage_limit_gb: 7, hotkey_clip: "F8".into(), ..Default::default() };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn older_file_with_missing_fields_keeps_the_rest() {
        let s: Settings = serde_json::from_str(r#"{"clip_seconds":60}"#).unwrap();
        assert_eq!(s.clip_seconds, 60);
        assert_eq!(s.storage_limit_gb, 50);
    }

    #[test]
    fn clamps_out_of_range() {
        let s = Settings { clip_seconds: 9999, fps: 7, bitrate_mbps: 0, storage_limit_gb: 0, height: 3, ..Default::default() }.sanitized();
        assert_eq!((s.clip_seconds, s.fps, s.bitrate_mbps, s.storage_limit_gb, s.height), (120, 60, 4, 1, 1080));
    }

    #[test]
    fn background_is_optional_and_stays_readable() {
        let s = Settings { background_strength: 100, ..Default::default() }.sanitized();
        assert_eq!((s.background_strength, s.background_file(Path::new("d"))), (50, None));
        let s = Settings { background: 7, ..Default::default() };
        assert_eq!(s.background_file(Path::new("d")), Some(Path::new("d").join("background-7.jpg")));
        let s = Settings { background_video: true, background_zoom: 9, background_x: 900, ..s }.sanitized();
        assert_eq!(s.background_file(Path::new("d")), Some(Path::new("d").join("background-7.mp4")));
        assert_eq!((s.background_zoom, s.background_x, s.background_y), (100, 100, 50));
    }

    #[test]
    fn nothing_is_drawn_on_screen_unless_asked() {
        let s = Settings::default();
        assert!(!s.popup && !s.popup_over_game);
    }

    #[test]
    fn desktop_shortcut_never_takes_a_key_in_use() {
        let key = |clip: &str, desktop: &str| Settings { hotkey_clip: clip.into(), hotkey_desktop: desktop.into(), ..Default::default() }.sanitized().hotkey_desktop;
        assert_eq!(key("Alt+F10", "shift+f7"), "Shift+F7");
        assert_eq!(key("F7", "F7"), "Ctrl+Alt+F9");
        assert_eq!(key("Ctrl+Alt+F9", "Ctrl+Alt+F9"), "Ctrl+Alt+F10", "updating from a version without it");
        assert_eq!(key("Alt+F10", "nonsense"), "Ctrl+Alt+F9");
    }

    #[test]
    fn sources_are_kept_sane_and_survive_saving() {
        let image = |file: &str| Feed::Image { file: file.into(), name: "Logo".into() };
        let layer = |id, feed: Feed, x: f64, w: f64| Layer { key: id, on: true, x, y: 0.0, w, h: 0.2, blend: Blend { clear: 400, cut: "#00ff00".into(), cut_reach: 30, cut_soft: 101 }, input: Input { feed, sound: String::new(), volume: 900 } };
        let card = Feed::Device { id: r"\\?\usb#1".into(), name: "Card".into() };
        let s = Settings {
            main: Some(Input { feed: card.clone(), sound: "in".into(), volume: 80 }),
            layers: vec![layer(1, card.clone(), 0.9, 0.5), layer(1, card.clone(), 0.0, 0.5), layer(2, image("layer-5.png"), 0.1, 0.0), layer(3, image("..\\layer-5.png"), 0.1, 0.1), layer(4, image("C:\\secret.png"), 0.1, 0.1), layer(5, card, f64::NAN, 0.1)],
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.layers.iter().map(|l| l.key).collect::<Vec<_>>(), [1, 2]);
        assert_eq!((s.layers[0].x, s.layers[0].input.volume, s.layers[1].w), (0.5, 200, 0.04));
        assert_eq!(s.layers[0].blend, Blend { clear: 95, cut: "#00ff00".into(), cut_reach: 30, cut_soft: 100 });
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        let only_image = Settings { main: Some(Input { feed: image("layer-1.png"), sound: String::new(), volume: 100 }), ..Default::default() };
        assert_eq!(only_image.sanitized().main, None);
        let many = Settings { layers: (0..20).map(|i| layer(i, image("layer-5.png"), 0.0, 0.2)).collect(), ..Default::default() };
        assert_eq!(many.sanitized().layers.len(), MOST_LAYERS);
    }

    #[test]
    fn everything_waits_for_the_latest_source() {
        let card = Feed::Device { id: "card".into(), name: "Card".into() };
        let cam = Feed::Device { id: "cam".into(), name: "Cam".into() };
        let logo = Feed::Image { file: "layer-1.png".into(), name: "Logo".into() };
        let layer = |key, on, feed: &Feed| Layer { key, on, x: 0.0, y: 0.0, w: 0.2, h: 0.2, blend: Blend::default(), input: Input { feed: feed.clone(), sound: String::new(), volume: 100 } };
        let s = Settings { layers: vec![layer(1, true, &card), layer(2, true, &cam), layer(3, true, &logo)], late: [("device:card".to_string(), 120), ("device:cam".to_string(), 50)].into(), ..Default::default() };
        assert_eq!(s.holds(None), Holds { main: 120, live: 120, layers: vec![0, 70, 120] }, "over a game");
        assert_eq!(s.holds(Some(&card)), Holds { main: 0, live: 120, layers: vec![0, 70, 120] }, "the card is the main picture");
        let by_hand = Settings { main_delay: 30, ..s.clone() };
        assert_eq!(by_hand.holds(None), Holds { main: 150, live: 150, layers: vec![0, 70, 120] });
        let hidden = Settings { layers: vec![layer(1, false, &card), layer(2, true, &cam)], ..s.clone() };
        assert_eq!(hidden.holds(None), Holds { main: 50, live: 50, layers: vec![0, 0] }, "nothing waits for a hidden one");
        assert_eq!(Settings::default().holds(None), Holds { main: 0, live: 0, layers: vec![] });
        let wild = Settings { late: [("device:card".to_string(), 99_999), ("x".to_string(), 0)].into(), main_delay: 5000, ..s }.sanitized();
        assert_eq!((wild.late.len(), wild.holds(None).main), (1, MOST_DELAY));
    }

    #[test]
    fn a_layer_from_an_older_version_stays_solid() {
        let text = r#"{"layers":[{"key":1,"on":true,"x":0.1,"y":0.1,"w":0.2,"h":0.2,"kind":"image","file":"layer-1.png","name":"Logo","sound":"","volume":100}]}"#;
        let s = serde_json::from_str::<Settings>(text).unwrap().sanitized();
        assert_eq!(s.layers.len(), 1);
        assert!(s.layers[0].blend.is_plain());
    }

    #[test]
    fn only_real_colours_are_cut_out() {
        let colour = |c: &str| Blend { cut: c.into(), ..Default::default() }.colour();
        assert_eq!(colour("#ff0080"), Some([1.0, 0.0, 128.0 / 255.0]));
        for bad in ["", "green", "#12345", "#1234567", "#+12345", "#ééé"] {
            assert_eq!(colour(bad), None, "{bad}");
        }
    }

    #[test]
    fn same_key_for_both_falls_back() {
        let s = Settings { hotkey_clip: "F8".into(), hotkey_record: "f8".into(), ..Default::default() }.sanitized();
        assert_eq!((s.hotkey_clip.as_str(), s.hotkey_record.as_str()), ("Alt+F10", "Alt+F9"));
    }
}
