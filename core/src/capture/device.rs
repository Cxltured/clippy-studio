//! Capture cards and webcams, read through Media Foundation as Windows' own Camera app does.
//! A device is opened once and shared, so the recorder and the Sources screen can both use it.
use super::d3d::{Gpu, Scaler};
use super::encoder::video_type;
use super::{delay, init_thread, now};
use super::session::friendly;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};
use windows::core::{implement, Error, Interface, Ref, Result, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// A device that sends nothing for this long is opened again.
const STALLED: Duration = Duration::from_secs(8);

/// For the test programs only: a video file that stands in for a capture card.
#[cfg(feature = "fake-device")]
pub static FAKE: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);
#[cfg(feature = "fake-device")]
pub const FAKE_ID: &str = "fake-card";

unsafe fn plugged_in() -> Result<Vec<IMFActivate>> {
    let mut a = None;
    MFCreateAttributes(&mut a, 1)?;
    let a = a.unwrap();
    a.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
    let (mut list, mut n) = (std::ptr::null_mut(), 0);
    MFEnumDeviceSources(&a, &mut list, &mut n)?;
    let found = (0..n as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
    CoTaskMemFree(Some(list as _));
    Ok(found)
}

unsafe fn text(a: &IMFActivate, key: &GUID) -> String {
    let (mut p, mut n) = (PWSTR::null(), 0);
    if a.GetAllocatedString(key, &mut p, &mut n).is_err() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as _));
    s
}

/// (id, name) of every capture card and webcam that is plugged in.
pub fn all() -> Vec<(String, String)> {
    init_thread();
    let name = |a: &IMFActivate| unsafe { (text(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK), text(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)) };
    #[allow(unused_mut)]
    let mut out: Vec<_> = unsafe { plugged_in() }.unwrap_or_default().iter().map(name).filter(|d| !d.0.is_empty()).collect();
    #[cfg(feature = "fake-device")]
    if FAKE.lock().unwrap().as_ref().is_some_and(|f| f.exists()) {
        out.push((FAKE_ID.into(), "Test Capture Card".into()));
    }
    out
}

/// The sound input that belongs to a device, as (id, name). Windows lists the two halves separately and only the names match.
pub fn sound_for(device: &str, inputs: &[(String, String)]) -> Option<(String, String)> {
    let d = device.to_lowercase();
    inputs
        .iter()
        .find(|(_, n)| {
            let n = n.to_lowercase();
            // "Digital Audio Interface (Game Capture HD60 X)"
            let inner = n.split_once('(').map(|(_, r)| r.trim_end_matches(')').trim().to_string()).unwrap_or_default();
            n.contains(&d) || inner.len() > 3 && d.contains(&inner)
        })
        .cloned()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Raw,
    Jpeg,
    /// Already squeezed like a film, or in colours clips can't hold. Only used if there is nothing else.
    Other,
}

#[derive(Clone, Copy, Debug)]
struct Format {
    height: u32,
    fps: u32,
    kind: Kind,
}

/// The format that loses least at the wanted height and frame rate, and wastes least beyond that.
fn choose(all: &[Format], want: Want) -> Option<usize> {
    let plain = all.iter().any(|f| f.kind != Kind::Other);
    (0..all.len()).filter(|&i| !plain || all[i].kind != Kind::Other).max_by_key(|&i| {
        let f = all[i];
        let kept = f.height.min(want.height) as u64 * f.fps.min(want.fps) as u64;
        // `Reverse` so that less is better. Ties go to the first one the device lists.
        (kept, std::cmp::Reverse((f.height.saturating_sub(want.height), f.kind != Kind::Raw, f.fps.saturating_sub(want.fps), i)))
    })
}

