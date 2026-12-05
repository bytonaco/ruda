//! PROTOTYPE (Windows): D3D11 device on a chosen adapter, video-processor colour/scale conversion,
//! small CPU readbacks for the barcode, and window helpers.

use crate::common::*;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, LUID, POINT, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, Result};

/// Wrapper that asserts a COM pointer may cross threads (D3D11 device is multithread-protected,
/// MF async MFTs are free-threaded). Prototype only.
pub struct Sx<T>(pub T);
unsafe impl<T> Send for Sx<T> {}
unsafe impl<T> Sync for Sx<T> {}
impl<T: Clone> Clone for Sx<T> {
    fn clone(&self) -> Self {
        Sx(self.0.clone())
    }
}

#[derive(Clone)]
pub struct D3D {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub adapter_name: String,
    pub luid: LUID,
    pub vendor: u32,
}
unsafe impl Send for D3D {}
unsafe impl Sync for D3D {}

pub fn wstr(s: &[u16]) -> String {
    String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())])
}

pub fn adapters() -> Result<Vec<(IDXGIAdapter1, DXGI_ADAPTER_DESC1)>> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut v = vec![];
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            let d = a.GetDesc1()?;
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
                v.push((a, d));
            }
            i += 1;
        }
        Ok(v)
    }
}

pub fn primary_monitor() -> (HMONITOR, RECT) {
    unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        (m, mi.rcMonitor)
    }
}

/// Picks the adapter: `ADAPTER=<substring>` env, else `luid` if given, else the one driving the primary monitor.
pub fn create(luid: Option<LUID>) -> anyhow::Result<D3D> {
    let list = adapters()?;
    let (prim, _) = primary_monitor();
    let want = std::env::var("ADAPTER").ok().map(|s| s.to_lowercase());
    let pick = list
        .iter()
        .find(|(_, d)| want.as_ref().is_some_and(|w| wstr(&d.Description).to_lowercase().contains(w)))
        .or_else(|| luid.and_then(|l| list.iter().find(|(_, d)| d.AdapterLuid == l)))
        .or_else(|| {
            list.iter().find(|(a, _)| unsafe {
                let mut j = 0;
                while let Ok(o) = a.EnumOutputs(j) {
                    if o.GetDesc().map(|d| d.Monitor == prim).unwrap_or(false) {
                        return true;
                    }
                    j += 1;
                }
                false
            })
        })
        .or(list.first())
        .ok_or_else(|| anyhow::anyhow!("no hardware adapter"))?;
    create_on(&pick.0, &pick.1)
}

pub fn create_on(adapter: &IDXGIAdapter1, desc: &DXGI_ADAPTER_DESC1) -> anyhow::Result<D3D> {
    unsafe {
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )?;
        let device: ID3D11Device = device.unwrap();
        let mt: ID3D11Multithread = device.cast()?;
        let _ = mt.SetMultithreadProtected(true);
        Ok(D3D { device, ctx: ctx.unwrap(), adapter_name: wstr(&desc.Description), luid: desc.AdapterLuid, vendor: desc.VendorId })
    }
}

impl D3D {
    pub fn texture(&self, w: u32, h: u32, fmt: DXGI_FORMAT, staging: bool) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: fmt,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: if staging { D3D11_USAGE_STAGING } else { D3D11_USAGE_DEFAULT },
            BindFlags: if staging { 0 } else { (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32 },
            CPUAccessFlags: if staging { D3D11_CPU_ACCESS_READ.0 as u32 } else { 0 },
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut t))? };
        Ok(t.unwrap())
    }
}

/// GPU colour conversion + scaling (BGRA -> NV12 for the Sharer, NV12 -> BGRA for the Viewer).
pub struct Vp {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
    en: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    pub in_size: (u32, u32),
    pub out_size: (u32, u32),
}
unsafe impl Send for Vp {}

