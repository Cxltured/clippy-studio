//! Trims clips and shrinks them to fit Discord's upload limits.
use crate::capture::d3d::{Gpu, Scaler};
use crate::capture::encoder::{sequence_header, Encoder, MAX_IN_FLIGHT};
use crate::capture::init_thread;
use crate::capture::mux::{pcm_type, Mp4Writer, VideoInfo};
use crate::capture::session::friendly;
use crate::ring::{Packet, SAMPLE_RATE, SECOND};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use windows::core::{Interface, Result as WinResult, HSTRING};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

const DISCORD_AUDIO_KBPS: u32 = 128;

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    /// 0 leaves the sound out.
    pub audio_kbps: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub seconds: f64,
}

#[derive(Debug, PartialEq)]
pub struct TooLong {
    pub max_seconds: u32,
}

/// Picks the sharpest picture that still looks clean at the size allowed.
pub fn plan(seconds: f64, limit_mb: u32, src: &Source) -> Result<Plan, TooLong> {
    // Height, frame rate, and the least bitrate at which that looks good.
    const STEPS: [(u32, u32, f64); 6] =
        [(2160, 60, 16e6), (1440, 60, 8e6), (1080, 60, 4.5e6), (720, 60, 2.2e6), (720, 30, 1.2e6), (480, 30, 0.45e6)];
    let audio = DISCORD_AUDIO_KBPS as f64 * 1000.0;
    // 4% spare for the file's own bookkeeping and encoder wobble.
    let bits = limit_mb as f64 * 8e6 * 0.96;
    let video = bits / seconds.max(0.5) - audio;
    let (h, fps, _) = STEPS
        .into_iter()
        .filter(|s| s.0 <= src.height.max(480))
        .find(|s| video >= s.2)
        .ok_or(TooLong { max_seconds: (bits / (STEPS[5].2 + audio)) as u32 })?;
    let h = h.min(src.height);
    Ok(Plan {
        width: (src.width as u64 * h as u64 / src.height.max(1) as u64) as u32 & !1,
        height: h & !1,
        fps: fps.min(src.fps),
        bitrate: video.min(src.bitrate as f64).max(200e3) as u32,
        audio_kbps: DISCORD_AUDIO_KBPS,
    })
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub fn inspect(path: &Path) -> Result<Source, String> {
    init_thread();
    unsafe {
        (|| -> WinResult<Source> {
            let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let t = r.GetNativeMediaType(VIDEO, 0)?;
            let (size, rate) = (t.GetUINT64(&MF_MT_FRAME_SIZE)?, t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(60 << 32 | 1));
            let len = r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
            let seconds = u64::try_from(&len)? as f64 / SECOND as f64;
            let fps = ((rate >> 32) as f64 / (rate as u32).max(1) as f64).round() as u32;
            let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            Ok(Source {
                width: (size >> 32) as u32,
                height: size as u32,
                fps: fps.clamp(1, 240),
                bitrate: (bytes as f64 * 8.0 / seconds.max(0.1)) as u32,
                seconds,
            })
        })()
        .map_err(|e| friendly(&e))
    }
}

/// Writes seconds `start..end` of `src` to `dst`. `progress` gets 0.0 to 1.0.
pub fn transcode(src: &Path, dst: &Path, start: f64, end: f64, plan: &Plan, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<(), String> {
    init_thread();
    crate::yield_to_game();
    run(src, dst, (start * SECOND as f64) as i64, (end * SECOND as f64) as i64, plan, cancel, progress).map_err(|e| match e {
        Stop::Cancelled => "Cancelled.".into(),
        Stop::Windows(e) => friendly(&e),
    })
}

enum Stop {
    Cancelled,
    Windows(windows::core::Error),
}

impl From<windows::core::Error> for Stop {
    fn from(e: windows::core::Error) -> Self {
        Stop::Windows(e)
    }
}

fn run(src: &Path, dst: &Path, start: i64, end: i64, plan: &Plan, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<(), Stop> {
    unsafe {
        let gpu = Gpu::new()?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.unwrap();
        attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &gpu.manager)?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(src), &attrs)?;
        let size = reader.GetNativeMediaType(VIDEO, 0)?.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let picture = RECT { left: 0, top: 0, right: (size >> 32) as i32, bottom: size as u32 as i32 };
        reader.SetStreamSelection(AUDIO, false).ok();
        let nv12 = MFCreateMediaType()?;
        nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        reader.SetCurrentMediaType(VIDEO, None, &nv12)?;
        reader.SetCurrentPosition(&Default::default(), &PROPVARIANT::from(start))?;

        let mut scaler = Scaler::new(&gpu, (plan.width, plan.height))?;
        let pool = (0..MAX_IN_FLIGHT + 2)
            .map(|_| gpu.texture(plan.width, plan.height, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER))
            .collect::<WinResult<Vec<_>>>()?;
        let (tx, rx) = mpsc::channel::<Packet>();
        let encoder = Encoder::new(&gpu, plan.width, plan.height, plan.fps, plan.bitrate, move |p| {
            let _ = tx.send(p);
        })?;
        let mut out = Output { dst, plan, writer: None, sound: if plan.audio_kbps > 0 { Sound::open(src, start, end) } else { None } };

        let step = SECOND / plan.fps as i64;
        let (mut next, mut slot) = (0i64, 0usize);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Stop::Cancelled);
            }
            let (mut flags, mut ts, mut sample) = (0, 0, None);
            reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 || ts >= end {
                break;
            }
            let Some(sample) = sample else { continue };
            // Which output picture this is; lower frame rates simply keep fewer.
            let n = (ts - start + step / 2).div_euclid(step);
            if ts < start - step / 2 || n < next {
                continue;
            }
            next = n + 1;
            while !encoder.ready() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(Stop::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let buf: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let mut raw = std::ptr::null_mut();
            buf.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let tex = ID3D11Texture2D::from_raw(raw);
            slot = (slot + 1) % pool.len();
            scaler.blit(&tex, buf.GetSubresourceIndex()?, picture, &pool[slot])?;
            encoder.submit(&pool[slot], n * step, step)?;
            for p in rx.try_iter() {
                out.packet(&p)?;
            }
            progress(((ts - start) as f64 / (end - start).max(1) as f64).clamp(0.0, 1.0));
        }
        encoder.finish();
        for p in rx.try_iter() {
            out.packet(&p)?;
        }
        out.finish()?;
        progress(1.0);
        Ok(())
    }
}

