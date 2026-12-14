//! The process-wide D3D11 device, the device the UI renders with, NV12
//! textures, GPU colour conversion and the CPU readback the `img()`
//! fallback draws (ADR 0002).

use crate::Error;
use std::any::Any;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Foundation::{HMODULE, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::core::Interface;

/// Whether `e` says the GPU or its driver went away (a timeout recovery,
/// a driver update, an unplugged eGPU), so every resource on that device
/// is gone with it.
pub fn is_device_lost(e: &windows::core::Error) -> bool {
    [
        DXGI_ERROR_DEVICE_REMOVED,
        DXGI_ERROR_DEVICE_RESET,
        DXGI_ERROR_DEVICE_HUNG,
        DXGI_ERROR_DRIVER_INTERNAL_ERROR,
    ]
    .contains(&e.code())
}

pub fn backend(what: &str, e: windows::core::Error) -> Error {
    if is_device_lost(&e) {
        Error::DeviceLost(format!("{what}: {e}"))
    } else {
        Error::Backend(format!("{what}: {e}"))
    }
}

/// A D3D11 device and its immediate context. The shared one is on the
/// adapter that drives the primary monitor; capture and encode use it, and
/// decode does when the UI has no device to lend ([`render_device`]).
/// Multithread protected: every pipeline thread uses its immediate context.
#[derive(Clone)]
pub struct Device {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    /// PCI vendor id of the adapter, to pick its encoder.
    pub vendor_id: u32,
    pub adapter: String,
}

// SAFETY: the device is free threaded and its context is multithread
// protected (`SetMultithreadProtected`).
unsafe impl Send for Device {}
// SAFETY: as above.
unsafe impl Sync for Device {}

impl Device {
    /// The shared device, created on first use and again after it was
    /// lost. Whatever was made on a lost device must be made again from
    /// the new one. The lost device is leaked: it is dead, and holders
    /// that still reference it must stay valid until they notice.
    pub fn shared() -> Result<&'static Device, Error> {
        static DEVICE: Mutex<Option<&'static Device>> = Mutex::new(None);
        let mut shared = DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(device) = *shared
            && !device.is_lost()
        {
            return Ok(device);
        }
        let device: &'static Device = Box::leak(Box::new(Device::create()?));
        *shared = Some(device);
        Ok(device)
    }

    /// Whether this device was removed or reset since it was made.
    pub fn is_lost(&self) -> bool {
        // SAFETY: a plain query on a valid device.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    /// Wraps a device made elsewhere (the UI's), protecting it for use
    /// from the pipeline threads.
    pub fn wrap(device: ID3D11Device) -> Result<Device, Error> {
        // SAFETY: plain queries on a valid device.
        let (context, desc) = unsafe {
            let context = device
                .GetImmediateContext()
                .map_err(|e| backend("GetImmediateContext", e))?;
            let desc = device
                .cast::<IDXGIDevice>()
                .and_then(|dxgi| dxgi.GetAdapter())
                .and_then(|adapter| adapter.GetDesc())
                .map_err(|e| backend("adapter of the device", e))?;
            (context, desc)
        };
        Device::finish(device, context, desc.VendorId, &desc.Description)
    }

    fn create() -> Result<Device, Error> {
        let (adapter, desc) = primary_adapter()?;
        let (mut device, mut context) = (None, None);
        // SAFETY: plain D3D11 calls; outputs are owned below.
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| backend("D3D11CreateDevice", e))?;
        }
        let device: ID3D11Device =
            device.ok_or_else(|| Error::Backend("D3D11CreateDevice gave no device".into()))?;
        let context =
            context.ok_or_else(|| Error::Backend("D3D11CreateDevice gave no context".into()))?;
        Device::finish(device, context, desc.VendorId, &desc.Description)
    }

    fn finish(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        vendor_id: u32,
        name: &[u16],
    ) -> Result<Device, Error> {
        let mt: ID3D11Multithread = device.cast().map_err(|e| backend("ID3D11Multithread", e))?;
        // SAFETY: a valid interface.
        let _ = unsafe { mt.SetMultithreadProtected(true) };
        let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        Ok(Device {
            device,
            context,
            vendor_id,
            adapter: String::from_utf16_lossy(&name[..len]),
        })
    }

    /// A GPU-only texture the video processor can write and read.
    pub fn texture(
        &self,
        (w, h): (u32, u32),
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Texture2D, Error> {
        self.create_texture(&D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        })
    }

    /// An NV12 texture filled with one grey level, e.g. for codec tests.
    pub fn grey(&self, (w, h): (u32, u32), luma: u8) -> Result<Texture, Error> {
        self.nv12_from_luma((w, h), &vec![luma; w as usize * h as usize])
    }

    /// An NV12 texture whose picture is `luma` (`w * h` bytes, rows
    /// packed) with neutral chroma: a grey scale image, e.g. a generated
    /// page for the bench.
    pub fn nv12_from_luma(&self, (w, h): (u32, u32), luma: &[u8]) -> Result<Texture, Error> {
        let pitch = w as usize;
        if luma.len() != pitch * h as usize {
            return Err(Error::Backend(format!(
                "{} luma bytes for a {w}x{h} picture",
                luma.len()
            )));
        }
        let mut pixels = luma.to_vec();
        pixels.resize(pitch * h as usize * 3 / 2, 128);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: pitch as u32,
            SysMemSlicePitch: 0,
        };
        let mut out = None;
        // SAFETY: `pixels` holds both planes at `pitch` and outlives the call.
        unsafe {
            self.device
                .CreateTexture2D(&desc, Some(&data), Some(&mut out))
        }
        .map_err(|e| backend("CreateTexture2D", e))?;
        Ok(Texture {
            texture: out.ok_or_else(|| Error::Backend("CreateTexture2D gave no texture".into()))?,
            subresource: 0,
            size: (w, h),
            keep: None,
        })
    }

    fn staging(&self, (w, h): (u32, u32)) -> Result<ID3D11Texture2D, Error> {
        self.create_texture(&D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        })
    }

    fn create_texture(&self, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D, Error> {
        let mut out = None;
        // SAFETY: a valid description; the texture is owned below.
        unsafe { self.device.CreateTexture2D(desc, None, Some(&mut out)) }
            .map_err(|e| backend("CreateTexture2D", e))?;
        out.ok_or_else(|| Error::Backend("CreateTexture2D gave no texture".into()))
    }
}

