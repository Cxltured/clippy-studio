//! Checks the delay measurement against a real screen. `see` watches Clippy Studio's own window as a perfect card would, and
//! `find` says how late the flashes were.   flash_check see <seconds> <out file> | find <seen file> <flashes file> <extra ms>
use clippy_core::capture::{d3d::*, delay, init_thread, now, screen::Target, wgc::WindowCapture};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

fn main() {
    init_thread();
    let a: Vec<String> = std::env::args().collect();
    if a[1] == "find" {
        let read = |p: &str| std::fs::read_to_string(p).unwrap();
        let (seen, flashes): (Vec<delay::Seen>, Vec<(f64, bool)>) = (serde_json::from_str(&read(&a[2])).unwrap(), serde_json::from_str(&read(&a[3])).unwrap());
        for extra in a[4..].iter().map(|x| x.parse::<f64>().unwrap()) {
            let late: Vec<delay::Seen> = seen.iter().map(|s| (s.0 + extra, s.1.clone())).collect();
            println!("{extra} ms added -> {:?}", delay::find(&late, &flashes));
        }
        return;
    }
    let w = clippy_core::detect::watch::windows().into_iter().find(|w| w.exe == "clippystudio.exe").expect("Clippy Studio is open");
    let gpu = Gpu::new().unwrap();
    let mut cap = WindowCapture::new(&gpu, &Target::Window(w.hwnd), 120).unwrap();
    let small = gpu.texture(320, 180, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET).unwrap();
    let mut d = D3D11_TEXTURE2D_DESC::default();
    unsafe { small.GetDesc(&mut d) };
    (d.Usage, d.BindFlags, d.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
    let mut r = None;
    unsafe { gpu.device.CreateTexture2D(&d, None, Some(&mut r)).unwrap() };
    let (r, mut scaler) = (r.unwrap(), Scaler::filling(&gpu, (320, 180)).unwrap());
    let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0 - now() as f64 / 10_000.0;
    let (mut out, begun, mut last): (Vec<delay::Seen>, _, Vec<u8>) = (vec![], std::time::Instant::now(), vec![]);
    let mut next = now();
    while begun.elapsed().as_secs_f64() < a[2].parse::<f64>().unwrap() {
        if let Some(f) = cap.latest().unwrap() {
            let t = now();
            let area = RECT { left: 0, top: 0, right: f.crop.right, bottom: f.crop.bottom };
            scaler.blit(&f.texture, 0, area, &small).unwrap();
            last = unsafe {
                gpu.ctx.CopyResource(&r, &small);
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                gpu.ctx.Map(&r, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
                let px = (0..18 * 32).map(|b| *m.pData.cast::<u8>().add((b / 32 * 10 + 5) * m.RowPitch as usize + b % 32 * 10 + 5)).collect();
                gpu.ctx.Unmap(&r, 0);
                px
            };
            out.push((clock + t as f64 / 10_000.0, last.clone()));
            next = t + 166_667;
        } else if now() >= next && !last.is_empty() {
            // A window only sends changes, a card keeps sending.
            out.push((clock + now() as f64 / 10_000.0, last.clone()));
            next += 166_667;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    std::fs::write(&a[3], serde_json::to_string(&out).unwrap()).unwrap();
}