unsafe fn format(t: &IMFMediaType) -> Option<Format> {
    let (size, rate) = (t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?, t.GetUINT64(&MF_MT_FRAME_RATE).ok()?);
    let sub = t.GetGUID(&MF_MT_SUBTYPE).ok()?;
    let raw = [MFVideoFormat_NV12, MFVideoFormat_YUY2, MFVideoFormat_UYVY, MFVideoFormat_I420, MFVideoFormat_IYUV, MFVideoFormat_YV12, MFVideoFormat_RGB24, MFVideoFormat_RGB32, MFVideoFormat_ARGB32];
    let kind = if raw.contains(&sub) { Kind::Raw } else if sub == MFVideoFormat_MJPG { Kind::Jpeg } else { Kind::Other };
    Some(Format { height: size as u32, fps: ((rate >> 32) as f64 / (rate as u32).max(1) as f64).round() as u32, kind })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    pub height: u32,
    pub fps: u32,
}

/// One picture on the graphics card. Holding it keeps the device from reusing it.
#[derive(Clone)]
pub struct Picture {
    pub texture: ID3D11Texture2D,
    pub slice: u32,
    pub size: (u32, u32),
    /// When it arrived.
    at: i64,
    _sample: Option<IMFSample>,
}

impl Picture {
    pub fn area(&self) -> RECT {
        RECT { left: 0, top: 0, right: self.size.0 as i32, bottom: self.size.1 as i32 }
    }
}

#[derive(Default)]
struct Signals {
    stop: bool,
    reopen: bool,
    broken: Option<Error>,
}

struct Inner {
    id: String,
    name: String,
    want: Mutex<Want>,
    reader: Mutex<Option<IMFSourceReader>>,
    size: Mutex<(u32, u32)>,
    picture: Mutex<Option<Picture>>,
    count: AtomicU64,
    /// Goes up each time the device is opened, so news from an older opening is ignored.
    opening: AtomicU64,
    signals: Mutex<Signals>,
    bell: Condvar,
    trouble: Mutex<Option<(String, Instant)>>,
}
// Media Foundation readers and samples are free-threaded, and the graphics device is protected.
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

pub struct Device(Arc<Inner>);

static OPEN: Mutex<Vec<(String, Weak<Device>)>> = Mutex::new(vec![]);

/// Opens a device, or joins whoever has it open already. It opens on its own thread, so this never waits.
/// `want` is `None` for someone who is happy with whatever is being sent.
pub fn open(id: &str, name: &str, want: Option<Want>) -> Arc<Device> {
    let mut list = OPEN.lock().unwrap();
    list.retain(|d| d.1.strong_count() > 0);
    if let Some(d) = list.iter().find(|d| d.0 == id).and_then(|d| d.1.upgrade()) {
        if let Some(w) = want {
            let mut now = d.0.want.lock().unwrap();
            if *now != w {
                *now = w;
                d.0.signal(|s| s.reopen = true);
            }
        }
        return d;
    }
    let inner = Arc::new(Inner {
        id: id.into(),
        name: name.into(),
        want: Mutex::new(want.unwrap_or(Want { height: 720, fps: 30 })),
        reader: Mutex::new(None),
        size: Mutex::new((0, 0)),
        picture: Mutex::new(None),
        count: AtomicU64::new(0),
        opening: AtomicU64::new(0),
        signals: Mutex::default(),
        bell: Condvar::new(),
        trouble: Mutex::new(None),
    });
    let i = inner.clone();
    let _ = std::thread::Builder::new().name("clippy-device".into()).spawn(move || {
        init_thread();
        i.run();
    });
    let d = Arc::new(Device(inner));
    list.push((id.into(), Arc::downgrade(&d)));
    d
}

impl Device {
    /// The newest picture if it isn't the one already `seen`.
    pub fn latest(&self, seen: &mut u64) -> Option<Picture> {
        let n = self.0.count.load(Ordering::Acquire);
        if n == *seen {
            return None;
        }
        *seen = n;
        self.0.picture.lock().unwrap().clone()
    }

    /// What's wrong, and for how long.
    pub fn trouble(&self) -> Option<(String, Duration)> {
        self.0.trouble.lock().unwrap().as_ref().map(|(t, since)| (t.clone(), since.elapsed()))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // Closing can take a moment, so its own thread does it.
        self.0.signal(|s| s.stop = true);
    }
}