/// Where the device the UI renders with comes from, once the UI says.
static RENDER_DEVICE: OnceLock<fn() -> Option<ID3D11Device>> = OnceLock::new();

/// Lends decode the device the UI renders with (GPUI's), so decoded
/// textures are drawn with no copy (ADR 0002). Asked again on every
/// keyframe: the UI replaces its device after a device loss. Only the
/// first call counts.
pub fn set_render_device(source: fn() -> Option<ID3D11Device>) {
    let _ = RENDER_DEVICE.set(source);
}

/// The device the UI renders with now, if the UI lends one.
pub fn render_device() -> Option<ID3D11Device> {
    RENDER_DEVICE.get().and_then(|source| source())
}

/// The hardware adapter that drives the primary monitor, else the first.
fn primary_adapter() -> Result<(IDXGIAdapter1, DXGI_ADAPTER_DESC1), Error> {
    // SAFETY: plain DXGI enumeration.
    unsafe {
        let factory: IDXGIFactory1 =
            CreateDXGIFactory1().map_err(|e| backend("CreateDXGIFactory1", e))?;
        let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut first = None;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let mut j = 0;
            while let Ok(output) = adapter.EnumOutputs(j) {
                j += 1;
                if output.GetDesc().is_ok_and(|d| d.Monitor == primary) {
                    return Ok((adapter, desc));
                }
            }
            first.get_or_insert((adapter, desc));
        }
        first.ok_or_else(|| Error::Backend("no hardware graphics adapter".into()))
    }
}

