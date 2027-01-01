use crate::App;
use clippy_core::capture::wgc::{hide_outline, Outline};
use clippy_core::capture::{audio, compose, device};
use clippy_core::catalog::{plan_cleanup, Clip, Deleted};
use clippy_core::engine::{now_ms, State as EngineState};
use clippy_core::hotkeys::{Action, Hotkey};
use clippy_core::settings::Settings;
use clippy_core::wallpaper::{self, Kind};
use clippy_core::{detect::watch, export, shell};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_autostart::ManagerExt;

pub type R<T> = Result<T, String>;

#[derive(Serialize)]
pub struct Snapshot {
    state: EngineState,
    settings: Settings,
    defaults: Settings,
    clips: Vec<Clip>,
    deleted: Vec<Deleted>,
    used: u64,
    free: Option<u64>,
    autostart: bool,
    version: String,
    wallpaper: Option<PathBuf>,
}

pub fn to_front(window: &WebviewWindow) {
    if let Ok(h) = window.hwnd() {
        shell::to_front(h.0 as isize);
    }
}

/// Shown only once the page has drawn, so there's no white flash.
#[tauri::command]
pub fn ready(window: WebviewWindow) {
    let _ = window.show();
    to_front(&window);
}

#[tauri::command(async)]
pub fn snapshot(app: AppHandle, s: State<App>) -> Snapshot {
    let settings = s.settings.lock().unwrap().clone();
    let mut c = s.engine.catalog.lock().unwrap();
    c.refresh();
    let mut clips = c.clips().to_vec();
    clips.sort_by_key(|c| std::cmp::Reverse(c.created));
    let mut deleted = c.deleted().to_vec();
    deleted.sort_by_key(|d| std::cmp::Reverse(d.deleted));
    Snapshot {
        wallpaper: settings.background_file(data_dir(&s)).filter(|p| p.exists()),
        state: s.engine.state(),
        used: c.used(),
        deleted,
        free: shell::free_space(&settings.clips_dir),
        settings,
        defaults: Settings::default(),
        clips,
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        version: app.package_info().version.to_string(),
    }
}

fn data_dir(s: &App) -> &Path {
    s.settings_file.parent().unwrap_or(Path::new("."))
}

/// Takes the picture as a JPEG the window has already shrunk. No bytes means no picture.
#[tauri::command(async)]
pub fn set_background(app: AppHandle, s: State<App>, request: Request<'_>) -> R<()> {
    let InvokeBody::Raw(jpeg) = request.body() else { return Err("That picture couldn't be read.".into()) };
    if !jpeg.is_empty() && (!jpeg.starts_with(&[0xff, 0xd8, 0xff]) || jpeg.len() > 20_000_000) {
        return Err("That picture couldn't be read.".into());
    }
    let stamp = if jpeg.is_empty() { 0 } else { now_ms() };
    if let Some(p) = (Settings { background: stamp, background_video: false, ..Default::default() }).background_file(data_dir(&s)) {
        std::fs::write(&p, jpeg).map_err(|e| format!("Couldn't save the picture: {e}"))?;
    }
    use_background(&app, &s, stamp, false)
}

