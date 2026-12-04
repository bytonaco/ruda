# Research: hardware video encode/decode and audio codec from Rust

Ticket: [03-media-codecs](../issues/03-media-codecs.md). Researched 2026-12-04. Standing priority: latency > CPU/GPU/battery > bandwidth > image quality.

Facts are cited inline. Anything marked **(estimate)** or **(unverified)** is my inference, not a vendor statement. This is not legal advice; licensing notes are facts about published terms plus the open questions they leave.

---

## 1. Hardware codec availability

### macOS (VideoToolbox, Apple Silicon)

| Codec | HW encode | HW decode | Notes |
|---|---|---|---|
| H.264 | Yes (all Apple Silicon) | Yes | Only codec with *documented* low-latency mode. |
| HEVC | Yes | Yes | Low-latency mode for HEVC is undocumented; FFmpeg enabled it in 2023 but a tester got `-12902` on session create ([FFmpeg-devel, Sep 2023](https://ffmpeg.org/pipermail/ffmpeg-devel/2023-September/313753.html)). Must probe at runtime. |
| AV1 | **No** on any current Mac | M3 and later only | Apple's current MacBook Pro specs (M5 Pro, M5 Max, M6) list "Hardware-accelerated H.264, HEVC, ProRes" plus "AV1 decode", with no AV1 encode ([apple.com/macbook-pro/specs](https://www.apple.com/macbook-pro/specs/)). `VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1)` is the runtime check; one dev reports the Sequence Header OBU must accompany the first frame ([Apple forums 739953](https://developer.apple.com/forums/thread/739953)). M1/M2 have no AV1 HW decode ([FFmpeg trac #10642](https://trac.ffmpeg.org/ticket/10642)). |

**Low-latency mode** — `kVTVideoEncoderSpecification_EnableLowLatencyRateControl`, passed in the *encoder specification* to `VTCompressionSessionCreate`. Available macOS 11.3+. Apple's doc says it enforces: infinite GOP (all P after the first IDR), no B-frames or lookahead, High profiles only (level auto), temporal-layer structure ([Apple doc](https://developer.apple.com/documentation/videotoolbox/kvtvideoencoderspecification_enablelowlatencyratecontrol)). WWDC21 says it is H.264-only, always hardware, "one in, one out", and can cut "up to 100 milliseconds" for 720p30 ([WWDC21 10158](https://developer.apple.com/videos/play/wwdc2021/10158/)).
- Related features in the same mode: temporal scalability (`BaseLayerFrameRateFraction`, `BaseLayerBitRateFraction`), `MaxAllowedFrameQP` (encoder drops frames instead of exceeding the bitrate; WWDC cites screen sharing as the use case), and Long-Term Reference frames (`EnableLTR`, `AcknowledgedLTRTokens`, `ForceLTRRefresh`), which give a cheaper LTR-P recovery frame than an IDR when the receiver acknowledges LTRs ([WWDC21 10158](https://developer.apple.com/videos/play/wwdc2021/10158/)).
- macOS 26 adds `kVTCompressionPreset_VideoConferencing`, "a preset to achieve low-latency encoding for real-time communication", which requires the low-latency spec flag ([Apple doc](https://developer.apple.com/documentation/videotoolbox/kvtcompressionpreset_videoconferencing)).
- Gotchas: `VariableBitRate` is documented as incompatible with low-latency mode; `ConstantBitRate` is "not supported in all operating modes" (Apple DTS reply, [forum 799459](https://developer.apple.com/forums/thread/799459), Sep 2025). Apple published sample code "Encoding video for low-latency conferencing" (same thread).
- Full property list: [VideoToolbox compression properties](https://developer.apple.com/documentation/videotoolbox/compression-properties).

### Windows

Three API layers can reach the same silicon:

1. **Media Foundation (MF) transforms (MFTs)** — vendor drivers register hardware MFTs; "if a certified hardware encoder is present, it will generally be used instead of the inbox system encoder" ([MS H.264 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder)). Hardware MFTs are always async (`METransformNeedInput` / `METransformHaveOutput` events) ([MS hardware MFTs](https://learn.microsoft.com/en-us/windows/win32/medfound/hardware-mfts)).
   - H.264: inbox software MFT (`Mfh264enc.dll`, Baseline/Main/High) plus vendor HW MFTs.
   - HEVC: inbox MFT (`Mfh265enc.dll`, Main 8-bit only, Win10+) ([MS HEVC encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-265---hevc-video-encoder)). HEVC *decode* in MF generally needs the Microsoft Store "HEVC Video Extensions" package (paid, or a free OEM variant) on top of GPU support — **(secondary sources only)**: [Mozilla bug 1963910](https://bugzilla.mozilla.org/show_bug.cgi?id=1963910), user reports. This is a real deployment risk for HEVC on Windows Viewers.
   - AV1: no documented inbox AV1 encoder MFT. Exposure depends on the driver; one user report shows Intel AV1 HW encode reachable through oneVPL but not registered as an MFT ([Intel community](https://community.intel.com/t5/Graphics/AV1-encoding-not-available-Poor-video-encoding/m-p/1754079)) **(unverified)**.
   - Low-latency: `CODECAPI_AVLowLatencyMode` (Win8+) — encoder must not add reorder delay, "one input sample shall produce one output sample" ([MS doc](https://learn.microsoft.com/en-us/windows/win32/medfound/codecapi-avlowlatencymode)). For the inbox H.264 encoder, low-latency mode means slice-parallel encoding, which is the default ([MS H.264 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder)).
   - Caveat: certification only *requires* a core set of ICodecAPI properties; `AVLowLatencyMode`, LTR, max-QP, temporal layers, slice control are *optional* for certified HW encoders (same page). Behaviour varies by vendor driver.

2. **D3D12 Video Encode** — vendor-neutral, low-level. H.264 + HEVC since Windows 11 (WDDM 3.0); AV1 since Windows 11 24H2 (WDDM 3.2). Supports intra refresh, LTR, subregions (slices), on-the-fly reconfiguration (WHLK tests list these). The app owns reference picture management and **writes the bitstream headers itself** ([MS D3D12 video encoding](https://learn.microsoft.com/windows-hardware/drivers/display/video-encoding-d3d12); [D3D12 AV1 spec](https://microsoft.github.io/DirectX-Specs/d3d/D3D12_Video_Encoding_AV1.html)). FFmpeg ships `d3d12va` encoders as a reference implementation ([FFmpeg d3d12va_encode_av1.c](https://ffmpeg.org/doxygen/trunk/d3d12va__encode__av1_8c_source.html)). High effort, but one code path across NVIDIA/AMD/Intel.

3. **Vendor SDKs**
   - **NVIDIA NVENC** (Video Codec SDK 13.1 is current per [NVIDIA docs index](https://docs.nvidia.com/video-technologies/video-codec-sdk/index.html)). H.264 on all NVENC GPUs (Maxwell+), HEVC Pascal+, **AV1 encode only on Ada (RTX 40) and Blackwell (RTX 50)**; GeForce allows 12 concurrent encode sessions ([NVIDIA support matrix](https://developer.nvidia.com/video-encode-decode-support-matrix)). Tuning info: high quality / low latency / ultra-low latency / lossless, each with presets P1–P7. Recommended for low latency: ultra-low or low-latency tuning, CBR, VBV ≈ one frame (bitrate/fps), infinite GOP, intra refresh, LTR, no B-frames, force IDR on demand; inputs can be D3D11/D3D12 textures or CUDA; async mode on Windows 10+ ([NVENC programming guide 13.0](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html)).
   - **AMD AMF** — usages `LOW_LATENCY`, `ULTRA_LOW_LATENCY`, `LOW_LATENCY_HIGH_QUALITY`; `ENCODING_LATENCY_MODE=LOWEST_LATENCY` is the ULL default; ULL defaults to latency-constrained VBR with a 735 kbit VBV; `GOP_SIZE=0` means only the first frame is a key frame; `FORCE_FRAME_TYPE=KEY` per surface ([AMF AV1 API doc](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/master/amf/doc/AMF_Video_Encode_AV1_API.md); H.264/HEVC docs are siblings in the same folder). AV1 encode on RDNA3 and newer.
   - **Intel oneVPL / Quick Sync** — AV1 HW encode on Arc and newer via low-power VDEnc ([Intel GPU optimization guide](https://www.intel.com/content/www/us/en/docs/oneapi/optimization-guide-gpu/2023-1/media-engine-hardware.html)). `AsyncDepth=1` is the standard low-latency knob; a forum user reports <10 ms encode with it and notes system-memory surfaces add latency vs D3D surfaces ([Intel community](https://community.intel.com/t5/Media-Intel-Video-Processing/lowest-latency-encode-possible/m-p/944355/highlight/true)) **(anecdotal)**.

**Cross-platform consequence:** H.264 is the only codec with hardware encode *and* decode on every Mac and essentially every Windows GPU, and the only one with Apple's documented low-latency mode. HEVC is broadly HW-capable but has the Windows decode packaging problem and undocumented low-latency mode on macOS. AV1 cannot be encoded in hardware by any Mac Sharer, and needs M3+ to decode in hardware on a Mac Viewer.

---

## 2. Settings mapping

| Concept | VideoToolbox | Media Foundation (ICodecAPI / media type) | NVENC | AMF | oneVPL | openh264 / FFmpeg |
|---|---|---|---|---|---|---|
| Bitrate | `AverageBitRate`; `DataRateLimits` (bytes, seconds); `ConstantBitRate` | `MF_MT_AVG_BITRATE` or `CODECAPI_AVEncCommonMeanBitRate` (runtime change OK on Win8+); `AVEncCommonRateControlMode` = CBR / PeakConstrainedVBR; `AVEncCommonBufferSize` | `rcParams.averageBitRate`, `maxBitRate`, `vbvBufferSize`; mode CBR | `TARGET_BITRATE`, `PEAK_BITRATE`, `VBV_BUFFER_SIZE`, `RATE_CONTROL_METHOD` | `TargetKbps`, `MaxKbps`, `RateControlMethod` | openh264 `SEncParamExt.iTargetBitrate`; FFmpeg `bit_rate`, `rc_max_rate`, `rc_buffer_size` |
| FPS | `ExpectedFrameRate`, `MaximumRealTimeFrameRate` (hints; VT is timestamp-driven) | `MF_MT_FRAME_RATE` | `frameRateNum/Den` | `FRAMERATE` (`AMFRate`) | `FrameRateExtN/D` | `fMaxFrameRate`; FFmpeg `time_base`/`framerate` |
| Resolution | Fixed per session (recreate session) | `MF_MT_FRAME_SIZE`; dynamic format change | `NvEncReconfigureEncoder` within `maxEncodeWidth/Height`; force IDR after | Re-init / reconfigure | `MFXVideoENCODE_Reset` | Re-init |
| Keyframe interval | `MaxKeyFrameInterval` (frames), `MaxKeyFrameIntervalDuration` (s); low-latency mode forces infinite GOP | `CODECAPI_AVEncMPVGOPSize` (0 = encoder picks) | `gopLength` (`NVENC_INFINITE_GOPLENGTH`), intra refresh | `GOP_SIZE` (0 = only first IDR) | `GopPicSize`, `IdrInterval` | `uiIntraPeriod`; FFmpeg `gop_size` |
| Force keyframe | Frame option `kVTEncodeFrameOptionKey_ForceKeyFrame` | `CODECAPI_AVEncVideoForceKeyFrame` | `NV_ENC_PIC_FLAG_FORCEIDR` | `FORCE_FRAME_TYPE = KEY` | `mfxEncodeCtrl.FrameType = IDR` | `ForceIntraFrame()`; FFmpeg `pict_type = I` |
| No B-frames / no reorder | `AllowFrameReordering=false` (implied by low-latency mode) | `CODECAPI_AVLowLatencyMode`; `AVEncMPVDefaultBPictureCount=0` | `frameIntervalP=1` | `B_PIC_PATTERN=0` | `GopRefDist=1` | Baseline/Constrained profiles; FFmpeg `max_b_frames=0` |
| Cheap recovery | LTR (`EnableLTR` + ack tokens) | Optional `AVEncVideoLTR*` | LTR, intra refresh | intra refresh / LTR props | intra refresh | openh264 LTR options |

Sources: the per-API pages cited in §1. FFmpeg and oneVPL names are from their public headers; I did not re-fetch the oneVPL spec page (404 at the time of writing).

---

## 3. Rust binding options

Crate versions from crates.io on 2026-12-04.

| Option | What it gives | Pros | Cons |
|---|---|---|---|
| **Native: `objc2-video-toolbox` 0.3.2** (macOS) + `objc2-core-video`/`core-media` | Complete auto-generated VT bindings (464/464 items) ([docs.rs](https://docs.rs/crate/objc2-video-toolbox/latest)) | Zero-copy `CVPixelBuffer`/IOSurface from ScreenCaptureKit straight into VT and back out to Metal; full access to low-latency mode, LTR, temporal layers; no license baggage | `unsafe` CF-dictionary plumbing; you write the wrapper |
| **Native: `windows` 0.101.0** (Windows) | MF, D3D11/D3D12 (incl. D3D12 video) bindings from metadata | Same GPU device as capture (WGC/DXGI) and renderer → zero-copy NV12/BGRA textures; vendor-neutral via MF HW MFTs or D3D12 encode | MF async MFT event loop is fiddly; per-vendor MFT quirks; D3D12 encode requires writing SPS/PPS/OBU headers and DPB management yourself |
| **Vendor SDK crates** | `nvidia-video-codec-sdk` 0.4.0 (MIT, binds SDK 12.1, Windows+Linux) ([GitHub](https://github.com/ViliamVadocz/nvidia-video-codec-sdk)); no maintained AMF or oneVPL Rust crate found | Max control per vendor | Three code paths on Windows; NVIDIA SDK headers have their own license; low adoption |
| **`ffmpeg-next` 9.1.0** | Wraps libavcodec incl. `h264_videotoolbox`, `hevc_videotoolbox`, `*_nvenc`, `*_amf`, `*_qsv`, `*_mf`, `*_d3d12va`, plus libdav1d/libopus | One API for all backends + software fallback | Upstream says "maintenance mode … new API work is unlikely to be merged" ([rust-ffmpeg README](https://github.com/zmwangx/rust-ffmpeg)); supports FFmpeg 3.4–8.0. Must ship FFmpeg DLLs; LGPL obligations (§4); zero-copy HW frames need raw `ffmpeg-sys` work |
| **`gstreamer` 0.25.4** (LGPL-2.1+ GStreamer, MIT/Apache bindings) | Elements present today: `vtenc_h264(_hw)`, `vtenc_h265(_hw)`, `vtdec_hw`, `nvh264enc`/`nvd3d11h264enc`/`nvav1enc`, `amfh264enc`/`amfav1enc`, `qsvh264enc`/`qsvav1enc`, `mfh264enc`/`mfh265enc`, `d3d12h264enc`/`d3d12h265enc`, `opusenc`/`opusdec`, `audiomixer` ([GStreamer plugin index](https://gstreamer.freedesktop.org/documentation/plugins_doc.html)) | Full pipelines incl. audio mixing and RTP | Large runtime to bundle on two OSes (installer weight); pipeline latency tuning is its own discipline; LGPL dynamic linking |
| **`openh264` 0.9.10** (BSD-2) | Software H.264 encode/decode; Rust-built from bundled source (`source` feature) or loads Cisco binary (`libloading`) ([openh264-rs](https://github.com/ralfbiedert/openh264-rs)) | Small, simple, portable fallback | CPU cost: 1080p encode 8.2 ms/frame with nasm on a Ryzen 9 7950X3D single-thread (23.7 ms without nasm); decode 2.8 ms (same README) — fine for 1080p30 on desktops, heavy on laptop battery. Patent coverage depends on build source (§4) |
| **libwebrtc via `livekit` 0.12.2 / `webrtc-sys`** | Full WebRTC media stack (codecs, jitter buffer, A/V sync, congestion control) | Zed — GPUI's home — already uses it for screen sharing with GPUI (`crates/livekit_client`, deps `libwebrtc`, `webrtc-sys`, `scap`) ([zed Cargo.toml](https://github.com/zed-industries/zed/blob/main/crates/livekit_client/Cargo.toml)) | Couples codec choice to the transport decision (ticket 04); heavy C++ build |

Software AV1/VP9 fallbacks: `dav1d` 0.12.1 (BSD-2 decoder bindings) is the standard AV1 software decoder; `rav1e` 0.8.1 exists but software AV1 encoding is CPU-heavy, which works against the standing priority **(estimate)**.

---

## 4. Licensing

**Library licenses**
- FFmpeg LGPL path: build without `--enable-gpl`/`--enable-nonfree`, link dynamically (DLLs on Windows), ship matching source + config, credit FFmpeg, don't forbid reverse engineering in the EULA. libx264/x265 are GPL and must be excluded ([FFmpeg legal](https://www.ffmpeg.org/legal.html)). GStreamer core is LGPL-2.1+ ([docs.rs gstreamer](https://docs.rs/crate/gstreamer/latest)).
- openh264, dav1d, libopus, objc2, windows: permissive (BSD/MIT/Apache).
- NVIDIA/AMD/Intel SDK headers: vendor licenses; the runtime DLLs come with the driver.

**Patents**
- **H.264 (Via LA AVC pool)**: device/software royalties are $0 for the first 100,000 units/year per enterprise, then $0.20/unit ([Via LA AVC fees](https://www.via-la.com/licensing-2/avc-h-264/avc-h-264-license-fees)). A 2026 change to *streaming/content* fees affects new licensees only and targets paid content distribution ([Streaming Media](https://www.streamingmedia.com/Articles/News/Online-Video-News/H.264-Streaming-Fees-What-Changed-Whos-Affected-and-What-It-Means-173935.aspx)) — not obviously relevant to a free P2P app, but unverified.
- **Cisco OpenH264 binary**: covered by Cisco's AVC license at no cost to you *only if* the Cisco-built binary is downloaded separately to the user's device (not bundled), users can enable/disable it, the app shows "OpenH264 Video Codec provided by Cisco Systems, Inc.", and the license text goes in the EULA ([OpenH264 binary license](https://www.openh264.org/BINARY_LICENSE.txt)). Compiling OpenH264 from source (the `openh264` crate default) gets BSD code but **no** patent coverage.
- **HEVC**: fragmented pools. Access Advance's HEVC Advance lists ~$1.00 (Region 1) / $0.50 (Region 2) per HEVC Software copy, with a $25,000 annual enterprise credit ([HEVC Advance overview, July 2026 PDF](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf)). Access Advance took over the former Via LA HEVC/VVC pool on 2025-12-15 ([Business Wire](https://www.businesswire.com/news/home/20260121430948/en/Access-Advance-Closes-2025-with-Record-Quarter-Eight-Major-Licensees-100-Renewal-Rate-Litigations-Resolved)). HEVC is the highest patent risk of the three if Rudá ships its own HEVC implementation.
- **AV1**: royalty-free under the [AOMedia patent license](https://aomedia.org/license/patent-license/); Sisvel runs a separate AV1 pool claim (not researched further here).
- **Opus**: royalty-free, BSD ([opus-codec.org](https://opus-codec.org/)).
- **Using OS/driver codecs** (VideoToolbox, MF HW MFTs, NVENC/AMF/QSV through the driver): Rudá ships no codec implementation, only API calls; the codec is part of the OS or driver. Whether this fully covers an app distributor is a legal question I could not settle from primary sources. It is the common industry practice and the lowest-exposure option. **Open risk; needs legal judgment.**

---

## 5. Latency

Measured data points from primary sources:
- WWDC21: VT low-latency mode saves up to 100 ms at 720p30 vs default mode ([WWDC21 10158](https://developer.apple.com/videos/play/wwdc2021/10158/)).
- Waseda Univ. study (arXiv 2511.18688v2, Dec 2025): full glass-to-glass at 60 fps *through OBS → WHIP → SRS server → WHEP browser player* was ~7 frames (~117 ms) on NVENC (RTX 5070 Ti), 6–9 frames on AMD AMF (780M), 10–12 frames on Intel Arc, dropping to 5–6 frames (~83–100 ms) with Intel ultra-low-latency; software x264 was 41+ frames. ULL tuning gave the biggest cut with no significant RD penalty; quality presets barely affected HW latency ([arXiv](https://arxiv.org/html/2511.18688v2)). That pipeline includes a server hop and browser jitter buffer, so it is an upper bound for a direct P2P native app.
- Per-frame codec time: openh264 1080p software encode 8.2 ms / decode 2.8 ms (README benchmark above); Intel QSV encode <10 ms with `AsyncDepth=1` (forum, anecdotal).

**Budget for 1080p60 P2P (estimate, to be confirmed by the latency spike):** capture ≤1 frame (~16 ms) + HW encode 3–10 ms + packetise/network (LAN ~1 ms, internet 10–80 ms) + jitter buffer 0–1 frame + HW decode 2–5 ms + render up to 1 vsync (~16 ms). Roughly 40–60 ms on LAN and 50–130 ms over the internet. Latency-relevant settings on every backend: no B-frames / no reorder, no lookahead, single-pass, CBR or latency-constrained VBR with a VBV of about one frame, infinite GOP with intra refresh or LTR for recovery, IDR only on request.

---

## 6. Audio: Opus, mixing, A/V sync

**Opus**
- libopus 1.6 released 2025-12-15, 1.6.1 since ([opus-codec.org release](https://opus-codec.org/release/stable/2025/12/15/libopus-1_6.html)).
- Rust: `opus` 0.4.0 (2026-08-23, MIT/Apache) builds on `opusic-sys` 0.7.9, which targets libopus 1.6.1 and by default builds the bundled C source with cmake ([docs.rs opus](https://docs.rs/crate/opus/latest), [opusic-sys](https://github.com/DoumanAsh/opusic-sys)). `audiopus` is stale (libopus 1.3, last release 2021) ([docs.rs audiopus](https://docs.rs/crate/audiopus/latest)).
- Parameters: 8/12/16/24/48 kHz, 1–2 channels, frames of 2.5/5/10/20/40/60 ms; `OPUS_APPLICATION_AUDIO` targets non-voice content (music/mixed) and suits apps needing <15 ms coding delay; `RESTRICTED_LOWDELAY` disables the speech mode for slightly lower delay; max packet 4000 bytes ([Opus encoder API](https://opus-codec.org/docs/opus_api-1.5/group__opus__encoder.html)). Bitrates 6–510 kbit/s; algorithmic delay 5–65.2 ms depending on mode and frame size ([RFC 6716 §2](https://www.rfc-editor.org/rfc/rfc6716.html)). For app/system audio (music, video, games), AUDIO or RESTRICTED_LOWDELAY with 10 ms frames, 48 kHz stereo is the usual low-latency choice **(estimate)**. Microphone and voice are out of scope per the map.

**Mixing several app audio streams**
- macOS: ScreenCaptureKit captures audio (`capturesAudio`, macOS 13+) for the stream's content filter, so the OS hands over one stream ([Apple doc](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/capturesaudio)). Whether audio follows a multi-app include filter is covered by ticket 01.
- Windows: process loopback (`AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS`, Windows 10 build 20348+) targets **one process tree per activation**, include or exclude ([MS doc](https://learn.microsoft.com/en-us/windows/win32/api/audioclientactivationparams/ns-audioclientactivationparams-audioclient_process_loopback_params)). Per-app audio for N apps means N capture clients and an app-side mix.
- Mixing in Rust is simple: convert each stream to f32 at 48 kHz (`rubato` 5.1.0 for resampling), align on capture timestamps, sum with per-source gain, then a soft limiter/clip guard, and encode **once** with Opus. Mix on the Sharer so Viewers receive one audio stream per Share. GStreamer's `audiomixer` does the same if GStreamer is chosen.

**A/V sync**
- RTP/RTCP model (RFC 3550): each medium has its own RTP clock (Opus RTP always uses a 48 kHz clock per [RFC 7587](https://www.rfc-editor.org/rfc/rfc7587.html); video conventionally 90 kHz); RTCP Sender Reports pair each stream's RTP timestamp with a shared NTP wallclock, and the receiver maps both onto that timeline and plays out units whose times coincide ([RFC 3550 §5.1, §6.4](https://www.rfc-editor.org/rfc/rfc3550.html)).
- For Rudá: stamp audio and video at capture with the same monotonic host clock (`mach_absolute_time` / QPC; both SCK `CMSampleBuffer` and WGC/WASAPI frames carry such timestamps). Carry those (or RTP+SR equivalents) on the wire; the Viewer uses audio as master clock with a small jitter buffer and shows the video frame closest to the audio playout time, dropping late frames rather than delaying audio. Given latency > quality, drop late video frames rather than buffer them **(design option, not a decision)**.

---

## 7. Options summary (no decision made)

- **A. Native per OS (VideoToolbox + MF/D3D12) with H.264 baseline.** Lowest latency and power, zero-copy, smallest bundle, no codec IP shipped. Most code to write. Optional HEVC/AV1 when both peers report HW support.
- **B. `ffmpeg-next` + LGPL FFmpeg DLLs.** One API for all HW backends plus software fallback. Maintenance-mode wrapper, LGPL compliance, zero-copy requires dropping to `ffmpeg-sys`.
- **C. GStreamer.** Pipelines for codecs, audio mixing and RTP. Heavy runtime to bundle, LGPL.
- **D. libwebrtc (LiveKit crates).** Proven alongside GPUI in Zed, includes jitter buffer, A/V sync and congestion control. Ties into the transport decision (ticket 04).
- **Software fallback:** openh264, with patent coverage only through the Cisco binary download flow, or none. dav1d for AV1 decode on pre-M3 Macs if AV1 is ever used.

## 8. Open risks

1. HEVC decode on Windows may need the Store HEVC Video Extensions package (secondary sources). Test on clean Windows 11 machines.
2. VT low-latency mode is documented for H.264 only; HEVC behaviour is per machine and per OS. Probe at runtime.
3. AV1: no Mac can encode it in hardware, and Windows AV1 HW encode needs RTX 40+/RDNA3+/Arc+ and is not reliably exposed through MF. AV1 cannot be the universal codec.
4. Decode fan-in: with 8 Members, a Viewer in grid view may decode up to 7 Shares at once. Per-stream HW decoder throughput on laptops is undocumented, so this must be measured.
5. Legal: does relying on OS/driver codecs fully cover a distributed app under H.264/HEVC pools? Needs legal judgment.
6. MF hardware MFT behaviour varies by vendor (optional ICodecAPI properties such as LTR, max-QP and low-latency).
7. `ffmpeg-next` is in maintenance mode, which is a long-term risk if option B is chosen.
