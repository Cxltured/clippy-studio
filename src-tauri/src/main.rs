#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! The Clippy app: tray icon, window, and the commands the window can use. Recording lives in clippy-core.
mod commands;

use clippy_core::engine::{Engine, Event, State};
use clippy_core::hotkeys::Action;
use clippy_core::settings::{self, Feed, Settings};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItem, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::Color;
use tauri::{AppHandle, Emitter, Manager, RunEvent, Theme, WebviewUrl, WebviewWindowBuilder, Wry};

pub struct App {
    pub engine: Engine,
    pub settings: Mutex<Settings>,
    pub settings_file: PathBuf,
    /// Set to stop the export that is running.
    pub cancel: Mutex<Arc<AtomicBool>>,
    /// The background file chosen in Windows' file picker.
    pub picked: Mutex<Option<PathBuf>>,
    /// The card whose delay is being measured.
    pub watch: Mutex<Option<clippy_core::capture::device::Watch>>,
}

/// `None` follows Windows.
pub fn window_theme(s: &Settings) -> Option<Theme> {
    match s.theme {
        settings::Theme::System => None,
        settings::Theme::Dark => Some(Theme::Dark),
        settings::Theme::Light => Some(Theme::Light),
    }
}

/// The window only exists while it's open. Closing it frees everything it used.
pub fn open_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        commands::to_front(&w);
        return;
    }
    let app = app.clone();
    let (theme, ground) = {
        let state = app.state::<App>();
        let s = state.settings.lock().unwrap();
        (window_theme(&s), if s.is_light() { 255 } else { 0 })
    };
    // Building a window from an event handler can lock up on Windows, so use another thread.
    std::thread::spawn(move || {
        let _ = WebviewWindowBuilder::new(&app, "main", WebviewUrl::App("index.html".into()))
            .title("Clippy Studio")
            .inner_size(1120.0, 760.0)
            .min_inner_size(820.0, 600.0)
            .center()
            .decorations(false)
            .theme(theme)
            .background_color(Color(ground, ground, ground, 255))
            .visible(false)
            .build();
    });
}

/// The tray icon with a dot while anything is being recorded, so it's never a secret.
fn tray_icon(app: &AppHandle, recording: bool) -> Option<Image<'static>> {
    let icon = app.default_window_icon()?;
    let (w, h, mut px) = (icon.width(), icon.height(), icon.rgba().to_vec());
    if recording {
        let (r, n) = (w as f32 * 0.24, w as f32);
        for (i, p) in px.chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i as u32 % w) as f32 + 0.5, (i as u32 / w) as f32 + 0.5);
            let d = (x - (n - r * 1.15)).hypot(y - (h as f32 - r * 1.15));
            if d < r {
                p.copy_from_slice(if d < r * 0.68 { &[255; 4] } else { &[0, 0, 0, 255] });
            }
        }
    }
    Some(Image::new_owned(px, w, h))
}

fn on_event(app: &AppHandle, (record, desktop): (&MenuItem<Wry>, &MenuItem<Wry>), e: Event) {
    match e {
        Event::State(s) => {
            let tip = match (&s.game, s.recording_since) {
                _ if s.desktop => "Clippy Studio: recording your desktop".into(),
                (Some(g), Some(_)) => format!("Clippy Studio: recording {g}"),
                (Some(g), None) => format!("Clippy Studio: ready to clip {g}"),
                _ => format!("Clippy Studio: waiting for {}", s.source.as_deref().unwrap_or("a game")),
            };
            if let Some(t) = app.tray_by_id("tray") {
                let _ = t.set_tooltip(Some(tip));
                let _ = t.set_icon(tray_icon(app, s.recording_since.is_some()));
            }
            let _ = record.set_text(if s.recording_since.is_some() && !s.desktop { "Stop recording" } else { "Start recording" });
            let _ = record.set_enabled(!s.desktop);
            let _ = desktop.set_text(if s.desktop { "Stop recording desktop" } else { "Record desktop" });
            let _ = app.emit::<State>("state", s);
        }
        Event::Saved(p) => drop(app.emit("saved", p)),
        Event::Library => drop(app.emit("library", ())),
    }
}