/// Switches to a background whose file is ready, in its starting position, and deletes the old one.
fn use_background(app: &AppHandle, s: &App, stamp: u64, video: bool) -> R<()> {
    let mut settings = s.settings.lock().unwrap();
    let old = settings.background_file(data_dir(s));
    let new = Settings { background: stamp, background_video: video, background_zoom: 100, background_x: 50, background_y: 50, ..settings.clone() };
    if let Some(p) = new.background_file(data_dir(s)) {
        let _ = app.asset_protocol_scope().allow_file(&p);
    }
    new.save(&s.settings_file).map_err(|e| format!("Couldn't save your settings: {e}"))?;
    *settings = new;
    if let Some(p) = old {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

/// Opens the file picker. Says whether the choice moves, or nothing if it was cancelled.
#[tauri::command(async)]
pub fn pick_background(window: WebviewWindow, s: State<App>) -> Option<Kind> {
    // Test builds can be handed a file, since a script can't use Windows' picker.
    #[cfg(debug_assertions)]
    let given = std::env::var_os("CLIPPY_TEST_PICK").and_then(|f| std::fs::read_to_string(f).ok()).map(PathBuf::from);
    #[cfg(not(debug_assertions))]
    let given = None;
    let p = given.or_else(|| shell::pick_background(window.hwnd().map_or(0, |h| h.0 as isize)))?;
    let kind = wallpaper::kind(&p);
    *s.picked.lock().unwrap() = Some(p);
    Some(kind)
}

fn picked(s: &App) -> R<PathBuf> {
    s.picked.lock().unwrap().clone().ok_or("Choose a file first.".into())
}

/// The chosen picture's bytes, for the window to shrink.
#[tauri::command(async)]
pub fn picked_picture(s: State<App>) -> R<Response> {
    let p = picked(&s)?;
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 200_000_000) {
        return Err("That picture is too big. Try one under 200 MB.".into());
    }
    std::fs::read(p).map(Response::new).map_err(|e| format!("That picture couldn't be read: {e}"))
}

/// Turns the chosen GIF or video into Clippy's own small silent copy and uses it.
#[tauri::command(async)]
pub fn make_moving_background(app: AppHandle, s: State<App>) -> R<()> {
    let (src, stamp) = (picked(&s)?, now_ms());
    let to = Settings { background: stamp, background_video: true, ..Default::default() }.background_file(data_dir(&s)).ok_or("No place to keep it.")?;
    wallpaper::make_loop(&src, &to, &reporter(app.clone(), "wall-progress"))?;
    use_background(&app, &s, stamp, true)
}

/// Whether Windows lets Clippy leave out the yellow capture outline.
#[tauri::command(async)]
pub fn outline() -> Outline {
    clippy_core::capture::init_thread();
    hide_outline()
}

#[tauri::command(async)]
pub fn open_outline_settings() {
    shell::open_outline_settings();
}

/// The window may only act on files Clippy made.
fn known(s: &App, path: &Path) -> R<()> {
    if s.engine.catalog.lock().unwrap().contains(path) { Ok(()) } else { Err("That clip isn't in your library any more.".into()) }
}

/// Width and height as two little-endian numbers, then RGBA.
#[tauri::command(async)]
pub fn thumb(s: State<App>, path: PathBuf) -> R<Response> {
    if !s.engine.catalog.lock().unwrap().deleted().iter().any(|d| d.bin == path) {
        known(&s, &path)?;
    }
    let (w, h, px) = shell::thumbnail(&path, 384, 216)?;
    let mut out = Vec::with_capacity(px.len() + 8);
    out.extend(w.to_le_bytes());
    out.extend(h.to_le_bytes());
    out.extend(px);
    Ok(Response::new(out))
}

/// Saves settings and puts them to use. Returns the settings as stored, and any shortcut trouble.
/// A shortcut Windows refuses is put back to the one that worked.
#[tauri::command(async)]
pub fn apply_settings(app: AppHandle, s: State<App>, settings: Settings) -> R<(Settings, Vec<String>)> {
    let mut new = settings.sanitized();
    let old = s.settings.lock().unwrap().clone();
    // Only choosing a background changes which file it is. The window may not have heard about a new one yet.
    (new.background, new.background_video) = (old.background, old.background_video);
    let mut trouble = s.engine.apply(new.clone());
    // Another shortcut that was already in trouble is no reason to refuse this one.
    let changed: Vec<&String> = [(&old.hotkey_clip, &new.hotkey_clip), (&old.hotkey_record, &new.hotkey_record), (&old.hotkey_desktop, &new.hotkey_desktop)].into_iter().filter(|(a, b)| a != b).map(|(_, b)| b).collect();
    trouble.retain(|t| changed.iter().any(|k| t.starts_with(&format!("{k} "))));
    if !trouble.is_empty() {
        new.hotkey_clip = old.hotkey_clip;
        new.hotkey_record = old.hotkey_record;
        new.hotkey_desktop = old.hotkey_desktop;
        s.engine.apply(new.clone());
    }
    if new.theme != old.theme {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_theme(crate::window_theme(&new));
        }
    }
    let _ = app.asset_protocol_scope().allow_directory(&new.clips_dir, true);
    new.save(&s.settings_file).map_err(|e| format!("Couldn't save your settings: {e}"))?;
    *s.settings.lock().unwrap() = new.clone();
    Ok((new, trouble))
}

#[tauri::command]
pub fn check_hotkey(key: String) -> R<String> {
    Hotkey::parse(&key).map(|k| k.to_string())
}

