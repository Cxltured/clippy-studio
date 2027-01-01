//! Global hotkeys through RegisterHotKey, the ordinary Windows way. No keyboard hook.
use std::fmt;

const CTRL: u32 = 2;
const ALT: u32 = 1;
const SHIFT: u32 = 4;
const WIN: u32 = 8;

const NAMED: &[(&str, u32)] = &[
    ("Space", 0x20), ("Tab", 0x09), ("Enter", 0x0D), ("Backspace", 0x08), ("Pause", 0x13), ("PrintScreen", 0x2C),
    ("ScrollLock", 0x91), ("Insert", 0x2D), ("Delete", 0x2E), ("Home", 0x24), ("End", 0x23), ("PageUp", 0x21),
    ("PageDown", 0x22), ("Up", 0x26), ("Down", 0x28), ("Left", 0x25), ("Right", 0x27), ("NumMultiply", 0x6A),
    ("NumAdd", 0x6B), ("NumSubtract", 0x6D), ("NumDecimal", 0x6E), ("NumDivide", 0x6F), ("Semicolon", 0xBA),
    ("Equal", 0xBB), ("Comma", 0xBC), ("Minus", 0xBD), ("Period", 0xBE), ("Slash", 0xBF), ("Backquote", 0xC0),
    ("BracketLeft", 0xDB), ("Backslash", 0xDC), ("BracketRight", 0xDD), ("Quote", 0xDE),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

impl Hotkey {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut mods = 0;
        let mut vk = None;
        for part in s.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" => mods |= CTRL,
                "alt" => mods |= ALT,
                "shift" => mods |= SHIFT,
                "win" => mods |= WIN,
                "" => return Err("Press a key to use as the shortcut.".into()),
                _ if vk.is_some() => return Err("Use one key, plus Ctrl, Alt, Shift or Win if you like.".into()),
                _ => vk = Some(key_code(part).ok_or_else(|| format!("Windows can't use \"{part}\" as a shortcut."))?),
            }
        }
        let vk = vk.ok_or("Add a key as well as Ctrl, Alt, Shift or Win.")?;
        if vk == 0x7B && mods == 0 {
            return Err("Windows keeps F12 on its own for itself. Try it with Ctrl or Alt.".into());
        }
        Ok(Self { mods, vk })
    }
}

fn key_code(name: &str) -> Option<u32> {
    let up = name.to_ascii_uppercase();
    let b = up.as_bytes();
    if b.len() == 1 && b[0].is_ascii_alphanumeric() {
        return Some(b[0] as u32);
    }
    if let Some(n) = up.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then_some(0x6F + n);
    }
    if let Some(n) = up.strip_prefix("NUM").and_then(|n| n.parse::<u32>().ok()) {
        return (n <= 9).then_some(0x60 + n);
    }
    NAMED.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| *v)
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (bit, name) in [(CTRL, "Ctrl+"), (ALT, "Alt+"), (SHIFT, "Shift+"), (WIN, "Win+")] {
            if self.mods & bit != 0 {
                f.write_str(name)?;
            }
        }
        match self.vk {
            0x30..=0x39 | 0x41..=0x5A => write!(f, "{}", self.vk as u8 as char),
            0x60..=0x69 => write!(f, "Num{}", self.vk - 0x60),
            0x70..=0x87 => write!(f, "F{}", self.vk - 0x6F),
            v => f.write_str(NAMED.iter().find(|(_, c)| *c == v).map_or("?", |(n, _)| n)),
        }
    }
}

use std::sync::mpsc;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT};
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Clip,
    Record,
    /// Start or stop recording a whole monitor.
    Desktop,
}

const ACTIONS: [Action; 3] = [Action::Clip, Action::Record, Action::Desktop];

/// In the order of `ACTIONS`.
pub type Keys = [Option<Hotkey>; 3];
/// (keys wanted, where to send what went wrong)
type Request = (Keys, mpsc::Sender<Vec<String>>);

