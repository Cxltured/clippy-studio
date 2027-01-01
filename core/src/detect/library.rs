//! Finds installed games by reading the lists that Steam, Epic, GOG, Riot and Windows' Game Bar already keep.
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;

#[derive(Default, Debug)]
pub struct Library {
    /// (lower-case folder ending in a backslash, game name)
    folders: Vec<(String, String)>,
    /// (lower-case exe path, name if known)
    exes: Vec<String>,
}

/// Names for games whose exe or window title reads badly.
const NAMES: &[(&str, &str)] = &[
    ("valorant-win64-shipping", "VALORANT"), ("fortniteclient-win64-shipping", "Fortnite"), ("rocketleague", "Rocket League"),
    ("robloxplayerbeta", "Roblox"), ("cs2", "Counter-Strike 2"), ("league of legends", "League of Legends"), ("r5apex", "Apex Legends"),
    ("r5apex_dx12", "Apex Legends"), ("overwatch", "Overwatch 2"), ("gta5", "Grand Theft Auto V"), ("gta5_enhanced", "Grand Theft Auto V"),
    ("minecraft.windows", "Minecraft"), ("tslgame", "PUBG"), ("rainbowsix", "Rainbow Six Siege"), ("cod", "Call of Duty"),
    ("escapefromtarkov", "Escape from Tarkov"), ("genshinimpact", "Genshin Impact"),
];

pub fn known_name(exe: &str) -> Option<String> {
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    NAMES.iter().find(|(e, _)| *e == stem).map(|(_, n)| n.to_string())
}

fn key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Every `"name"  "value"` pair in a Steam text file.
fn vdf_pairs(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut q = l.trim().strip_prefix('"')?.splitn(2, '"');
            let k = q.next()?;
            let v = q.next()?.trim().strip_prefix('"')?;
            let v = &v[..v.rfind('"')?];
            Some((k.to_lowercase(), v.replace("\\\\", "\\")))
        })
        .collect()
}

fn vdf_get(pairs: &[(String, String)], k: &str) -> Option<String> {
    pairs.iter().find(|p| p.0 == k).map(|p| p.1.clone())
}

fn epic_item(text: &str) -> Option<(PathBuf, String)> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    Some((v["InstallLocation"].as_str()?.into(), v["DisplayName"].as_str()?.into()))
}

fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext))).collect()
}

impl Library {
    pub fn scan() -> Self {
        let mut l = Self::default();
        if let Some(steam) = reg_string(HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath") {
            l.add_steam(Path::new(&steam));
        }
        if let Some(pd) = std::env::var_os("ProgramData") {
            for f in files(&Path::new(&pd).join("Epic/EpicGamesLauncher/Data/Manifests"), "item") {
                if let Some((dir, name)) = std::fs::read_to_string(f).ok().and_then(|t| epic_item(&t)) {
                    l.add_folder(&dir, &name);
                }
            }
        }
        for drive in ["C:\\", "D:\\", "E:\\", "F:\\"] {
            for store in ["Riot Games", "XboxGames"] {
                for e in std::fs::read_dir(Path::new(drive).join(store)).into_iter().flatten().flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name != "Riot Client" && name != "GameSave" {
                        l.add_folder(&e.path(), &name);
                    }
                }
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            l.add_folder(&Path::new(&local).join("Roblox\\Versions"), "Roblox");
        }
        let gog = "SOFTWARE\\WOW6432Node\\GOG.com\\Games";
        for id in reg_children(HKEY_LOCAL_MACHINE, gog) {
            let k = format!("{gog}\\{id}");
            if let (Some(p), Some(n)) = (reg_string(HKEY_LOCAL_MACHINE, &k, "path"), reg_string(HKEY_LOCAL_MACHINE, &k, "gameName")) {
                l.add_folder(Path::new(&p), &n);
            }
        }
        // Windows' Game Bar remembers the games it has seen.
        let bar = "System\\GameConfigStore\\Children";
        for id in reg_children(HKEY_CURRENT_USER, bar) {
            if let Some(p) = reg_string(HKEY_CURRENT_USER, &format!("{bar}\\{id}"), "MatchedExeFullPath") {
                l.exes.push(key(Path::new(&p)));
            }
        }
        l
    }

