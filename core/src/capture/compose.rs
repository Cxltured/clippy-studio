//! Puts other sources on top of the main picture. Each one is scaled into its own small picture only when it changes, and that is
//! copied onto the frame, or blended onto it if something behind it should show. It all stays on the graphics card, and with no sources nothing here runs.
use super::d3d::{Gpu, Scaler};
use super::device::{self, Device, Want};
use super::hold::Line;
use super::screen::Target;
use super::wgc::WindowCapture;
use super::{init_thread, monitors};
use crate::detect::watch;
use crate::ring::SECOND;
use crate::settings::{Blend, Feed, Layer};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{Interface, Result, HSTRING};
use windows::Win32::Foundation::{GENERIC_READ, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Where Clippy keeps its own copies of images.
pub fn set_folder(p: &Path) {
    let _ = FOLDER.set(p.into());
}

pub fn image_path(file: &str) -> PathBuf {
    FOLDER.get().cloned().unwrap_or_default().join(file)
}

/// An open window that fits: the same program, and the same title if there is one.
pub fn find_window(exe: &str, title: &str) -> Option<watch::AppInfo> {
    let mut all: Vec<_> = watch::windows().into_iter().filter(|w| w.exe == exe).collect();
    let i = all.iter().position(|w| w.title == title).unwrap_or(0);
    (!all.is_empty()).then(|| all.swap_remove(i))
}

/// What the recorder was asked to put on top, and what it has to say about it.
#[derive(Default)]
pub struct Wanted {
    version: AtomicU64,
    /// Each with how long it's held back, in ms.
    layers: Mutex<Vec<(Layer, u32)>>,
    trouble: Mutex<Vec<String>>,
}

impl Wanted {
    pub fn set(&self, all: &[Layer], holds: &[u32]) {
        let on: Vec<_> = all.iter().cloned().zip(holds.iter().copied()).filter(|l| l.0.on).collect();
        let mut now = self.layers.lock().unwrap();
        if *now != on {
            *now = on;
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    pub fn trouble(&self) -> Vec<String> {
        self.trouble.lock().unwrap().clone()
    }
}

/// Where a layer goes, in whole even pixels as video needs, and always inside the frame.
pub fn place(l: &Layer, (w, h): (u32, u32)) -> RECT {
    let even = |v: f64, most: u32| ((v * most as f64 / 2.0).round() as i32 * 2).clamp(0, most as i32);
    let (left, top) = (even(l.x, w).min(w as i32 - 16), even(l.y, h).min(h as i32 - 16));
    let (right, bottom) = (even(l.x + l.w, w).max(left + 16), even(l.y + l.h, h).max(top + 16));
    RECT { left, top, right: right.min(w as i32), bottom: bottom.min(h as i32) }
}

/// The middle part of `src` that has the shape of `to`, so a box is filled without stretching.
pub fn cover(src: RECT, to: (u32, u32)) -> RECT {
    let (w, h) = ((src.right - src.left).max(2) as i64, (src.bottom - src.top).max(2) as i64);
    let (tw, th) = (to.0.max(1) as i64, to.1.max(1) as i64);
    let (cw, ch) = if w * th > h * tw { (h * tw / th, h) } else { (w, w * th / tw) };
    let (cw, ch) = ((cw & !1).max(2), (ch & !1).max(2));
    let (x, y) = (((w - cw) / 2) & !1, ((h - ch) / 2) & !1);
    RECT { left: src.left + x as i32, top: src.top + y as i32, right: src.left + (x + cw) as i32, bottom: src.top + (y + ch) as i32 }
}

enum From {
    Device(Arc<Device>, u64),
    Window(Arc<Finder>),
    Image(Arc<Still>),
}

/// A source's picture at the size it's shown.
struct Tile {
    texture: ID3D11Texture2D,
    /// For the painter, if it has to be blended instead of copied.
    view: Option<ID3D11ShaderResourceView>,
}

impl Tile {
    fn new(gpu: &Gpu, (w, h): (u32, u32), plain: bool) -> Result<Self> {
        if plain {
            return Ok(Self { texture: gpu.texture(w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?, view: None });
        }
        let texture = gpu.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)?;
        let mut view = None;
        unsafe { gpu.device.CreateShaderResourceView(&texture, None, Some(&mut view))? };
        Ok(Self { texture, view })
    }
}

struct Drawn {
    layer: Layer,
    at: RECT,
    from: From,
    scaler: Option<Scaler>,
    tile: Option<Tile>,
    /// Newer pictures, while another source that runs late catches up.
    line: Line<Tile>,
    hold: i64,
    /// The tile has a picture in it, or the image has loaded.
    ready: bool,
    broken: Option<String>,
}

impl Drop for Drawn {
    fn drop(&mut self) {
        if let From::Window(f) = &self.from {
            f.signal(|s| s.stop = true);
        }
    }
}

pub struct Composer {
    gpu: Arc<Gpu>,
    size: (u32, u32),
    fps: u32,
    wanted: Arc<Wanted>,
    version: u64,
    drawn: Vec<Drawn>,
    painter: Option<Painter>,
    checked: Option<Instant>,
}

impl Composer {
    pub fn new(gpu: Arc<Gpu>, size: (u32, u32), fps: u32, wanted: Arc<Wanted>) -> Self {
        Self { gpu, size, fps, wanted, version: 0, drawn: vec![], painter: None, checked: None }
    }

    pub fn active(&self) -> bool {
        !self.drawn.is_empty()
    }

    /// Takes in changes from the Sources screen. True if there were any.
    pub fn sync(&mut self) -> bool {
        let v = self.wanted.version.load(Ordering::Acquire);
        if v == self.version {
            return false;
        }
        self.version = v;
        let list = self.wanted.layers.lock().unwrap().clone();
        let mut old = std::mem::take(&mut self.drawn);
        for (layer, hold) in list {
            let hold = hold as i64 * SECOND / 1000;
            let at = place(&layer, self.size);
            let d = match old.iter().position(|d| d.layer.key == layer.key && d.layer.input.feed == layer.input.feed) {
                Some(i) => {
                    let mut d = old.remove(i);
                    if size(&d.at) != size(&at) || d.layer.blend.is_plain() != layer.blend.is_plain() {
                        d.resized(self.want(&at));
                    }
                    (d.layer, d.at, d.hold) = (layer, at, hold);
                    d
                }
                None => Drawn { from: self.start(&layer.input.feed, &at), layer, at, scaler: None, tile: None, line: Line::default(), hold, ready: false, broken: None },
            };
            self.drawn.push(d);
        }
        self.checked = None;
        if self.drawn.is_empty() {
            self.painter = None;
            self.wanted.trouble.lock().unwrap().clear();
        }
        true
    }

    /// A small box doesn't need a camera's biggest picture.
    fn want(&self, at: &RECT) -> Want {
        Want { height: if size(at).1 <= 720 { 720 } else { self.size.1 }, fps: self.fps }
    }

    fn start(&self, feed: &Feed, at: &RECT) -> From {
        match feed {
            Feed::Device { id, name } => From::Device(device::open(id, name, Some(self.want(at))), 0),
            Feed::Image { file, .. } => From::Image(Still::load(self.gpu.clone(), image_path(file))),
            f => From::Window(Finder::start(self.gpu.clone(), f.clone(), self.fps)),
        }
    }

    /// Fetches new pictures for the frame at `now`. True if it has to be put together again.
    pub fn update(&mut self, now: i64) -> bool {
        let half = SECOND / self.fps as i64 / 2;
        let mut new = false;
        for d in &mut self.drawn {
            if d.broken.is_none() {
                match d.update(&self.gpu, now, half) {
                    Ok(n) => new |= n,
                    // One bad source must never cost someone their clip.
                    Err(e) => {
                        d.broken = Some(format!("{} can't be shown. {}", d.layer.input.feed.name(), super::session::friendly(&e)));
                        new |= std::mem::take(&mut d.ready);
                    }
                }
            }
        }
        if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
            self.checked = Some(Instant::now());
            let trouble: Vec<String> = self.drawn.iter().filter_map(Drawn::trouble).collect();
            // Something unplugged leaves the frame rather than freezing in it.
            for d in &mut self.drawn {
                let gone = match &d.from {
                    From::Device(dev, _) => dev.trouble().is_some_and(|t| t.1 > Duration::from_secs(3)),
                    From::Window(f) => f.signals.lock().unwrap().lost,
                    From::Image(_) => false,
                };
                if gone {
                    d.line.clear();
                    new |= std::mem::take(&mut d.ready);
                }
            }
            *self.wanted.trouble.lock().unwrap() = trouble;
        }
        new
    }

    /// Builds the finished frame in `to` from the clean main picture.
    pub fn draw(&mut self, base: &ID3D11Texture2D, to: &ID3D11Texture2D) -> Result<()> {
        unsafe { self.gpu.ctx.CopyResource(to, base) };
        for d in &self.drawn {
            if !d.ready {
                continue;
            }
            let (view, solid) = match &d.from {
                From::Image(s) => (s.0.get().and_then(|i| i.as_ref().ok()).map(|i| &i.0), false),
                _ => (d.tile.as_ref().and_then(|t| t.view.as_ref()), true),
            };
            if let Some(view) = view {
                if self.painter.is_none() {
                    self.painter = Some(unsafe { Painter::new(&self.gpu)? });
                }
                unsafe { self.painter.as_mut().unwrap().paint(&self.gpu, view, &Mix::new(&d.layer.blend, solid), to, &d.at)? };
            } else if let Some(t) = &d.tile {
                unsafe { self.gpu.ctx.CopySubresourceRegion(to, 0, d.at.left as u32, d.at.top as u32, 0, &t.texture, 0, None) };
            }
        }
        Ok(())
    }
}

fn size(r: &RECT) -> (u32, u32) {
    ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
}

impl Drawn {
    fn resized(&mut self, want: Want) {
        if matches!(self.from, From::Image(_)) {
            return;
        }
        (self.scaler, self.tile, self.ready) = (None, None, false);
        self.line.clear();
        match &mut self.from {
            From::Device(d, seen) => {
                *seen = 0;
                if let Feed::Device { id, name } = &self.layer.input.feed {
                    *d = device::open(id, name, Some(want));
                }
            }
            // A window only sends a picture when it changes, so ask for the first one again.
            From::Window(f) => f.signal(|s| s.again = true),
            From::Image(_) => {}
        }
    }

    /// True if it looks different from before. `half` is half the time one frame lasts.
    fn update(&mut self, gpu: &Gpu, now: i64, half: i64) -> Result<bool> {
        let mut new = false;
        match &mut self.from {
            From::Image(s) => {
                new = !self.ready && matches!(s.0.get(), Some(Ok(_)));
                self.ready |= new;
                return Ok(new);
            }
            From::Device(d, seen) => {
                if let Some(p) = d.latest(seen) {
                    new = self.take(gpu, &p.texture, p.slice, p.area(), now)?;
                }
            }
            From::Window(f) => {
                let f = f.clone();
                // The finder only holds this for a moment, while it swaps in a new window. Try next time instead of waiting.
                let slot = f.slot.try_lock();
                if let Some(p) = slot.ok().and_then(|mut s| s.as_mut().map(|c| c.0.latest())).transpose()?.flatten() {
                    new = self.take(gpu, &p.texture, 0, p.crop, now)?;
                }
            }
        }
        if let Some(t) = self.line.due(now + half, self.hold) {
            if let Some(old) = self.tile.replace(t) {
                self.line.give_back(old);
            }
            (self.ready, new) = (true, true);
        }
        Ok(new)
    }

    /// Scales a new picture to size. True if it shows straight away.
    fn take(&mut self, gpu: &Gpu, from: &ID3D11Texture2D, slice: u32, area: RECT, now: i64) -> Result<bool> {
        let (to, plain) = (size(&self.at), self.layer.blend.is_plain());
        if self.scaler.is_none() {
            self.scaler = Some(if plain { Scaler::filling(gpu, to)? } else { Scaler::colours(gpu, to)? });
        }
        let used = if self.hold > 0 { self.line.spare() } else { self.tile.take() };
        let tile = match used {
            Some(t) => t,
            None => Tile::new(gpu, to, plain).or_else(|e| self.line.oldest().ok_or(e))?,
        };
        self.scaler.as_mut().unwrap().blit(from, slice, cover(area, to), &tile.texture)?;
        if self.hold > 0 {
            self.line.push(now, tile);
            return Ok(false);
        }
        self.line.clear();
        (self.tile, self.ready) = (Some(tile), true);
        Ok(true)
    }

    fn trouble(&self) -> Option<String> {
        self.broken.clone().or_else(|| match &self.from {
            From::Device(d, _) => d.trouble().filter(|t| t.1 > Duration::from_secs(1)).map(|t| t.0),
            From::Window(f) => f.signals.lock().unwrap().lost.then(|| f.feed.missing()),
            From::Image(s) => matches!(s.0.get(), Some(Err(_))).then(|| format!("The image {} can't be read.", self.layer.input.feed.name())),
        })
    }
}

/// What the shader needs to know about a layer. Laid out as `Mix` in overlay.hlsl, and the same sums as `cutOut` in
/// ui/cutout.js, which shows it on the Sources screen.
#[repr(C)]
#[derive(Debug, PartialEq)]
struct Mix {
    key: [f32; 3],
    /// Differences in colour up to here are background, and it fades in over `soft` after that.
    reach: f32,
    soft: f32,
    /// How much a difference in brightness counts. Little for a real green screen, whose shadows are background too.
    luma: f32,
    strength: f32,
    /// 1 if the picture itself has no see-through parts.
    solid: f32,
}

impl Mix {
    fn new(b: &Blend, solid: bool) -> Self {
        let m = Self { key: [0.0; 3], reach: -1.0, soft: 1.0, luma: 0.0, strength: 1.0 - b.clear as f32 / 100.0, solid: solid as u32 as f32 };
        let Some(key) = b.colour() else { return m };
        let dot = |k: [f32; 3]| k.iter().zip(key).map(|(a, b)| a * b).sum::<f32>();
        // Only greens and blues are used as screens.
        let red = dot([0.5, -0.4542, -0.0458]);
        let colourful = if red < 0.0 { dot([-0.1146, -0.3854, 0.5]).hypot(red) } else { 0.0 };
        Self { key, reach: b.cut_reach as f32 / 200.0, soft: (b.cut_soft as f32 / 200.0).max(0.01), luma: 1.0 - 0.9 * (colourful / 0.15).min(1.0), ..m }
    }
}

struct Held(WindowCapture);
// Windows Graphics Capture objects made free-threaded may be used from any thread, one at a time.
unsafe impl Send for Held {}

#[derive(Default)]
struct Signals {
    stop: bool,
    again: bool,
    lost: bool,
}

/// Looks for a window or monitor on its own thread, and again after it closes, so the recorder never waits.
struct Finder {
    feed: Feed,
    slot: Mutex<Option<Held>>,
    signals: Mutex<Signals>,
    bell: Condvar,
}

impl Finder {
    fn start(gpu: Arc<Gpu>, feed: Feed, fps: u32) -> Arc<Self> {
        let f = Arc::new(Self { feed, slot: Mutex::new(None), signals: Mutex::default(), bell: Condvar::new() });
        let me = f.clone();
        let _ = std::thread::Builder::new().name("clippy-finder".into()).spawn(move || {
            init_thread();
            let mut target: Option<Target> = None;
            loop {
                let again = {
                    let mut s = me.signals.lock().unwrap();
                    if s.stop {
                        break;
                    }
                    std::mem::take(&mut s.again)
                };
                let alive = target.as_ref().is_some_and(|t| match t {
                    Target::Window(h) => watch::window_exists(*h),
                    Target::Monitor(m) => m.area_now().is_some(),
                    Target::Device { .. } => false,
                });
                if !alive || again {
                    target = None;
                    let found = me.find();
                    let c = found.as_ref().and_then(|t| WindowCapture::new(&gpu, t, fps).ok());
                    if c.is_some() {
                        target = found;
                    }
                    *me.slot.lock().unwrap() = c.map(Held);
                }
                let mut s = me.signals.lock().unwrap();
                s.lost = target.is_none();
                drop(me.bell.wait_timeout_while(s, Duration::from_secs(2), |s| !s.stop && !s.again));
            }
            *me.slot.lock().unwrap() = None;
        });
        f
    }

    fn signal(&self, f: impl FnOnce(&mut Signals)) {
        f(&mut self.signals.lock().unwrap());
        self.bell.notify_all();
    }

    fn find(&self) -> Option<Target> {
        match &self.feed {
            Feed::Window { exe, title } => find_window(exe, title).map(|w| Target::Window(w.hwnd)),
            Feed::Monitor { id, .. } => monitors::all().into_iter().find(|m| m.id == *id).map(Target::Monitor),
            _ => None,
        }
    }
}

struct Image(ID3D11ShaderResourceView);
unsafe impl Send for Image {}
unsafe impl Sync for Image {}

/// An image, read once on its own thread.
struct Still(OnceLock<std::result::Result<Image, ()>>);

impl Still {
    fn load(gpu: Arc<Gpu>, path: PathBuf) -> Arc<Self> {
        let s = Arc::new(Self(OnceLock::new()));
        let me = s.clone();
        std::thread::spawn(move || {
            init_thread();
            let _ = me.0.set(unsafe { upload(&gpu, &path) }.map(Image).map_err(|_| ()));
        });
        s
    }
}

/// An image's size and its pixels as BGRA, already multiplied by how solid they are. Huge ones are shrunk to at most 4K.
pub unsafe fn read_image(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)?;
    let frame = factory.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
    let (mut w, mut h) = (0, 0);
    frame.GetSize(&mut w, &mut h)?;
    let k = (3840.0 / w.max(1) as f64).min(2160.0 / h.max(1) as f64).min(1.0);
    let (w, h) = (((w as f64 * k) as u32).max(1), ((h as f64 * k) as u32).max(1));
    let c = factory.CreateFormatConverter()?;
    c.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let s = factory.CreateBitmapScaler()?;
    s.Initialize(&c, w, h, WICBitmapInterpolationModeFant)?;
    let mut px = vec![0u8; w as usize * h as usize * 4];
    s.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
    Ok((w, h, px))
}

unsafe fn upload(gpu: &Gpu, path: &Path) -> Result<ID3D11ShaderResourceView> {
    let (w, h, px) = read_image(path)?;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        // All the smaller sizes too, so a big logo stays clean in a small box.
        MipLevels: 0,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
        MiscFlags: D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32,
        ..Default::default()
    };
    let (mut t, mut v) = (None, None);
    gpu.device.CreateTexture2D(&desc, None, Some(&mut t))?;
    let t = t.unwrap();
    gpu.ctx.UpdateSubresource(&t, 0, None, px.as_ptr().cast(), w * 4, 0);
    gpu.device.CreateShaderResourceView(&t, None, Some(&mut v))?;
    let v = v.unwrap();
    gpu.ctx.GenerateMips(&v);
    Ok(v)
}

