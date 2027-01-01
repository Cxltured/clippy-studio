//! Decodes a video and reports what is really in it. probe file.mp4 [seconds frame.bmp]
use clippy_core::capture::{init_thread, mux::pcm_type};
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::*;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    println!("{}", probe(&a[1], a.get(2).map(|s| (s.parse().unwrap(), a[3].as_str()))).unwrap());
}

fn probe(path: &str, shot: Option<(f64, &str)>) -> windows::core::Result<String> {
    init_thread();
    unsafe {
        let mut at = None;
        MFCreateAttributes(&mut at, 1)?;
        let at = at.unwrap();
        at.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), &at)?;
        let (v, s) = (MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32);
        let native = r.GetNativeMediaType(v, 0)?;
        let size = native.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (w, h) = ((size >> 32) as usize, size as u32 as usize);
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        r.SetCurrentMediaType(v, None, &t)?;
        let has_sound = r.SetCurrentMediaType(s, None, &pcm_type()?).is_ok();
        let read = |stream| -> windows::core::Result<Option<(i64, Vec<u8>)>> {
            loop {
                let (mut flags, mut ts, mut smp) = (0, 0, None);
                r.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut smp))?;
                if let Some(x) = smp {
                    let b = x.ConvertToContiguousBuffer()?;
                    let (mut p, mut l) = (std::ptr::null_mut(), 0);
                    b.Lock(&mut p, None, Some(&mut l))?;
                    let d = std::slice::from_raw_parts(p, l as usize).to_vec();
                    b.Unlock()?;
                    return Ok(Some((ts, d)));
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
            }
        };
        let (mut n, mut first, mut last, mut gap, mut black, mut want) = (0, None, 0i64, 0i64, 0, shot);
        while let Some((ts, d)) = read(v)? {
            if first.is_some() {
                gap = gap.max(ts - last);
            }
            first.get_or_insert(ts);
            last = ts;
            n += 1;
            if d.iter().step_by(997).all(|b| *b < 24 || *b == 255) {
                black += 1;
            }
            if let Some((at, out)) = want {
                if ts as f64 / 1e7 >= at {
                    let mut f = b"BM".to_vec();
                    for x in [54 + d.len() as u32, 0, 54, 40, w as u32, (-(h as i32)) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
                        f.extend(x.to_le_bytes());
                    }
                    f.extend(&d[..w * h * 4]);
                    std::fs::write(out, f).unwrap();
                    want = None;
                }
            }
        }
        // Per second of sound: loudest sample. Crossings give the pitch of a clean tone.
        let (mut secs, mut frames, mut cross, mut prev, mut start) = (vec![], 0usize, 0, 0i16, None);
        if has_sound {
            while let Some((ts, d)) = read(s)? {
                start.get_or_insert(ts);
                for c in d.chunks_exact(4) {
                    let x = i16::from_le_bytes([c[0], c[1]]);
                    if frames % 48_000 == 0 {
                        secs.push(0i16);
                    }
                    let l = secs.last_mut().unwrap();
                    *l = (*l).max(x.saturating_abs());
                    if prev < 0 && x >= 0 {
                        cross += 1;
                    }
                    prev = x;
                    frames += 1;
                }
            }
        }
        let bytes = std::fs::metadata(path).unwrap().len();
        let len = (last - first.unwrap_or(0)) as f64 / 1e7;
        Ok(format!(
            "{w}x{h} {n} pictures over {len:.2}s = {:.1} fps, longest gap {:.0} ms, starts {:.0} ms, black {black}\nsound {:.2}s from {:.0} ms, {:.0} Hz, loudest per second {secs:?}\n{:.2} MB",
            (n - 1) as f64 / len.max(0.001), gap as f64 / 1e4, first.unwrap_or(0) as f64 / 1e4,
            frames as f64 / 48e3, start.unwrap_or(0) as f64 / 1e4, cross as f64 / (frames as f64 / 48e3).max(0.001), bytes as f64 / 1e6
        ))
    }
}