/// One NV12 texture (or one slice of a texture array), plus whatever
/// keeps it from being reused while a frame refers to it.
#[derive(Clone)]
pub struct Texture {
    pub texture: ID3D11Texture2D,
    pub subresource: u32,
    /// The picture's size: the top-left of the texture, which a decoder
    /// may pad (e.g. 1080 lines in a 1088-line texture).
    pub size: (u32, u32),
    pub keep: Option<Arc<dyn Any + Send + Sync>>,
}

// SAFETY: D3D11 resources are free threaded; the device is multithread
// protected. The pixels are only read once a frame is handed on.
unsafe impl Send for Texture {}
// SAFETY: as above.
unsafe impl Sync for Texture {}

impl Texture {
    /// The whole texture's size, padding included.
    pub fn texture_size(&self) -> (u32, u32) {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: a valid texture.
        unsafe { self.texture.GetDesc(&mut desc) };
        (desc.Width, desc.Height)
    }

    pub fn format(&self) -> DXGI_FORMAT {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: a valid texture.
        unsafe { self.texture.GetDesc(&mut desc) };
        desc.Format
    }
}

/// Same texture slice, not same pixels.
impl PartialEq for Texture {
    fn eq(&self, other: &Self) -> bool {
        self.texture == other.texture && self.subresource == other.subresource
    }
}

impl Eq for Texture {}

impl fmt::Debug for Texture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (w, h) = self.size;
        write!(
            f,
            "Texture({w}x{h} @ {:p}[{}])",
            self.texture.as_raw(),
            self.subresource
        )
    }
}

/// A frame read back to memory: tightly packed BGRA rows, as GPUI's
/// `RenderImage` takes them.
#[derive(Clone, PartialEq, Eq)]
pub struct CpuImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl fmt::Debug for CpuImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CpuImage({}x{})", self.width, self.height)
    }
}

impl CpuImage {
    /// The luma (BT.601) of every pixel, `width * height` packed bytes.
    pub fn luma(&self) -> Vec<u8> {
        let (px, _) = self.bgra.as_chunks::<4>();
        px.iter()
            .map(|p| {
                ((u64::from(p[0]) * 29 + u64::from(p[1]) * 150 + u64::from(p[2]) * 77) >> 8) as u8
            })
            .collect()
    }

    /// Mean luma (BT.601), for tests.
    pub fn mean_luma(&self) -> u8 {
        let (px, _) = self.bgra.as_chunks::<4>();
        let n = px.len().max(1) as u64;
        let sum: u64 = px
            .iter()
            .map(|p| (u64::from(p[0]) * 29 + u64::from(p[1]) * 150 + u64::from(p[2]) * 77) >> 8)
            .sum();
        (sum / n) as u8
    }
}

/// Which way a [`Converter`] goes. Rudá's colour contract on both ends is
/// NV12 full range with the BT.601 matrix (ADR 0002).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// A BGRA capture to NV12 for the encoder.
    BgraToNv12,
    /// A decoded NV12 frame to BGRA for drawing.
    Nv12ToBgra,
}

/// GPU colour conversion and scaling with the D3D11 video processor.
pub struct Converter {
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input: (u32, u32),
}

// SAFETY: used from one thread at a time on a multithread protected device.
unsafe impl Send for Converter {}

