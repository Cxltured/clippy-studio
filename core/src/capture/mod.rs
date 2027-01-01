pub mod audio;
pub mod compose;
pub mod d3d;
pub mod delay;
pub mod device;
pub mod encoder;
pub mod hold;
pub mod monitors;
pub mod mux;
pub mod screen;
pub mod session;
pub mod wgc;

use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_NOSOCKET, MF_VERSION};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// Call once on every thread that uses Windows media or COM.
pub fn init_thread() {
    use std::sync::Once;
    static MF: Once = Once::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MF.call_once(|| {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
        });
    }
}

/// For the test programs only: pretend to be another Windows build. Nothing in Clippy itself sets this.
pub static TEST_BUILD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether this is Windows 10. Asks Windows itself, so compatibility settings can't fool it.
pub fn windows_10() -> bool {
    use std::sync::{atomic::Ordering, OnceLock};
    static BUILD: OnceLock<u32> = OnceLock::new();
    let real = *BUILD.get_or_init(|| {
        let mut v = windows::Win32::System::SystemInformation::OSVERSIONINFOW { dwOSVersionInfoSize: 276, ..Default::default() };
        let ok = unsafe { windows::Wdk::System::SystemServices::RtlGetVersion(&mut v) }.is_ok();
        if ok { v.dwBuildNumber } else { 0 }
    });
    match TEST_BUILD.load(Ordering::Relaxed) {
        0 => build_is_10(real),
        t => build_is_10(t),
    }
}

/// Every Windows 11 build is 22000 or higher. If the build is unknown, use the Windows 11 way.
fn build_is_10(build: u32) -> bool {
    (10240..22000).contains(&build)
}

/// The system clock video and sound share, in 100 ns units.
pub fn now() -> i64 {
    let (mut c, mut f) = (0, 0);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as i128 * 10_000_000 / f.max(1) as i128) as i64
}

/// Turns a raw reading of the system clock into the units `now` uses.
pub fn from_counter(c: i64) -> i64 {
    let mut f = 0;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as i128 * 10_000_000 / f.max(1) as i128) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_windows_10_from_11() {
        for b in [18362, 19041, 19044, 19045] {
            assert!(build_is_10(b), "{b} is Windows 10");
        }
        for b in [22000, 22631, 26100, 26300, 0] {
            assert!(!build_is_10(b), "{b} must not use the Windows 10 way");
        }
    }
}
