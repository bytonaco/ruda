//! PROTOTYPE (Windows): Windows.Graphics.Capture of the primary monitor as BGRA D3D11 textures.
//! Reports whether the yellow border can be turned off unpackaged and the capture session's knobs.

use crate::wd3d::*;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::Interface;

/// Called on the WGC free-threaded pool thread with the frame texture and the frame's
/// SystemRelativeTime (QPC 100 ns units).
pub type FrameCb = Box<dyn FnMut(&ID3D11Texture2D, i64) + Send>;

pub struct Capture {
    _pool: Direct3D11CaptureFramePool,
    _session: GraphicsCaptureSession,
    pub size: (u32, u32),
}

pub fn monitor_size() -> (u32, u32) {
    let (_, r) = primary_monitor();
    ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
}

pub fn start(d3d: &D3D, cb: FrameCb) -> anyhow::Result<Capture> {
    unsafe {
        println!("capture: WGC supported: {}", GraphicsCaptureSession::IsSupported()?);
        // Win11: ask for borderless capture (consent may be needed for unpackaged apps).
        match GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|op| op.join()) {
            Ok(s) => println!("capture: RequestAccessAsync(Borderless) -> {s:?}"),
            Err(e) => println!("capture: RequestAccessAsync(Borderless) failed: {e}"),
        }
        let dxgi: IDXGIDevice = d3d.device.cast()?;
        let rt_dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
        let (mon, _) = primary_monitor();
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = interop.CreateForMonitor(mon)?;
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt_dev, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let cb = std::sync::Mutex::new(cb);
        let report = |what: &str, r: windows::core::Result<()>| match r {
            Ok(()) => println!("capture: {what}: ok"),
            Err(e) => println!("capture: {what}: FAILED {e}"),
        };
        report("IsCursorCaptureEnabled=true", session.SetIsCursorCaptureEnabled(true));
        report("IsBorderRequired=false", session.SetIsBorderRequired(false));
        // 24H2+: lets WGC deliver faster than the default
        report(
            "MinUpdateInterval=1ms",
            session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: 10_000 }),
        );
        pool.FrameArrived(&windows::Foundation::TypedEventHandler::new(move |p: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
            let p = p.ok()?;
            while let Ok(frame) = p.TryGetNextFrame() {
                let t = frame.SystemRelativeTime()?.Duration;
                let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                let tex: ID3D11Texture2D = access.GetInterface()?;
                (cb.lock().unwrap())(&tex, t);
            }
            Ok(())
        }))?;
        session.StartCapture()?;
        println!("capture: primary monitor {}x{} px on {}", size.Width, size.Height, d3d.adapter_name);
        Ok(Capture { _pool: pool, _session: session, size: (size.Width as u32, size.Height as u32) })
    }
}

/// QPC "now" in 100 ns units, comparable with WGC SystemRelativeTime.
pub fn qpc_100ns() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut c, mut f) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as i128 * 10_000_000 / f as i128) as i64
}
