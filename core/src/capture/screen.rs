//! Windows 10 only. Windows 10 always draws a yellow outline around a window that is being captured, so there Clippy takes the
//! finished picture of the monitor instead (Desktop Duplication, part of Windows, the same as OBS Display Capture).
//!
//! Two rules:
//! - For a game, pictures are only taken while it's what's showing. Alt-tabbing freezes on the last game picture, so desktops
//!   and chats stay out of clips. A desktop recording, which only ever starts when someone asks for it, shows everything.
//! - It must never look like a bot that reads the screen: always the whole picture, never a small part, and the pixels stay on
//!   the graphics card. Nothing in Clippy looks at them. A test in lib.rs checks this.
use super::d3d::Gpu;
use super::device::{self, Device, Want};
use super::monitors::{self, Monitor};
use super::wgc::{Frame, WindowCapture};
use super::{from_counter, now, windows_10};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{Error, Interface, Result};
use windows::Win32::Foundation::{E_ACCESSDENIED, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone)]
pub enum Target {
    Window(isize),
    Monitor(Monitor),
    /// A capture card or webcam.
    Device { id: String, name: String, height: u32 },
}

/// How the picture is taken. Windows 11 always uses Windows Graphics Capture, where the outline can be hidden.
enum How {
    Window(WindowCapture),
    Screen(ScreenCapture),
    Device(Arc<Device>, u64),
}

pub struct Capture {
    gpu: Gpu,
    target: Target,
    fps: u32,
    how: How,
    checked: Instant,
}

impl How {
    fn new(gpu: &Gpu, target: &Target, fps: u32) -> Result<Self> {
        if let Target::Device { id, name, height } = target {
            return Ok(Self::Device(device::open(id, name, Some(Want { height: *height, fps })), 0));
        }
        if windows_10() {
            if let Ok(s) = ScreenCapture::new(gpu, target.clone()) {
                return Ok(Self::Screen(s));
            }
        }
        WindowCapture::new(gpu, target, fps).map(Self::Window)
    }
}

impl Capture {
    pub fn new(gpu: &Gpu, target: Target, fps: u32) -> Result<Self> {
        Ok(Self { how: How::new(gpu, &target, fps)?, gpu: gpu.clone(), target, fps, checked: Instant::now() })
    }

    /// Whether it takes the Windows 10 way.
    pub fn is_screen(&self) -> bool {
        matches!(self.how, How::Screen(_))
    }

    pub fn latest(&mut self) -> Result<Option<Frame>> {
        if let Target::Monitor(m) = &mut self.target {
            if m.area_now().is_none() {
                // Windows renumbers monitors when one is added or removed. Look for the same one.
                match monitors::all().into_iter().find(|n| n.id == m.id) {
                    Some(new) => *m = new,
                    None if self.checked.elapsed().as_secs() < 3 => return Ok(None),
                    None => return Err(Error::new(DXGI_ERROR_NOT_FOUND, "The monitor was unplugged or turned off.")),
                }
                self.how = How::new(&self.gpu, &self.target, self.fps)?;
            }
            self.checked = Instant::now();
        }
        match &mut self.how {
            How::Window(w) => return w.latest(),
            How::Device(d, seen) => {
                if let Some(p) = d.latest(seen) {
                    return Ok(Some(Frame::card(p)));
                }
                // A console changing its picture drops out for a moment. That's no reason to stop.
                return match d.trouble() {
                    Some((why, t)) if t > Duration::from_secs(6) => Err(Error::new(DXGI_ERROR_NOT_FOUND, why)),
                    _ => Ok(None),
                };
            }
            How::Screen(s) => {
                if let Ok(f) = s.latest() {
                    return Ok(f);
                }
            }
        }
        // Such as a laptop screen driven by the other graphics chip. An outline beats no clip.
        self.how = How::Window(WindowCapture::new(&self.gpu, &self.target, self.fps)?);
        Ok(None)
    }
}

struct Output {
    dup: IDXGIOutputDuplication,
    handle: HMONITOR,
    area: RECT,
}

pub struct ScreenCapture {
    gpu: Gpu,
    target: Target,
    monitor: Option<Output>,
    copy: Option<(ID3D11Texture2D, (u32, u32))>,
    /// Since when the game has been showing without a break.
    showing_since: Option<i64>,
    try_again: i64,
    pointer: bool,
}

/// Lets the alt-tab animation finish before trusting the picture again.
const SETTLE: i64 = 1_500_000;

