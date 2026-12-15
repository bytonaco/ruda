# Research: how to optimize screen sharing further

Researched 2026-12-14 against Rudá `e34fd9c`. Standing priority: latency > CPU/GPU/battery > bandwidth > image quality.

Question: what would make a Share faster, sharper and cheaper from here, on macOS and Windows, with up to 8 Members in a Room?

Facts are cited inline. Labels used below:

- **(code)**: read in Rudá's source, not reproduced at runtime.
- **(probe)**: measured for this note on one M4 Mac, macOS 27.0.1 (section 3).
- **(inference)** / **(estimate)**: mine, not a source's statement.

Builds on [media-codecs.md](media-codecs.md), [gpui-video-rendering.md](gpui-video-rendering.md), [windows-hevc-decode.md](windows-hevc-decode.md), [macos-capture-audio.md](macos-capture-audio.md), [windows-capture-audio.md](windows-capture-audio.md) and [p2p-transport.md](p2p-transport.md). Two claims in media-codecs.md are updated in section 6.

## Summary

The pipeline's shape is right: hardware codecs, infinite GOP, LTR, latest-wins slots, no jitter buffer. The largest gains are not new technology. They come from what happens when the screen **stops changing**, plus a few bugs.

1. **Handle a still screen on purpose.** Rudá keeps no last frame, so a new Viewer sees nothing, a lost last frame stays lost, a blurry scene change never sharpens, and a healthy still Share is shown as "Reconnecting…". libwebrtc has a dedicated mode for this.
2. **Fix two resize bugs.** An HEVC Share turns into H.264 when its Source is resized, and Windows never recreates the capture frame pool, so a window that grows is clipped.
3. **Send frames in order and drop superseded ones.** Frames of equal priority currently share bandwidth round-robin. One call, `set_incremental(false)`, fixes that.
4. **Feed the rate control real arrival times.** Frame size is currently mistaken for queueing delay.
5. **Use the encoder controls that matter for text**: a QP cap, an explicit GOP length and a buffer size on Windows. Test, then ship.
6. **Windows zero-copy has a new route**: gpui PR #407 composites a native child window *beneath* GPUI content. It is open and unmerged, so watch it; do not revive the old patch.
7. **4:4:4 HEVC is possible in hardware on Apple Silicon**, in low-latency mode (probe). For coloured text, 4:2:0 is the quality ceiling, not bitrate. It is the best long-term sharpness option, but needs renderer work.

## Versions checked

