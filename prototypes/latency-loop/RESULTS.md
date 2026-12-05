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

## Not covered (Windows half)

WGC / MF capture-encode, MF encoder capabilities (low-latency, temporal layers, LTR, vendor SDK), HEVC decode on a clean Windows 11, Windows decode scaling, and cross-machine LAN runs.