impl Inner {
    fn signal(&self, f: impl FnOnce(&mut Signals)) {
        f(&mut self.signals.lock().unwrap());
        self.bell.notify_all();
    }

    /// Waits for news, or until `t` has passed.
    fn wait(&self, t: Duration, news: impl Fn(&Signals) -> bool) {
        let _ = self.bell.wait_timeout_while(self.signals.lock().unwrap(), t, |s| !news(s));
    }

    fn run(self: Arc<Self>) {
        let mut pause = Duration::from_millis(300);
        loop {
            {
                let mut s = self.signals.lock().unwrap();
                if s.stop {
                    return;
                }
                *s = Signals::default();
            }
            let opened = unsafe { self.open() };
            let mut wrong = opened.as_ref().err().map(|e| self.explain(e));
            let mut seen = self.count.load(Ordering::Acquire);
            while wrong.is_none() {
                self.wait(STALLED, |s| s.stop || s.reopen || s.broken.is_some());
                let s = self.signals.lock().unwrap();
                if s.stop || s.reopen {
                    break;
                }
                let n = self.count.load(Ordering::Acquire);
                if let Some(e) = &s.broken {
                    wrong = Some(self.explain(e));
                } else if n == seen {
                    wrong = Some(format!("{} isn't sending a picture. Check its cable, and that no other app is using it.", self.name));
                }
                seen = n;
                pause = Duration::from_millis(300);
            }
            self.close();
            if let Some(w) = wrong {
                let mut t = self.trouble.lock().unwrap();
                let since = t.as_ref().map_or_else(Instant::now, |t| t.1);
                *t = Some((w, since));
                drop(t);
                self.wait(pause, |s| s.stop);
                pause = Duration::from_secs(2);
            }
        }
    }

    fn explain(&self, e: &Error) -> String {
        let name = &self.name;
        match e.code() {
            E_ACCESSDENIED => "Windows is blocking cameras. Turn on Settings > Privacy & security > Camera > Let desktop apps access your camera.".into(),
            MF_E_NOT_FOUND | MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED => format!("{name} isn't connected."),
            MF_E_HW_MFT_FAILED_START_STREAMING | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED | MF_E_INVALIDREQUEST => format!("{name} is being used by another app."),
            _ => format!("{name} can't be opened. {}", friendly(e)),
        }
    }

    fn close(&self) {
        self.opening.fetch_add(1, Ordering::AcqRel);
        let r = self.reader.lock().unwrap().take();
        // Outside the lock: letting go waits for a picture that may be arriving right now.
        drop(r);
    }

    unsafe fn open(self: &Arc<Self>) -> Result<()> {
        // Almost every device works straight on the graphics card. A few only work through ordinary memory.
        self.start(true).or_else(|e| if [E_ACCESSDENIED, MF_E_NOT_FOUND].contains(&e.code()) { Err(e) } else { self.start(false) })
    }

