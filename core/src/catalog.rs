//! The list of files Clippy made. Anything not on it is never touched by the storage limit.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub path: PathBuf,
    pub game: String,
    /// Unix milliseconds.
    pub created: u64,
    pub seconds: f64,
    pub size: u64,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub recording: bool,
}

/// A clip Clippy put in the Recycle Bin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Deleted {
    #[serde(flatten)]
    pub clip: Clip,
    /// The file's place in the Recycle Bin.
    pub bin: PathBuf,
    pub deleted: u64,
}

#[derive(Default)]
pub struct Catalog {
    file: PathBuf,
    clips: Vec<Clip>,
    deleted: Vec<Deleted>,
}

fn read<T: serde::de::DeserializeOwned + Default>(file: &Path) -> T {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save<T: Serialize>(file: &Path, what: &T) -> std::io::Result<()> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(what)?)?;
    std::fs::rename(tmp, file)
}

#[derive(Debug, PartialEq)]
pub struct Cleanup {
    pub remove: Vec<PathBuf>,
    pub fits: bool,
}

/// Oldest unstarred clips go first. The newest clip always stays.
pub fn plan_cleanup(clips: &[Clip], limit: u64, incoming: u64) -> Cleanup {
    let mut total = clips.iter().map(|c| c.size).sum::<u64>() + incoming;
    let mut by_age: Vec<&Clip> = clips.iter().collect();
    by_age.sort_by_key(|c| c.created);
    by_age.pop();
    let mut remove = vec![];
    for c in by_age.into_iter().filter(|c| !c.starred) {
        if total <= limit {
            break;
        }
        total -= c.size;
        remove.push(c.path.clone());
    }
    Cleanup { remove, fits: total <= limit }
}

impl Catalog {
    /// Files deleted or resized outside Clippy are noticed here.
    pub fn load(file: &Path) -> Self {
        let mut c = Self { file: file.into(), clips: read(file), deleted: read(&file.with_extension("deleted.json")) };
        c.refresh();
        c
    }