impl ScreenCapture {
    fn new(gpu: &Gpu, target: Target) -> Result<Self> {
        let mut s = Self { gpu: gpu.clone(), target, monitor: None, copy: None, showing_since: None, try_again: 0, pointer: false };
        match s.open(s.handle()) {
            Ok(m) => s.monitor = Some(m),
            Err(e) if passing(&e) => {}
            Err(e) => return Err(e),
        }
        Ok(s)
    }

    fn handle(&self) -> HMONITOR {
        match &self.target {
            Target::Window(h) => unsafe { MonitorFromWindow(HWND(*h as _), MONITOR_DEFAULTTONEAREST) },
            Target::Monitor(m) => HMONITOR(m.handle as _),
            Target::Device { .. } => HMONITOR::default(),
        }
    }

    /// The part of the desktop to record, if it's really what's showing. All of a monitor always is.
    fn visible(&self) -> Option<RECT> {
        match &self.target {
            Target::Window(h) => client_area(HWND(*h as _)).filter(|c| showing(HWND(*h as _), c)),
            Target::Monitor(m) => m.area_now(),
            Target::Device { .. } => None,
        }
    }

    fn open(&self, handle: HMONITOR) -> Result<Output> {
        unsafe {
            let adapter = self.gpu.device.cast::<IDXGIDevice>()?.GetAdapter()?;
            for i in 0.. {
                let out = adapter.EnumOutputs(i)?;
                let d = out.GetDesc()?;
                if d.Monitor != handle {
                    continue;
                }
                if d.Rotation != DXGI_MODE_ROTATION_IDENTITY && d.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
                    return Err(DXGI_ERROR_UNSUPPORTED.into());
                }
                return Ok(Output { dup: out.cast::<IDXGIOutput1>()?.DuplicateOutput(&self.gpu.device)?, handle, area: d.DesktopCoordinates });
            }
        }
        Err(DXGI_ERROR_NOT_FOUND.into())
    }

    /// The newest picture, or `None` if there isn't one or something else covers the game.
    fn latest(&mut self) -> Result<Option<Frame>> {
        let Some(client) = self.visible() else {
            self.showing_since = None;
            return Ok(None);
        };
        let since = *self.showing_since.get_or_insert(now());
        let here = self.handle();
        if self.monitor.as_ref().is_some_and(|m| m.handle != here) {
            self.monitor = None;
        }
        if self.monitor.is_none() {
            if now() < self.try_again {
                return Ok(None);
            }
            self.try_again = now() + 2_500_000;
            match self.open(here) {
                Ok(m) => self.monitor = Some(m),
                Err(e) if passing(&e) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        let m = self.monitor.as_ref().unwrap();
        let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        match unsafe { m.dup.AcquireNextFrame(0, &mut info, &mut res) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            // The screen changed mode, as games do when they go fullscreen. Start again.
            Err(_) => {
                self.monitor = None;
                self.try_again = 0;
                return Ok(None);
            }
        }
        if info.LastMouseUpdateTime != 0 {
            self.pointer = info.PointerPosition.Visible.as_bool();
        }
        // A picture from before the game came to the front could still show the desktop.
        let ours = matches!(self.target, Target::Monitor(_)) || info.LastPresentTime != 0 && from_counter(info.LastPresentTime) > since + SETTLE;
        // From here on, dropping `lent` hands the picture back to Windows.
        let (area, lent) = (m.area, Lent(Some(m.dup.clone())));
        // It may have been covered a moment ago.
        if self.visible().is_none() {
            self.showing_since = None;
            return Ok(None);
        }
        let Some(res) = res.filter(|_| ours) else { return Ok(None) };
        let crop = overlap(&client, &area);
        let crop = RECT { left: crop.left - area.left, top: crop.top - area.top, right: crop.right - area.left, bottom: crop.bottom - area.top };
        if crop.right - crop.left < 16 || crop.bottom - crop.top < 16 {
            return Ok(None);
        }
        let pointer = if self.pointer { pointer_over(&client) } else { None };
        let screen: ID3D11Texture2D = res.cast()?;
        let mut d = D3D11_TEXTURE2D_DESC::default();
        unsafe { screen.GetDesc(&mut d) };
        // Use Windows' own picture as it is when possible. Copying costs the game time on the graphics card.
        if pointer.is_none() && d.BindFlags & D3D11_BIND_RENDER_TARGET.0 as u32 != 0 {
            return Ok(Some(Frame::monitor(screen, crop, lent.keep())));
        }
        let copy = self.keep(&screen)?;
        if let Some((icon, at)) = pointer {
            draw_pointer(&copy, icon, POINT { x: at.x - area.left, y: at.y - area.top });
        }
        Ok(Some(Frame::monitor(copy, crop, None)))
    }

    /// Copies the whole picture, from the graphics card to the graphics card.
    fn keep(&mut self, src: &ID3D11Texture2D) -> Result<ID3D11Texture2D> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            if self.copy.as_ref().map(|c| c.1) != Some((d.Width, d.Height)) {
                d.Usage = D3D11_USAGE_DEFAULT;
                d.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
                d.CPUAccessFlags = 0;
                d.MiscFlags = if d.Format == DXGI_FORMAT_B8G8R8A8_UNORM { D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32 } else { 0 };
                let mut t = None;
                self.gpu.device.CreateTexture2D(&d, None, Some(&mut t))?;
                self.copy = t.map(|t| (t, (d.Width, d.Height)));
            }
            let copy = self.copy.as_ref().unwrap().0.clone();
            self.gpu.ctx.CopyResource(&copy, src);
            Ok(copy)
        }
    }
}