/// Blends pictures, which video hardware can't do reliably.
struct Painter {
    lock: ID3D11Multithread,
    vs: ID3D11VertexShader,
    y: ID3D11PixelShader,
    uv: ID3D11PixelShader,
    blend: ID3D11BlendState,
    smooth: ID3D11SamplerState,
    mix: ID3D11Buffer,
    /// For each frame in the encoder's set: its brightness half and its colour half.
    halves: Vec<(ID3D11Texture2D, [ID3D11RenderTargetView; 2])>,
}

impl Painter {
    unsafe fn new(gpu: &Gpu) -> Result<Self> {
        let d = &gpu.device;
        let (mut vs, mut y, mut uv, mut blend, mut smooth) = (None, None, None, None, None);
        d.CreateVertexShader(include_bytes!("overlay_vs.cso"), None, Some(&mut vs))?;
        d.CreatePixelShader(include_bytes!("overlay_y.cso"), None, Some(&mut y))?;
        d.CreatePixelShader(include_bytes!("overlay_uv.cso"), None, Some(&mut uv))?;
        let mut b = D3D11_BLEND_DESC::default();
        b.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        d.CreateBlendState(&b, Some(&mut blend))?;
        let s = D3D11_SAMPLER_DESC { Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR, AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP, MaxLOD: f32::MAX, ..Default::default() };
        d.CreateSamplerState(&s, Some(&mut smooth))?;
        let m = D3D11_BUFFER_DESC { ByteWidth: size_of::<Mix>() as u32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
        let mut mix = None;
        d.CreateBuffer(&m, None, Some(&mut mix))?;
        Ok(Self { mix: mix.unwrap(), lock: gpu.ctx.cast()?, vs: vs.unwrap(), y: y.unwrap(), uv: uv.unwrap(), blend: blend.unwrap(), smooth: smooth.unwrap(), halves: vec![] })
    }

    unsafe fn paint(&mut self, gpu: &Gpu, image: &ID3D11ShaderResourceView, mix: &Mix, to: &ID3D11Texture2D, at: &RECT) -> Result<()> {
        if !self.halves.iter().any(|h| h.0 == *to) {
            let view = |f| {
                let d = D3D11_RENDER_TARGET_VIEW_DESC { Format: f, ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                let mut v = None;
                gpu.device.CreateRenderTargetView(to, Some(&d), Some(&mut v)).map(|_| v.unwrap())
            };
            self.halves.push((to.clone(), [view(DXGI_FORMAT_R8_UNORM)?, view(DXGI_FORMAT_R8G8_UNORM)?]));
        }
        let halves = &self.halves.iter().find(|h| h.0 == *to).unwrap().1;
        let c = &gpu.ctx;
        // Windows' own video code shares this context from other threads.
        self.lock.Enter();
        c.IASetInputLayout(None);
        c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c.VSSetShader(&self.vs, None);
        c.PSSetShaderResources(0, Some(&[Some(image.clone())]));
        c.UpdateSubresource(&self.mix, 0, None, (mix as *const Mix).cast(), 0, 0);
        c.PSSetConstantBuffers(0, Some(&[Some(self.mix.clone())]));
        c.PSSetSamplers(0, Some(&[Some(self.smooth.clone())]));
        c.OMSetBlendState(&self.blend, None, u32::MAX);
        c.RSSetState(None);
        for (view, shader, k) in [(&halves[0], &self.y, 1.0), (&halves[1], &self.uv, 0.5)] {
            c.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: at.left as f32 * k,
                TopLeftY: at.top as f32 * k,
                Width: (at.right - at.left) as f32 * k,
                Height: (at.bottom - at.top) as f32 * k,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.PSSetShader(shader, None);
            c.Draw(3, 0);
        }
        c.OMSetRenderTargets(None, None);
        c.PSSetShaderResources(0, Some(&[None]));
        self.lock.Leave();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Input;

    fn layer(x: f64, y: f64, w: f64, h: f64) -> Layer {
        Layer { key: 1, on: true, x, y, w, h, blend: Blend::default(), input: Input { feed: Feed::Image { file: "a.png".into(), name: "a".into() }, sound: String::new(), volume: 100 } }
    }
    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }

    #[test]
    fn layers_land_on_even_pixels_inside_the_frame() {
        assert_eq!(place(&layer(0.0, 0.0, 1.0, 1.0), (1920, 1080)), r(0, 0, 1920, 1080));
        assert_eq!(place(&layer(0.7, 0.7, 0.3, 0.3), (1920, 1080)), r(1344, 756, 1920, 1080));
        for i in 0..200 {
            let v = i as f64 / 200.0;
            for s in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
                let p = place(&layer(v, 1.0 - v, 0.04, 0.37), s);
                assert!(p.left >= 0 && p.top >= 0 && p.right <= s.0 as i32 && p.bottom <= s.1 as i32, "{p:?}");
                assert!(p.right - p.left >= 16 && p.bottom - p.top >= 16, "{p:?}");
                assert!([p.left, p.top, p.right, p.bottom].iter().all(|n| n % 2 == 0), "{p:?}");
            }
        }
    }

    #[test]
    fn a_box_is_filled_without_stretching() {
        assert_eq!(cover(r(0, 0, 1920, 1080), (480, 270)), r(0, 0, 1920, 1080));
        assert_eq!(cover(r(0, 0, 1920, 1080), (400, 400)), r(420, 0, 1500, 1080), "a square camera");
        assert_eq!(cover(r(0, 0, 1000, 1000), (400, 100)), r(0, 374, 1000, 624));
        assert_eq!(cover(r(8, 30, 808, 630), (800, 600)), r(8, 30, 808, 630), "a window's inside");
        let tiny = cover(r(0, 0, 0, 0), (0, 0));
        assert!(tiny.right > tiny.left && tiny.bottom > tiny.top);
    }

    #[test]
    fn shadows_count_for_grey_but_not_for_a_green_screen() {
        let mix = |cut: &str| Mix::new(&Blend { clear: 25, cut: cut.into(), cut_reach: 20, cut_soft: 0 }, true);
        let (none, green, screen, blue, white, black, logo) = (mix(""), mix("#00ff00"), mix("#3ca046"), mix("#2850b4"), mix("#ffffff"), mix("#000000"), mix("#782040"));
        assert!(none.reach < 0.0 && none.strength == 0.75, "nothing is close enough to leave out");
        assert!([&green, &screen, &blue].iter().all(|m| m.luma < 0.11), "{green:?} {screen:?} {blue:?}");
        assert!([&white, &black, &logo].iter().all(|m| m.luma > 0.99), "{white:?} {black:?} {logo:?}");
        assert!((green.reach - 0.1).abs() < 1e-6 && green.soft == 0.01);
    }

    #[test]
    fn only_real_changes_reach_the_recorder() {
        let w = Wanted::default();
        let mut off = layer(0.0, 0.0, 0.5, 0.5);
        off.on = false;
        w.set(&[off.clone()], &[0]);
        assert_eq!(w.version.load(Ordering::Relaxed), 0);
        off.on = true;
        w.set(&[off.clone()], &[0]);
        w.set(&[off.clone()], &[0]);
        assert_eq!(w.version.load(Ordering::Relaxed), 1);
        w.set(&[off], &[20]);
        assert_eq!(w.version.load(Ordering::Relaxed), 2, "a new delay counts");
    }
}