#[tauri::command]
pub fn pause_keys(s: State<App>, paused: bool) {
    s.engine.pause_keys(paused);
}

#[tauri::command(async)]
pub fn set_autostart(app: AppHandle, on: bool) -> R<()> {
    let a = app.autolaunch();
    if on { a.enable() } else { a.disable() }.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn press(s: State<App>, action: Action) {
    s.engine.press(action);
}

#[tauri::command(async)]
pub fn star(s: State<App>, path: PathBuf, on: bool) -> R<()> {
    s.engine.catalog.lock().unwrap().update(&path, |c| c.starred = on).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn rename(s: State<App>, path: PathBuf, name: String) -> R<PathBuf> {
    known(&s, &path)?;
    if name.trim().is_empty() {
        return Err("Give the clip a name.".into());
    }
    let to = path.with_file_name(format!("{}.mp4", shell::safe_name(&name)));
    if to == path {
        return Ok(path);
    }
    // Changing only upper and lower case is the same file to Windows.
    if to.exists() && to.to_string_lossy().to_lowercase() != path.to_string_lossy().to_lowercase() {
        return Err("Another clip already has that name.".into());
    }
    std::fs::rename(&path, &to).map_err(|_| "The clip is open in another app, so it couldn't be renamed.")?;
    s.engine.catalog.lock().unwrap().update(&path, |c| c.path = to.clone()).map_err(|e| e.to_string())?;
    Ok(to)
}

#[tauri::command(async)]
pub fn delete(s: State<App>, path: PathBuf) -> R<Option<PathBuf>> {
    known(&s, &path)?;
    let bin = if path.exists() { shell::recycle(&path)? } else { None };
    s.engine.catalog.lock().unwrap().recycled(&path, bin.clone(), now_ms()).map_err(|e| e.to_string())?;
    Ok(bin)
}

/// Brings a deleted clip back to where it was, or beside it if something else has that name now.
#[tauri::command(async)]
pub fn restore(s: State<App>, bin: PathBuf) -> R<PathBuf> {
    let limit = s.settings.lock().unwrap().storage_limit_bytes();
    let (from, size) = {
        let c = s.engine.catalog.lock().unwrap();
        let d = c.deleted().iter().find(|d| d.bin == bin).ok_or("That clip isn't in the Recycle Bin any more.")?;
        if c.used() + d.clip.size > limit {
            return Err("There's no room for it under your storage limit, so it would be removed again. Raise the limit or delete another clip first.".into());
        }
        (d.clip.path.clone(), d.clip.size)
    };
    let stem = from.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let to = (1..).map(|n| if n == 1 { from.clone() } else { from.with_file_name(format!("{stem} ({n}).mp4")) }).find(|p| !p.exists()).unwrap();
    if shell::free_space(&to).is_some_and(|f| f < 200_000_000) && to.components().next() != bin.components().next() {
        return Err(format!("There isn't {} MB free on that drive.", size / 1_000_000));
    }
    shell::restore(&bin, &to)?;
    s.engine.catalog.lock().unwrap().restored(&bin, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

/// Deletes Clippy's clips from the Recycle Bin for good. Everything else in the bin stays.
#[tauri::command(async)]
pub fn clear_deleted(s: State<App>) -> R<()> {
    let bins: Vec<PathBuf> = s.engine.catalog.lock().unwrap().deleted().iter().map(|d| d.bin.clone()).collect();
    let r = shell::erase(&bins);
    s.engine.catalog.lock().unwrap().erased().map_err(|e| e.to_string())?;
    r
}

#[tauri::command(async)]
pub fn reveal(s: State<App>, path: PathBuf) -> R<()> {
    known(&s, &path)?;
    shell::reveal(&path)
}

#[tauri::command(async)]
pub fn open_folder(s: State<App>) -> R<()> {
    let dir = s.settings.lock().unwrap().clips_dir.clone();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't open the clips folder: {e}"))?;
    shell::reveal(&dir)
}

#[tauri::command(async)]
pub fn pick_folder(window: WebviewWindow) -> Option<PathBuf> {
    shell::pick_folder(window.hwnd().map_or(0, |h| h.0 as isize))
}

/// What a clip of this length would look like at each Discord size.
#[tauri::command(async)]
pub fn plan(s: State<App>, path: PathBuf, seconds: f64) -> R<Vec<(u32, Result<String, String>)>> {
    known(&s, &path)?;
    let src = export::inspect(&path)?;
    Ok([20, 50, 500]
        .map(|mb| {
            let text = export::plan(seconds, mb, &src)
                .map(|p| format!("{}p, {} fps", p.height, p.fps))
                .map_err(|t| format!("Too long for {mb} MB. Trim to under {}.", export::length(t.max_seconds)));
            (mb, text)
        })
        .into())
}

pub fn share_dir() -> PathBuf {
    std::env::temp_dir().join("Clippy Studio for Discord")
}

fn begin(s: &App) -> Arc<AtomicBool> {
    let mut c = s.cancel.lock().unwrap();
    c.store(true, Ordering::Relaxed);
    *c = Arc::new(AtomicBool::new(false));
    c.clone()
}

fn reporter(app: AppHandle, event: &'static str) -> impl Fn(f64) {
    let last = std::cell::Cell::new(-1.0);
    move |p| {
        if p - last.get() >= 0.01 || p >= 1.0 || p < last.get() {
            last.set(p);
            let _ = app.emit(event, p);
        }
    }
}

/// Makes a copy that fits and puts it on the clipboard. Returns its size in bytes.
#[tauri::command(async)]
pub fn share(app: AppHandle, s: State<App>, path: PathBuf, start: f64, end: f64, limit_mb: u32) -> R<u64> {
    known(&s, &path)?;
    let len = export::inspect(&path)?.seconds;
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    let whole = start < 0.05 && end > len - 0.05;
    if whole && size <= limit_mb as u64 * 1_000_000 {
        shell::copy_file(&path)?;
        return Ok(size);
    }
    let dir = share_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Keep the last few, since Discord may still be uploading one.
    let mut old: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    old.sort();
    for (_, p) in old.iter().rev().skip(3) {
        let _ = std::fs::remove_file(p);
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let out = (1..).map(|n| dir.join(if n == 1 { format!("{stem}.mp4") } else { format!("{stem} ({n}).mp4") })).find(|p| !p.exists()).unwrap();
    export::shrink(&path, &out, start, end.min(len), limit_mb, &begin(&s), &reporter(app, "progress"))?;
    shell::copy_file(&out)?;
    Ok(std::fs::metadata(&out).map_err(|e| e.to_string())?.len())
}

#[tauri::command(async)]
pub fn save_trim(app: AppHandle, s: State<App>, path: PathBuf, start: f64, end: f64) -> R<PathBuf> {
    known(&s, &path)?;
    let src = export::inspect(&path)?;
    let end = end.min(src.seconds);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let out = (1..).map(|n| path.with_file_name(if n == 1 { format!("{stem} trimmed.mp4") } else { format!("{stem} trimmed {n}.mp4") })).find(|p| !p.exists()).unwrap();
    let plan = export::Plan { width: src.width, height: src.height, fps: src.fps, bitrate: src.bitrate.max(2_000_000), audio_kbps: 160 };
    export::transcode(&path, &out, start, end, &plan, &begin(&s), &reporter(app.clone(), "progress"))?;
    let size = std::fs::metadata(&out).map_err(|e| e.to_string())?.len();
    let mut c = s.engine.catalog.lock().unwrap();
    let game = c.clips().iter().find(|c| c.path == path).map(|c| c.game.clone()).unwrap_or_default();
    c.add(Clip { path: out.clone(), game, created: now_ms(), seconds: end - start, size, starred: false, recording: false }).map_err(|e| e.to_string())?;
    drop(c);
    let _ = app.emit("saved", &out);
    Ok(out)
}

#[tauri::command]
pub fn cancel_export(s: State<App>) {
    s.cancel.lock().unwrap().store(true, Ordering::Relaxed);
}

/// How many clips, and how many bytes, a new limit would send to the Recycle Bin.
#[tauri::command(async)]
pub fn limit_effect(s: State<App>, gb: u32) -> (usize, u64) {
    let c = s.engine.catalog.lock().unwrap();
    let gone = plan_cleanup(c.clips(), gb as u64 * 1_000_000_000, 0).remove;
    (gone.len(), c.clips().iter().filter(|c| gone.contains(&c.path)).map(|c| c.size).sum())
}

/// Microphones as (id, name), and the name of the Windows default.
#[tauri::command(async)]
pub fn microphones() -> (Vec<(String, String)>, Option<String>) {
    clippy_core::capture::audio::microphones()
}

/// Monitors as (id, name), the main one first.
#[tauri::command(async)]
pub fn monitors() -> Vec<(String, String)> {
    clippy_core::capture::monitors::all().into_iter().map(|m| (m.id, m.name)).collect()
}

#[derive(Serialize)]
pub struct Sources {
    /// (id, name, the sound input that belongs to it, whether to use that from the start)
    devices: Vec<(String, String, String, bool)>,
    /// (exe, title)
    windows: Vec<(String, String)>,
    monitors: Vec<(String, String)>,
    /// Sound inputs as (id, name).
    sounds: Vec<(String, String)>,
}

/// Everything that can be added right now.
#[tauri::command(async)]
pub fn sources() -> Sources {
    let sounds = audio::microphones().0;
    let devices = device::all()
        .into_iter()
        .map(|(id, name)| {
            let (sound, called) = device::sound_for(&name, &sounds).unwrap_or_default();
            // A webcam's own microphone would say everything a second time.
            let wanted = !sound.is_empty() && !called.to_lowercase().starts_with("mic");
            (id, name, sound, wanted)
        })
        .collect();
    Sources { devices, windows: watch::windows().into_iter().map(|w| (w.exe, w.title)).collect(), monitors: monitors(), sounds }
}

/// A small live picture of a card or camera: width and height as two little-endian numbers, then RGBA.
/// Empty when there is nothing newer.
#[tauri::command(async)]
pub fn device_look(id: String, name: String) -> R<Response> {
    Ok(Response::new(match device::look(&id, &name) {
        device::Look::Same => vec![],
        device::Look::Trouble(t) => return Err(t),
        device::Look::New(w, h, px) => [&w.to_le_bytes()[..], &h.to_le_bytes(), &px].concat(),
    }))
}

/// Starts watching a card or camera, while the Sources screen flashes for it to see.
#[tauri::command(async)]
pub fn watch_flashes(s: State<App>, id: String, name: String) {
    *s.watch.lock().unwrap() = Some(device::Watch::start(id, name));
}

/// How late it is in ms, from the moments the screen changed and whether it became white. Empty stops without an answer.
#[tauri::command(async)]
pub fn measured_delay(s: State<App>, flashes: Vec<(f64, bool)>) -> R<u32> {
    let watch = s.watch.lock().unwrap().take();
    watch.ok_or("Nothing was being measured.")?.finish(&flashes)
}

/// Asks for an image and keeps a copy. Returns the copy's file name, what the image was called, and its shape.
#[tauri::command(async)]
pub fn add_image(window: WebviewWindow) -> R<Option<(String, String, u32, u32)>> {
    #[cfg(feature = "fake-device")]
    let given = std::env::var_os("CLIPPY_TEST_PICK").and_then(|f| std::fs::read_to_string(f).ok()).map(PathBuf::from);
    #[cfg(not(feature = "fake-device"))]
    let given = None;
    let Some(p) = given.or_else(|| shell::pick_image(window.hwnd().map_or(0, |h| h.0 as isize))) else { return Ok(None) };
    clippy_core::capture::init_thread();
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 50_000_000) {
        return Err("That image is too big. Try one under 50 MB.".into());
    }
    let (w, h, _) = unsafe { compose::read_image(&p) }.map_err(|_| "Clippy can't open that image. Try a PNG or JPG.")?;
    let ext = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let file = format!("layer-{}.{ext}", now_ms());
    std::fs::copy(&p, compose::image_path(&file)).map_err(|e| format!("Couldn't keep a copy of the image: {e}"))?;
    Ok(Some((file, p.file_stem().unwrap_or_default().to_string_lossy().into(), w, h)))
}

/// One of the images on top, for the Sources screen to show.
#[tauri::command(async)]
pub fn layer_image(s: State<App>, file: String) -> R<Response> {
    use clippy_core::settings::Feed;
    let ours = s.settings.lock().unwrap().layers.iter().any(|l| matches!(&l.input.feed, Feed::Image { file: f, .. } if *f == file));
    if !ours {
        return Err("That image isn't one of your sources.".into());
    }
    std::fs::read(compose::image_path(&file)).map(Response::new).map_err(|e| e.to_string())
}

/// Programs open right now, as (exe, title).
#[tauri::command(async)]
pub fn open_apps() -> Vec<(String, String)> {
    watch::open_windows().into_iter().map(|a| (a.exe, a.title)).collect()
}
