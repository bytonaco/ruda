# Research: Windows HEVC decode without the Store extension

Ticket: [Research Windows HEVC decode without the Store extension](https://github.com/joaotonaco/ruda/issues/26). Researched 2026-12-05. Facts only; no product decision is made here.

Question: can Rudá hardware-decode HEVC on Windows 11 without the Microsoft Store "HEVC Video Extensions"? How do you drive `ID3D11VideoDecoder` (DXVA) for HEVC from Rust, and which crates help? How do Chromium and Firefox decode HEVC on Windows? How do you detect the extension's MFT at runtime? Is the extension preinstalled on OEM Windows 11 images?

Builds on [media-codecs.md](media-codecs.md) (Windows codec options) and the Windows latency loop ([#18](https://github.com/joaotonaco/ruda/issues/18)): on Win11 26200 with an RTX 5060, the only MF HEVC decoder was the Store extension, while D3D11 exposed `HEVC_VLD_MAIN`/`MAIN10`.

## Versions checked

| Item | Version / date | Source |
|---|---|---|
| `windows` crate | 0.101.0 latest on crates.io; symbols checked in 0.62.2 source (local registry) | [crates.io](https://crates.io/crates/windows), [windows-docs-rs](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11VideoContext.html) |
| Chromium | `main` @ `e6812bd7` (2026-12-05) | [chromium/chromium mirror](https://github.com/chromium/chromium/tree/main/media/gpu/windows) |
| Firefox | `main` @ `3b9fb2f9` (2026-12-05) | [mozilla-firefox/firefox](https://github.com/mozilla-firefox/firefox/tree/main/dom/media/platforms/wmf) |
| `cros-codecs` | 0.0.6 (2025-06-18; repo active 2026-10-21) | [crates.io](https://crates.io/crates/cros-codecs), [chromeos/cros-codecs](https://github.com/chromeos/cros-codecs) |
| `ffmpeg-next` | 9.1.0 | [crates.io](https://crates.io/crates/ffmpeg-next) |
| Store listings | as of 2026-12-05 | Store catalog API (product IDs below) |

## 1. Answer: yes, through DXVA directly

- **The Store extension is just an MFT.** Microsoft's HEVC decoder page lists the DLLs as `hevcdecoder.dll` and `hevcdecoder_store.dll`, and says the decoder "supports DX11 and DX12 DXVA" ([MS: H.265 decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-decoder)). HEVC is not in MF's list of natively supported video codecs ([MS: supported formats](https://learn.microsoft.com/en-us/windows/win32/medfound/supported-media-formats-in-media-foundation)). The MFT parses the bitstream and drives the same GPU DXVA decoder that the app can drive itself.
- **The GPU decoder is reachable without MF.** `ID3D11VideoDevice` exposes the driver's decode profiles. `D3D11_DECODER_PROFILE_HEVC_VLD_MAIN` / `_MAIN10` are the GUIDs the latency loop already saw ([MS: D3D11 decoding steps](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation)). Chromium, FFmpeg and GStreamer all decode HEVC this way, with no MF (section 3).
- **The cost:** the app must parse HEVC (VPS/SPS/PPS/slice header), run the reference-picture logic (POC, RPS, DPB), and fill the DXVA structures each frame. The GPU does the entropy decoding and reconstruction (VLD profile = "off-host VLD").

## 2. Driving `ID3D11VideoDecoder` for HEVC

### Call sequence (MS Learn)

From [Supporting Direct3D 11 Video Decoding in MF](https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation). That page is written for MFT authors, but the D3D11 calls are the same for an app:

1. `ID3D11Device` → QI `ID3D11VideoDevice`. Immediate context → QI `ID3D11VideoContext`. MS recommends `ID3D10Multithread::SetMultithreadProtected(TRUE)` to avoid deadlocks around `GetDecoderBuffer`/`ReleaseDecoderBuffer`.
2. Find a profile with `GetVideoDecoderProfileCount`/`GetVideoDecoderProfile`, then `CheckVideoDecoderFormat(guid, DXGI_FORMAT_NV12 | P010)`, then `GetVideoDecoderConfigCount`/`GetVideoDecoderConfig` with a `D3D11_VIDEO_DECODER_DESC`.
3. Create the output textures as one `Texture2D` array (`ArraySize` = reference frames + buffering) with `D3D11_BIND_DECODER`. Add `D3D11_BIND_SHADER_RESOURCE` so GPUI's NV12 shader can sample it. Create one `ID3D11VideoDecoderOutputView` per slice of the array.
4. `CreateVideoDecoder`. Then, for each frame: `DecoderBeginFrame(decoder, output_view)` → `GetDecoderBuffer` / fill / `ReleaseDecoderBuffer` for each buffer type → `SubmitDecoderBuffers` → `DecoderEndFrame`. Use each buffer type at most once per submit.
- **Device flags.** `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` only forces creation to fail on pre-WDDM-1.2 drivers. On feature level 10+ the runtime "will use that feature level regardless of video support" ([MS: D3D11_CREATE_DEVICE_FLAG](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ne-d3d11-d3d11_create_device_flag)). GPUI's device (FL 11_1/11_0/10_1, `BGRA_SUPPORT`, [gpui-video-rendering.md](gpui-video-rendering.md)) does not need to be recreated. This is consistent with the 7 concurrent DXVA sessions in the latency loop.

### Per-frame buffers (HEVC DXVA spec)

- **Picture parameters:** `DXVA_PicParams_HEVC` (dxva.h, Windows 8.1+). It holds SPS/PPS-derived fields, `CurrPic`, `RefPicList[15]` + `PicOrderCntValList[15]`, `RefPicSetStCurrBefore/After/LtCurr[8]`, `IrapPicFlag`/`IdrPicFlag`/`IntraPicFlag`, `wNumBitsForShortTermRPSInSlice`, and `StatusReportFeedbackNumber` ([MS: DXVA_PicParams_HEVC](https://learn.microsoft.com/en-us/windows/win32/medfound/dxva-picparams-hevc)). The RPS and DPB derivation (spec 8.3) is done by the app.
- **Range extension:** `DXVA_PicParams_HEVC_RangeExt` (Windows 11 24H2+). Main/Main10 accelerators "are free to ignore the extra bytes" ([MS: RangeExt](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/dxva/ns-dxva-dxva_picparams_hevc_rangeext)). Not needed for Main/Main10.
- **Quant matrix:** `DXVA_Qmatrix_HEVC`, only when `scaling_list_enabled_flag` is set.
- **Bitstream + slice control:** slice NAL units with a `00 00 01` start code in the bitstream buffer, plus one `DXVA_Slice_HEVC_Short` per slice (offset, size). This is the "short" format, where the driver parses the slice header. Chromium does exactly this (`AppendBitstreamAndSliceDataWithStartCode<DXVA_Slice_HEVC_Short>`, `d3d_h265_accelerator.cc`), and so does FFmpeg (`fill_slice_short`, [dxva2_hevc.c](https://github.com/FFmpeg/FFmpeg/blob/master/libavcodec/dxva2_hevc.c)).
- **Spec document.** "DirectX Video Acceleration Specification for HEVC" v1.0 (Word download; covers Main, Main Still, Main10, VLD only) ([Microsoft Download 39947](https://www.microsoft.com/download/details.aspx?id=39947)).

### Rust bindings

- **`windows` crate (Microsoft).** `Win32_Graphics_Direct3D11` has `ID3D11VideoDevice`, `ID3D11VideoContext` (`DecoderBeginFrame`, `GetDecoderBuffer`, `ReleaseDecoderBuffer`, `SubmitDecoderBuffers`, `DecoderEndFrame`), `ID3D11VideoDecoder`, `D3D11_DECODER_PROFILE_HEVC_VLD_MAIN`/`MAIN10`, and the `D3D11_VIDEO_DECODER_BUFFER_*` types ([windows-docs-rs](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11VideoContext.html); grep of 0.62.2 source).
- **No HEVC DXVA structs in `windows`.** The 0.62.2 source has `DXVA2_*` (dxva2api.h) but no `DXVA_PicParams_HEVC`, `DXVA_Slice_HEVC_Short`, `DXVA_PicEntry_HEVC` or `DXVA_Qmatrix_HEVC`. Those live in `dxva.h`, a header documented with the driver DDIs. Rudá would hand-write `#[repr(C)]` mirrors of them, including the bitfield unions. This was not re-checked in 0.101.0.

### Parsing / DPB crates

| Crate | Fit | Notes |
|---|---|---|
| `cros-codecs` 0.0.6 (BSD-3, ChromeOS team) | **Best parser fit** | With default features only `codec::h265::parser` (+ `dpb`, `picture`) builds; its only non-optional dependency is `log`. `SliceHeader` exposes `st_rps_bits` and `header_bit_size` (the DXVA `wNumBitsForShortTermRPSInSlice`). The stateless decoder (POC/RPS/DPB driving) sits behind the `backend` feature, which pulls in `nix`/`gbm`/`drm`, so it is Linux-only. On Windows you would port that logic, not link it ([lib.rs](https://github.com/chromeos/cros-codecs/blob/main/src/lib.rs), [Cargo features](https://crates.io/crates/cros-codecs/0.0.6)). |
| `scuffle-h265` 0.2.2 | SPS only | "A pure Rust H.265 header decoder". Not enough for slice headers/RPS. |
| `kodecs-h265` 0.2.5 | Parser (NAL, VPS, SPS, PPS, slice headers) | New, little adoption; unvetted. |
| `ffmpeg-next` 9.1.0 / `ffmpeg-sys-next` | Complete path, via C | libavcodec's HEVC decoder + `dxva2_hevc.c` hwaccel on D3D11VA. `AVD3D11VADeviceContext.device` is user-settable ("the only mandatory field"), so FFmpeg can decode on GPUI's `ID3D11Device`; supply lock callbacks ([hwcontext_d3d11va.h](https://github.com/FFmpeg/FFmpeg/blob/master/libavutil/hwcontext_d3d11va.h)). This brings back the FFmpeg DLL / LGPL / maintenance-mode costs from media-codecs.md §3. |
| GStreamer `d3d11h265dec` / `d3d12h265dec` (gst-plugins-bad) | Complete path, via C | "A Direct3D11/DXVA based H.265 video decoder", subclass of `GstDxvaH265Decoder` ([d3d11h265dec](https://gstreamer.freedesktop.org/documentation/d3d11/d3d11h265dec.html), [d3d12h265dec](https://gstreamer.freedesktop.org/documentation/d3d12/d3d12h265dec.html)). Large runtime. |

Size reference for a hand-written path: Chromium's `h265_parser.cc` is 2401 lines, `h265_decoder.cc` (POC/RPS/DPB) 1481, and `d3d_h265_accelerator.cc` (DXVA fill) 681 (line counts at `e6812bd7`).

### Rudá-specific simplifications (derived)

- Rudá controls the encoder (NVENC/MF/VT with no B-frames, infinite GOP, per #18), so reordering is not needed: `NoPicReorderingFlag`-style streams, output in decode order, one frame in → one frame out after `DecoderEndFrame`. The decoder still has to handle general RPS/long-term refs if LTR is ever driven, and streams from VT on Mac Sharers.
- Chromium enforces a **144×144 minimum for HEVC on NVIDIA** (`kMinHEVCResolutionForNvidia`, `supported_profile_helpers.cc`) and 64×64 elsewhere.

## 3. How browsers decode HEVC on Windows

### Chromium: DXVA directly, no extension

- Build flag `enable_hevc_parser_and_hw_decoder` is on for Windows when `proprietary_codecs` ([media_options.gni](https://github.com/chromium/chromium/blob/main/media/media_options.gni)). Feature `kPlatformHEVCDecoderSupport` is `FEATURE_ENABLED_BY_DEFAULT` ([media_switches.cc](https://github.com/chromium/chromium/blob/main/media/base/media_switches.cc)).
- Pipeline: `H265Parser` (`media/parsers`) → generic `H265Decoder` (POC/RPS/DPB, `media/gpu/h265_decoder.cc`) → `D3DH265Accelerator`, which fills `DXVA_PicParams_HEVC` / `DXVA_Qmatrix_HEVC` / `DXVA_Slice_HEVC_Short` ([d3d_h265_accelerator.cc](https://github.com/chromium/chromium/blob/main/media/gpu/windows/d3d_h265_accelerator.cc)). This runs on a D3D11 or (behind `kD3D12VideoDecoder`) D3D12 video decoder wrapper ([d3d_video_decoder.cc](https://github.com/chromium/chromium/blob/main/media/gpu/windows/d3d_video_decoder.cc)). Profile mapping: Main/Main Still → `D3D11_DECODER_PROFILE_HEVC_VLD_MAIN`, Main10 → `_MAIN10`, RExt via vendor GUIDs ([d3d_decoder_configurator.cc](https://github.com/chromium/chromium/blob/main/media/gpu/windows/d3d_decoder_configurator.cc)). No MF is involved, so the Store extension is irrelevant. Chromium does not fall back to software HEVC: if the GPU has no profile, there is no HEVC.

### Firefox: MF only, so it needs the extension

- `WMFDecoderModule::CreateMFTDecoder` for HEVC calls `MFTDecoder::Create(MFT_CATEGORY_VIDEO_DECODER, MFVideoFormat_HEVC, MFVideoFormat_NV12)`, which is `MFTEnumEx(..., MFT_ENUM_FLAG_SORTANDFILTER, ...)`. Zero results → `WINCODEC_ERR_COMPONENTNOTFOUND`, logged as "Lacking of HEVC extension" and recorded in `sLackOfExtensionTypes` ([WMFDecoderModule.cpp](https://github.com/mozilla-firefox/firefox/blob/main/dom/media/platforms/wmf/WMFDecoderModule.cpp), [MFTDecoder.cpp](https://github.com/mozilla-firefox/firefox/blob/main/dom/media/platforms/wmf/MFTDecoder.cpp)). HEVC also requires DXVA to be enabled; `media.hevc.enabled` defaults to `true` ([StaticPrefList.yaml](https://github.com/mozilla-firefox/firefox/blob/main/modules/libpref/init/StaticPrefList.yaml)).

## 4. Detecting the extension at runtime

- **Firefox's approach is the reference:** `MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, {MFMediaType_Video, MFVideoFormat_HEVC}, {MFMediaType_Video, MFVideoFormat_NV12})`. Count 0 means no MF HEVC decoder. `MFTEnumEx` returns `S_OK` with count 0 when nothing matches, so check the count ([MS: MFTEnumEx](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftenumex)).
- **Flags matter.** Flags `0` = `SYNCMFT | LOCALMFT | SORTANDFILTER`. Hardware MFTs are listed only with `MFT_ENUM_FLAG_HARDWARE`, async ones only with `ASYNCMFT`. To ask "is there any MF HEVC decoder", OR in `SYNCMFT | ASYNCMFT | HARDWARE` ([MS: MFTEnumEx](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftenumex)). OEMs can hide hardware decoders with `HKLM\SOFTWARE\Microsoft\Windows Media Foundation\HardwareMFT\EnableDecoders = 0` (same page).
- **Identifying the Store MFT** (if it matters which one matched): read `MFT_FRIENDLY_NAME_Attribute` / `MFT_TRANSFORM_CLSID_Attribute` on the returned `IMFActivate` ([MS: MFTEnumEx › Creating the MFT](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftenumex)). The DLL is `hevcdecoder_store.dll` ([MS: H.265 decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-decoder)). Alternatively, check for the package family names below.
- **Detecting DXVA HEVC capability** (the path that does not need the extension): enumerate `GetVideoDecoderProfile` for `D3D11_DECODER_PROFILE_HEVC_VLD_MAIN`, then `CheckVideoDecoderFormat(NV12)` and `GetVideoDecoderConfigCount > 0` at the target size (section 2). This is what Chromium's `supported_profile_helpers.cc` does.

## 5. Is the extension preinstalled?

- **Two Store products** (Store catalog API, 2026-12-05):
  - "HEVC Video Extensions", Microsoft Corporation, **$0.99**, package family `Microsoft.HEVCVideoExtensions_8wekyb3d8bbwe` (product `9NMZLZ57R3T7`).
  - "HEVC Video Extensions from Device Manufacturer", Microsoft Windows, **$0.00**, package family `Microsoft.HEVCVideoExtension_8wekyb3d8bbwe` (no trailing "s") (product `9N4WGH0Z6VHQ`).
  - Both descriptions say: "For devices that don't have hardware support for HEVC videos, software support is provided".
- **OEM inbox app, not part of Windows.** Microsoft's HLK DXVA prerequisites say codec packs (HEVC, MPEG2) come from "the OEM inbox apps iso" and address test machines whose images "**do not** include these codec packs". The HLK placeholder is `Microsoft.HEVCVideoExtension_8wekyb3d8bbwe.x64.appx`, the same family as the free "from Device Manufacturer" product ([MS: DXVA Testing Prerequisites](https://learn.microsoft.com/en-us/windows-hardware/test/hlk/testref/dxva-testing-prerequisites)). So preinstallation is an OEM choice per image, not a Windows guarantee.
- **No primary source** was found that says what share of OEM Windows 11 images ship it, or that retail/clean Windows 11 installs include it. The latency-loop machine (Win11 26200) had to install it from the Store. Unverified third-party guides describe it as a provisioned package on some images. Users can uninstall it.

## 6. Open points (not decided here)

- Hand-written DXVA path (`windows` + `cros-codecs` parser + ported RPS/DPB + `#[repr(C)]` dxva.h mirrors) vs FFmpeg D3D11VA on GPUI's device vs "MF if the extension is present, else H.264".
- No software fallback on GPUs without HEVC VLD (Chromium also has none). Negotiation must fall back to H.264.
- HEVC patent exposure when Rudá ships its own HEVC *parser* while decoding happens in the GPU driver: still a legal question (media-codecs.md §4).
- Not yet run on hardware: a DXVA HEVC decode of NVENC/VT output on the #18 rig with the extension uninstalled.
