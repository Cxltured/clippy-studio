//! Writes MP4 files: finished H.264 goes in untouched, sound is stored as AAC.
use super::encoder::h264_type;
use crate::ring::{Packet, SAMPLE_RATE, SECOND};
use std::path::{Path, PathBuf};
use windows::core::{Result, HSTRING};
use windows::Win32::Media::MediaFoundation::*;

pub fn pcm_type() -> Result<IMFMediaType> {
    audio_type(&MFAudioFormat_PCM, SAMPLE_RATE as u32 * 4, 4)
}

pub fn aac_type(kbps: u32) -> Result<IMFMediaType> {
    audio_type(&MFAudioFormat_AAC, kbps * 125, 1)
}

fn audio_type(sub: &windows::core::GUID, bytes_per_sec: u32, block: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE as u32)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_sec)?;
        t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
        Ok(t)
    }
}

pub unsafe fn bytes_sample(data: &[u8], pts: i64, dur: i64) -> Result<IMFSample> {
    let buf = MFCreateMemoryBuffer(data.len() as u32)?;
    let mut ptr = std::ptr::null_mut();
    buf.Lock(&mut ptr, None, None)?;
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    buf.Unlock()?;
    buf.SetCurrentLength(data.len() as u32)?;
    let s = MFCreateSample()?;
    s.AddBuffer(&buf)?;
    s.SetSampleTime(pts)?;
    s.SetSampleDuration(dur)?;
    Ok(s)
}

#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    /// 0 for a silent file with no sound track.
    pub audio_kbps: u32,
    pub header: Vec<u8>,
}

/// Works on a `.partial.mp4` and renames it when done, so a half-written clip is never shown.
pub struct Mp4Writer {
    writer: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    partial: PathBuf,
    path: PathBuf,
    done: bool,
}

pub fn partial_path(path: &Path) -> PathBuf {
    path.with_extension("partial.mp4")
}

impl Mp4Writer {
    pub fn new(path: &Path, v: &VideoInfo) -> Result<Self> {
        let partial = partial_path(path);
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(partial.as_path()), None, &attrs)?;
            let vt = h264_type(v.width, v.height, v.fps, v.bitrate)?;
            vt.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &v.header)?;
            let video = writer.AddStream(&vt)?;
            writer.SetInputMediaType(video, &vt, None)?;
            let audio = if v.audio_kbps > 0 { Some(writer.AddStream(&aac_type(v.audio_kbps)?)?) } else { None };
            if let Some(a) = audio {
                writer.SetInputMediaType(a, &pcm_type()?, None)?;
            }
            writer.BeginWriting()?;
            Ok(Self { writer, video, audio, partial, path: path.into(), done: false })
        }
    }

    pub fn video(&self, p: &Packet, base: i64) -> Result<()> {
        unsafe {
            let s = bytes_sample(&p.data, p.pts - base, p.dur)?;
            if p.key {
                s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.writer.WriteSample(self.video, &s)
        }
    }

    /// `frame` counts 48 kHz frames from the start of the file.
    pub fn audio(&self, frame: i64, pcm: &[i16]) -> Result<()> {
        let Some(audio) = self.audio else { return Ok(()) };
        unsafe {
            let bytes = std::slice::from_raw_parts(pcm.as_ptr().cast::<u8>(), pcm.len() * 2);
            let time = |f: i64| f * SECOND / SAMPLE_RATE;
            let end = frame + pcm.len() as i64 / 2;
            self.writer.WriteSample(audio, &bytes_sample(bytes, time(frame), time(end) - time(frame))?)
        }
    }

    pub fn finish(mut self) -> Result<()> {
        unsafe { self.writer.Finalize()? };
        self.done = true;
        std::fs::rename(&self.partial, &self.path).map_err(|e| windows::core::Error::from(e))
    }
}

impl Drop for Mp4Writer {
    fn drop(&mut self) {
        if !self.done {
            unsafe {
                let _ = self.writer.Finalize();
            }
            let _ = std::fs::remove_file(&self.partial);
        }
    }
}
