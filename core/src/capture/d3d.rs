use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex, Weak};
use windows::core::{Interface, Result};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};

#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub manager: IMFDXGIDeviceManager,
}

// Made with multithread protection, and Direct3D 11 devices are free-threaded.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

static SHARED: Mutex<Weak<Gpu>> = Mutex::new(Weak::new());

impl Gpu {
    /// The one the recorder, cameras and cards share while any of them is running. Pictures can't pass between two.
    pub fn shared() -> Result<Arc<Self>> {
        let mut s = SHARED.lock().unwrap();
        // After a driver update or crash the old one never works again.
        if let Some(g) = s.upgrade().filter(|g| unsafe { g.device.GetDeviceRemovedReason() }.is_ok()) {
            return Ok(g);
        }
        let g = Arc::new(Self::new()?);
        *s = Arc::downgrade(&g);
        Ok(g)
    }

    pub fn new() -> Result<Self> {
        unsafe {
            let (mut device, mut ctx) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let (device, ctx) = (device.unwrap(), ctx.unwrap());
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&device, token)?;
            Ok(Self { device, ctx, manager })
        }
    }

    pub fn texture(&self, w: u32, h: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind.0 as u32,
            ..Default::default()
        };
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut t))? };
        Ok(t.unwrap())
    }
}

/// Fit `src` inside `dst` without stretching. Even numbers only, as video needs.
pub fn letterbox(src: (u32, u32), dst: (u32, u32)) -> RECT {
    let (sw, sh, dw, dh) = (src.0.max(1) as u64, src.1.max(1) as u64, dst.0 as u64, dst.1 as u64);
    let (w, h) = if sw * dh > sh * dw { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
    let (w, h) = ((w & !1).max(2), (h & !1).max(2));
    let (x, y) = (((dw - w) / 2) & !1, ((dh - h) / 2) & !1);
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

/// Scales a picture on the GPU's video unit, and converts it to NV12 unless it's asked for plain colours.
pub struct Scaler {
    video: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    out: (u32, u32),
    fill: bool,
    rgb: bool,
    current: Option<((u32, u32), ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor)>,
}

impl Scaler {
    pub fn new(gpu: &Gpu, out: (u32, u32)) -> Result<Self> {
        Ok(Self { video: gpu.device.cast()?, vctx: gpu.ctx.cast()?, out, fill: false, rgb: false, current: None })
    }

    /// Fills `out` completely instead of leaving bars. Give it a crop of the right shape.
    pub fn filling(gpu: &Gpu, out: (u32, u32)) -> Result<Self> {
        Ok(Self { fill: true, ..Self::new(gpu, out)? })
    }

    /// The same, but into BGRA, for a shader to work with.
    pub fn colours(gpu: &Gpu, out: (u32, u32)) -> Result<Self> {
        Ok(Self { rgb: true, ..Self::filling(gpu, out)? })
    }

    /// `crop` is the part of `src` to use. `src` may be BGRA (screen) or NV12 (decoded video).
    pub fn blit(&mut self, src: &ID3D11Texture2D, slice: u32, crop: RECT, dst: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            src.GetDesc(&mut d);
            let size = (d.Width, d.Height);
            if self.current.as_ref().map(|c| c.0) != Some(size) {
                let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                    InputWidth: size.0,
                    InputHeight: size.1,
                    OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                    OutputWidth: self.out.0,
                    OutputHeight: self.out.1,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                };
                let en = self.video.CreateVideoProcessorEnumerator(&desc)?;
                let vp = self.video.CreateVideoProcessor(&en, 0)?;
                let space = |rgb| if rgb { DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 } else { DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709 };
                self.vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
                self.vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
                self.vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, space(d.Format == DXGI_FORMAT_B8G8R8A8_UNORM));
                self.vctx.VideoProcessorSetOutputColorSpace1(&vp, space(self.rgb));
                self.current = Some((size, en, vp));
            }
            let (_, en, vp) = self.current.as_ref().unwrap();

            let crop = RECT {
                left: crop.left.clamp(0, size.0 as i32 - 2),
                top: crop.top.clamp(0, size.1 as i32 - 2),
                right: crop.right.min(size.0 as i32),
                bottom: crop.bottom.min(size.1 as i32),
            };
            let dest = if self.fill { RECT { left: 0, top: 0, right: self.out.0 as i32, bottom: self.out.1 as i32 } } else { letterbox(((crop.right - crop.left).max(2) as u32, (crop.bottom - crop.top).max(2) as u32), self.out) };
            self.vctx.VideoProcessorSetStreamSourceRect(vp, 0, true, Some(&crop));
            self.vctx.VideoProcessorSetStreamDestRect(vp, 0, true, Some(&dest));

            let mut iv = None;
            let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice } },
            };
            self.video.CreateVideoProcessorInputView(src, en, &ivd, Some(&mut iv))?;
            let mut ov = None;
            let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            self.video.CreateVideoProcessorOutputView(dst, en, &ovd, Some(&mut ov))?;

            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(iv), ..Default::default() };
            let r = self.vctx.VideoProcessorBlt(vp, ov.as_ref().unwrap(), 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn letterbox_keeps_shape() {
        assert_eq!(letterbox((1920, 1080), (1920, 1080)), r(0, 0, 1920, 1080));
        assert_eq!(letterbox((2560, 1440), (1280, 720)), r(0, 0, 1280, 720));
        assert_eq!(letterbox((1440, 1080), (1920, 1080)), r(240, 0, 1680, 1080), "4:3 stretched-res players");
        assert_eq!(letterbox((3440, 1440), (1920, 1080)), r(0, 138, 1920, 940), "ultrawide");
        assert_eq!(letterbox((0, 0), (1920, 1080)), r(420, 0, 1500, 1080), "never divides by zero");
    }
}