    unsafe fn start(self: &Arc<Self>, on_card: bool) -> Result<()> {
        let gpu = Gpu::shared()?;
        let opening = self.opening.fetch_add(1, Ordering::AcqRel) + 1;
        let cb: IMFSourceReaderCallback = Arrivals { inner: self.clone(), opening, gpu: gpu.clone() }.into();
        let mut a = None;
        MFCreateAttributes(&mut a, 5)?;
        let a = a.unwrap();
        a.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &cb)?;
        a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        a.SetUINT32(&MF_LOW_LATENCY, 1)?;
        if on_card {
            a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &gpu.manager)?;
            a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        }
        let reader = self.reader_for(&a)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(VIDEO, true)?;
        let types: Vec<IMFMediaType> = (0..).map_while(|i| reader.GetNativeMediaType(VIDEO, i).ok()).collect();
        let known: Vec<(Format, &IMFMediaType)> = types.iter().filter_map(|t| Some((format(t)?, t))).collect();
        let want = *self.want.lock().unwrap();
        if let Some(i) = choose(&known.iter().map(|k| k.0).collect::<Vec<_>>(), want) {
            reader.cast::<IMFSourceReaderEx>()?.SetNativeMediaType(VIDEO, known[i].1)?;
        }
        let now = reader.GetCurrentMediaType(VIDEO)?;
        let (size, rate) = (now.GetUINT64(&MF_MT_FRAME_SIZE)?, now.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(30 << 32 | 1));
        // The same picture, in the one form the rest of Clippy uses. Windows converts the colours.
        let out = video_type(&MFVideoFormat_NV12, (size >> 32) as u32, size as u32, 30)?;
        out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
        reader.SetCurrentMediaType(VIDEO, None, &out)?;
        *self.size.lock().unwrap() = ((size >> 32) as u32, size as u32);
        *self.reader.lock().unwrap() = Some(reader.clone());
        reader.ReadSample(VIDEO, 0, None, None, None, None)
    }

    unsafe fn reader_for(&self, a: &IMFAttributes) -> Result<IMFSourceReader> {
        #[cfg(feature = "fake-device")]
        if self.id == FAKE_ID {
            let f = FAKE.lock().unwrap().clone().filter(|f| f.exists()).ok_or(Error::from(MF_E_NOT_FOUND))?;
            return MFCreateSourceReaderFromURL(&windows::core::HSTRING::from(f.as_path()), a);
        }
        let same = |d: &IMFActivate| text(d, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).eq_ignore_ascii_case(&self.id);
        let d = plugged_in()?.into_iter().find(same).ok_or(Error::from(MF_E_NOT_FOUND))?;
        let source: IMFMediaSource = d.ActivateObject()?;
        MFCreateSourceReaderFromMediaSource(&source, a).inspect_err(|_| drop(source.Shutdown()))
    }
}

/// Windows calls this for each picture as it arrives.
#[implement(IMFSourceReaderCallback)]
struct Arrivals {
    inner: Arc<Inner>,
    opening: u64,
    gpu: Arc<Gpu>,
}

impl Arrivals_Impl {
    unsafe fn take(&self, flags: u32, sample: Option<&IMFSample>) -> Result<()> {
        let i = &self.inner;
        let Some(reader) = i.reader.lock().unwrap().clone() else { return Ok(()) };
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err(E_FAIL.into());
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            let size = reader.GetCurrentMediaType(VIDEO)?.GetUINT64(&MF_MT_FRAME_SIZE)?;
            *i.size.lock().unwrap() = ((size >> 32) as u32, size as u32);
        }
        if let Some(s) = sample {
            let size = *i.size.lock().unwrap();
            let p = self.picture(s, size)?;
            *i.picture.lock().unwrap() = Some(p);
            i.count.fetch_add(1, Ordering::AcqRel);
            *i.trouble.lock().unwrap() = None;
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            #[cfg(feature = "fake-device")]
            if i.id == FAKE_ID {
                reader.SetCurrentPosition(&GUID::zeroed(), &windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(0i64))?;
                return reader.ReadSample(VIDEO, 0, None, None, None, None);
            }
            return Err(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED.into());
        }
        // A file gives its pictures as fast as it can, where a card gives them in time.
        #[cfg(feature = "fake-device")]
        if i.id == FAKE_ID {
            std::thread::sleep(Duration::from_micros(15_500));
            if !FAKE.lock().unwrap().as_ref().is_some_and(|f| f.exists()) {
                return Err(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED.into());
            }
        }
        reader.ReadSample(VIDEO, 0, None, None, None, None)
    }

    unsafe fn picture(&self, s: &IMFSample, size: (u32, u32)) -> Result<Picture> {
        if let Ok(b) = s.GetBufferByIndex(0)?.cast::<IMFDXGIBuffer>() {
            let mut raw = std::ptr::null_mut();
            b.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            return Ok(Picture { texture: ID3D11Texture2D::from_raw(raw), slice: b.GetSubresourceIndex()?, size, at: now(), _sample: Some(s.clone()) });
        }
        // Came through ordinary memory. Rows are packed once the buffer is made continuous.
        let (b, (w, h)) = (s.ConvertToContiguousBuffer()?, size);
        let texture = self.gpu.texture(w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut n))?;
        let whole = n as usize >= w as usize * h as usize * 3 / 2;
        if whole {
            self.gpu.ctx.UpdateSubresource(&texture, 0, None, p.cast(), w, 0);
        }
        b.Unlock()?;
        if whole { Ok(Picture { texture, slice: 0, size, at: now(), _sample: None }) } else { Err(E_FAIL.into()) }
    }
}

