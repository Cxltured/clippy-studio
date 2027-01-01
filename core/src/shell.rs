//! Ordinary Windows jobs: clipboard, Recycle Bin, thumbnails, Explorer.
use crate::capture::init_thread;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use windows::core::{implement, Interface, Ref, Result, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::*;

/// Puts a file on the clipboard, the same as pressing Ctrl+C on it in Explorer.
pub fn copy_file(path: &Path) -> std::result::Result<(), String> {
    unsafe {
        let head = size_of::<DROPFILES>();
        let mut names: Vec<u16> = path.as_os_str().encode_wide().collect();
        names.extend([0, 0]);
        let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, head + names.len() * 2).map_err(|e| e.message())?;
        let p = GlobalLock(mem).cast::<u8>();
        p.cast::<DROPFILES>().write_unaligned(DROPFILES { pFiles: head as u32, fWide: true.into(), ..Default::default() });
        std::ptr::copy_nonoverlapping(names.as_ptr().cast::<u8>(), p.add(head), names.len() * 2);
        let _ = GlobalUnlock(mem);
        // Another app may be holding the clipboard for a moment.
        for _ in 0..20 {
            if OpenClipboard(None).is_ok() {
                let _ = EmptyClipboard();
                let r = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(mem.0)));
                let _ = CloseClipboard();
                if r.is_ok() {
                    return Ok(()); // Windows owns the memory now.
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let _ = GlobalFree(Some(mem));
        Err("Another app is using the clipboard. Try again.".into())
    }
}

/// Learns where in the Recycle Bin Windows put a file.
#[implement(IFileOperationProgressSink)]
struct Landing(mpsc::Sender<PathBuf>);

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Landing_Impl {
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, _: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        if let Some(p) = new.as_ref().and_then(|i| unsafe { file_path(i) }) {
            let _ = self.0.send(p);
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
    fn ResetTimer(&self) -> Result<()> { Ok(()) }
    fn PauseTimer(&self) -> Result<()> { Ok(()) }
    fn ResumeTimer(&self) -> Result<()> { Ok(()) }
}

unsafe fn file_path(i: &IShellItem) -> Option<PathBuf> {
    let n = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let p = n.to_string().ok().map(PathBuf::from);
    CoTaskMemFree(Some(n.0 as _));
    p
}

/// Moves a file to the Recycle Bin and says where it landed. `None` if Windows deleted it outright, as it does when the bin is
/// too small or turned off.
pub fn recycle(path: &Path) -> std::result::Result<Option<PathBuf>, String> {
    init_thread();
    let (tx, rx) = mpsc::channel();
    unsafe {
        (|| -> Result<()> {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)?;
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
            let sink: IFileOperationProgressSink = Landing(tx).into();
            op.DeleteItem(&item, &sink)?;
            op.PerformOperations()
        })()
        .map_err(|e| e.message())?;
    }
    if path.exists() { Err("The clip is open in another app, so it couldn't be deleted.".into()) } else { Ok(rx.try_recv().ok()) }
}

/// The items in the Recycle Bin whose files are in `wanted`, found through Windows so its own records stay right.
unsafe fn binned(wanted: &[PathBuf]) -> Result<Vec<IShellItem>> {
    let bin: IShellItem = SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
    let list: IEnumShellItems = bin.BindToHandler(None, &BHID_EnumItems)?;
    let mut out = vec![];
    loop {
        let (mut next, mut n) = ([None], 0);
        let _ = list.Next(&mut next, Some(&mut n));
        let Some(i) = next[0].take().filter(|_| n == 1) else { return Ok(out) };
        if file_path(&i).is_some_and(|p| wanted.iter().any(|w| w.as_os_str().eq_ignore_ascii_case(p.as_os_str()))) {
            out.push(i);
        }
    }
}

/// Brings a file back from the Recycle Bin to `to`, which must not exist yet.
pub fn restore(bin: &Path, to: &Path) -> std::result::Result<(), String> {
    init_thread();
    let (dir, name) = (to.parent().ok_or("No folder to restore to.")?, to.file_name().ok_or("No name to restore to.")?);
    std::fs::create_dir_all(dir).map_err(|e| format!("Can't use the clips folder: {e}"))?;
    unsafe {
        (|| -> Result<()> {
            let item = binned(&[bin.into()])?.pop().ok_or(windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)?;
            let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(dir), None)?;
            op.MoveItem(&item, &folder, &HSTRING::from(name), None)?;
            op.PerformOperations()
        })()
        .map_err(|_| "Windows couldn't bring that clip back. It may be gone from the Recycle Bin.".to_string())?;
    }
    if to.exists() { Ok(()) } else { Err("Windows couldn't bring that clip back. It may be gone from the Recycle Bin.".into()) }
}

/// Deletes these files from the Recycle Bin for good. Nothing else in it is touched.
pub fn erase(bins: &[PathBuf]) -> std::result::Result<(), String> {
    init_thread();
    unsafe {
        (|| -> Result<()> {
            let items = binned(bins)?;
            if items.is_empty() {
                return Ok(());
            }
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)?;
            for i in &items {
                op.DeleteItem(i, None)?;
            }
            op.PerformOperations()
        })()
        .map_err(|e| e.message())?;
    }
    if bins.iter().any(|b| b.exists()) { Err("Some clips couldn't be deleted. Try again.".into()) } else { Ok(()) }
}

/// Asks Windows to bring Clippy's own window forward. If Windows says no, its taskbar button flashes instead.
/// The window library's version taps Alt to force it, and Clippy never sends keys.
pub fn to_front(window: isize) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(windows::Win32::Foundation::HWND(window as _));
    }
}