    pub fn refresh(&mut self) {
        self.clips.retain_mut(|c| match std::fs::metadata(&c.path) {
            Ok(m) => {
                c.size = m.len();
                true
            }
            // Keep entries when the whole drive is missing (unplugged), drop them when just the file is.
            Err(_) => !c.path.ancestors().last().is_some_and(|r| r.exists()),
        });
        // The same when someone empties the Recycle Bin.
        self.deleted.retain(|d| d.bin.exists() || !d.bin.ancestors().last().is_some_and(|r| r.exists()));
    }

    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }

    pub fn used(&self) -> u64 {
        self.clips.iter().map(|c| c.size).sum()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.clips.iter().any(|c| c.path == path)
    }

    pub fn add(&mut self, clip: Clip) -> std::io::Result<()> {
        self.clips.retain(|c| c.path != clip.path);
        self.clips.push(clip);
        self.write()
    }

    pub fn remove(&mut self, path: &Path) -> std::io::Result<()> {
        self.clips.retain(|c| c.path != path);
        self.write()
    }

    pub fn deleted(&self) -> &[Deleted] {
        &self.deleted
    }

    /// Takes a clip off the list, keeping note of where it went if it can still be brought back.
    pub fn recycled(&mut self, path: &Path, bin: Option<PathBuf>, now: u64) -> std::io::Result<()> {
        if let (Some(c), Some(bin)) = (self.clips.iter().find(|c| c.path == path), bin) {
            self.deleted.push(Deleted { clip: c.clone(), bin, deleted: now });
            save(&self.file.with_extension("deleted.json"), &self.deleted)?;
        }
        self.remove(path)
    }

    /// Puts a clip back on the list after its file is back at `to`.
    pub fn restored(&mut self, bin: &Path, to: &Path) -> std::io::Result<()> {
        if let Some(i) = self.deleted.iter().position(|d| d.bin == bin) {
            let d = self.deleted.remove(i);
            self.add(Clip { path: to.into(), ..d.clip })?;
        }
        save(&self.file.with_extension("deleted.json"), &self.deleted)
    }

    /// Drops the notes of files that are gone from the Recycle Bin.
    pub fn erased(&mut self) -> std::io::Result<()> {
        self.refresh();
        save(&self.file.with_extension("deleted.json"), &self.deleted)
    }

    pub fn update(&mut self, path: &Path, f: impl FnOnce(&mut Clip)) -> std::io::Result<()> {
        if let Some(c) = self.clips.iter_mut().find(|c| c.path == path) {
            f(c);
        }
        self.write()
    }

    fn write(&self) -> std::io::Result<()> {
        save(&self.file, &self.clips)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(name: &str, created: u64, size: u64, starred: bool) -> Clip {
        Clip { path: name.into(), game: "G".into(), created, seconds: 1.0, size, starred, recording: false }
    }

    #[test]
    fn removes_oldest_first_and_only_enough() {
        let c = [clip("new", 3, 40, false), clip("old", 1, 40, false), clip("mid", 2, 40, false)];
        assert_eq!(plan_cleanup(&c, 100, 0), Cleanup { remove: vec!["old".into()], fits: true });
        assert_eq!(plan_cleanup(&c, 120, 0), Cleanup { remove: vec![], fits: true });
        assert_eq!(plan_cleanup(&c, 100, 30).remove.len(), 2);
    }

    #[test]
    fn starred_clips_stay() {
        let c = [clip("a", 1, 50, true), clip("b", 2, 50, false), clip("c", 3, 50, false)];
        assert_eq!(plan_cleanup(&c, 100, 0).remove, vec![PathBuf::from("b")]);
        let all = [clip("a", 1, 80, true), clip("b", 2, 80, true)];
        assert_eq!(plan_cleanup(&all, 100, 0), Cleanup { remove: vec![], fits: false });
    }

    #[test]
    fn newest_clip_is_never_removed() {
        assert_eq!(plan_cleanup(&[clip("a", 1, 500, false)], 100, 0), Cleanup { remove: vec![], fits: false });
        assert!(plan_cleanup(&[], 100, 0).fits);
    }

    #[test]
    fn deleted_clips_are_remembered_until_the_bin_is_emptied() {
        let dir = std::env::temp_dir().join(format!("clippy-del-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clips.json");
        let [a, b, bin, back] = ["a.mp4", "b.mp4", "$R1.mp4", "a again.mp4"].map(|n| dir.join(n));
        let mut c = Catalog::load(&file);
        for p in [&a, &b] {
            std::fs::write(p, [0; 10]).unwrap();
            c.add(Clip { path: p.clone(), game: "Chess".into(), ..clip("", 1, 10, true) }).unwrap();
        }
        std::fs::rename(&a, &bin).unwrap();
        c.recycled(&a, Some(bin.clone()), 5).unwrap();
        std::fs::remove_file(&b).unwrap();
        c.recycled(&b, None, 5).unwrap();
        let mut c = Catalog::load(&file);
        assert_eq!((c.clips().len(), c.deleted().len()), (0, 1), "one that Windows deleted outright can't come back");
        std::fs::rename(&bin, &back).unwrap();
        c.restored(&bin, &back).unwrap();
        let mut c = Catalog::load(&file);
        assert_eq!((c.clips()[0].game.as_str(), c.clips()[0].starred, c.deleted().len()), ("Chess", true, 0));
        std::fs::rename(&back, &bin).unwrap();
        c.recycled(&back, Some(bin.clone()), 6).unwrap();
        std::fs::remove_file(&bin).unwrap();
        c.erased().unwrap();
        assert_eq!(Catalog::load(&file).deleted().len(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn files_deleted_outside_drop_off_the_list() {
        let dir = std::env::temp_dir().join(format!("clippy-cat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.mp4"), dir.join("b.mp4"));
        std::fs::write(&a, [0; 10]).unwrap();
        std::fs::write(&b, [0; 10]).unwrap();
        let mut c = Catalog::load(&dir.join("catalog.json"));
        for p in [&a, &b] {
            c.add(Clip { path: p.clone(), ..clip("", 1, 0, false) }).unwrap();
        }
        std::fs::remove_file(&a).unwrap();
        let c = Catalog::load(&dir.join("catalog.json"));
        assert_eq!((c.clips().len(), c.used()), (1, 10));
        assert!(c.contains(&b));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
