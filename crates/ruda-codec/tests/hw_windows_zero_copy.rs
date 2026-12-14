//! Real Media Foundation decoding on a device the UI lends (ADR 0002). Its
//! own test binary: the lent device is process-wide. Run with
//! `cargo test -p ruda-codec --features hw -- --ignored`; it probes first
//! and skips with a logged reason.
#![cfg(all(feature = "hw", target_os = "windows"))]

use ruda_capture::windows::{Device, Frame, set_render_device};
use ruda_codec::windows::{MfDecoder, MfEncoder};
use ruda_codec::{Decoder, EncodeConfig, Encoder, Error, GpuFrame, Kind};
use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

const CONFIG: EncodeConfig = EncodeConfig {
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 5_000_000,
    kind: Kind::H264,
    max_qp: None,
};

/// Stands in for GPUI's device: a separate device on the same adapter.
fn lent() -> Option<windows::Win32::Graphics::Direct3D11::ID3D11Device> {
    use std::sync::OnceLock;
    static LENT: OnceLock<Option<Device>> = OnceLock::new();
    LENT.get_or_init(|| Device::shared().ok().cloned())
        .as_ref()
        .map(|d| d.device.clone())
}

#[test]
#[ignore = "hw: needs a hardware H.264 encoder and decoder"]
fn frames_decoded_on_the_lent_device_skip_the_readback() {
    let mut enc = match MfEncoder::new(CONFIG) {
        Ok(enc) => enc,
        Err(Error::NoHardware) => return eprintln!("skipped: no hardware H.264 encoder"),
        Err(e) => panic!("encoder: {e}"),
    };
    let mut dec = match MfDecoder::new() {
        Ok(dec) => dec,
        Err(Error::NoHardware) => return eprintln!("skipped: no hardware H.264 decoder"),
        Err(e) => panic!("decoder: {e}"),
    };
    set_render_device(lent);
    let device = Device::shared().unwrap();
    let grey = GpuFrame::Native(Frame {
        texture: device.grey((CONFIG.width, CONFIG.height), 90).unwrap(),
        frame_id: 0,
        capture_ts_us: 0,
        image: None,
    });
    let out = enc.encode(grey, true).unwrap();
    let GpuFrame::Native(frame) = dec.decode(&out.data).unwrap() else {
        panic!("not a native frame")
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: a valid texture.
    unsafe { frame.texture.texture.GetDesc(&mut desc) };
    assert_eq!(desc.Format, DXGI_FORMAT_NV12);
    if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 == 0 {
        // The decoder ignored the bind flags: the fallback must hold.
        assert!(
            frame.image.is_some(),
            "an unsampleable texture is read back"
        );
        eprintln!("this decoder gives no shader-readable textures: img() fallback");
    } else {
        assert!(frame.image.is_none(), "a drawable texture is not read back");
    }
    assert_eq!(frame.texture.size, (CONFIG.width, CONFIG.height));
}