| Item | Version | Source |
|---|---|---|
| libwebrtc | `66bfea48` | [webrtc.googlesource.com](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe) |
| Chromium | `b0e8d7b2` | [chromium.googlesource.com](https://chromium.googlesource.com/chromium/src/+/b0e8d7b2648d79e5e6c9c9699407768e86cf934a) |
| Sunshine | `0ed8e057` | [LizardByte/Sunshine](https://github.com/LizardByte/Sunshine/tree/0ed8e057611873a73e74a2e8653c4405a074b518) |
| gpui | `b0c463b3` (2026-12-13); gpui-pre 0.3.16 on crates.io | [zed-industries/gpui](https://github.com/zed-industries/gpui/tree/b0c463b31c2548c3387f92b499a9b180a73968be) |
| iroh, noq, noq-proto | 1.6.0 (local registry) | [docs.rs/noq-proto](https://docs.rs/noq-proto/1.6.0) |
| NVENC header | nv-codec-headers `f2053071` | [nvEncodeAPI.h](https://github.com/FFmpeg/nv-codec-headers/blob/f2053071ea93137255b6dcf42e9b4c9e0965a44e/include/ffnvcodec/nvEncodeAPI.h) |
| AMF docs | `57ee0cfb` | [amf/doc](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/tree/57ee0cfb0e1a08d9041f77435653794c1b012be0/amf/doc) |
| oneVPL | `ec718e8e` | [mfxstructures.h](https://github.com/intel/libvpl/blob/ec718e8ede859f16d29c3cdeba3a3025031bc83d/api/vpl/mfxstructures.h) |
| Apple headers | macOS SDK **15.4** (the newest installed here) | `MacOSX.sdk/System/Library/Frameworks/{VideoToolbox,ScreenCaptureKit}.framework/Headers` |

## 1. Where Rudá is today

| Stage | macOS | Windows |
|---|---|---|
| Capture | ScreenCaptureKit, NV12 full range, `queueDepth` 4, `minimumFrameInterval` 1/fps | WGC, pool of 2 BGRA textures, own `Pacer` |
| Scale/convert | In ScreenCaptureKit | `VideoProcessorBlt` to NV12, `OPTIMAL_SPEED` (`crates/ruda-capture/src/windows/d3d.rs:413`) |
| Encode | VideoToolbox low-latency, 2 temporal layers, LTR with acks (`crates/ruda-codec/src/macos.rs:505-572`) | Async MFT, CBR, 2 layers where offered, LTR for H.264 only (`crates/ruda-codec/src/windows/encoder.rs:134-177`) |
| Send | One encode for all Viewers; one QUIC uni stream per frame; 250 ms deadline (`crates/ruda-media/src/viewer.rs:20`) | Same |
| Rate | Delay-trend detector per Viewer; encoder runs at the slowest Viewer's estimate, held between floor and preset (`crates/ruda-media/src/rate.rs:444-452`) | Same |
| Decode/render | VideoToolbox to GPUI `surface()`, zero-copy | DXVA, then BGRA blt, staging copy, blocking `Map`, GPUI upload (`d3d.rs:527-565`) |

Already measured in the repo ([docs/testing.md](../../../docs/testing.md), [ADR 0002](../../../docs/adr/0002-patch-gpui-windows-zero-copy-video.md)): prototype glass-to-glass p50 is 58–66 ms on an M4 and 17 ms on an RTX 5060. The Windows readback costs about 20 points of a core per 1080p60 Share.

### Bugs found (code)

| # | Bug | Where | Effect |
|---|---|---|---|
| B1 | Reconfigure always builds an **H.264** encoder: `*self = VtEncoder::new(config)?` and `*self = MfEncoder::new(config)?`, where `new` means H.264. | `crates/ruda-codec/src/macos.rs:694-697`, `crates/ruda-codec/src/windows/encoder.rs:457-460`, called from `crates/ruda-media/src/share.rs:540-542` | Resizing the Source of an HEVC Share sends H.264 to HEVC decoders. A failed reconfigure also ends the Share through the `?`, with no recovery. |
| B2 | The WGC frame pool is created at the first size and **never recreated**. | `crates/ruda-capture/src/windows/mod.rs:303-308`, `410-420` | Microsoft: content larger than the frame is clipped, and `Recreate` is the recommended way to change size ([Screen capture](https://learn.microsoft.com/en-us/windows/uwp/audio-video-camera/screen-capture)). libwebrtc recreates on every `ContentSize` change ([wgc_capture_session.cc:598-625](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/modules/desktop_capture/win/wgc_capture_session.cc#598)). Rudá also passes the larger `ContentSize` as source rectangle for the smaller texture (`mod.rs:199-208`); whether the driver clips or fails there needs hardware. |
| B3 | A healthy still Share dims with "Reconnecting…" after 1 s, although the link is up. | `crates/ruda-media/src/stall.rs:57-68`, `crates/ruda/src/session/views.rs:172-176` | Wrong state for a still screen. The test `frames_that_just_stop_also_end_in_reconnecting` pins it, so this is a policy to change, not a slip. |
| B4 | After 1 s without frames the Viewer asks for a `Stall` IDR. | `crates/ruda-media/src/loss.rs:19`, `174-183` | The first change after every pause is sent as a full IDR. |
| B5 | Rejected frames are discarded with no trailing flush. | `crates/ruda-capture/src/pace.rs:24-33`, `windows/mod.rs:192-194`, `209-211` | The last change before the screen goes still can be lost. Most likely at 30 fps presets. |
| B6 | A frame the *encoder* drops is not retried. | `crates/ruda-media/src/share.rs:567-573` | Same effect as B5. VideoToolbox did drop frames in the probe, including on a still picture. |

Two smaller mismatches:

- **Superseded frames are not reset.** `reset_frame` is only called from tests, while ADR 0001 and `docs/protocol.md` say superseded frames are reset. Only the 250 ms deadline clears them.
- **"Infinite GOP" on Windows is not what is set.** `CODECAPI_AVEncMPVGOPSize` is 0 (`encoder.rs:152`), and Microsoft documents 0 as "the encoder selects the GOP size" ([H.264 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder)). A driver may insert periodic IDRs. Chromium passes an explicit length.

## 2. The still screen (highest value)

**What happens now (code).** The encode thread runs only when capture delivers a frame (`share.rs:755-768`), and no frame is kept. So on a still screen:

- a Viewer who joins gets no picture until something moves: it asks for an IDR (`share.rs:170-175`) that nothing can serve, and drops non-keyframes (`viewer.rs:113`);
- recovery requests wait for the next change;
- whatever quality the last frame had is final.

Both OSes behave this way by design. ScreenCaptureKit marks such samples `SCFrameStatusIdle`, "new frame was not generated because the display did not change" (`SCStream.h:38`).

**What libwebrtc does.** Its zero-hertz mode keeps the last frame and repeats it ([frame_cadence_adapter.cc](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/video/frame_cadence_adapter.cc#490)):

- repeats at the **full frame rate until quality converges**, then **once per second**;
- a key frame request resets convergence and triggers a prompt repeat;
- a discarded frame starts a request for a refresh frame, because the discarded one may have held the final state. That is exactly B5 and B6.

Convergence is judged from QP: a static threshold, or a recent average that has stopped improving ([quality_convergence_monitor.cc](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/video/quality_convergence_monitor.cc#90)). The QP defaults are for VP8, VP9 and AV1; the H.264 and H.265 static threshold is disabled unless the encoder reports a minimum QP. Rudá would need its own rule.

Sunshine also resends on static content, at half the stream's fps by default ([configuration.md, `minimum_fps_target`](https://github.com/LizardByte/Sunshine/blob/0ed8e057611873a73e74a2e8653c4405a074b518/docs/configuration.md?plain=1#L1552)).

**Proposal (inference).**

1. Keep the last captured frame. On macOS that holds one of the 4 ScreenCaptureKit surfaces. Apple's rule is to release surfaces within `minimumFrameInterval × (queueDepth − 1)` ([WWDC22 10155](https://developer.apple.com/videos/play/wwdc2022/10155/)), so raise the depth by one, or copy once when the screen goes still.
2. Re-encode it on: a new Viewer, an IDR or LTR request, an encoder drop, and a Pacer rejection with nothing after it.
3. Re-encode it for refinement, up to about 0.5–1 s, then stop. On macOS stop on frame size: repeats of a converged picture were about 84–150 bytes in the probe.
4. Send a tiny heartbeat, or an additive "still" flag, so Viewers can tell *still* from *stalled*. This fixes B3 and B4. A 1 s idle repeat does the same job with no protocol change, at the price of one encode and decode per second.

## 3. Probe: what the encoder does at a scene change

A small program outside the repo drove VideoToolbox with Rudá's settings (hardware, low-latency, 2 layers at 0.5/0.6, LTR) at 1920×1080. It shows page A, pauses 1.5 s, then shows page B 60 times. Quality is the encoder's own luma PSNR (`kVTCompressionPropertyKey_CalculateMeanSquaredError`). The content is synthetic; three runs each; M4, macOS 27.0.1. It did not use ruda-bench.

| Setup | Editor-like page: first frame | after 15 repeats | Dense page: first frame | after 15 repeats |
|---|---|---|---|---|
| H.264, 8 Mbps, 60 fps (Smooth) | 39–41 dB, 40–48 KB | 51–52 dB | 32 dB, 218 KB | 36 dB |
| H.264, 5 Mbps, 30 fps (Balanced rate) | 53–54 dB, 145–153 KB | 54–55 dB | **24 dB**, 53 KB | 32–33 dB |
| H.264, 1.5 Mbps, 30 fps (Light rate) | **34 dB**, 23 KB | 40 dB | 25–27 dB, 78–123 KB | 23–25 dB, 43 of 60 frames dropped |
| H.264, 5 Mbps, `MaxAllowedFrameQP` 40 | 53–54 dB | 54 dB | **35 dB**, 316 KB, no drops | 35 dB |

- **Refinement is real and cheap on normal content.** At the Light rate the page went from 34 dB to 47–48 dB over 2 s of repeats. Today Rudá would leave it at 34 dB if only one frame arrived. A live app often delivers several frames (a caret, an animation), so how often this bites is **unknown**.
- **Without the pause it was worse.** In a first run with the change right after continuous motion, the dense page's first frame was 18 dB, and frames were dropped while the picture was already still.
- **The QP cap trades size for sharpness.** 316 KB takes about 0.5 s on a 5 Mbps link (arithmetic), which is past the 250 ms deadline. See section 5.
- **Encode time was 6–9 ms** per frame in all modes, up to 12 ms on the largest frames.

## 4. Latency

**Capture time stamps are late.** Rudá stamps frames when the callback runs (`crates/ruda-capture/src/macos/mod.rs:252`, `windows/mod.rs:191`). Both OSes give the real time: `SCStreamFrameInfoDisplayTime` is when the window server displayed the frame (`SCStream.h:395-398`), and WGC's `SystemRelativeTime` is the QPC time the compositor rendered it ([docs](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.direct3d11captureframe.systemrelativetime)). Using them does not cut latency. It makes the bench see the roughly 30 ms draw-to-capture gap that testing.md reports for macOS, so it can be worked on.

**WGC may cap the rate at 60 fps.** Sunshine sets `MinUpdateInterval` to 4 ms and warns that capture may otherwise be limited to 60 fps ([display_wgc.cpp:159-165](https://github.com/LizardByte/Sunshine/blob/0ed8e057611873a73e74a2e8653c4405a074b518/src/platform/windows/display_wgc.cpp#L159-L165)). libwebrtc lowers it too when the requested rate needs it ([wgc_capture_session.cc:332-350](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/modules/desktop_capture/win/wgc_capture_session.cc#332)). Rudá does not set it. Microsoft's page documents no default. On a 144 Hz display, a 60 fps OS limit followed by a 60 fps Pacer can beat against each other **(inference; measure)**. The property needs build 26100.

**Polling.** The capture thread sleeps 1 ms in a loop (`share.rs:746-752`). The driver polls every 2 ms while media is active, 10 ms otherwise (`crates/ruda/src/main.rs:30-32`, `286-298`), and received frames do not wake it. That adds up to about 2 ms on receive and constant wake-ups on an idle Share **(code)**. Wake on frame arrival instead.

**Encoder speed flag.** Apple recommends `PrioritizeEncodingSpeedOverQuality` for ultra-low-latency use (`VTCompressionProperties.h:61-65`), but this machine's low-latency encoder rejects it with -12900 (probe). Nothing to gain there today.

**Present on Windows.** GPUI paces with `DwmFlush` and `Present(0)` and uses no waitable swap chain. Microsoft says a waitable swap chain can remove almost a full frame of queueing ([DXGI 1.3 latency](https://learn.microsoft.com/en-us/windows/uwp/gaming/reduce-latency-with-dxgi-1-3-swap-chains)). That is for loops that block in `Present`, so the gain for GPUI is **unknown**. It becomes Rudá's own choice if video moves to a NativeView swap chain (section 7).

## 5. Network

**Equal-priority frames interleave.** noq serves incremental streams of one priority round-robin, and that is the default; with `set_incremental(false)`, lower stream IDs go first (noq `send_stream.rs:239-260`; [RFC 9218 §10](https://www.rfc-editor.org/rfc/rfc9218.html#section-10) makes the same distinction). Rudá sets only the priority (`crates/ruda-transport/src/iroh.rs:502-506`). So when two base frames are queued, the older one, which the newer one needs, finishes late. iroh 1.6.0 re-exports noq's `SendStream`, so the call is available.

**Reset what is superseded.** RTP over QUIC describes the same technique: the sender uses `RESET_STREAM` once a packet is no longer needed ([draft-ietf-avtcore-rtp-over-quic-14](https://www.ietf.org/archive/id/draft-ietf-avtcore-rtp-over-quic-14.txt); the draft has expired). Enhancement frames can be reset as soon as a newer frame exists, with no harm to decoding. A base frame must not be, unless an LTR or IDR replaces it.

**The 250 ms deadline can defeat recovery (inference).** It applies to IDRs, and it waits for full acknowledgement, so it includes an RTT. At 5 Mbps, 250 ms carries at most 156 KB, while single frames of 145–316 KB appeared in the probe. A large IDR on a tight link would be reset, requested again, and reset again. Give keyframes a longer, size-aware deadline.

**Rate control sees frame size as delay.** Rudá's detector compares the hand-off time with the time the last byte was polled. `first_recv_us` is always equal to `last_recv_us` (`crates/ruda-media/src/engine/receive.rs:136-143`), so a big frame looks like a growing queue. GCC avoids this: it works on packet groups of about 5 ms and merges bursts ([inter_arrival_delta.cc](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/modules/congestion_controller/goog_cc/inter_arrival_delta.cc#100), [delay_based_bwe.cc:43](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/modules/congestion_controller/goog_cc/delay_based_bwe.cc#43)). GCC also stops increases above `1.5 × throughput + 10 kbps` ([aimd_rate_control.cc:238-239](https://webrtc.googlesource.com/src/+/66bfea4895067dbfbbc4f3983158e6a79d68b9fe/modules/remote_bitrate_estimator/aimd_rate_control.cc#236)). Rudá ramps up to the preset even while nothing is sent, then meets the link with a burst. Steps, in order:

1. Stamp the first and last byte in the transport task, not in the poll.
2. Normalise each sample for frame size, or use the first-byte time for the delay trend.
3. Cap growth relative to the received rate.
4. Use noq's own signal. `PathStats` has `bandwidth_estimate`, `rtt`, `lost_packets` and `cwnd` (noq-proto `connection/stats.rs:217-285`). Treat the estimate with care while application-limited: BBR marks those samples as possible underestimates ([draft-ietf-ccwg-bbr-07 §4.1.1.3](https://www.ietf.org/archive/id/draft-ietf-ccwg-bbr-07.txt)).

**BBR's ProbeRTT.** noq cuts its window for 200 ms every 5 s (`congestion/bbr3/mod.rs:77-81`) unless the connection went idle. This could show as a periodic hitch when the Share uses most of the link. **Unknown**: look for a 5 s period in delivered-frame delay, using noq's qlog output.

**Loss recovery.** LTR with acks is the right main tool. Two gaps:

- Windows HEVC has no LTR, so every loss costs an IDR.
- A paused or just-joined Viewer never acks, and `LtrState::newly_common` needs *all* acks (`share.rs:106-115`), so one such Viewer pushes everyone to IDRs **(code)**. Leave paused Viewers out of the intersection.

Sunshine uses reference invalidation on NVENC ([nvenc_base.cpp:799](https://github.com/LizardByte/Sunshine/blob/0ed8e057611873a73e74a2e8653c4405a074b518/src/nvenc/nvenc_base.cpp#L799)) and 20% Reed-Solomon FEC by default ([configuration.md](https://github.com/LizardByte/Sunshine/blob/0ed8e057611873a73e74a2e8653c4405a074b518/docs/configuration.md?plain=1#L2122)). Its transport is UDP without retransmission; Rudá's streams retransmit.

**Several Viewers.** One encode per Share is cheap, but the slowest Viewer sets quality for all, and upload grows with each Viewer (Smooth to 7 Viewers is 56 Mbps). Temporal layers already shed up to 40% for a weak Viewer. The next step would be a second, small encode for weak Viewers only. Whether each GPU can afford it is **unknown**: measure encode time with two sessions.

**ECN and L4S.** noq marks packets ECT(0) (`connection/mod.rs:1282`). L4S needs ECT(1) ([RFC 9331](https://www.rfc-editor.org/rfc/rfc9331.html)) and a congestion controller built for it. Not available to Rudá without upstream work.

## 6. Quality and codecs

**4:2:0 is the limit for coloured text.** Converting the probe's editor-like page to 4:2:0 and back, with no compression, gives an RGB PSNR of 33.8 dB; the dense page gives 25.9 dB **(probe; box down, nearest up)**. Luma was already above that at most settings. More bitrate cannot sharpen coloured text past this point.

**Hardware 4:4:4:**

| | Encode | Note |
|---|---|---|
| Apple Silicon | **Yes, HEVC, including low-latency mode (probe)**. The stream reports `chroma_format_idc` 3, LTR and temporal layers were accepted, encode took about 7 ms. | The profile name `HEVC_Main444_AutoLevel` is not in the public headers; Chromium passes it as a string ([vt_video_encode_accelerator_mac.mm:334-338](https://chromium.googlesource.com/chromium/src/+/b0e8d7b2648d79e5e6c9c9699407768e86cf934a/media/gpu/mac/vt_video_encode_accelerator_mac.mm#334)). Hardware *decode* to 4:4:4 and BGRA also worked. |
| NVIDIA | H.264 and HEVC, by capability flag; **not AV1** ([nvEncodeAPI.h:1080, 2090](https://github.com/FFmpeg/nv-codec-headers/blob/f2053071ea93137255b6dcf42e9b4c9e0965a44e/include/ffnvcodec/nvEncodeAPI.h#L1080)) | Reaching it through Media Foundation is unverified. |
| AMD | No 4:4:4 option found in the AMF encoder docs | |
| Intel | Not verified per GPU | |

Costs: at 5 Mbps the 4:4:4 stream took about 45–110% more bytes over the 60 repeats of the editor-like page, and dropped more frames on the dense one. The renderer blocks it too: GPUI's Metal `surface()` accepts only full-range NV12. A BGRA path is proposed in [zed PR #67679](https://github.com/zed-industries/zed/pull/67679), still open. It suits a "sharp text" mode, not the default.

**Low-latency HEVC on Mac works now.** media-codecs.md says HEVC low-latency is undocumented and may fail with -12902. It is still undocumented, but on this M4 the session opens as `com.apple.videotoolbox.videoencoder.hevc.rtvc` with LTR and two layers (probe). Chromium enables it on Apple Silicon from macOS 14 ([same file, line 290](https://chromium.googlesource.com/chromium/src/+/b0e8d7b2648d79e5e6c9c9699407768e86cf934a/media/gpu/mac/vt_video_encode_accelerator_mac.mm#290)). HEVC was not clearly better than H.264 at equal bitrate in this short test, so the data does not support switching Auto.

**QP cap.**

- macOS: `MaxAllowedFrameQP`. Apple presents it for sharper text in screen sharing, at the cost of dropped frames when the budget runs out ([WWDC21 10158](https://developer.apple.com/videos/play/wwdc2021/10158/)). In the probe, 40 and 36 gave no drops after an idle pause at 5 Mbps; 32 dropped 14 of 60 in two of three dense runs. Start at 40, only on Smooth and Balanced.
- Windows: `CODECAPI_AVEncVideoMaxQP` must be set before encoding starts ([docs](https://learn.microsoft.com/en-us/windows/win32/medfound/codecapi-avencvideomaxqp)) and is optional for certified encoders.

**Windows encoder settings worth testing.** Rudá ignores the result of `set()`, so log which ones the driver accepts.

- `AVEncCommonBufferSize`: *required* for certified encoders ([H.264 encoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-encoder)). Sunshine uses one frame's worth ([nvenc_base.cpp:277](https://github.com/LizardByte/Sunshine/blob/0ed8e057611873a73e74a2e8653c4405a074b518/src/nvenc/nvenc_base.cpp#L277)). A small buffer bounds frame size, and so latency, but makes the first frame after a change blurrier. It needs refinement (section 2) in place first.
- `AVEncMPVGOPSize`: set an explicit large value.
- `AVScenarioInfo = DisplayRemoting`: Chromium sets it **only for Intel**, pending checks on other vendors, and avoids it on Qualcomm ([media_foundation_video_encode_accelerator_win.cc:2150-2164](https://chromium.googlesource.com/chromium/src/+/b0e8d7b2648d79e5e6c9c9699407768e86cf934a/media/gpu/windows/media_foundation_video_encode_accelerator_win.cc#2150)).
- `D3D11_VIDEO_USAGE_PLAYBACK_NORMAL` for downscaling. Microsoft says `OPTIMAL_SPEED` accepts lower quality and `OPTIMAL_QUALITY` does not suit real-time use ([D3D11_VIDEO_USAGE](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ne-d3d11-d3d11_video_usage)). Matters when the Source is larger than the preset.

**Screen-content tools.**

| Tool | Support found |
|---|---|
| AV1 palette | AMF: on by default ([AV1 API](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/blob/57ee0cfb0e1a08d9041f77435653794c1b012be0/amf/doc/AMF_Video_Encode_AV1_API.md?plain=1#L1523)). oneVPL: yes, query first. |
| AV1 intra block copy | oneVPL only ([mfxstructures.h:5353-5376](https://github.com/intel/libvpl/blob/ec718e8ede859f16d29c3cdeba3a3025031bc83d/api/vpl/mfxstructures.h#L5353)) |
| NVENC, either tool | No such option in the header |
| HEVC SCC | Only an oneVPL profile constant; none in Apple's 15.4 headers |

**AV1 now.** Still not a general codec: no Mac encodes it in hardware (media-codecs.md; not re-checked). It could serve Windows Sharers on RTX 40+, RDNA3+ or Arc whose Viewers all decode it. That is a narrow case.

**Dirty rectangles.** ScreenCaptureKit attaches them (`SCStream.h:418-422`) and WGC has `DirtyRegionMode` on build 26100. Their cheap use is as a signal for refinement and for "nothing changed". Apple also suggests sending only the changed regions (WWDC22 10155), but that means a custom codec layer; a P-frame of an unchanged picture is already about 100 bytes.

**D3D12 Video Encode.** One API over vendors, with intra refresh and reference control, H.264 and HEVC from Windows 11, AV1 from 24H2 ([docs](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/video-encoding-d3d12)). The app writes headers and manages references. Not justified unless Media Foundation proves unable to do LTR for HEVC or honour a QP cap.

## 7. CPU, GPU and zero-copy on Windows

**What changed upstream since ADR 0002:**

- GPUI now lives in its own repo, [zed-industries/gpui](https://github.com/zed-industries/gpui). Its D3D11 `draw_surfaces` is still a no-op ([directx_renderer.rs:966-971](https://github.com/zed-industries/gpui/blob/b0c463b31c2548c3387f92b499a9b180a73968be/crates/gpui_renderer_d3d11/src/directx_renderer.rs#L966-L971)). The old patch would still be a private fork.
- **New:** [gpui PR #407](https://github.com/zed-industries/gpui/pull/407) (opened 2026-12-11, still open on 2026-12-14) composites a native child window *beneath* GPUI content on Windows. ADR 0002 rejected a native window because it would cover GPUI overlays; this removes that objection. The author reports testing a D3D11 swap chain under a GPUI button on an RTX 5060 Ti, with Windows 10, multi-monitor and device loss untested.

With it, Rudá would own a swap chain per tile and blit the decoded NV12 texture to it. That removes the BGRA readback and the re-upload **(inference)**. The expected gain is the cost ADR 0002 measured: about 20 points of a core and 10 points of 3D per 1080p60 Share. Open points: 7 swap chains in a grid, rounded corners, and DPI changes.

**Until then**, cheap fixes in `d3d.rs:527-565`:

- use two or three staging textures and map the previous one, instead of mapping right after the copy. That removes the blocking wait but adds up to one frame of latency, so prefer `DO_NOT_WAIT` polling **(inference)**;
- reuse the row buffer instead of allocating a zeroed `Vec` per frame.

**Small copies on both OSes.** The wire frame is built once per Viewer (`viewer.rs:127-131`) and received bytes are copied again (`receive.rs:173`). At 8 Mbps this is about 1 MB/s per Viewer: tidy, not important.

## 8. Ranked opportunities

Effort: S = about a day, M = about a week, L = more (estimates). No gain is claimed without a label.

| # | What | Expected gain | Effort | Risk | Platform | Evidence |
|---|---|---|---|---|---|---|
| 1 | Still-screen mode: keep the last frame, serve joins and recovery, refine, tell still from stalled (B3–B6) | Picture at once for new Viewers. 34 to 47–48 dB on a page at 1.5 Mbps (probe) | M | Low; a few extra encodes after each change | Both | Strong: code, libwebrtc, probe |
| 2 | Keep the codec on reconfigure (B1) | Fixes broken HEVC Shares on resize | S | Low | Both | Strong: code |
| 3 | `Recreate` the WGC pool on size change (B2) | Fixes clipped windows | S | Low | Windows | Strong: code, Microsoft, libwebrtc |
| 4 | `set_incremental(false)`; reset superseded enhancement frames; size-aware IDR deadline | Lower delay under congestion. Unknown, measure it: two-peer run on a rate-limited link | S | Low | Both | Strong for the mechanism, none for the size |
| 5 | Real first and last byte times, size-aware trend, growth cap | Fewer false bitrate cuts. Unknown, measure it: log cuts on an unconstrained LAN, where there should be none | M | Medium: retuning | Both | Good: code, GCC |
| 6 | Encoder controls: QP cap 40, explicit GOP, buffer size, scaler usage; log what is accepted | macOS dense page: 24 to 35 dB on the first frame, 6× larger (probe). Windows unknown | S | Medium: bigger frames, driver differences | Both | Good on macOS, weak on Windows |
| 7 | LTR: ignore paused Viewers; add HEVC LTR on Windows | Fewer IDRs after loss. Unknown: count IDRs with one Viewer paused | S–M | Low | Both | Code |
| 8 | Wake on events instead of polling | Up to about 2 ms on receive (code) and fewer idle wake-ups | M | Low | Both | Code |
| 9 | Use OS capture times | No latency gain; makes 30 ms of macOS capture delay visible | S | Low; bench budgets change | Both | Strong: headers, docs |
| 10 | Video through gpui NativeView | About 20 points of a core per 1080p60 Share (measured in ADR 0002) | L | High: unmerged PR | Windows | Promising |
| 11 | "Sharp text" mode: HEVC 4:4:4 | Removes a 26–34 dB ceiling on coloured text (probe) | L | High: private profile name, needs renderer work | macOS first | Good on one M4 |
| 12 | Set `MinUpdateInterval` | Smoother 60 fps on high-refresh displays. Unknown: log WGC frame intervals at 144 Hz | S | Low; build 26100+ | Windows | Two projects do it |
| 13 | Second, small encode for weak Viewers | Others keep full quality. Unknown | L | Medium: GPU load | Both | Weak |

Suggested order: 2 and 3, then 1, then 4, then 5. Item 6 needs item 1 first.

## 9. Not worth it

- **Re-proposing the GPUI surface patch.** Upstream is still a no-op, and PR #407 is the better direction.
- **FEC for video.** QUIC already retransmits, and 20% more upload is expensive in a full mesh. Reconsider only if measured recovery on long-RTT links is poor.
- **Intra refresh.** LTR with acks repairs a loss in one small frame; intra refresh spreads a constant cost. On Windows it is optional per driver.
- **L4S.** Needs ECT(1), a new congestion controller and network support.
- **AV1 as default, HEVC SCC.** See the support tables above.
- **10-bit or HDR.** Text does not need it, and GPUI's video path is 8-bit SDR.
- **D3D12 or vendor encode SDKs now.** Large effort before the Media Foundation settings have even been tried.
- **More copies removed on macOS.** The pixel path is already zero-copy.

## 10. Open questions: needs real hardware

`ruda-bench` times capture stamp to decoded frame in one process, so it cannot see network, rendering, bitrate or quality. It needs motion on the main display.

1. **B2 on Windows:** share a small window, enlarge it. Is it clipped, or does `VideoProcessorBlt` fail and end the Share?
2. **B1:** start an HEVC Share, resize the window, watch the Viewer's decoder errors.
3. **Still content in practice:** log capture-frame gaps over an hour of normal work. This tells how often item 1 matters.
4. **GOP 0:** count IDRs over 10 minutes per vendor with no Viewer requests.
5. **Encoder settings:** run `ruda-bench --preset all --duration 60` before and after each change, and add frame size and QP or PSNR to its output first.
6. **Two encodes, or 7 decodes, at once:** run several bench processes and compare p95.
7. **ProbeRTT:** look for a 5 s period in frame delay at more than half the link rate.
8. **4:4:4 on M1 to M3**, and on NVIDIA through Media Foundation.
9. **Battery:** no number exists for an idle Share. Use `powermetrics` on macOS before and after item 8.

## 11. What I could not verify

- Nothing was run on Windows. All Windows statements come from code and documentation.
- No Rudá bug above was reproduced at runtime, and no Rudá test or bench was run.
- The probe is one machine and synthetic pages. Its numbers show behaviour, not typical quality.
- Apple headers newer than SDK 15.4 were not available.
- Microsoft's pages for `AVScenarioInfo`, `AVEncCommonBufferSize`, `AVEncMPVGOPSize`, gradual intra refresh and dirty rectangles returned 404 at the addresses I tried. The H.264 encoder page covers some of them; the rest rests on Chromium's use and the `windows` crate's constants.
- The NVENC programming guide, NVIDIA's support matrix and Intel's per-GPU tables were not re-read; NVENC claims rest on the header.
- AV1 hardware support lists come from media-codecs.md and were not re-checked. OBS was not examined.
