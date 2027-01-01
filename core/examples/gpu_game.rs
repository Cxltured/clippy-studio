//! A graphics-heavy stand-in game with no frame cap, to measure what Clippy costs.
//! gpu_game <seconds> [work per pixel] [exclusive]   Prints average fps and the slowest 1% once a warm-up has passed.
use windows::core::{s, w, Interface};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const HLSL: &str = "cbuffer C:register(b0){float t;float n;float2 p;}
float4 vs(uint i:SV_VertexID):SV_Position{return float4(i==2?3:-1,i==1?3:-1,0,1);}
float4 ps(float4 q:SV_Position):SV_Target{float2 z=q.xy/540-1;float3 c=0;for(int i=0;i<(int)n;i++){z=float2(z.x*z.x-z.y*z.y,2*z.x*z.y)*.6+float2(sin(t*.7),cos(t*.9))*.5;c+=abs(sin(z.xyx*3+t+i));}return float4(c/n,1);}";

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn main() -> windows::core::Result<()> {
    let args: Vec<f32> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (secs, work) = (args.first().copied().unwrap_or(12.0), args.get(1).copied().unwrap_or(120.0));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: w!("ClippyGpuGame"), ..Default::default() });
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let h = CreateWindowExW(Default::default(), w!("ClippyGpuGame"), w!("GPU Game"), WS_POPUP | WS_VISIBLE, 0, 0, sw, sh, None, None, Some(inst.into()), None)?;
        let _ = SetForegroundWindow(h);
        if std::env::args().any(|a| a == "nopointer") {
            ShowCursor(false);
        }
        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC { Width: sw as u32, Height: sh as u32, Format: DXGI_FORMAT_R8G8B8A8_UNORM, ..Default::default() },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 3,
            OutputWindow: h,
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
        };
        let (mut chain, mut dev, mut ctx) = (None, None, None);
        D3D11CreateDeviceAndSwapChain(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), Default::default(), None, D3D11_SDK_VERSION, Some(&desc), Some(&mut chain), Some(&mut dev), None, Some(&mut ctx))?;
        let (chain, dev, ctx) = (chain.unwrap(), dev.unwrap(), ctx.unwrap());
        chain.cast::<IDXGIDevice1>().ok();
        let compile = |entry, target| {
            let mut b = None;
            D3DCompile(HLSL.as_ptr().cast(), HLSL.len(), None, None, None, entry, target, 0, 0, &mut b, None).map(|_| {
                let b: ID3DBlob = b.unwrap();
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec()
            })
        };
        let (mut vs, mut ps, mut cb) = (None, None, None);
        dev.CreateVertexShader(&compile(s!("vs"), s!("vs_5_0"))?, None, Some(&mut vs))?;
        dev.CreatePixelShader(&compile(s!("ps"), s!("ps_5_0"))?, None, Some(&mut ps))?;
        dev.CreateBuffer(&D3D11_BUFFER_DESC { ByteWidth: 16, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() }, None, Some(&mut cb))?;
        let cb = cb.unwrap();
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.VSSetShader(vs.as_ref(), None);
        ctx.PSSetShader(ps.as_ref(), None);
        ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: sw as f32, Height: sh as f32, MaxDepth: 1.0, ..Default::default() }]));
        if std::env::args().any(|a| a == "exclusive") {
            println!("exclusive fullscreen: {:?}", chain.SetFullscreenState(true, None));
            chain.ResizeBuffers(0, 0, 0, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING)?;
        }
        let exclusive = std::env::args().any(|a| a == "exclusive");
        let start = std::time::Instant::now();
        let (mut last, mut times) = (start, vec![]);
        while start.elapsed().as_secs_f32() < secs {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
            let data = [start.elapsed().as_secs_f32(), work, 0.0, 0.0];
            ctx.UpdateSubresource(&cb, 0, None, data.as_ptr().cast(), 0, 0);
            let (back, mut rt) = (chain.GetBuffer::<ID3D11Texture2D>(0)?, None);
            dev.CreateRenderTargetView(&back, None, Some(&mut rt))?;
            ctx.OMSetRenderTargets(Some(&[rt]), None);
            ctx.Draw(3, 0);
            chain.Present(0, if exclusive { DXGI_PRESENT(0) } else { DXGI_PRESENT_ALLOW_TEARING }).ok()?;
            let now = std::time::Instant::now();
            if start.elapsed().as_secs_f32() > 5.0 {
                times.push((now - last).as_secs_f64() * 1000.0);
            }
            last = now;
        }
        if exclusive {
            let _ = chain.SetFullscreenState(false, None);
        }
        let total: f64 = times.iter().sum();
        times.sort_by(f64::total_cmp);
        let worst = &times[times.len() - times.len() / 100 - 1..];
        println!("{:.1} fps average, {:.1} fps in the slowest 1%", times.len() as f64 * 1000.0 / total, worst.len() as f64 * 1000.0 / worst.iter().sum::<f64>());
    }
    Ok(())
}
