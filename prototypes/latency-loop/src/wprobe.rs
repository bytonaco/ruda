//! PROTOTYPE (Windows): `latency-loop probe` — capability inventory without a Share.
//! Adapters, HW encoder MFTs per codec and what each accepts (low-latency, temporal layers, LTR),
//! decoder MFTs, and D3D11 (DXVA) decoder profiles the GPU exposes with or without an MFT.

use crate::wcodec::*;
use crate::wd3d::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

pub fn run() -> anyhow::Result<()> {
    mf_init();
    let list = adapters()?;
    println!("== adapters");
    for (a, d) in &list {
        let mut outs = vec![];
        let mut j = 0;
        while let Ok(o) = unsafe { a.EnumOutputs(j) } {
            if let Ok(od) = unsafe { o.GetDesc() } {
                let r = od.DesktopCoordinates;
                outs.push(format!("{} {}x{}", wstr(&od.DeviceName), r.right - r.left, r.bottom - r.top));
            }
            j += 1;
        }
        println!("  {} (LUID {:08x}:{:08x}, VRAM {} MB) outputs: [{}]", wstr(&d.Description), d.AdapterLuid.HighPart, d.AdapterLuid.LowPart, d.DedicatedVideoMemory >> 20, outs.join(", "));
        if let Ok(d3d) = create_on(a, d) {
            dxva_profiles(&d3d);
        }
    }

    for (cname, sub, hevc) in [("H.264", MFVideoFormat_H264, false), ("HEVC", MFVideoFormat_HEVC, true)] {
        println!("\n== {cname} encoder MFTs (hardware)");
        for m in enum_mfts(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(MFVideoFormat_NV12), Some(sub)) {
            let adapter = list.iter().find(|(_, d)| Some(d.VendorId) == m.vendor);
            println!("  -- {} (vendor {:04x?}, adapter {})", m.name, m.vendor, adapter.map(|(_, d)| wstr(&d.Description)).unwrap_or("?".into()));
            let Some((a, d)) = adapter else { continue };
            let Ok(d3d) = create_on(a, d) else { continue };
            unsafe { std::env::set_var("ENCODER", &m.name) };
            match open_encoder(&d3d, &EncoderConfig { width: 1920, height: 1080, fps: 60, bps: 8_000_000, hevc, temporal_layers: 2, log: true }) {
                Ok((_mft, api, _)) => {
                    for (n, k) in [
                        ("AVEncVideoTemporalLayerCount", CODECAPI_AVEncVideoTemporalLayerCount),
                        ("AVEncVideoSelectLayer", CODECAPI_AVEncVideoSelectLayer),
                        ("AVEncVideoMaxNumRefFrame", CODECAPI_AVEncVideoMaxNumRefFrame),
                        ("AVEncVideoLTRBufferControl", CODECAPI_AVEncVideoLTRBufferControl),
                        ("AVEncVideoMarkLTRFrame", CODECAPI_AVEncVideoMarkLTRFrame),
                        ("AVEncVideoUseLTRFrame", CODECAPI_AVEncVideoUseLTRFrame),
                        ("AVEncVideoForceKeyFrame", CODECAPI_AVEncVideoForceKeyFrame),
                        ("AVEncSliceControlMode", CODECAPI_AVEncSliceControlMode),
                        ("AVEncCommonQualityVsSpeed", CODECAPI_AVEncCommonQualityVsSpeed),
                        ("AVEncVideoEncodeQP", CODECAPI_AVEncVideoEncodeQP),
                        ("AVEncVideoEncodeFrameTypeQP", CODECAPI_AVEncVideoEncodeFrameTypeQP),
                        ("AVEncAdaptiveMode", CODECAPI_AVEncAdaptiveMode),
                    ] {
                        let sup = unsafe { api.IsSupported(&k).is_ok() };
                        println!("     {n:32} supported={sup:<5} value={:<10} range={}", cap_get(&api, &k).unwrap_or("-".into()), cap_range(&api, &k).unwrap_or("-".into()));
                    }
                    // Try driving LTR the way the spec would: 1 LTR frame, trust-until-ack mode.
                    cap_set(&api, "AVEncVideoLTRBufferControl=1 (mode 1)", &CODECAPI_AVEncVideoLTRBufferControl, VARIANT::from(1u32 | (1 << 16)), true);
                    let mut rcs = vec![];
                    for (n, v) in [("CBR", 0u32), ("PeakVBR", 2), ("Quality", 3), ("LowDelayVBR", 5), ("GlobalVBR", 6), ("GlobalLowDelayVBR", 7)] {
                        if cap_set(&api, n, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(v), false) {
                            rcs.push(n);
                        }
                    }
                    println!("     rate-control modes accepted: {}", rcs.join(", "));
                }
                Err(e) => println!("     open failed: {e:#}"),
            }
        }
        println!("\n== {cname} decoder MFTs (all)");
        for m in enum_mfts(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ALL, Some(sub), None) {
            let t: Option<IMFTransform> = unsafe { m.activate.ActivateObject().ok() };
            let at = t.as_ref().and_then(|t| unsafe { t.GetAttributes().ok() });
            let get = |k: &GUID| at.as_ref().and_then(|a| unsafe { a.GetUINT32(k).ok() }).unwrap_or(0);
            println!("  {} (hardware={}, async={}, d3d11-aware={})", m.name, m.hardware, get(&MF_TRANSFORM_ASYNC), get(&MF_SA_D3D11_AWARE));
        }
    }
    let hevc_ext = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "(Get-AppxPackage Microsoft.HEVCVideoExtension).Version"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("\nHEVC Video Extension (Store) installed: {}", if hevc_ext.is_empty() { "no".into() } else { hevc_ext });
    Ok(())
}

fn dxva_profiles(d3d: &D3D) {
    let names: [(&str, GUID); 6] = [
        ("H264_VLD_NOFGT", D3D11_DECODER_PROFILE_H264_VLD_NOFGT),
        ("HEVC_VLD_MAIN", D3D11_DECODER_PROFILE_HEVC_VLD_MAIN),
        ("HEVC_VLD_MAIN10", D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10),
        ("AV1_VLD_PROFILE0", D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0),
        ("VP9_VLD_PROFILE0", D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0),
        ("H264_VLD_STEREO", D3D11_DECODER_PROFILE_H264_VLD_STEREO_NOFGT),
    ];
    let Ok(vdev) = d3d.device.cast::<ID3D11VideoDevice>() else { return };
    let n = unsafe { vdev.GetVideoDecoderProfileCount() };
    let mut have = vec![];
    for i in 0..n {
        if let Ok(g) = unsafe { vdev.GetVideoDecoderProfile(i) } {
            if let Some((name, _)) = names.iter().find(|(_, p)| *p == g) {
                have.push(*name);
            }
        }
    }
    println!("     D3D11 decoder profiles: {}", have.join(", "));
}
