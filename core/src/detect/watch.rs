use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::*;

/// (process id, parent id, lower-case exe name) for everything running. Opens no process.
pub fn processes() -> Vec<(u32, u32, String)> {
    let mut out = vec![];
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase()));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// The main process of a program that is running.
pub fn app_pid(exe: &str) -> Option<u32> {
    let all = processes();
    let ids: Vec<u32> = all.iter().filter(|p| p.2 == exe).map(|p| p.0).collect();
    all.iter().find(|p| p.2 == exe && !ids.contains(&p.1)).map(|p| p.0)
}

/// Discord's main process, whose children play the voices.
pub fn discord_pid() -> Option<u32> {
    let all = processes();
    let is = |n: &str| matches!(n, "discord.exe" | "discordptb.exe" | "discordcanary.exe");
    let ids: Vec<u32> = all.iter().filter(|p| is(&p.2)).map(|p| p.0).collect();
    all.iter().find(|p| is(&p.2) && !ids.contains(&p.1)).map(|p| p.0)
}

pub use super::classify::AppInfo;
use windows::core::{HSTRING, PWSTR};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, UNICODE_STRING};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The path of a running program, read from Windows' own process list.
/// The program itself is never opened, so an anti-cheat sees nothing reaching for the game.
fn process_path(pid: u32) -> Option<String> {
    #[repr(C)]
    struct ProcessIdInformation {
        pid: usize,
        image: UNICODE_STRING,
    }
    const SYSTEM_PROCESS_ID_INFORMATION: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(88);
    let mut buf = [0u16; 1024];
    let mut info = ProcessIdInformation {
        pid: pid as usize,
        image: UNICODE_STRING { Length: 0, MaximumLength: size_of_val(&buf) as u16, Buffer: PWSTR(buf.as_mut_ptr()) },
    };
    unsafe {
        NtQuerySystemInformation(SYSTEM_PROCESS_ID_INFORMATION, (&mut info as *mut ProcessIdInformation).cast(), size_of_val(&info) as u32, std::ptr::null_mut()).ok().ok()?;
    }
    dos_path(&String::from_utf16_lossy(&buf[..info.image.Length as usize / 2]))
}

/// Turns `\Device\HarddiskVolume3\Games\x.exe` into `C:\Games\x.exe`.
fn dos_path(device_path: &str) -> Option<String> {
    ('A'..='Z').find_map(|d| {
        let mut buf = [0u16; 512];
        let n = unsafe { QueryDosDeviceW(&HSTRING::from(format!("{d}:")), Some(&mut buf)) } as usize;
        let device = String::from_utf16_lossy(&buf[..buf[..n].iter().position(|c| *c == 0)?]);
        let rest = device_path.strip_prefix(&device).filter(|r| !device.is_empty() && r.starts_with('\\'))?;
        Some(format!("{d}:{rest}"))
    })
}

pub fn window_info(h: HWND) -> Option<AppInfo> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if h.is_invalid() || pid == 0 || pid == std::process::id() {
            return None;
        }
        // If a game won't even share its path, its name from the process list is enough.
        let (path, exe) = match process_path(pid) {
            Some(p) => (p.clone(), p.rsplit('\\').next().unwrap_or_default().to_lowercase()),
            None => (String::new(), processes().into_iter().find(|p| p.0 == pid)?.2),
        };
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(h, &mut buf);
        let (mut c, mut w) = (RECT::default(), RECT::default());
        let _ = GetClientRect(h, &mut c);
        let _ = GetWindowRect(h, &mut w);
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let covers = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut m).as_bool()
            && w.left <= m.rcMonitor.left
            && w.top <= m.rcMonitor.top
            && w.right >= m.rcMonitor.right
            && w.bottom >= m.rcMonitor.bottom;
        let titled = GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
        Some(AppInfo {
            hwnd: h.0 as isize,
            pid,
            path,
            exe,
            title: String::from_utf16_lossy(&buf[..len as usize]),
            size: (c.right, c.bottom),
            fullscreen: covers && !titled,
        })
    }
}

pub fn foreground_app() -> Option<AppInfo> {
    window_info(unsafe { GetForegroundWindow() })
}

pub fn window_exists(hwnd: isize) -> bool {
    unsafe { IsWindow(Some(HWND(hwnd as _))).as_bool() }
}

/// Every open window with a title, in front first.
pub fn windows() -> Vec<AppInfo> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let out = &mut *(l.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool() && GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0 {
            out.push(h);
        }
        true.into()
    }
    let mut hs: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut hs as *mut _ as isize));
    }
    hs.into_iter().filter_map(window_info).filter(|a| !a.title.is_empty() && a.size.0 > 0 && !(a.exe == "explorer.exe" && a.title == "Program Manager") && !a.path.to_lowercase().contains(":\\windows\\systemapps")).collect()
}

/// Programs worth offering in the "add a game" list, once each.
pub fn open_windows() -> Vec<AppInfo> {
    let mut apps = windows();
    apps.retain(|a| a.exe != "explorer.exe" && !a.path.to_lowercase().contains(":\\windows\\"));
    apps.sort_by(|a, b| a.exe.cmp(&b.exe));
    apps.dedup_by(|a, b| a.exe == b.exe);
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_path_without_opening_the_program() {
        let me = std::env::current_exe().unwrap().to_string_lossy().to_lowercase();
        assert_eq!(process_path(std::process::id()).unwrap().to_lowercase(), me);
        assert_eq!(process_path(u32::MAX - 3), None);
    }
}
