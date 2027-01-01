//! Windows Graphics Capture: the same system feature Snipping Tool uses. The game is never touched.
use super::d3d::Gpu;
use super::screen::Target;
use windows::core::{Interface, Result};
use windows::Foundation::TimeSpan;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIOutputDuplication};
use windows::Win32::Graphics::Gdi::{ClientToScreen, HMONITOR};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

/// What Windows does about the yellow outline it draws around anything being captured.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outline {
    Hidden,
    /// Windows 10 has no way to hide it, so `screen` is used there instead.
    Windows10,
    /// Turned off in Windows' privacy settings.
    Blocked,
}

/// Asks Windows for permission to leave the outline out. Without it, Windows may ignore `SetIsBorderRequired` and not say so.
pub fn hide_outline() -> Outline {
    if super::windows_10() {
        return Outline::Windows10;
    }
    match GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|a| a.join()) {
        Ok(AppCapabilityAccessStatus::Allowed) => Outline::Hidden,
        _ => Outline::Blocked,
    }
}

pub struct WindowCapture {
    checked: std::time::Instant,
    /// `None` when it's a whole monitor.
    hwnd: Option<HWND>,
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
}

pub struct Frame {
    _frame: Option<Direct3D11CaptureFrame>,
    lent: Option<IDXGIOutputDuplication>,
    pub texture: ID3D11Texture2D,
    pub crop: RECT,
    /// Which picture inside the texture. Video from a card comes in sets.
    pub slice: u32,
    _card: Option<super::device::Picture>,
}

impl Frame {
    /// A picture of the monitor. If Windows lent it, it's handed back once used.
    pub fn monitor(texture: ID3D11Texture2D, crop: RECT, lent: Option<IDXGIOutputDuplication>) -> Self {
        Self { _frame: None, lent, texture, crop, slice: 0, _card: None }
    }

    /// A picture from a capture card or camera.
    pub fn card(p: super::device::Picture) -> Self {
        Self { _frame: None, lent: None, texture: p.texture.clone(), crop: p.area(), slice: p.slice, _card: Some(p) }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let _ = self._frame.as_ref().map(|f| f.Close());
        let _ = self.lent.as_ref().map(|d| unsafe { d.ReleaseFrame() });
    }
}

impl WindowCapture {
    pub fn new(gpu: &Gpu, target: &Target, fps: u32) -> Result<Self> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let (item, hwnd): (GraphicsCaptureItem, _) = unsafe {
            match target {
                Target::Window(h) => (interop.CreateForWindow(HWND(*h as _))?, Some(HWND(*h as _))),
                Target::Monitor(m) => (interop.CreateForMonitor(HMONITOR(m.handle as _))?, None),
                Target::Device { .. } => return Err(windows::Win32::Foundation::E_INVALIDARG.into()),
            }
        };
        let device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&gpu.device.cast::<IDXGIDevice>()?)? }.cast()?;
        let size = item.Size()?;
        let size = SizeInt32 { Width: size.Width.max(2), Height: size.Height.max(2) };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        // Not every Windows version has these; capture works without them.
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(true);
        // Ask only for the frames we keep, so a 240 Hz game costs no more than a 60 Hz one.
        let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000_000 / fps as i64 - 10_000 });
        session.StartCapture()?;
        Ok(Self { checked: std::time::Instant::now(), hwnd, device, pool, session, size })
    }

    /// The newest picture since last time, if there is one.
    pub fn latest(&mut self) -> Result<Option<Frame>> {
        // Going in and out of exclusive fullscreen can bring the outline back, so keep it off.
        if self.checked.elapsed().as_secs() >= 2 {
            self.checked = std::time::Instant::now();
            let _ = self.session.SetIsBorderRequired(false);
        }
        let mut last: Option<Direct3D11CaptureFrame> = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            if let Some(old) = last.replace(f) {
                let _ = old.Close();
            }
        }
        let Some(frame) = last else { return Ok(None) };
        let content = frame.ContentSize()?;
        if content != self.size && content.Width > 1 && content.Height > 1 {
            // Resized: this picture is still the old size, the next one will be right.
            let _ = frame.Close();
            self.size = content;
            self.pool.Recreate(&self.device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, content)?;
            return Ok(None);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let texture = unsafe { access.GetInterface::<ID3D11Texture2D>()? };
        Ok(Some(Frame { _frame: Some(frame), lent: None, texture, crop: self.client_area(), slice: 0, _card: None }))
    }

    /// Leaves the title bar and borders out for windowed games.
    fn client_area(&self) -> RECT {
        let full = RECT { left: 0, top: 0, right: self.size.Width, bottom: self.size.Height };
        let Some(hwnd) = self.hwnd else { return full };
        unsafe {
            let (mut frame, mut client, mut origin) = (RECT::default(), RECT::default(), POINT::default());
            if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut frame as *mut RECT).cast(), size_of::<RECT>() as u32).is_err()
                || GetClientRect(hwnd, &mut client).is_err()
                || !ClientToScreen(hwnd, &mut origin).as_bool()
            {
                return full;
            }
            let (x, y) = (origin.x - frame.left, origin.y - frame.top);
            let r = RECT { left: x.max(0), top: y.max(0), right: (x + client.right).min(full.right), bottom: (y + client.bottom).min(full.bottom) };
            if r.right - r.left < 16 || r.bottom - r.top < 16 { full } else { r }
        }
    }
}

impl Drop for WindowCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
