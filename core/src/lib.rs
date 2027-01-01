//! Clippy's recorder. Everything here only looks at the screen, listens to sound and writes files:
//! it never injects into, hooks, reads the memory of, or sends input to a game.
pub mod capture;
pub mod catalog;
pub mod detect;
pub mod engine;
pub mod export;
pub mod hotkeys;
pub mod ring;
pub mod settings;
pub mod shell;
pub mod toast;
pub mod wallpaper;

/// Gives the game first call on the processor while this thread saves or shrinks a clip.
pub fn yield_to_game() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(test)]
mod safety {
    /// Clippy must never do what cheats do. Adding any of these calls anywhere fails the build's tests.
    const FORBIDDEN: &[&str] = &[
        "OpenProcess", "ReadProcessMemory", "WriteProcessMemory", "VirtualAllocEx", "VirtualProtectEx", "CreateRemoteThread", "QueueUserAPC",
        "NtOpenProcess", "NtReadVirtualMemory", "SetWindowsHook", "SetWinEventHook", "SendInput", "keybd_event", "mouse_event", "SetCursorPos",
        "GetAsyncKeyState", "RegisterRawInputDevices", "DebugActiveProcess", "SetThreadContext", "LoadLibrary", "CreateService", "DeviceIoControl",
        "AdjustTokenPrivileges", "SetWindowDisplayAffinity", "set_focus", "TcpStream", "UdpSocket", "InternetOpen", "WinHttp",
    ];

    #[test]
    fn never_touches_a_game_or_the_network() {
        fn walk(dir: &std::path::Path, seen: &mut usize) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, seen);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    *seen += 1;
                    let text = std::fs::read_to_string(&p).unwrap();
                    let code = text.split("mod safety {").next().unwrap();
                    // This version never goes online at all.
                    for f in ["reqwest", "tauri_plugin_updater", "http://", "https://"] {
                        assert!(!code.contains(f), "{} uses {f}", p.display());
                    }
                    // Only the preview of cards and cameras may read a picture back from the graphics card.
                    let preview = p.file_name().unwrap() == "device.rs";
                    for f in ["USAGE_STAGING", "CPU_ACCESS_READ"] {
                        assert!(preview || !code.contains(f), "{} uses {f}", p.display());
                    }
                    for f in ["WindowCapture", "ScreenCapture", "monitors::"] {
                        assert!(!preview || !code.contains(f), "the preview could see {f}");
                    }
                    for f in FORBIDDEN {
                        assert!(!code.contains(f), "{} uses {f}", p.display());
                    }
                }
            }
        }
        let mut seen = 0;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        walk(&root.join("src"), &mut seen);
        walk(&root.join("../src-tauri/src"), &mut seen);
        // Bots read pixels to decide what to do. Clippy must only ever pass pictures along, on the graphics card.
        let screen = std::fs::read_to_string(root.join("src/capture/screen.rs")).unwrap();
        for f in ["STAGING", "CPU_ACCESS_READ", ".Map(", "GetPixel", "GetDIBits", "CopySubresourceRegion"] {
            assert!(!screen.contains(f), "screen.rs uses {f}");
        }
        assert!(seen > 15, "only checked {seen} files");
    }
}