    fn add_folder(&mut self, dir: &Path, name: &str) {
        let k = key(dir);
        // Never treat a whole drive as a game.
        if k.len() > 3 {
            self.folders.push((k + "\\", name.trim().to_string()));
        }
    }

    fn add_steam(&mut self, steam: &Path) {
        let list = std::fs::read_to_string(steam.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
        let mut libs: Vec<PathBuf> = vdf_pairs(&list).into_iter().filter(|p| p.0 == "path").map(|p| p.1.into()).collect();
        libs.push(steam.into());
        for lib in libs {
            for f in files(&lib.join("steamapps"), "acf") {
                let p = vdf_pairs(&std::fs::read_to_string(f).unwrap_or_default());
                if let (Some(name), Some(dir)) = (vdf_get(&p, "name"), vdf_get(&p, "installdir")) {
                    self.add_folder(&lib.join("steamapps/common").join(dir), &name);
                }
            }
        }
    }

    /// `Some(name)` when the exe belongs to a game; the name is empty if only the path is known.
    pub fn match_path(&self, path: &str) -> Option<String> {
        let p = key(Path::new(path));
        if let Some((_, n)) = self.folders.iter().find(|(d, _)| p.starts_with(d.as_str())) {
            return Some(n.clone());
        }
        (self.exes.contains(&p) || p.contains("\\steamapps\\common\\")).then(String::new)
    }

    pub fn len(&self) -> usize {
        self.folders.len() + self.exes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn reg_string(root: HKEY, path: &str, name: &str) -> Option<String> {
    unsafe {
        let (path, name) = (HSTRING::from(path), HSTRING::from(name));
        let mut size = 0;
        RegGetValueW(root, &path, &name, RRF_RT_REG_SZ, None, None, Some(&mut size)).ok().ok()?;
        let mut buf = vec![0u16; size as usize / 2 + 1];
        size = buf.len() as u32 * 2;
        RegGetValueW(root, &path, &name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)).ok().ok()?;
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end])).filter(|s| !s.is_empty())
    }
}

fn reg_children(root: HKEY, path: &str) -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(root, &HSTRING::from(path), None, KEY_READ, &mut k) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let (mut buf, mut len) = ([0u16; 256], 256);
            if RegEnumKeyExW(k, i, Some(PWSTR(buf.as_mut_ptr())), &mut len, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        let _ = RegCloseKey(k);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_files() {
        let p = vdf_pairs("\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\Steam Games\"\n\t\t\"label\"\t\t\"\"\n");
        assert_eq!(p, [("path".into(), "D:\\Steam Games".into()), ("label".into(), "".into())]);
        let a = vdf_pairs("\t\"name\"\t\t\"The \"Best\" Game\"\n\t\"installdir\"\t\t\"Best\"");
        assert_eq!(vdf_get(&a, "name").unwrap(), "The \"Best\" Game");
        assert!(vdf_pairs("garbage \" \" {{{\n\"").is_empty());
    }

    #[test]
    fn reads_epic_files() {
        let (d, n) = epic_item(r#"{"InstallLocation":"C:\\Epic\\RL","DisplayName":"Rocket League®"}"#).unwrap();
        assert_eq!((d.to_str().unwrap(), n.as_str()), ("C:\\Epic\\RL", "Rocket League®"));
        assert!(epic_item("nope").is_none());
    }

    #[test]
    fn matches_whole_folder_names_only() {
        let mut l = Library::default();
        l.add_folder(Path::new("C:/Games/Foo/"), "Foo");
        l.add_folder(Path::new("C:\\"), "Whole drive");
        assert_eq!(l.match_path("c:\\games\\FOO\\bin\\foo.exe"), Some("Foo".into()));
        assert_eq!(l.match_path("C:\\Games\\Foobar\\x.exe"), None);
    }
}
