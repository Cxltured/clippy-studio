//! Turns a GIF or video into a small, silent loop for the window's background, so playing it is light work for the graphics card.
use crate::capture::d3d::{Gpu, Scaler};
use crate::capture::encoder::{sequence_header, Encoder, MAX_IN_FLIGHT};
use crate::capture::init_thread;
use crate::capture::mux::{Mp4Writer, VideoInfo};
use crate::capture::session::friendly;
use crate::export::{inspect, transcode, Plan};
use crate::ring::{Packet, SECOND};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use windows::core::{Result as WinResult, HSTRING};
use windows::Win32::Foundation::{GENERIC_READ, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

/// Longer videos are cut here.
pub const MOST_SECONDS: f64 = 60.0;
/// Short GIFs are repeated to at least this long, so the jump back to the start is rare.
const LEAST_MS: u32 = 6000;
const MOST_FPS: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Still,
    Moving,
}

pub fn kind(path: &Path) -> Kind {
    init_thread();
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let moving = match ext.as_str() {
        "jpg" | "jpeg" | "jfif" | "png" | "webp" | "bmp" | "avif" => false,
        "gif" => unsafe { Gif::open(path) }.is_ok_and(|g| g.delays.len() > 1),
        _ => true,
    };
    if moving { Kind::Moving } else { Kind::Still }
}

/// Small enough to be cheap, big enough for every graphics card's encoder, and even as video needs.
fn fit(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let k = (1920.0 / w).min(1080.0 / h).min(1.0);
    let k = k.max(256.0 / w.min(h)).min(4096.0 / w.max(h));
    let even = |x: f64| ((x * k / 2.0).round() as u32 * 2).max(2);
    (even(w), even(h))
}

fn bitrate(w: u32, h: u32, fps: u32) -> u32 {
    (w as f64 * h as f64 * fps as f64 * 0.09).clamp(800e3, 6e6) as u32
}

/// Writes the loop to `dst`. `progress` gets 0.0 to 1.0.
pub fn make_loop(src: &Path, dst: &Path, progress: &dyn Fn(f64)) -> Result<(), String> {
    init_thread();
    crate::yield_to_game();
    if src.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif")) {
        return unsafe { gif_loop(src, dst, progress) }.map_err(|e| format!("Clippy can't read that GIF. {}", friendly(&e)));
    }
    let v = inspect(src).map_err(|_| "Windows can't open that video. Try an MP4.")?;
    let ((width, height), fps) = (fit(v.width, v.height), v.fps.min(MOST_FPS));
    let plan = Plan { width, height, fps, bitrate: bitrate(width, height, fps), audio_kbps: 0 };
    transcode(src, dst, 0.0, v.seconds.min(MOST_SECONDS), &plan, &AtomicBool::new(false), progress).map_err(|e| format!("Windows can't read that video. Try an MP4. {e}"))
}

struct Gif {
    factory: IWICImagingFactory,
    decoder: IWICBitmapDecoder,
    size: (u32, u32),
    /// Milliseconds each picture shows for.
    delays: Vec<u32>,
}

unsafe fn number(m: &IWICMetadataQueryReader, name: &str) -> Option<u32> {
    let mut v = Default::default();
    m.GetMetadataByName(&HSTRING::from(name), &mut v).ok()?;
    u32::try_from(&v).ok()
}

impl Gif {
    unsafe fn open(path: &Path) -> WinResult<Self> {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_ALL)?;
        let decoder = factory.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let m = decoder.GetMetadataQueryReader()?;
        let side = |n| number(&m, n).unwrap_or(0).clamp(1, 8192);
        let size = (side("/logscrdesc/Width"), side("/logscrdesc/Height"));
        let delays = (0..decoder.GetFrameCount()?)
            .map(|i| {
                let d = decoder.GetFrame(i).and_then(|f| f.GetMetadataQueryReader()).ok().and_then(|m| number(&m, "/grctlext/Delay")).unwrap_or(0) * 10;
                // Browsers treat "as fast as possible" as a tenth of a second too.
                if d < 20 { 100 } else { d }
            })
            .collect();
        Ok(Self { factory, decoder, size, delays })
    }

    /// Paints picture `i` over what was there. `before` holds the canvas to go back to, for pictures that ask for it.
    unsafe fn paint(&self, i: usize, canvas: &mut [u8], before: &mut Vec<u8>) -> WinResult<Cleanup> {
        let f = self.decoder.GetFrame(i as u32)?;
        let c = self.factory.CreateFormatConverter()?;
        c.Initialize(&f, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        c.GetSize(&mut w, &mut h)?;
        let mut px = vec![0u8; w as usize * h as usize * 4];
        c.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        let m = f.GetMetadataQueryReader()?;
        let n = |name| number(&m, name).unwrap_or(0);
        let (left, top) = (n("/imgdesc/Left") as usize, n("/imgdesc/Top") as usize);
        let dispose = n("/grctlext/Disposal");
        if dispose == 3 {
            before.clear();
            before.extend_from_slice(canvas);
        }
        let (cw, ch) = (self.size.0 as usize, self.size.1 as usize);
        let row = w as usize * 4;
        let (w, h) = ((w as usize).min(cw.saturating_sub(left)), (h as usize).min(ch.saturating_sub(top)));
        for y in 0..h {
            for x in 0..w {
                let (s, d) = (y * row + x * 4, ((top + y) * cw + left + x) * 4);
                if px[s + 3] != 0 {
                    canvas[d..d + 3].copy_from_slice(&px[s..s + 3]);
                }
            }
        }
        Ok(match dispose {
            2 => Cleanup::Erase { left, top, w, h },
            3 => Cleanup::GoBack,
            _ => Cleanup::Keep,
        })
    }
}