impl Vp {
    pub fn new(d3d: &D3D, in_w: u32, in_h: u32, out_w: u32, out_h: u32, rgb_to_yuv: bool) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = d3d.device.cast()?;
            let vctx: ID3D11VideoContext1 = d3d.ctx.cast()?;
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let en = vdev.CreateVideoProcessorEnumerator(&desc)?;
            let vp = vdev.CreateVideoProcessor(&en, 0)?;
            let (cin, cout) = if rgb_to_yuv {
                (DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709)
            } else {
                (DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)
            };
            vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, cin);
            vctx.VideoProcessorSetOutputColorSpace1(&vp, cout);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            Ok(Vp { vdev, vctx, en, vp, in_size: (in_w, in_h), out_size: (out_w, out_h) })
        }
    }

    pub fn blt(&self, src: &ID3D11Texture2D, src_slice: u32, dst: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: src_slice } },
            };
            let mut iv = None;
            self.vdev.CreateVideoProcessorInputView(src, &self.en, &ivd, Some(&mut iv))?;
            let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut ov = None;
            self.vdev.CreateVideoProcessorOutputView(dst, &self.en, &ovd, Some(&mut ov))?;
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(iv),
                ..Default::default()
            };
            let mut streams = [stream];
            let r = self.vctx.VideoProcessorBlt(&self.vp, ov.as_ref().unwrap(), 0, &streams);
            std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            r
        }
    }
}

/// Reads 3 rows of a BGRA texture around normalised row `y0` and decodes the barcode.
pub struct BarReader {
    staging: Option<(ID3D11Texture2D, u32)>,
}
unsafe impl Send for BarReader {}

impl BarReader {
    pub fn new() -> Self {
        BarReader { staging: None }
    }
    pub fn read(&mut self, d3d: &D3D, tex: &ID3D11Texture2D, l: BarLayout) -> Option<u32> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let (w, h) = (desc.Width, desc.Height);
            let y = (l.y0 * h as f32) as u32;
            if l.pitch <= 0.0 || y < 2 || y + 2 >= h {
                return None;
            }
            if self.staging.as_ref().map(|s| s.1) != Some(w) {
                self.staging = Some((d3d.texture(w, 3, DXGI_FORMAT_B8G8R8A8_UNORM, true).ok()?, w));
            }
            let st = &self.staging.as_ref()?.0;
            let bx = D3D11_BOX { left: 0, top: y - 1, front: 0, right: w, bottom: y + 2, back: 1 };
            d3d.ctx.CopySubresourceRegion(st, 0, 0, 0, 0, tex, 0, Some(&bx));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            d3d.ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
            let base = m.pData as *const u8;
            let pitch = m.RowPitch as usize;
            let r = read_barcode_luma(w as usize, h as usize, l, |x, yy| {
                let p = base.add((yy + 1 - y as usize) * pitch + x * 4);
                ((*p as u32 * 29 + *p.add(1) as u32 * 150 + *p.add(2) as u32 * 77) >> 8) as u8
            });
            d3d.ctx.Unmap(st, 0);
            r
        }
    }
}

/// Full-frame BGRA readback into a tightly packed Vec (for GPUI `img()`).
pub struct FrameReader {
    staging: Option<(ID3D11Texture2D, u32, u32)>,
}
unsafe impl Send for FrameReader {}

impl FrameReader {
    pub fn new() -> Self {
        FrameReader { staging: None }
    }
    pub fn read(&mut self, d3d: &D3D, tex: &ID3D11Texture2D) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            let (w, h) = (desc.Width, desc.Height);
            if self.staging.as_ref().map(|s| (s.1, s.2)) != Some((w, h)) {
                self.staging = Some((d3d.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, true)?, w, h));
            }
            let st = &self.staging.as_ref().unwrap().0;
            d3d.ctx.CopyResource(st, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            d3d.ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let mut out = vec![0u8; (w * h * 4) as usize];
            let row = (w * 4) as usize;
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping((m.pData as *const u8).add(y * m.RowPitch as usize), out.as_mut_ptr().add(y * row), row);
            }
            d3d.ctx.Unmap(st, 0);
            Ok((w, h, out))
        }
    }
}

/// Visible top-level windows of this process.
pub fn own_windows() -> Vec<HWND> {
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

/// Client-area origin of `h` in physical screen pixels.
pub fn client_origin(h: HWND) -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(h, &mut p);
    }
    (p.x, p.y)
}

pub fn exclude_from_capture(h: HWND) -> Result<()> {
    unsafe { SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) }
}
