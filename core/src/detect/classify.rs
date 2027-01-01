//! Decides whether the window in front is a game, from its name, folder and size only.
use super::library::{known_name, Library};
use crate::settings::Settings;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub path: String,
    /// Lower-case file name, such as `game.exe`.
    pub exe: String,
    pub title: String,
    pub size: (i32, i32),
    /// Covers its whole monitor with no title bar.
    pub fullscreen: bool,
}

/// Apps that go fullscreen, or live in game folders, without being games.
const NOT_GAMES: &[&str] = &[
    "clippy", "explorer", "chrome", "msedge", "firefox", "opera", "opera_gx", "brave", "vivaldi", "arc", "zen", "librewolf", "iexplore",
    "discord", "discordptb", "discordcanary", "slack", "teams", "ms-teams", "zoom", "telegram", "whatsapp", "spotify", "vlc", "mpc-hc",
    "mpc-hc64", "mpc-be64", "mpv", "potplayermini64", "potplayer", "wmplayer", "microsoft.media.player", "video.ui", "netflix", "plex", "kodi",
    "stremio", "obs64", "obs32", "streamlabs obs", "medal", "overwolf", "outplayed", "nvidia share", "nvidia app", "nvidia overlay", "gamebar",
    "steam", "steamwebhelper", "epicgameslauncher", "riotclientux", "riotclientuxrender", "riot client", "riotclientservices", "leagueclientux",
    "leagueclient", "battle.net", "eadesktop", "ubisoftconnect", "upc", "galaxyclient", "playnite.fullscreenapp", "playnite.desktopapp",
    "wallpaper32", "wallpaper64", "vrserver", "vrmonitor", "vrcompositor", "vrdashboard", "code", "devenv", "windowsterminal", "powerpnt", "winword", "excel",
    "acrobat", "photos", "blender", "photoshop", "afterfx", "adobe premiere pro", "resolve", "unity", "unityhub", "unrealeditor", "godot",
    "mstsc", "vmware", "virtualboxvm", "vmconnect", "parsecd", "moonlight", "anydesk", "teamviewer", "rustdesk", "claude", "applicationframehost",
    "searchhost", "startmenuexperiencehost", "shellexperiencehost", "lockapp", "logonui", "easyanticheat", "beservice", "crashreportclient",
    "unitycrashhandler64",
];

/// The game's name, or `None` if this isn't one.
pub fn classify(app: &AppInfo, lib: &Library, s: &Settings) -> Option<String> {
    let stem = app.exe.strip_suffix(".exe").unwrap_or(&app.exe);
    if s.ignored_apps.contains(&app.exe) {
        return None;
    }
    let big = app.size.0 >= 640 && app.size.1 >= 400;
    if s.added_games.contains(&app.exe) {
        return big.then(|| name(app, stem, ""));
    }
    if !big || NOT_GAMES.contains(&stem) || app.path.to_lowercase().contains(":\\windows\\") {
        return None;
    }
    if let Some(n) = lib.match_path(&app.path) {
        return Some(name(app, stem, &n));
    }
    if stem == "javaw" && app.title.starts_with("Minecraft") {
        return Some("Minecraft".into());
    }
    if known_name(&app.exe).is_some() || app.fullscreen {
        return Some(name(app, stem, ""));
    }
    None
}

fn name(app: &AppInfo, stem: &str, from_library: &str) -> String {
    if let Some(n) = known_name(&app.exe) {
        return n;
    }
    let clean = |s: &str| s.replace(['®', '™', '©'], "").split_whitespace().collect::<Vec<_>>().join(" ");
    [clean(from_library), clean(&app.title), stem.to_string()].into_iter().find(|s| !s.is_empty()).unwrap_or_else(|| "Game".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exe: &str, title: &str, fullscreen: bool) -> AppInfo {
        AppInfo { path: format!("C:\\Apps\\{exe}"), exe: exe.into(), title: title.into(), size: (1920, 1080), fullscreen, ..Default::default() }
    }

    fn check(a: &AppInfo, s: &Settings) -> Option<String> {
        classify(a, &Library::default(), s)
    }

    #[test]
    fn fullscreen_unknown_app_is_a_game_but_browser_is_not() {
        let s = Settings::default();
        assert_eq!(check(&app("indie.exe", "Indie™  Quest", true), &s), Some("Indie Quest".into()));
        assert_eq!(check(&app("indie.exe", "Indie", false), &s), None);
        assert_eq!(check(&app("chrome.exe", "YouTube", true), &s), None);
        assert_eq!(check(&app("indie.exe", "", true), &s), Some("indie".into()));
    }

    #[test]
    fn user_choices_win() {
        let mut s = Settings { added_games: vec!["blender.exe".into()], ..Default::default() };
        assert_eq!(check(&app("blender.exe", "Blender", false), &s), Some("Blender".into()), "added beats the built-in list");
        s.ignored_apps = vec!["blender.exe".into(), "cs2.exe".into()];
        assert_eq!(check(&app("blender.exe", "Blender", false), &s), None, "ignored beats added");
        assert_eq!(check(&app("cs2.exe", "Counter-Strike 2", true), &s), None);
    }

    #[test]
    fn known_games_windowed_and_minecraft() {
        let s = Settings::default();
        assert_eq!(check(&app("valorant-win64-shipping.exe", "VALORANT  ", false), &s), Some("VALORANT".into()));
        assert_eq!(check(&app("javaw.exe", "Minecraft 1.21", false), &s), Some("Minecraft".into()));
        assert_eq!(check(&app("javaw.exe", "Some Java Tool", false), &s), None);
    }

    #[test]
    fn splash_screens_and_windows_itself_are_not_games() {
        let s = Settings::default();
        let mut a = app("cs2.exe", "", true);
        a.size = (400, 300);
        assert_eq!(check(&a, &s), None);
        let mut a = app("thing.exe", "", true);
        a.path = "C:\\Windows\\System32\\thing.exe".into();
        assert_eq!(check(&a, &s), None);
    }
}