impl Converter {
    pub fn new(
        device: &Device,
        input: (u32, u32),
        output: (u32, u32),
        direction: Direction,
    ) -> Result<Self, Error> {
        let video: ID3D11VideoDevice = device
            .device
            .cast()
            .map_err(|e| backend("ID3D11VideoDevice", e))?;
        let context: ID3D11VideoContext1 = device
            .context
            .cast()
            .map_err(|e| backend("ID3D11VideoContext1", e))?;
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: input.0,
            InputHeight: input.1,
            OutputFrameRate: rate,
            OutputWidth: output.0,
            OutputHeight: output.1,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let (rgb, yuv) = (
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            DXGI_COLOR_SPACE_YCBCR_FULL_G22_NONE_P709_X601,
        );
        let (from, to) = match direction {
            Direction::BgraToNv12 => (rgb, yuv),
            Direction::Nv12ToBgra => (yuv, rgb),
        };
        // SAFETY: plain video processor setup on objects we hold.
        unsafe {
            let enumerator = video
                .CreateVideoProcessorEnumerator(&desc)
                .map_err(|e| backend("CreateVideoProcessorEnumerator", e))?;
            let processor = video
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|e| backend("CreateVideoProcessor", e))?;
            context.VideoProcessorSetStreamColorSpace1(&processor, 0, from);
            context.VideoProcessorSetOutputColorSpace1(&processor, to);
            context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // Only the picture: a source texture may be larger.
            let picture = RECT {
                left: 0,
                top: 0,
                right: input.0 as i32,
                bottom: input.1 as i32,
            };
            context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&picture));
            context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            Ok(Converter {
                video,
                context,
                enumerator,
                processor,
                input,
            })
        }
    }

    pub fn input(&self) -> (u32, u32) {
        self.input
    }

    /// Converts the input-size top-left of `src` (slice `slice`) into all
    /// of `dst`, scaling to fit.
    pub fn blt(
        &self,
        src: &ID3D11Texture2D,
        slice: u32,
        dst: &ID3D11Texture2D,
    ) -> Result<(), Error> {
        let input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: slice,
                },
            },
        };
        let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        // SAFETY: views of textures we hold; the input view is released
        // after the blit.
        unsafe {
            let mut input = None;
            self.video
                .CreateVideoProcessorInputView(src, &self.enumerator, &input_desc, Some(&mut input))
                .map_err(|e| backend("CreateVideoProcessorInputView", e))?;
            let mut output = None;
            self.video
                .CreateVideoProcessorOutputView(
                    dst,
                    &self.enumerator,
                    &output_desc,
                    Some(&mut output),
                )
                .map_err(|e| backend("CreateVideoProcessorOutputView", e))?;
            let output = output.ok_or_else(|| Error::Backend("no output view".into()))?;
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(input),
                ..Default::default()
            }];
            let result = self
                .context
                .VideoProcessorBlt(&self.processor, &output, 0, &streams);
            std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
            result.map_err(|e| backend("VideoProcessorBlt", e))
        }
    }
}

/// Reads NV12 frames back as BGRA for the `img()` fallback. Its
/// converter and staging texture follow the frame size.
#[derive(Default)]
pub struct Readback {
    state: Option<(Converter, ID3D11Texture2D, ID3D11Texture2D)>,
}

// SAFETY: as for `Converter`.
unsafe impl Send for Readback {}

impl Readback {
    pub fn read(&mut self, device: &Device, frame: &Texture) -> Result<CpuImage, Error> {
        let size = frame.size;
        if self.state.as_ref().is_none_or(|(c, ..)| c.input() != size) {
            let converter = Converter::new(device, size, size, Direction::Nv12ToBgra)?;
            let bgra = device.texture(size, DXGI_FORMAT_B8G8R8A8_UNORM)?;
            let staging = device.staging(size)?;
            self.state = Some((converter, bgra, staging));
        }
        let Some((converter, bgra, staging)) = &self.state else {
            unreachable!("set above")
        };
        converter.blt(&frame.texture, frame.subresource, bgra)?;
        let (w, h) = size;
        let row = w as usize * 4;
        let mut out = vec![0u8; row * h as usize];
        // SAFETY: a staging texture of `size`, mapped for the copy only.
        unsafe {
            device.context.CopyResource(staging, bgra);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            device
                .context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| backend("Map", e))?;
            let base = mapped.pData as *const u8;
            for (y, dst) in out.chunks_exact_mut(row).enumerate() {
                std::ptr::copy_nonoverlapping(
                    base.add(y * mapped.RowPitch as usize),
                    dst.as_mut_ptr(),
                    row,
                );
            }
            device.context.Unmap(staging, 0);
        }
        Ok(CpuImage {
            width: w,
            height: h,
            bgra: out,
        })
    }
}
