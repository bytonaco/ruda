# Hardware video encode/decode and audio codec from Rust

Type: research
Status: resolved
Blocked by: none

## Question

Which video codecs (H.264, HEVC, AV1) can a Rust app encode and decode in hardware on macOS (VideoToolbox) and Windows (Media Foundation, NVENC, AMF, Quick Sync), with what low-latency settings, and what is the software fallback? Compare binding options (native APIs via `objc2`/`windows` crates vs `ffmpeg-next` vs GStreamer vs `openh264`), licensing (GPL/LGPL, patent concerns for HEVC/H.264), achievable glass-to-glass encode+decode latency, and how bitrate/fps/resolution/keyframe settings map to each API. Also: Opus encode/decode from Rust, mixing several app audio streams, and A/V sync.

## Answer

- **Hardware coverage**:
  - H.264 is the only codec with hardware encode and decode on every Mac and almost every Windows GPU. It is also the only codec with Apple's documented low-latency mode: `kVTVideoEncoderSpecification_EnableLowLatencyRateControl`, macOS 11.3+, which gives infinite GOP, no B-frames or lookahead, temporal layers and LTR.
  - HEVC: hardware encode and decode is widespread. On macOS its low-latency mode is undocumented and must be probed at runtime. On Windows, HEVC decode through Media Foundation may need the Store "HEVC Video Extensions" package.
  - AV1: no Mac can encode it in hardware. Macs decode it in hardware only on M3 and later. Windows AV1 hardware encode needs RTX 40+, RDNA3+ or Intel Arc, through NVENC/AMF/oneVPL or D3D12 encode (Windows 11 24H2+). Media Foundation exposure varies by driver.
- **Low-latency settings on every backend**: no B-frames or reordering, no lookahead, single pass, CBR or latency-constrained VBR with a VBV of about one frame, infinite GOP plus intra refresh or LTR, and IDR only on request. The API knobs are VT low-latency spec + `ForceKeyFrame`; MF `CODECAPI_AVLowLatencyMode` + `AVEncVideoForceKeyFrame`; NVENC ultra-low-latency tuning + `FORCEIDR`; AMF `ULTRA_LOW_LATENCY` usage; oneVPL `AsyncDepth=1`. Full mapping table is in the findings.
- **Binding options**:
  - (A) Native: `objc2-video-toolbox` 0.3.2 and `windows` 0.101 (MF / D3D12). Zero-copy, lowest power, most code to write.
  - (B) `ffmpeg-next` 9.1: one API, but the wrapper is in maintenance mode and FFmpeg must ship as LGPL DLLs.
  - (C) GStreamer 0.25: every needed element exists, but it is a heavy bundle under LGPL.
  - (D) libwebrtc via LiveKit crates: Zed already uses it with GPUI, but it couples codecs to the transport decision.
  - Software fallback: `openh264` 0.9.10, about 8 ms per 1080p frame to encode with nasm on a desktop CPU.
- **Latency**: WWDC21 says VT low-latency mode saves up to 100 ms at 720p30. A Dec 2025 study measured glass-to-glass at 60 fps through a server pipeline: about 83–117 ms on hardware encoders vs 680+ ms on x264. My estimate for direct P2P at 1080p60 is roughly 40–60 ms on a LAN; the latency spike must confirm it.
- **Audio**: Opus through the `opus` 0.4 crate (`opusic-sys`, libopus 1.6.1): 48 kHz, 10 ms frames, AUDIO or RESTRICTED_LOWDELAY mode. macOS ScreenCaptureKit delivers one filtered audio stream. Windows process loopback covers one process tree per client, so per-app audio means mixing on the Sharer (resample with `rubato`, sum, limit, encode once). A/V sync: stamp audio and video at capture with the same host clock, or use RTP plus RTCP Sender Report, and use audio as the master clock on the Viewer.
- **Licensing risks**:
  - Shipping an H.264 or HEVC implementation carries patent exposure: Via LA AVC charges $0 for the first 100k units/year; HEVC Advance lists about $1 per software copy.
  - The Cisco OpenH264 binary is royalty-covered only via the separate-download flow. Building it from source gets no patent coverage.
  - FFmpeg and GStreamer bring LGPL obligations. Never enable the GPL x264/x265.
  - Calling OS or driver codecs ships no codec code and is the lowest-exposure route, but whether that fully covers Rudá is a legal question.
  - AV1 and Opus are royalty-free.
- **Open risks**: HEVC decode packaging on Windows; HEVC low-latency behaviour on Macs; AV1 cannot be the universal codec; HW decoder throughput when a Viewer decodes up to 7 Shares at once; vendor-specific MFT quirks; legal review of patent coverage when using OS codecs.

Findings: ../research/media-codecs.md