struct Output<'a> {
    dst: &'a Path,
    plan: &'a Plan,
    writer: Option<Mp4Writer>,
    sound: Option<Sound>,
}

impl Output<'_> {
    fn packet(&mut self, p: &Packet) -> WinResult<()> {
        if self.writer.is_none() {
            let info = VideoInfo {
                width: self.plan.width,
                height: self.plan.height,
                fps: self.plan.fps,
                bitrate: self.plan.bitrate,
                audio_kbps: self.plan.audio_kbps,
                header: sequence_header(&p.data).unwrap_or_default(),
            };
            self.writer = Some(Mp4Writer::new(self.dst, &info)?);
        }
        let w = self.writer.as_ref().unwrap();
        w.video(p, 0)?;
        if let Some(s) = &mut self.sound {
            unsafe { s.copy_until(w, p.pts + p.dur)? };
        }
        Ok(())
    }

    fn finish(mut self) -> WinResult<()> {
        let Some(w) = self.writer.take() else {
            return Err(windows::core::Error::new(MF_E_NO_SAMPLE_TIMESTAMP, "There is no video in that part of the clip."));
        };
        if let Some(s) = &mut self.sound {
            unsafe { s.copy_until(&w, s.end - s.start)? };
        }
        w.finish()
    }
}

/// The clip's sound, cut to the same start and end as the picture.
struct Sound {
    reader: IMFSourceReader,
    start: i64,
    end: i64,
    /// Read but not written yet: (position in the new file, samples)
    held: Option<(i64, Vec<i16>)>,
    done: bool,
}