/// What to do with a picture once its time is up.
enum Cleanup {
    Keep,
    Erase { left: usize, top: usize, w: usize, h: usize },
    GoBack,
}

/// How often to show a picture, and how many times to play the whole GIF.
fn rhythm(delays: &[u32]) -> (u32, u32) {
    let fastest = delays.iter().copied().min().unwrap_or(100).max(1);
    let total = delays.iter().sum::<u32>().max(1);
    ((1000.0 / fastest as f64).round().clamp(5.0, MOST_FPS as f64) as u32, LEAST_MS.div_ceil(total).max(1))
}

unsafe fn gif_loop(src: &Path, dst: &Path, progress: &dyn Fn(f64)) -> WinResult<()> {
    let gif = Gif::open(src)?;
    let (w, h) = gif.size;
    let (fps, times) = rhythm(&gif.delays);
    let out = fit(w, h);
    let gpu = Gpu::new()?;
    let mut scaler = Scaler::new(&gpu, out)?;
    let picture = gpu.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)?;
    let pool = (0..MAX_IN_FLIGHT + 2)
        .map(|_| gpu.texture(out.0, out.1, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER))
        .collect::<WinResult<Vec<_>>>()?;
    let (tx, rx) = mpsc::channel::<Packet>();
    let rate = bitrate(out.0, out.1, fps);
    let encoder = Encoder::new(&gpu, out.0, out.1, fps, rate, move |p| drop(tx.send(p)))?;
    let mut writer: Option<Mp4Writer> = None;
    let mut write = |p: Packet| -> WinResult<()> {
        if writer.is_none() {
            let header = sequence_header(&p.data).unwrap_or_default();
            writer = Some(Mp4Writer::new(dst, &VideoInfo { width: out.0, height: out.1, fps, bitrate: rate, audio_kbps: 0, header })?);
        }
        writer.as_ref().unwrap().video(&p, 0)
    };
    let step = SECOND / fps as i64;
    let most = (MOST_SECONDS * fps as f64) as i64;
    let all = (gif.delays.iter().map(|d| *d as u64).sum::<u64>() * times as u64).max(1);
    let (mut shown_ms, mut n, mut slot) = (0u64, 0i64, 0);
    'all: for _ in 0..times {
        let mut canvas = [0, 0, 0, 255].repeat(w as usize * h as usize);
        let mut before = vec![];
        for (i, delay) in gif.delays.iter().enumerate() {
            let after = gif.paint(i, &mut canvas, &mut before)?;
            shown_ms += *delay as u64;
            // Pictures that come and go between two ticks are never seen.
            if (n as u64) * 1000 < shown_ms * fps as u64 {
                while !encoder.ready() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                gpu.ctx.UpdateSubresource(&picture, 0, None, canvas.as_ptr().cast(), w * 4, 0);
                slot = (slot + 1) % pool.len();
                scaler.blit(&picture, 0, RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, &pool[slot])?;
            }
            while (n as u64) * 1000 < shown_ms * fps as u64 {
                if n >= most {
                    break 'all;
                }
                while !encoder.ready() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                encoder.submit(&pool[slot], n * step, step)?;
                n += 1;
                for p in rx.try_iter() {
                    write(p)?;
                }
            }
            match after {
                Cleanup::Keep => {}
                Cleanup::GoBack => canvas.copy_from_slice(&before),
                Cleanup::Erase { left, top, w: ew, h: eh } => {
                    for y in top..top + eh {
                        for p in canvas[(y * w as usize + left) * 4..][..ew * 4].chunks_exact_mut(4) {
                            p[..3].fill(0);
                        }
                    }
                }
            }
            progress((shown_ms as f64 / all as f64).min(1.0));
        }
    }
    encoder.finish();
    for p in rx.try_iter() {
        write(p)?;
    }
    writer.ok_or(windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_even_and_within_reach() {
        assert_eq!(fit(3840, 2160), (1920, 1080));
        assert_eq!(fit(1280, 720), (1280, 720));
        assert_eq!(fit(1080, 1920), (608, 1080), "a phone video");
        assert_eq!(fit(100, 100), (256, 256), "a tiny GIF");
        assert_eq!(fit(0, 0), (256, 256));
        let (w, h) = fit(4000, 20);
        assert!(w <= 4096 && w % 2 == 0 && h >= 2 && h % 2 == 0);
    }

    #[test]
    fn short_gifs_repeat() {
        assert_eq!(rhythm(&[100; 10]), (10, 6));
        assert_eq!(rhythm(&[40; 200]), (25, 1));
        assert_eq!(rhythm(&[20, 500]), (30, 12), "never faster than 30");
        assert_eq!(rhythm(&[2000, 2000, 3000]), (5, 1));
    }

    /// A GIF written by hand, so each way of clearing up between pictures is covered.
    fn gif(w: u16, h: u16, frames: &[(u16, u16, u16, u16, u8, u8)]) -> Vec<u8> {
        let mut v = b"GIF89a".to_vec();
        v.extend([w.to_le_bytes(), h.to_le_bytes()].concat());
        v.extend([0xF6, 0, 0]); // 128 colours
        let mut colours = vec![0u8; 128 * 3];
        colours[3..12].copy_from_slice(&[255, 0, 0, 0, 255, 0, 0, 0, 255]);
        v.extend(colours);
        for &(x, y, fw, fh, colour, dispose) in frames {
            v.extend([0x21, 0xF9, 4, dispose << 2 | 1, 10, 0, 0, 0]); // colour 0 is see-through
            v.push(0x2C);
            v.extend([x, y, fw, fh].iter().flat_map(|n| n.to_le_bytes()));
            v.extend([0, 7]);
            let mut codes = vec![];
            for i in 0..fw as usize * fh as usize {
                if i % 100 == 0 {
                    codes.push(0x80); // start over, which keeps every code 8 bits
                }
                codes.push(colour);
            }
            codes.push(0x81);
            for c in codes.chunks(255) {
                v.push(c.len() as u8);
                v.extend(c);
            }
            v.push(0);
        }
        v.push(0x3B);
        v
    }

    #[test]
    fn gif_pictures_stack_the_way_browsers_do_it() {
        init_thread();
        let p = std::env::temp_dir().join(format!("clippy-{}.gif", std::process::id()));
        // Red everywhere; a green square that is undone; a blue square that is erased; then nothing new.
        std::fs::write(&p, gif(9, 5, &[(0, 0, 9, 5, 1, 1), (2, 1, 3, 2, 2, 3), (4, 2, 2, 2, 3, 2), (0, 0, 1, 1, 0, 1)])).unwrap();
        assert_eq!(kind(&p), Kind::Moving);
        unsafe {
            let g = Gif::open(&p).unwrap();
            assert_eq!((g.size, g.delays.as_slice()), ((9, 5), &[100u32; 4][..]));
            let (mut c, mut before) = ([0, 0, 0, 255].repeat(45), vec![]);
            let at = |c: &[u8], x: usize, y: usize| [c[(y * 9 + x) * 4 + 2], c[(y * 9 + x) * 4 + 1], c[(y * 9 + x) * 4]];
            assert!(matches!(g.paint(0, &mut c, &mut before).unwrap(), Cleanup::Keep));
            assert!(matches!(g.paint(1, &mut c, &mut before).unwrap(), Cleanup::GoBack));
            assert_eq!((at(&c, 2, 1), at(&c, 4, 2), at(&c, 5, 2)), ([0, 255, 0], [0, 255, 0], [255, 0, 0]));
            c.copy_from_slice(&before);
            assert_eq!(at(&c, 2, 1), [255, 0, 0]);
            assert!(matches!(g.paint(2, &mut c, &mut before).unwrap(), Cleanup::Erase { left: 4, top: 2, w: 2, h: 2 }));
            assert_eq!(at(&c, 5, 3), [0, 0, 255]);
            g.paint(3, &mut c, &mut before).unwrap();
            assert_eq!(at(&c, 0, 0), [255, 0, 0], "see-through pixels leave what was there");
        }
        std::fs::write(&p, gif(4, 4, &[(0, 0, 4, 4, 1, 1)])).unwrap();
        assert_eq!(kind(&p), Kind::Still, "one picture doesn't move");
        // A picture that hangs over the edge must not crash.
        std::fs::write(&p, gif(4, 4, &[(2, 2, 9, 9, 1, 2), (0, 0, 4, 4, 2, 1)])).unwrap();
        unsafe {
            let g = Gif::open(&p).unwrap();
            let (mut c, mut before) = ([0, 0, 0, 255].repeat(g.size.0 as usize * g.size.1 as usize), vec![]);
            let _ = g.paint(0, &mut c, &mut before);
        }
        std::fs::remove_file(p).unwrap();
    }
}
