# PROTOTYPE results: end-to-end latency loop (macOS)

Throwaway. Answers [Prototype the end-to-end latency loop](https://github.com/joaotonaco/ruda/issues/17), macOS half.
Rig: one MacBook (Apple M4, macOS 27.0.1, 120 Hz built-in display 3024x1964), Sharer and Viewer as two processes in loopback.
Pipeline: GPUI pattern window -> ScreenCaptureKit display capture (420f, scaled) -> VideoToolbox H.264 low-latency RC, two temporal layers, infinite GOP -> iroh 1.6 (one uni stream per frame) -> VT HW decode to 420f IOSurface -> GPUI `surface()`.
Glass-to-glass = barcode timestamp drawn by the Sharer's GPUI render, read back from the decoded Y plane, compared at the Viewer's GPUI render (both ~1 vsync before glass, so they cancel). Raw per-frame CSVs and logs in `results/`; `results/pass.sh` re-runs a pass.

## Direct path (loopback, mostly static desktop + pattern)

| Preset (capture size) | draw->capture | encode | net | decode | render wait | glass-to-glass p50/p95 | Sharer CPU | Viewer CPU |
|---|---|---|---|---|---|---|---|---|
| Smooth 1662x1080@60, 8 Mbps | 31 | 11 | 0.6 | 1.8 | 9 | 58 / 66 | 28% | 10% |
| Balanced 2216x1440@30, 5 Mbps | 24-32 | 12.5 | 0.7 | 2.0 | 15 | 58-66 / 75 | 23% | 8% |
| Light 1108x720@30, 1.5 Mbps | 32 | 8.5 | 0.5 | 1.5 | 15 | 58 / 75 | 22% | 8% |

(ms, p50 unless stated; CPU = % of one core, whole process incl. GPUI.)

- Capture is the largest stage: SCK adds ~25-32 ms at 30 *and* 60 fps.
- Encode is ~11-13 ms in low-latency mode regardless of resolution; normal mode is no faster (12-18 ms).
- Low-latency mode is required for temporal layers and LTR: without it `BaseLayerFrameRateFraction`/`BaseLayerBitRateFraction` are rejected (-12900) and `EnableLTR` is unsupported. With it both work and LTR is supported (probed, not driven).
- `UsingHardwareAcceleratedVideoEncoder` reports false in low-latency mode even with `RequireHardwareAcceleratedVideoEncoder` set; CPU cost (~22%, same as normal HW mode) says it is hardware. Do not rely on that property.
- Viewer render-wait (9-15 ms) comes from polling decoded frames on GPUI animation frames; the Viewer also only drew ~30 fps of a 57 fps Smooth stream. The real app must wake GPUI on decode.
- Rate control stays far under target on static content (0.4-0.9 Mbps); a playing video used 2.1-3.2 Mbps at Balanced.

## Quality at floors (video playing, judged by eye)

Balanced 1.5 Mbps (1.2-1.4 actual), Smooth 3 Mbps (2.5-2.6), Light 0.5 Mbps (0.45): all acceptable for text and motion. Preset numbers stand.

## Concurrent decodes

7 HW decode sessions on parallel threads, same stream: Smooth 1080p60 decode p95 3.6 ms per session, Viewer CPU 18%; Balanced 1440p30 p95 5.2 ms, CPU 12%. M4 sustains 7 Shares with headroom (static content; heavy motion untested).

## HEVC (macOS)

HEVC low-latency encode works on M4: temporal layers + LTR supported, encode ~13 ms, HW decode ~2 ms, glass-to-glass same as H.264.

## Relay path (n0 public relay, `--relay-only`)

n0 picked `use1-1.relay.n0.iroh.link` (US-East) from Brazil: ~140-148 ms one-way loopback (Mac -> relay -> Mac).
Throughput probe (constant-rate dummy frames): 0.5 Mbps clean; 1 Mbps delivered 0.86 with p95 530 ms; 2 Mbps delivered ~1 Mbps with 5-12 s queueing. **Sustained ceiling ~1 Mbps.**
Light (0.29 Mbps static) over relay: glass-to-glass 200 / 216 ms. Balanced and Smooth collapse: with no sender rate control the queue grows without bound.

Also found: requesting keyframes on frame-id gaps is wrong on reliable QUIC streams (a gap is a frame still in flight, not a loss); it caused a keyframe storm. Decode must follow temporal-layer dependencies (skip missing enhancement frames) and only ask for an IDR on real loss (stream reset) or a long stall.

**Correction (from the Windows half):** the Viewer drawing ~30 fps and part of the 9-15 ms render wait were not polling: GPUI throttles *inactive* windows to 30 fps by default (`WindowOptions::inactive_frame_interval` = 33 ms, all platforms), and in loopback the Viewer is always the inactive window. With it set to `None` the Mac Viewer's render wait is 1.4-2.3 ms (LAN run below). Rudá's Viewer windows (main, pop-out, fullscreen) must turn it off.

# Windows half

Answers [Prototype the Windows latency loop](https://github.com/joaotonaco/ruda/issues/18). Code: `src/w*.rs`; logs, per-pass GPU engine use (`*.gpu.txt`) and `pass.ps1` in `results-win/`; `latency-loop probe` prints the capability inventory (`results-win/probe.log`).
Rig: Windows 11 Pro 26200, Ryzen 5 5600G, NVIDIA RTX 5060 (driver 32.0.16.2147; the 5600G's Radeon iGPU is not an active DXGI adapter), primary display 1920x1080 @ 120 Hz. Because the display is 1080p, **Balanced runs at 1920x1080@30 here** (no 1440p test).
Pipeline: GPUI pattern window -> WGC monitor capture (BGRA D3D11 texture) -> D3D11 video processor (scale + BGRA->NV12) -> NVIDIA H.264/HEVC Encoder MFT (async, D3D11, low-latency, two temporal layers, infinite GOP) -> iroh -> Microsoft H264 decoder MFT with DXVA (NV12 texture) -> video processor NV12->BGRA -> CPU readback -> GPUI `img()`. Same wire format as macOS (AVCC + raw param sets); MF's Annex B is converted both ways.
Same barcode method; cross-machine runs correct for clock offset with a ping on the control stream (lowest-RTT sample; the Mac's clock was 74-78 ms off this PC's).

## Direct path (loopback, static desktop + pattern, inactive throttle off)

| Preset (encode size) | draw->capture | encode | net | decode | NV12->BGRA + readback | render wait | glass-to-glass p50/p95 | Sharer CPU | Viewer CPU | GPU: Sharer encode / Viewer 3D + decode |
|---|---|---|---|---|---|---|---|---|---|---|
| Smooth 1920x1080@60, 8 Mbps | 8.8 | 2.0 | 0.3 | 0.2 | 3.3 | 2.3 | **17.0 / 17.8** | 13% | 36% | 5.9% / 11.3% + 2.4% |
| Balanced 1920x1080@30, 5 Mbps | 8.8 | 2.1 | 0.3 | 0.3 | 3.4 | 2.6 | **17.5 / 18.1** | 10% | 20% | 3.2% / 5.7% + 1.4% |
| Light 1280x720@30, 1.5 Mbps | 8.7 | 1.2 | 0.3 | 0.2 | 1.5 | 5.5 | **17.5 / 18.0** | 13% | 10% | 1.5% / 3.0% + 0.8% |
| Balanced HEVC | 8.7 | 3.3 | 0.3 | 0.2 | 3.6 | 1.4 | **17.7 / 18.3** | 11% | 22% | 5.5% / 5.7% + 1.7% |

(ms, p50 unless stated; CPU = % of one core incl. GPUI; GPU = average engine utilisation from `\GPU Engine` counters. Encode/decode times are CPU-side MFT calls; GPU work overlaps the readback.)

- **Windows is ~3x faster end to end than the Mac (17-18 ms vs ~58 ms).** WGC capture is the reason: draw->capture 8.8 ms vs SCK's 25-32 ms; WGC hands over the composed frame ~15 ms before its scheduled display time (`SystemRelativeTime` is ahead of the callback). NVENC low-latency encode is ~2 ms vs VT's 11-13 ms.
- Rate control stays far under target on static content (0.35-1 Mbps), as on macOS. Heavy motion and playing-video quality at the floors were not re-judged on Windows.
- `LL=0` (no `AVLowLatencyMode`) changes nothing measurable on NVENC; polling (`POLL=1`) and waking GPUI on decode measure the same once the inactive throttle is off.
- Unpackaged, Win11 26200: `GraphicsCaptureAccess::RequestAccessAsync(Borderless)` returns `Allowed` with no prompt, `IsBorderRequired = false` is accepted and **no yellow border showed** (observed by the user). `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on the GPUI Viewer window succeeds; whether WGC then omits it was not checked by eye.

## CPU `img()` path vs a zero-copy patch

GPUI on Windows has no `surface()` path, so every frame is converted to BGRA on the GPU, read back (3.3 ms at 1080p, 1.5 ms at 720p) and re-uploaded by `img()` into GPUI's atlas. `VIEW=none` decodes and converts but skips the full readback and upload (only 3 barcode rows), a lower bound for a `gpui_windows` zero-copy patch:

| | Viewer CPU img / none | Viewer 3D engine img / none |
|---|---|---|
| Smooth 1080p60 | 36% / 16% | 11.3% / 1.3% |
| Balanced 1080p30 | 20% / 10% | 5.7% / 1.0% |

Glass-to-glass is the same either way (the readback overlaps the wait for the next frame), so **the CPU path costs CPU/GPU, not latency**: about 20 points of a core and ~10 points of 3D per 1080p60 Share. Times 7 Shares it is the largest Viewer cost on Windows.

## Concurrent decodes

7 decode sessions (Microsoft H.264 MFT on DXVA) on parallel threads, same stream, main session rendered via `img()`: Smooth 1080p60 extra-decode p95 3.6 ms, Viewer CPU 55%, video-decode engine 13.9%; Balanced p95 4.1 ms, CPU 30%, decode engine 8%; Balanced HEVC CPU 28%, decode engine 9.4%. The RTX 5060 sustains 7 with headroom; the main stream's glass-to-glass p95 rises to ~25 ms under load. CPU is dominated by the single `img()` Share, so a Viewer showing 7 tiles via `img()` would cost far more.

## Encoder capabilities (`probe`)

| | NVIDIA H.264 Encoder MFT | NVIDIA HEVC Encoder MFT |
|---|---|---|
| AVLowLatencyMode | yes | yes |
| AVEncVideoTemporalLayerCount | 1..3; 2 works: base/enhancement alternate, enhancement frames are non-reference (`nal_ref_idc` 0 / even HEVC types) | same |
| AVEncVideoSelectLayer (per-layer bitrate) | supported (not driven) | supported |
| LTR (BufferControl / Mark / Use) | supported, BufferControl=1 accepted (not driven) | same |
| AVEncMPVGOPSize=0 | infinite GOP (one IDR per run plus requested ones) | same |
| B-frames setting | rejected; none produced | same |
| Rate control | CBR, PeakVBR, Quality, LowDelayVBR, GlobalVBR, GlobalLowDelayVBR | same |

Everything [Define codecs, quality presets and advanced settings](https://github.com/joaotonaco/ruda/issues/12) assumes is reachable through MF alone on NVIDIA: **no vendor SDK needed here**. AMD (`AMDh264Encoder`/`AMDh265Encoder` MFTs are registered, but the iGPU is not an active adapter) and Intel QSV were not tested. Unlike VT, there is no base-layer bitrate *fraction*; layer bitrate goes through `AVEncVideoSelectLayer` + mean bitrate.

## HEVC decode on Windows

The only HEVC decoder MFT is the Store **HEVC Video Extension** (installed here, 2.5.48); with it HEVC works end to end (17.7 ms). On a clean Windows 11 without it, MF has no HEVC decoder (not tested by uninstalling, by choice). The GPU itself exposes `HEVC_VLD_MAIN`/`MAIN10` (and AV1, VP9) as D3D11 decoder profiles, so HEVC HW decode without the extension is possible only by driving `ID3D11VideoDecoder` directly (own bitstream parsing, as ffmpeg's d3d11va does). The extension's decoder also needs a fully described input type (size, frame rate) before it offers output.

## Cross-machine LAN (direct path, same LAN, RTT ~4 ms)

| Direction, Balanced | draw->capture | encode | net | decode (+ convert/readback on Windows) | render wait | glass-to-glass p50/p95 |
|---|---|---|---|---|---|---|
| Mac Sharer (2216x1440@30, VT) -> Windows Viewer | 24.3 | 14.8 | 4.0 | 5.4 | 3.4 | **52 / 54-59** |
| Windows Sharer (1080p30, NVENC) -> Mac Viewer | 9.0 | 2.1 | 3.1 | 3.7 | 1.4-2.3 | **19.5 / 28** |

Both directions interoperate on the shared wire format (MF H.264 decodes VT's stream and vice versa, temporal layers intact). The Mac side's latency is its SCK capture + VT encode; Windows adds nothing over the network path. (The Mac in these runs used "More Space" scaling, 1800x1169 pt; early bar-misses there were the pattern window being covered.)

## Not covered

AMD/Intel encoders; 1440p capture; heavy-motion bitrate and floor quality on Windows; HEVC on a Windows without the Store extension; relay path from Windows; driving LTR.