impl IMFSourceReaderCallback_Impl for Arrivals_Impl {
    fn OnReadSample(&self, hr: HRESULT, _: u32, flags: u32, _: i64, sample: Ref<IMFSample>) -> Result<()> {
        if self.inner.opening.load(Ordering::Acquire) != self.opening {
            return Ok(());
        }
        if let Err(e) = hr.ok().and_then(|_| unsafe { self.take(flags, sample.as_ref()) }) {
            if self.inner.opening.load(Ordering::Acquire) == self.opening {
                self.inner.signal(|s| s.broken = Some(e));
            }
        }
        Ok(())
    }
    fn OnFlush(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn OnEvent(&self, _: u32, _: Ref<IMFMediaEvent>) -> Result<()> {
        Ok(())
    }
}

/// What the Sources screen shows of a device: small, and only while that screen asks.
/// This is the only place pictures are ever read back from the graphics card, and it can only see cards and cameras.
struct Preview {
    id: String,
    device: Arc<Device>,
    seen: u64,
    used: Instant,
    tools: Option<Tools>,
}
unsafe impl Send for Preview {}

struct Tools {
    gpu: Arc<Gpu>,
    from: (u32, u32),
    size: (u32, u32),
    scaler: Scaler,
    small: ID3D11Texture2D,
    readable: ID3D11Texture2D,
}

static PREVIEWS: Mutex<Vec<Preview>> = Mutex::new(vec![]);

pub enum Look {
    /// (width, height, RGBA)
    New(u32, u32, Vec<u8>),
    Same,
    Trouble(String),
}

pub fn look(id: &str, name: &str) -> Look {
    init_thread();
    let mut list = PREVIEWS.lock().unwrap();
    if !list.iter().any(|p| p.id == id) {
        if list.is_empty() {
            std::thread::spawn(|| loop {
                std::thread::sleep(Duration::from_secs(1));
                let mut l = PREVIEWS.lock().unwrap();
                // Nobody has looked for a while, so the camera's light can go off.
                l.retain(|p| p.used.elapsed() < Duration::from_secs(2));
                if l.is_empty() {
                    return;
                }
            });
        }
        list.push(Preview { id: id.into(), device: open(id, name, None), seen: 0, used: Instant::now(), tools: None });
    }
    let p = list.iter_mut().find(|p| p.id == id).unwrap();
    p.used = Instant::now();
    if let Some((t, _)) = p.device.trouble() {
        p.seen = 0;
        return Look::Trouble(t);
    }
    let Some(pic) = p.device.latest(&mut p.seen) else { return Look::Same };
    match unsafe { shrink(&mut p.tools, &pic) } {
        Ok((w, h, px)) => Look::New(w, h, px),
        Err(_) => {
            p.tools = None;
            Look::Same
        }
    }
}

unsafe fn shrink(tools: &mut Option<Tools>, pic: &Picture) -> Result<(u32, u32, Vec<u8>)> {
    if tools.as_ref().map(|t| t.from) != Some(pic.size) {
        let gpu = Gpu::shared()?;
        let w = 480u32.min(pic.size.0) & !1;
        let size = (w, ((w as u64 * pic.size.1 as u64 / pic.size.0.max(1) as u64) as u32 & !1).max(2));
        let small = gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET)?;
        let mut d = D3D11_TEXTURE2D_DESC::default();
        small.GetDesc(&mut d);
        (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut readable = None;
        gpu.device.CreateTexture2D(&d, None, Some(&mut readable))?;
        *tools = Some(Tools { scaler: Scaler::filling(&gpu, size)?, from: pic.size, size, small, readable: readable.unwrap(), gpu });
    }
    let t = tools.as_mut().unwrap();
    t.scaler.blit(&pic.texture, pic.slice, pic.area(), &t.small)?;
    t.gpu.ctx.CopyResource(&t.readable, &t.small);
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    t.gpu.ctx.Map(&t.readable, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
    let (w, h, pitch) = (t.size.0 as usize, t.size.1 as usize, m.RowPitch as usize);
    let px = to_rgba(std::slice::from_raw_parts(m.pData.cast::<u8>(), pitch * h * 3 / 2), pitch, w, h);
    t.gpu.ctx.Unmap(&t.readable, 0);
    Ok((t.size.0, t.size.1, px))
}

/// Watches a card or camera while the screen it can see flashes, to measure how late it is.
pub struct Watch {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<std::result::Result<Vec<delay::Seen>, String>>,
}

impl Watch {
    pub fn start(id: String, name: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::spawn(move || {
            init_thread();
            let (d, mut seen, mut tools, mut out) = (open(&id, &name, None), 0, None, vec![]);
            let begun = Instant::now();
            // Times are compared with the clock of the window that flashes.
            let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0 - now() as f64 / 10_000.0;
            while !st.load(Ordering::Relaxed) && begun.elapsed() < Duration::from_secs(15) {
                if let Some(p) = d.latest(&mut seen) {
                    let (w, h, px) = unsafe { shrink(&mut tools, &p) }.map_err(|e| friendly(&e))?;
                    out.push((clock + p.at as f64 / 10_000.0, blocks(&px, w as usize, h as usize)));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            match d.trouble() {
                Some((why, _)) if out.len() < 30 => Err(why),
                _ => Ok(out),
            }
        });
        Self { stop, thread }
    }

    /// How late it is in ms, from the moments the screen changed.
    pub fn finish(self, flashes: &[(f64, bool)]) -> std::result::Result<u32, String> {
        self.stop.store(true, Ordering::Relaxed);
        #[allow(unused_mut)]
        let mut frames = self.thread.join().map_err(|_| "Measuring stopped unexpectedly.")??;
        // The stand-in card can't see a screen, so it pretends to.
        #[cfg(feature = "fake-device")]
        if let Some(late) = std::env::var("CLIPPY_FAKE_LATE").ok().and_then(|v| v.parse::<f64>().ok()) {
            for (t, px) in &mut frames {
                let on = flashes.iter().rev().find(|f| f.0 <= *t - late).is_some_and(|f| f.1);
                px.fill(if on { 220 } else { 20 });
            }
        }
        delay::find(&frames, flashes).ok_or_else(|| "It didn't see the flashes. Check that it's showing this screen, then try again.".into())
    }
}

/// How bright each part of a small picture is, in 32 by 18 parts.
fn blocks(px: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (bw, bh) = ((w / 32).max(1), (h / 18).max(1));
    let part = |x: usize, y: usize| {
        let sum: u32 = (y * bh..(y + 1) * bh).flat_map(|r| (x * bw..(x + 1) * bw).map(move |c| (r * w + c) * 4)).map(|i| px.get(i..i + 3).map_or(0, |p| p[0] as u32 + 2 * p[1] as u32 + p[2] as u32)).sum();
        (sum / 4 / (bw * bh) as u32) as u8
    };
    (0..18).flat_map(|y| (0..32).map(move |x| (x, y))).map(|(x, y)| part(x, y)).collect()
}

fn to_rgba(nv12: &[u8], pitch: usize, w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let (luma, chroma) = (&nv12[y * pitch..][..w], &nv12[(h + y / 2) * pitch..][..w]);
        for x in 0..w {
            let l = (luma[x] as i32 - 16) * 1192;
            let (u, v) = (chroma[x & !1] as i32 - 128, chroma[x | 1] as i32 - 128);
            let c = |n: i32| (n >> 10).clamp(0, 255) as u8;
            out.extend([c(l + 1836 * v), c(l - 218 * u - 546 * v), c(l + 2163 * u), 255]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(height: u32, fps: u32, kind: Kind) -> Format {
        Format { height, fps, kind }
    }

    #[test]
    fn picks_the_format_that_suits_the_clip() {
        use Kind::*;
        let card = [f(1080, 60, Raw), f(2160, 30, Raw), f(1440, 60, Raw), f(720, 60, Raw), f(1080, 120, Raw)];
        let pick = |all: &[Format], height, fps| choose(all, Want { height, fps });
        assert_eq!(pick(&card, 1080, 60), Some(0));
        assert_eq!(pick(&card, 1080, 120), Some(4));
        assert_eq!(pick(&card, 1440, 60), Some(2));
        assert_eq!(pick(&card, 720, 30), Some(3));
        // Webcams send big raw pictures very slowly.
        let cam = [f(1080, 5, Raw), f(480, 30, Raw), f(1080, 30, Jpeg), f(720, 30, Jpeg)];
        assert_eq!(pick(&cam, 1080, 60), Some(2));
        assert_eq!(pick(&cam, 720, 30), Some(3));
        assert_eq!(pick(&[f(1080, 60, Other), f(1080, 30, Jpeg)], 1080, 60), Some(1));
        assert_eq!(pick(&[f(1080, 60, Other)], 1080, 60), Some(0));
        assert_eq!(pick(&[], 1080, 60), None);
    }

    #[test]
    fn finds_the_sound_that_belongs_to_a_card() {
        let inputs = [("a", "Microphone (fifine Microphone)"), ("b", "Digital Audio Interface (Game Capture HD60 X)"), ("c", "HDMI (Live Gamer MINI)")].map(|(a, b)| (a.to_string(), b.to_string()));
        let id = |d: &str| sound_for(d, &inputs).map(|s| s.0);
        assert_eq!(id("Game Capture HD60 X").as_deref(), Some("b"));
        assert_eq!(id("Live Gamer MINI-Video").as_deref(), Some("c"));
        assert_eq!(id("HD Pro Webcam C920"), None);
    }

    #[test]
    fn colours_come_out_right() {
        // Two pixels wide, two high: studio black and white, then pure red.
        assert_eq!(to_rgba(&[16, 235, 16, 235, 128, 128], 2, 2, 2)[..8], [0, 0, 0, 255, 254, 254, 254, 255]);
        let red = to_rgba(&[63, 63, 63, 63, 102, 240], 2, 2, 2);
        assert!(red[0] > 245 && red[1] < 8 && red[2] < 8, "{red:?}");
    }

    #[test]
    fn brightness_is_measured_where_it_is() {
        let px: Vec<u8> = (0..270).flat_map(|y| (0..480).flat_map(move |x| if x < 240 && y < 135 { [200, 200, 200, 255] } else { [10, 10, 10, 255] })).collect();
        let b = blocks(&px, 480, 270);
        assert_eq!((b.len(), b[0], b[15], b[16], b[8 * 32], b[9 * 32]), (576, 200, 200, 10, 200, 10));
        assert_eq!(blocks(&[], 0, 0).len(), 576, "never panics");
    }

    #[test]
    fn a_missing_device_is_explained_and_lets_go() {
        let d = open("not a real id", "My Card", None);
        let t = Instant::now();
        while d.trouble().is_none() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(d.trouble().unwrap().0, "My Card isn't connected.");
        assert!(d.latest(&mut 0).is_none());
        let inner = Arc::downgrade(&d.0);
        drop(d);
        while inner.strong_count() > 0 && t.elapsed() < Duration::from_secs(9) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(inner.strong_count(), 0, "its thread has ended");
    }
}
