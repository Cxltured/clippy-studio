//! The monitors plugged in, for recording a whole one.
use windows::core::BOOL;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    /// Windows' name for the socket and screen together, which stays the same after a restart.
    pub id: String,
    pub name: String,
    pub main: bool,
    pub area: RECT,
    pub handle: isize,
}

impl Monitor {
    /// Where it is now, or `None` once it's gone.
    pub fn area_now(&self) -> Option<RECT> {
        unsafe { info(HMONITOR(self.handle as _)) }.map(|i| i.monitorInfo.rcMonitor)
    }
}

fn text(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())])
}

unsafe fn info(m: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut i = MONITORINFOEXW::default();
    i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    GetMonitorInfoW(m, (&mut i as *mut MONITORINFOEXW).cast()).as_bool().then_some(i)
}

/// (Windows' short name such as \\.\DISPLAY1, the maker's name, the lasting id)
unsafe fn names() -> Vec<(String, String, String)> {
    let (mut np, mut nm) = (0, 0);
    if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) != ERROR_SUCCESS {
        return vec![];
    }
    let (mut paths, mut modes) = (vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize]);
    if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) != ERROR_SUCCESS {
        return vec![];
    }
    paths[..np as usize]
        .iter()
        .filter_map(|p| {
            let mut s = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            s.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, size: size_of_val(&s) as u32, adapterId: p.sourceInfo.adapterId, id: p.sourceInfo.id };
            let mut t = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            t.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, size: size_of_val(&t) as u32, adapterId: p.targetInfo.adapterId, id: p.targetInfo.id };
            (DisplayConfigGetDeviceInfo(&mut s.header) == 0 && DisplayConfigGetDeviceInfo(&mut t.header) == 0)
                .then(|| (text(&s.viewGdiDeviceName), text(&t.monitorFriendlyDeviceName), text(&t.monitorDevicePath)))
        })
        .collect()
}

/// Every monitor, the main one first.
pub fn all() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        (*(l.0 as *mut Vec<HMONITOR>)).push(m);
        true.into()
    }
    let mut found: Vec<HMONITOR> = vec![];
    let mut out: Vec<Monitor> = unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut found as *mut _ as isize));
        let names = names();
        found
            .into_iter()
            .filter_map(|m| {
                let i = info(m)?;
                let short = text(&i.szDevice);
                let known = names.iter().find(|n| n.0 == short);
                Some(Monitor {
                    id: known.map(|n| n.2.clone()).filter(|s| !s.is_empty()).unwrap_or(short),
                    name: known.map(|n| n.1.clone()).filter(|s| !s.is_empty()).unwrap_or("Monitor".into()),
                    main: i.monitorInfo.dwFlags & 1 != 0,
                    area: i.monitorInfo.rcMonitor,
                    handle: m.0 as isize,
                })
            })
            .collect()
    };
    out.sort_by_key(|m| (!m.main, m.area.left, m.area.top));
    let main = out.first().map(|m| m.area).unwrap_or_default();
    for m in &mut out {
        let side = if m.main { "main" } else { side(&main, &m.area) };
        m.name = format!("{}, {side}, {} x {}", m.name, m.area.right - m.area.left, m.area.bottom - m.area.top);
    }
    out
}

/// Tells two of the same monitor apart by where they stand.
fn side(main: &RECT, r: &RECT) -> &'static str {
    let mid = |r: &RECT| ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let (a, b) = (mid(main), mid(r));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    match (dx.abs() >= dy.abs(), dx < 0, dy < 0) {
        (true, true, _) => "left",
        (true, false, _) => "right",
        (false, _, true) => "above",
        (false, _, false) => "below",
    }
}

/// The chosen monitor, or the main one if none is chosen or the chosen one is unplugged.
pub fn choose(id: &str) -> Option<Monitor> {
    let mut list = all();
    let i = list.iter().position(|m| m.id == id).unwrap_or(0);
    (!list.is_empty()).then(|| list.swap_remove(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_choice_means_the_main_monitor() {
        let list = all();
        // A build machine may have no screen at all.
        if let Some(first) = list.first() {
            assert!(first.main);
            assert_eq!(choose("").as_ref(), Some(first));
            assert_eq!(choose("unplugged long ago").as_ref(), Some(first));
            for m in &list {
                assert_eq!(choose(&m.id).as_ref(), Some(m));
                assert_eq!(m.area_now(), Some(m.area));
            }
        }
    }

    #[test]
    fn sides() {
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        let main = r(0, 0, 1920, 1080);
        assert_eq!(side(&main, &r(-2560, 0, 0, 1440)), "left");
        assert_eq!(side(&main, &r(1920, 200, 3840, 1280)), "right");
        assert_eq!(side(&main, &r(100, -1080, 2020, 0)), "above");
        assert_eq!(side(&main, &r(0, 1080, 1920, 2160)), "below");
    }
}