/// Trouble that goes away by itself: a mode change, a lock screen, a password prompt.
fn passing(e: &windows::core::Error) -> bool {
    [E_ACCESSDENIED, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_MODE_CHANGE_IN_PROGRESS, DXGI_ERROR_SESSION_DISCONNECTED].contains(&e.code())
}

fn overlap(a: &RECT, b: &RECT) -> RECT {
    let (left, top) = (a.left.max(b.left), a.top.max(b.top));
    RECT { left, top, right: a.right.min(b.right).max(left), bottom: a.bottom.min(b.bottom).max(top) }
}

fn client_area(h: HWND) -> Option<RECT> {
    let (mut r, mut p) = (RECT::default(), POINT::default());
    unsafe {
        if IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() || GetClientRect(h, &mut r).is_err() || !ClientToScreen(h, &mut p).as_bool() {
            return None;
        }
    }
    Some(RECT { left: p.x, top: p.y, right: p.x + r.right, bottom: p.y + r.bottom })
}

/// Whether the game is really what's on that part of the screen: it's in front, or nothing covers it,
/// such as when you click something on another monitor.
fn showing(game: HWND, area: &RECT) -> bool {
    unsafe {
        let front = GetForegroundWindow();
        if front == game {
            return true;
        }
        let mut h = game;
        for _ in 0..1000 {
            let Ok(above) = GetWindow(h, GW_HWNDPREV) else { return true };
            h = above;
            if covers(h, area) {
                return false;
            }
        }
        false
    }
}

fn covers(h: HWND, area: &RECT) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 {
            return false;
        }
        let (mut cloaked, mut r) = (0u32, RECT::default());
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        if cloaked != 0 || GetWindowRect(h, &mut r).is_err() {
            return false;
        }
        let o = overlap(&r, area);
        o.right > o.left && o.bottom > o.top
    }
}

/// The mouse pointer and where its picture goes, if it's showing over the game.
fn pointer_over(client: &RECT) -> Option<(HICON, POINT)> {
    unsafe {
        let mut c = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut c).ok()?;
        let p = c.ptScreenPos;
        if c.flags != CURSOR_SHOWING || p.x < client.left || p.x >= client.right || p.y < client.top || p.y >= client.bottom {
            return None;
        }
        let (icon, mut i) = (HICON(c.hCursor.0), ICONINFO::default());
        GetIconInfo(icon, &mut i).ok()?;
        let _ = DeleteObject(i.hbmMask.into());
        let _ = DeleteObject(i.hbmColor.into());
        Some((icon, POINT { x: p.x - i.xHotspot as i32, y: p.y - i.yHotspot as i32 }))
    }
}

/// Windows leaves the pointer out of the picture, so put it back.
fn draw_pointer(t: &ID3D11Texture2D, icon: HICON, at: POINT) {
    unsafe {
        let Ok(s) = t.cast::<IDXGISurface1>() else { return };
        if let Ok(dc) = s.GetDC(false) {
            let _ = DrawIconEx(dc, at.x, at.y, icon, 0, 0, 0, None, DI_NORMAL);
            let _ = s.ReleaseDC(None);
        }
    }
}

/// A picture on loan from Windows. It must go back before asking for the next one.
struct Lent(Option<IDXGIOutputDuplication>);

impl Lent {
    fn keep(mut self) -> Option<IDXGIOutputDuplication> {
        self.0.take()
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        if let Some(d) = &self.0 {
            let _ = unsafe { d.ReleaseFrame() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlap_is_never_inside_out() {
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        assert_eq!(overlap(&r(0, 0, 100, 100), &r(50, 50, 200, 200)), r(50, 50, 100, 100));
        let none = overlap(&r(0, 0, 10, 10), &r(50, 50, 60, 60));
        assert!(none.right <= none.left && none.bottom <= none.top);
    }
}
