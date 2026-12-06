//! PROTOTYPE (Windows) — claim: `WDA_EXCLUDEFROMCAPTURE` hides a GPUI window from WGC capture.
//! Run: cargo run --release --bin exclude              (excluded)
//!      cargo run --release --bin exclude -- --control (affinity left alone: the window must show)
//! Opens a magenta GPUI window, sets the affinity on its HWND, then grabs one WGC frame of the
//! monitor it sits on and one of the window itself, saves both under results/ and counts magenta
//! pixels inside the window's rect. Judge the PNGs by eye; the count is a cross-check.
//! The window stays open 30 s afterwards so other capture tools can be tried against it.
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() {
    win::run()
}

#[cfg(windows)]
mod win {
    use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};
    use std::time::{Duration, Instant};
    use windows::Graphics::Capture::*;
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, Interface};

    struct Probe;
    impl Render for Probe {
        fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().bg(rgb(0xff00ff)).text_color(rgb(0x000000)).text_size(px(32.)).p_8()
                .child("RUDÁ PROBE — this magenta window must NOT appear in the capture")
        }
    }

    fn own_windows() -> Vec<HWND> {
        unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
            unsafe {
                let v = &mut *(l.0 as *mut Vec<HWND>);
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid == std::process::id() && IsWindowVisible(h).as_bool() {
                    v.push(h);
                }
            }
            true.into()
        }
        let mut v: Vec<HWND> = vec![];
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
        }
        v
    }

    /// One WGC frame of `item` as (width, height, BGRA bytes).
    fn grab(item: &GraphicsCaptureItem) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
            let (device, ctx) = (device.unwrap(), ctx.unwrap());
            let rt: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            let sz = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, sz)?;
            let session = pool.CreateCaptureSession(item)?;
            session.StartCapture()?;
            // WGC only sends a frame when content changes; keep the latest one seen in 1.5 s.
            let end = Instant::now() + Duration::from_millis(1500);
            let mut frames = 0;
            let mut last = None;
            while Instant::now() < end {
                while let Ok(f) = pool.TryGetNextFrame() {
                    frames += 1;
                    last = Some(f);
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            println!("  frames delivered in 1.5 s: {frames}");
            let Some(f) = last else { anyhow::bail!("no WGC frame") };
            let tex: ID3D11Texture2D = f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging = None;
            device.CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.unwrap();
            ctx.CopyResource(&staging, &tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let (w, h) = (desc.Width, desc.Height);
            let mut out = vec![0u8; (w * h * 4) as usize];
            for y in 0..h as usize {
                let src = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w as usize * 4);
                out[y * w as usize * 4..(y + 1) * w as usize * 4].copy_from_slice(src);
            }
            ctx.Unmap(&staging, 0);
            session.Close()?;
            pool.Close()?;
            Ok((w, h, out))
        }
    }

    /// Saves the frame as PNG and returns magenta pixels inside `rect` (frame coordinates).
    fn save_and_count(name: &str, (w, h, bgra): &(u32, u32, Vec<u8>), rect: RECT) -> usize {
        let mut rgba = bgra.clone();
        for p in rgba.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        let path = format!("results/{name}.png");
        image::save_buffer(&path, &rgba, *w, *h, image::ExtendedColorType::Rgba8).unwrap();
        let mut n = 0;
        for y in rect.top.max(0)..rect.bottom.min(*h as i32) {
            for x in rect.left.max(0)..rect.right.min(*w as i32) {
                let p = &rgba[((y as u32 * w + x as u32) * 4) as usize..][..3];
                if p[0] > 230 && p[1] < 30 && p[2] > 230 {
                    n += 1;
                }
            }
        }
        println!("  saved {path} ({w}x{h}); magenta px in window rect: {n}");
        n
    }

    fn probe(hwnd: HWND, control: bool) {
        unsafe {
            let tag = if control { "control" } else { "excluded" };
            let mut aff = 0u32;
            let _ = GetWindowDisplayAffinity(hwnd, &mut aff);
            println!("hwnd {:?}: display affinity = {aff:#x} ({tag})", hwnd.0);
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let mr = mi.rcMonitor;
            let rel = RECT { left: wr.left - mr.left, top: wr.top - mr.top, right: wr.right - mr.left, bottom: wr.bottom - mr.top };
            let area = ((rel.right - rel.left) * (rel.bottom - rel.top)) as usize;
            println!("window rect {wr:?} on monitor {mr:?} ({area} px)");
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().unwrap();

            println!("WGC monitor capture:");
            match interop.CreateForMonitor::<GraphicsCaptureItem>(mon).map_err(anyhow::Error::from).and_then(|i| grab(&i)) {
                Ok(f) => {
                    save_and_count(&format!("wgc-monitor-{tag}"), &f, rel);
                }
                Err(e) => println!("  failed: {e:#}"),
            }
            println!("WGC window capture:");
            match interop.CreateForWindow::<GraphicsCaptureItem>(hwnd).map_err(anyhow::Error::from).and_then(|i| grab(&i)) {
                Ok(f) => {
                    let full = RECT { left: 0, top: 0, right: f.0 as i32, bottom: f.1 as i32 };
                    save_and_count(&format!("wgc-window-{tag}"), &f, full);
                }
                Err(e) => println!("  failed: {e:#}"),
            }
        }
    }

    pub fn run() {
        let control = std::env::args().any(|a| a == "--control");
        gpui_platform::application().run(move |cx: &mut App| {
            let bounds = Bounds { origin: gpui::point(px(200.), px(200.)), size: size(px(700.), px(420.)) };
            cx.open_window(
                WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
                |_, cx| cx.new(|_| Probe),
            )
            .detach_and_log_err(cx);
            cx.activate(true);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                // On the UI thread that owns the window.
                let wins = own_windows();
                println!("own visible windows: {}", wins.len());
                let Some(&hwnd) = wins.first() else { std::process::exit(1) };
                if !control {
                    let r = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
                    println!("SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE): {r:?}");
                }
                let h = hwnd.0 as isize;
                std::thread::spawn(move || {
                    probe(HWND(h as *mut _), control);
                    println!("window stays open 30 s for by-eye checks with other tools");
                    std::thread::sleep(Duration::from_secs(30));
                    std::process::exit(0);
                });
            })
            .detach();
        });
    }
}