/// Opens the Windows page where the capture outline is allowed or not.
pub fn open_outline_settings() {
    use windows::core::w;
    unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:privacy-graphicscapturewithoutborder"), None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
}

pub fn reveal(path: &Path) -> std::result::Result<(), String> {
    init_thread();
    unsafe {
        let mut id = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(path), None, &mut id, 0, None).map_err(|_| "That clip isn't there any more.".to_string())?;
        let r = SHOpenFolderAndSelectItems(id, None, 0);
        CoTaskMemFree(Some(id as _));
        r.map_err(|e| e.message())
    }
}

/// Windows' own cached thumbnail as (width, height, RGBA).
pub fn thumbnail(path: &Path, w: i32, h: i32) -> std::result::Result<(u32, u32, Vec<u8>), String> {
    init_thread();
    unsafe {
        (|| -> Result<(u32, u32, Vec<u8>)> {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
            let bmp = item.cast::<IShellItemImageFactory>()?.GetImage(SIZE { cx: w, cy: h }, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT)?;
            let mut b = BITMAP::default();
            GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some((&mut b as *mut BITMAP).cast()));
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: b.bmWidth,
                    biHeight: -b.bmHeight,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (b.bmWidth * b.bmHeight * 4) as usize];
            let dc = CreateCompatibleDC(None);
            GetDIBits(dc, bmp, 0, b.bmHeight as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            let _ = DeleteObject(bmp.into());
            for c in px.chunks_exact_mut(4) {
                c.swap(0, 2);
                c[3] = 255;
            }
            Ok((b.bmWidth as u32, b.bmHeight as u32, px))
        })()
        .map_err(|e| e.message())
    }
}

/// Windows' own folder picker. `None` if cancelled.
pub fn pick_folder(owner: isize) -> Option<std::path::PathBuf> {
    pick(owner, None)
}

/// Windows' own file picker, for an image to put on top.
pub fn pick_image(owner: isize) -> Option<std::path::PathBuf> {
    pick(owner, Some("*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif"))
}

/// Windows' own file picker, for pictures, GIFs and videos.
pub fn pick_background(owner: isize) -> Option<std::path::PathBuf> {
    pick(owner, Some("*.jpg;*.jpeg;*.jfif;*.png;*.webp;*.bmp;*.avif;*.gif;*.mp4;*.m4v;*.mov;*.mkv;*.webm;*.wmv;*.avi"))
}

fn pick(owner: isize, files: Option<&'static str>) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    // Needs a thread of its own: dialogs and media code use different COM modes.
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_FORCEFILESYSTEM | if files.is_some() { FOS_FILEMUSTEXIST } else { FOS_PICKFOLDERS }).ok()?;
        if let Some(f) = files {
            let f = HSTRING::from(f);
            let kinds = [Common::COMDLG_FILTERSPEC { pszName: windows::core::w!("Supported files"), pszSpec: windows::core::PCWSTR(f.as_ptr()) }];
            d.SetFileTypes(&kinds).ok()?;
        }
        d.Show(Some(windows::Win32::Foundation::HWND(owner as _))).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as _));
        path.map(Into::into)
    })
    .join()
    .ok()?
}

/// Space left on the drive that holds `dir`, looking up to the nearest folder that exists.
pub fn free_space(dir: &Path) -> Option<u64> {
    let real = dir.ancestors().find(|p| p.exists())?;
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(real), Some(&mut free), None, None).ok()? };
    Some(free)
}

/// Whether Windows is set to light mode for apps.
pub fn windows_is_light() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::*;
    let (mut v, mut n) = (0u32, 4u32);
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some((&mut v as *mut u32).cast()), Some(&mut n)).is_ok() && v == 1
    }
}

/// Such as `2027-01-01 14-30-22`.
pub fn time_stamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Makes any text safe to use as a file name.
pub fn safe_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).take(80).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_matches(['.', ' ']).to_string();
    let base = t.split('.').next().unwrap_or("").trim().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str())
        || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.as_bytes()[3].is_ascii_digit());
    if t.is_empty() || device { format!("Clip {t}").trim().to_string() } else { t }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe() {
        assert_eq!(safe_name("Ratchet & Clank: Rift/Apart?"), "Ratchet & Clank Rift Apart");
        assert_eq!(safe_name("..\\..\\evil"), "evil");
        assert_eq!(safe_name("  "), "Clip");
        assert_eq!(safe_name("con"), "Clip con");
        assert_eq!(safe_name("Pokémon 東京"), "Pokémon 東京");
        assert!(safe_name(&"x".repeat(500)).len() <= 80);
    }

    #[test]
    fn recycled_files_come_back_and_others_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("clippy-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let [a, b, c] = ["a.mp4", "b.mp4", "c.mp4"].map(|n| dir.join(n));
        for (p, text) in [(&a, "first"), (&b, "second"), (&c, "third")] {
            std::fs::write(p, text).unwrap();
        }
        let [ba, bb, bc] = [&a, &b, &c].map(|p| recycle(p).unwrap());
        // Windows may be set to delete outright, and then there's nothing to bring back.
        if let (Some(ba), Some(bb), Some(bc)) = (ba, bb, bc) {
            assert!(!a.exists() && ba.exists());
            let back = dir.join("folder gone").join("a (2).mp4");
            restore(&ba, &back).unwrap();
            assert_eq!(std::fs::read_to_string(&back).unwrap(), "first");
            assert!(!ba.exists());
            assert!(restore(&ba, &a).is_err(), "only once");
            erase(&[bb.clone()]).unwrap();
            assert!(!bb.exists() && bc.exists(), "clears only what it was given");
            erase(&[bc, bb]).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn free_space_works_for_folders_not_made_yet() {
        assert!(free_space(Path::new("C:\\not\\here\\yet")).unwrap() > 0);
    }
}
