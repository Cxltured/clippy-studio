//! The graphics card's own H.264 encoder, through Media Foundation.
#![allow(non_upper_case_globals)]
use super::d3d::Gpu;
use crate::ring::{Packet, SECOND};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::core::{Interface, Result, GUID};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;

/// Pictures waiting for the encoder or in it. The texture pool must be larger than this.
pub const MAX_IN_FLIGHT: i32 = 6;

pub fn set_size(t: &IMFMediaType, key: &GUID, a: u32, b: u32) -> Result<()> {
    unsafe { t.SetUINT64(key, (a as u64) << 32 | b as u64) }
}

pub fn video_type(subtype: &GUID, w: u32, h: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        set_size(&t, &MF_MT_FRAME_SIZE, w, h)?;
        set_size(&t, &MF_MT_FRAME_RATE, fps, 1)?;
        set_size(&t, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

pub fn h264_type(w: u32, h: u32, fps: u32, bitrate: u32) -> Result<IMFMediaType> {
    let t = video_type(&MFVideoFormat_H264, w, h, fps)?;
    unsafe {
        t.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
        t.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
    }
    Ok(t)
}

pub struct Encoder {
    mft: IMFTransform,
    line: Arc<Mutex<Line>>,
    in_flight: Arc<AtomicI32>,
    thread: Option<JoinHandle<()>>,
}

/// Lets the reader thread own the interface. Media Foundation transforms are free-threaded.
struct Shared(IMFTransform);
unsafe impl Send for Shared {}

/// Finished pictures in the order they go in. Encoders often take one at a time and only ask for the next when it's done,
/// so while a heavy game keeps the graphics card busy, drawing the next picture has to overlap with encoding the last one.
#[derive(Default)]
struct Line {
    waiting: VecDeque<IMFSample>,
    /// How many the encoder has asked for and not been given.
    asked: u32,
    failed: Option<windows::core::Error>,
}
unsafe impl Send for Line {}

impl Line {
    fn feed(&mut self, mft: &IMFTransform) {
        while self.asked > 0 && self.failed.is_none() {
            let Some(s) = self.waiting.pop_front() else { break };
            self.asked -= 1;
            self.failed = unsafe { mft.ProcessInput(0, &s, 0) }.err();
        }
    }
}

impl Encoder {
    pub fn new(gpu: &Gpu, w: u32, h: u32, fps: u32, bitrate: u32, on_packet: impl FnMut(Packet) + Send + 'static) -> Result<Self> {
        unsafe {
            let out = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let (mut list, mut count) = (std::ptr::null_mut(), 0);
            MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(&out), &mut list, &mut count)?;
            let found: Vec<IMFActivate> = (0..count as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as _));
            // PCs with two graphics chips list both encoders; use the one that accepts our device.
            let mut last = windows::core::Error::new(E_FAIL, "This PC's graphics card has no video encoder Clippy can use.");
            for a in found {
                match Self::open(&a, gpu, w, h, fps, bitrate) {
                    Ok(mft) => return Self::run(mft, on_packet),
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
    }

    unsafe fn open(a: &IMFActivate, gpu: &Gpu, w: u32, h: u32, fps: u32, bitrate: u32) -> Result<IMFTransform> {
        let mft: IMFTransform = a.ActivateObject()?;
        mft.GetAttributes()?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, gpu.manager.as_raw() as usize)?;
        if let Ok(api) = mft.cast::<ICodecAPI>() {
            let set = |k: &GUID, v: u32| drop(api.SetValue(k, &VARIANT::from(v)));
            set(&CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32);
            set(&CODECAPI_AVEncCommonMeanBitRate, bitrate);
            set(&CODECAPI_AVEncCommonMaxBitRate, bitrate / 2 * 3);
            set(&CODECAPI_AVEncMPVGOPSize, fps);
            set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0);
        }
        mft.SetOutputType(0, &h264_type(w, h, fps, bitrate)?, 0)?;
        mft.SetInputType(0, &video_type(&MFVideoFormat_NV12, w, h, fps)?, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok(mft)
    }

    fn run(mft: IMFTransform, mut on_packet: impl FnMut(Packet) + Send + 'static) -> Result<Self> {
        let (line, in_flight) = (Arc::new(Mutex::new(Line::default())), Arc::new(AtomicI32::new(0)));
        let (l, f, shared) = (line.clone(), in_flight.clone(), Shared(mft.clone()));
        let thread = std::thread::Builder::new().name("clippy-encoder".into()).spawn(move || {
            super::init_thread();
            let shared = shared;
            let mft = &shared.0;
            let Ok(events) = mft.cast::<IMFMediaEventGenerator>() else { return };
            // Ends when the encoder is shut down.
            while let Ok(ev) = unsafe { events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) } {
                match unsafe { ev.GetType() }.map(|t| MF_EVENT_TYPE(t as i32)) {
                    Ok(METransformNeedInput) => {
                        let mut l = l.lock().unwrap();
                        l.asked += 1;
                        l.feed(mft);
                    }
                    Ok(METransformHaveOutput) => {
                        if let Ok(Some(p)) = unsafe { pull(mft) } {
                            on_packet(p);
                            f.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                    _ => {}
                }
            }
        });
        Ok(Self { mft, line, in_flight, thread: thread.ok() })
    }

    pub fn ready(&self) -> bool {
        self.in_flight.load(Ordering::Acquire) < MAX_IN_FLIGHT
    }

    /// Pushes out the last few pictures. Call when there is no more input.
    pub fn finish(&self) {
        for _ in 0..400 {
            let l = self.line.lock().unwrap();
            if l.waiting.is_empty() || l.failed.is_some() {
                break;
            }
            drop(l);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
        for _ in 0..400 {
            if self.in_flight.load(Ordering::Acquire) <= 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    pub fn submit(&self, tex: &ID3D11Texture2D, pts: i64, dur: i64) -> Result<()> {
        unsafe {
            let sample = texture_sample(tex, pts, dur)?;
            self.in_flight.fetch_add(1, Ordering::AcqRel);
            let mut l = self.line.lock().unwrap();
            l.waiting.push_back(sample);
            l.feed(&self.mft);
            l.failed.clone().map_or(Ok(()), Err)
        }
    }
}

pub unsafe fn texture_sample(tex: &ID3D11Texture2D, pts: i64, dur: i64) -> Result<IMFSample> {
    let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
    buf.SetCurrentLength(buf.GetMaxLength()?)?;
    let sample = MFCreateSample()?;
    sample.AddBuffer(&buf)?;
    sample.SetSampleTime(pts)?;
    sample.SetSampleDuration(dur)?;
    Ok(sample)
}

unsafe fn pull(mft: &IMFTransform) -> Result<Option<Packet>> {
    let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
    let mut status = 0;
    let r = mft.ProcessOutput(0, &mut out, &mut status);
    let sample = ManuallyDrop::take(&mut out[0].pSample);
    ManuallyDrop::drop(&mut out[0].pEvents);
    match r {
        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
            mft.SetOutputType(0, &mft.GetOutputAvailableType(0, 0)?, 0)?;
            return Ok(None);
        }
        r => r?,
    }
    let Some(sample) = sample else { return Ok(None) };
    let buf = sample.ConvertToContiguousBuffer()?;
    let (mut ptr, mut len) = (std::ptr::null_mut(), 0);
    buf.Lock(&mut ptr, None, Some(&mut len))?;
    let data: Arc<[u8]> = Arc::from(std::slice::from_raw_parts(ptr, len as usize));
    buf.Unlock()?;
    Ok(Some(Packet {
        pts: sample.GetSampleTime()?,
        dur: sample.GetSampleDuration().unwrap_or(SECOND / 60),
        key: sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0,
        data,
    }))
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The SPS and PPS units (stream setup) from an H.264 packet, start codes included.
pub fn sequence_header(data: &[u8]) -> Option<Vec<u8>> {
    let starts: Vec<usize> = (0..data.len().saturating_sub(3)).take(4096).filter(|&i| data[i..i + 3] == [0, 0, 1]).collect();
    let mut out = vec![];
    for (n, &s) in starts.iter().enumerate() {
        if matches!(data[s + 3] & 0x1F, 7 | 8) {
            let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
            while end > s + 4 && data[end - 1] == 0 {
                end -= 1;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&data[s + 3..end]);
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_setup_units() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9];
        assert_eq!(sequence_header(&d).unwrap(), [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
        assert_eq!(sequence_header(&[0, 0, 1, 0x41, 5]), None);
        assert_eq!(sequence_header(&[]), None);
    }
}