fn main() {
    let hidden = std::env::args().any(|a| a == "--hidden");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| open_window(app)))
        .plugin(tauri_plugin_autostart::Builder::new().args(["--hidden"]).build())
        .invoke_handler(tauri::generate_handler![
            commands::ready, commands::snapshot, commands::thumb, commands::apply_settings, commands::check_hotkey, commands::pause_keys,
            commands::set_autostart, commands::press, commands::star, commands::rename, commands::delete, commands::restore, commands::clear_deleted, commands::reveal,
            commands::open_folder, commands::pick_folder, commands::plan, commands::share, commands::save_trim, commands::cancel_export,
            commands::limit_effect, commands::open_apps, commands::microphones, commands::monitors,
            commands::set_background, commands::pick_background, commands::picked_picture, commands::make_moving_background, commands::outline, commands::open_outline_settings,
            commands::sources, commands::device_look, commands::add_image, commands::layer_image, commands::watch_flashes, commands::measured_delay,
        ])
        .setup(move |app| {
            let dir = std::env::var_os("CLIPPY_DATA").map(PathBuf::from).map_or_else(|| app.path().app_data_dir(), Ok)?;
            let settings_file = dir.join("settings.json");
            let settings = Settings::load(&settings_file);
            let _ = app.asset_protocol_scope().allow_directory(&settings.clips_dir, true);
            // Backgrounds that were replaced while still in use.
            let current = settings.background_file(&dir);
            for p in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
                if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("background-")) && Some(&p) != current.as_ref() {
                    let _ = std::fs::remove_file(p);
                }
            }
            // Images whose layer was removed.
            for p in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                if name.starts_with("layer-") && !settings.layers.iter().any(|l| matches!(&l.input.feed, Feed::Image { file, .. } if *file == name)) {
                    let _ = std::fs::remove_file(p);
                }
            }
            #[cfg(feature = "fake-device")]
            {
                *clippy_core::capture::device::FAKE.lock().unwrap() = std::env::var_os("CLIPPY_FAKE_CARD").map(PathBuf::from);
            }
            if let Some(p) = current {
                let _ = app.asset_protocol_scope().allow_file(p);
            }
            let _ = std::fs::remove_dir_all(commands::share_dir());

            let record = MenuItemBuilder::with_id("record", "Start recording").build(app)?;
            let desktop = MenuItemBuilder::with_id("desktop", "Record desktop").build(app)?;
            let menu = MenuBuilder::new(app).text("open", "Open Clippy Studio").separator().text("clip", "Save clip").item(&record).item(&desktop).separator().text("quit", "Quit").build()?;
            TrayIconBuilder::with_id("tray")
                .icon(app.default_window_icon().cloned().ok_or("missing icon")?)
                .tooltip("Clippy Studio")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id().as_ref() {
                    "open" => open_window(app),
                    "clip" => app.state::<App>().engine.press(Action::Clip),
                    "record" => app.state::<App>().engine.press(Action::Record),
                    "desktop" => app.state::<App>().engine.press(Action::Desktop),
                    "quit" => {
                        let app = app.clone();
                        // Finishing a recording can take a moment; keep the tray responsive.
                        std::thread::spawn(move || {
                            app.state::<App>().engine.quit();
                            app.exit(0);
                        });
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        open_window(tray.app_handle());
                    }
                })
                .build(app)?;

            let handle = app.handle().clone();
            let engine = Engine::start(settings.clone(), &dir.join("clips.json"), move |e| on_event(&handle, (&record, &desktop), e));
            // Clips saved before the folder was changed must still play.
            for c in engine.catalog.lock().unwrap().clips() {
                if let Some(d) = c.path.parent() {
                    let _ = app.asset_protocol_scope().allow_directory(d, false);
                }
            }
            app.manage(App { engine, settings: Mutex::new(settings), settings_file, cancel: Default::default(), picked: Default::default(), watch: Default::default() });
            if !hidden {
                open_window(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("start Clippy")
        .run(|_, e| {
            // Closing the window leaves the recorder running in the tray.
            if let RunEvent::ExitRequested { code: None, api, .. } = e {
                api.prevent_exit();
            }
        });
}