/// Listens for the shortcuts on its own thread.
#[derive(Clone)]
pub struct Hotkeys {
    thread: u32,
    tx: mpsc::Sender<Request>,
}

impl Hotkeys {
    pub fn start(on_press: impl Fn(Action) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel::<Request>();
        let (id_tx, id_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("clippy-hotkeys".into())
            .spawn(move || unsafe {
                let mut m = MSG::default();
                // Makes the message queue exist before anyone posts to it.
                let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
                let _ = id_tx.send(GetCurrentThreadId());
                while GetMessageW(&mut m, None, 0, 0).as_bool() {
                    match m.message {
                        WM_HOTKEY => drop(ACTIONS.get(m.wParam.0.wrapping_sub(1)).map(|a| on_press(*a))),
                        WM_APP => {
                            for (keys, reply) in rx.try_iter() {
                                let _ = reply.send(register(keys));
                            }
                        }
                        _ => {}
                    }
                }
            })
            .expect("start hotkey thread");
        Self { thread: id_rx.recv().unwrap_or(0), tx }
    }

    /// Switches every shortcut. Returns a sentence for each one Windows refused.
    pub fn set(&self, keys: Keys) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        if self.tx.send((keys, tx)).is_err() {
            return vec!["Shortcuts stopped working. Restart Clippy.".into()];
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_APP, WPARAM(0), LPARAM(0));
        }
        rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or_default()
    }
}

unsafe fn register(keys: Keys) -> Vec<String> {
    let mut bad = vec![];
    for id in 1..=ACTIONS.len() {
        let _ = UnregisterHotKey(None, id as i32);
    }
    for (i, k) in keys.iter().enumerate() {
        if let Some(k) = k {
            if RegisterHotKey(None, i as i32 + 1, HOT_KEY_MODIFIERS(k.mods) | MOD_NOREPEAT, k.vk).is_err() {
                bad.push(format!("{k} is already used by another app. Pick a different shortcut."));
            }
        }
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for s in ["Alt+F10", "F8", "Ctrl+Shift+S", "Num5", "Ctrl+Alt+Shift+Win+PageUp", "Backquote", "Alt+9"] {
            assert_eq!(Hotkey::parse(s).unwrap().to_string(), s);
        }
        assert_eq!(Hotkey::parse(" shift + ctrl + s ").unwrap().to_string(), "Ctrl+Shift+S");
    }

    #[test]
    fn named_keys_all_round_trip() {
        for (n, v) in NAMED {
            assert_eq!(Hotkey::parse(n).unwrap().vk, *v);
            assert_eq!(Hotkey::parse(n).unwrap().to_string(), *n);
        }
    }

    #[test]
    fn a_taken_key_is_reported_and_the_other_still_works() {
        let a = Hotkeys::start(|_| {});
        let b = Hotkeys::start(|_| {});
        let k = |s| Some(Hotkey::parse(s).unwrap());
        assert!(a.set([k("Ctrl+Alt+Shift+F23"), None, None]).is_empty());
        let bad = b.set([k("Ctrl+Alt+Shift+F23"), k("Ctrl+Alt+Shift+F22"), k("Ctrl+Alt+Shift+F21")]);
        assert_eq!(bad.len(), 1);
        assert!(bad[0].starts_with("Ctrl+Alt+Shift+F23 is already used"));
        assert!(a.set([None; 3]).is_empty());
        assert!(b.set([k("Ctrl+Alt+Shift+F23"), None, None]).is_empty(), "free again once released");
    }

    #[test]
    fn bad_keys_say_why() {
        assert!(Hotkey::parse("Mouse4").unwrap_err().contains("Mouse4"));
        for s in ["", "Ctrl", "Alt+", "A+B", "F25", "F12", "Num10"] {
            assert!(Hotkey::parse(s).is_err(), "{s}");
        }
        assert!(Hotkey::parse("Ctrl+F12").is_ok());
    }
}