impl Sound {
    unsafe fn open(src: &Path, start: i64, end: i64) -> Option<Self> {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(src), None).ok()?;
        reader.SetStreamSelection(VIDEO, false).ok()?;
        reader.SetCurrentMediaType(AUDIO, None, &pcm_type().ok()?).ok()?;
        reader.SetCurrentPosition(&Default::default(), &PROPVARIANT::from(start)).ok()?;
        Some(Self { reader, start, end, held: None, done: false })
    }

    unsafe fn copy_until(&mut self, w: &Mp4Writer, until: i64) -> WinResult<()> {
        let frame = |t: i64| t * SAMPLE_RATE / SECOND;
        while !self.done {
            if self.held.is_none() {
                let (mut flags, mut ts, mut sample) = (0, 0, None);
                self.reader.ReadSample(AUDIO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 || ts >= self.end {
                    self.done = true;
                    break;
                }
                let Some(sample) = sample else { continue };
                let buf = sample.ConvertToContiguousBuffer()?;
                let (mut ptr, mut len) = (std::ptr::null_mut(), 0);
                buf.Lock(&mut ptr, None, Some(&mut len))?;
                let mut pcm = std::slice::from_raw_parts(ptr.cast::<i16>(), len as usize / 2).to_vec();
                buf.Unlock()?;
                let mut pos = frame(ts - self.start);
                if pos < 0 {
                    pcm.drain(..(-pos as usize * 2).min(pcm.len()));
                    pos = 0;
                }
                let room = (frame(self.end - self.start) - pos).max(0) as usize * 2;
                pcm.truncate(room);
                if pcm.is_empty() {
                    continue;
                }
                self.held = Some((pos, pcm));
            }
            if self.held.as_ref().is_some_and(|h| h.0 > frame(until)) {
                break;
            }
            if let Some((pos, pcm)) = self.held.take() {
                w.audio(pos, &pcm)?;
            }
        }
        Ok(())
    }
}

pub fn length(seconds: u32) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} seconds"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// Makes a copy of `start..end` that is never larger than `limit_mb`.
pub fn shrink(src: &Path, dst: &Path, start: f64, end: f64, limit_mb: u32, cancel: &AtomicBool, progress: &dyn Fn(f64)) -> Result<Plan, String> {
    let info = inspect(src)?;
    let limit = limit_mb as u64 * 1_000_000;
    let mut p = plan(end - start, limit_mb, &info)
        .map_err(|t| format!("That's too long to look good at {limit_mb} MB. Trim it to under {}, or pick a bigger size.", length(t.max_seconds)))?;
    for _ in 0..4 {
        transcode(src, dst, start, end, &p, cancel, progress)?;
        let size = std::fs::metadata(dst).map_err(|e| e.to_string())?.len();
        if size <= limit {
            return Ok(p);
        }
        p.bitrate = (p.bitrate as f64 * (limit as f64 / size as f64) * 0.93) as u32;
    }
    let _ = std::fs::remove_file(dst);
    Err(format!("Couldn't get this clip under {limit_mb} MB. Trim it a little and try again."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Source = Source { width: 1920, height: 1080, fps: 60, bitrate: 16_000_000, seconds: 600.0 };

    fn shape(secs: f64, mb: u32, s: &Source) -> (u32, u32, u32) {
        let p = plan(secs, mb, s).unwrap();
        (p.width, p.height, p.fps)
    }

    #[test]
    fn half_a_minute_stays_1080p_and_a_minute_drops_to_720p() {
        assert_eq!(shape(30.0, 20, &HD), (1920, 1080, 60));
        assert_eq!(shape(60.0, 20, &HD), (1280, 720, 60));
        assert_eq!(shape(60.0, 50, &HD), (1920, 1080, 60));
        assert_eq!(shape(110.0, 20, &HD), (1280, 720, 30));
        assert_eq!(shape(200.0, 20, &HD), (852, 480, 30));
    }

    #[test]
    fn far_too_long_says_how_long_is_fine() {
        let e = plan(3600.0, 20, &HD).unwrap_err();
        assert!(plan(e.max_seconds as f64 - 1.0, 20, &HD).is_ok(), "{e:?}");
        assert_eq!(length(265), "4 min 25 s");
    }

    #[test]
    fn never_upscales_or_adds_bitrate() {
        let small = Source { width: 1280, height: 720, fps: 30, bitrate: 3_000_000, seconds: 10.0 };
        let p = plan(5.0, 500, &small).unwrap();
        assert_eq!((p.width, p.height, p.fps, p.bitrate), (1280, 720, 30, 3_000_000));
        let tiny = Source { width: 640, height: 360, fps: 30, bitrate: 900_000, seconds: 10.0 };
        assert_eq!(shape(5.0, 20, &tiny), (640, 360, 30));
    }

    #[test]
    fn budget_adds_up_to_less_than_the_limit() {
        for secs in [1.0, 10.0, 45.0, 90.0, 240.0] {
            let p = plan(secs, 20, &HD).unwrap();
            assert!((p.bitrate as f64 + 128e3) * secs / 8.0 <= 20e6 * 0.97, "{secs}");
        }
    }
}
