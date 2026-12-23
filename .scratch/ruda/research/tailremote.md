# Research: does TailRemote have anything that makes Rudá much faster?

Researched 2026-12-23 against Rudá `7632cf4` and TailRemote `f35f252` (tailremote `main`, commit dated 2026-12-22; cloned read-only, nothing built or run). Builds on [screen-share-optimization.md](screen-share-optimization.md), [p2p-transport.md](p2p-transport.md) and [docs/adr/0001-iroh-transport.md](../../../docs/adr/0001-iroh-transport.md).

Question: does anything in [LewisOrton/tailremote](https://github.com/LewisOrton/tailremote) help Rudá lower latency or raise throughput?

Labels used below:

- **(code)**: read in the source at the commit named. Not run.
- **(self-reported)**: a number the TailRemote author publishes. I did not run the harness, so it is not verified.
- **(estimate)** / **(inference)**: mine, not a source's statement.
- **(unmeasured)**: a gain I expect but have not measured on any machine.

## Summary

Short answer: nothing in TailRemote would make Rudá much faster on its own. Most of what makes TailRemote fast is already in Rudá, in a different shape, or is a WebRTC-specific choice that does not fit Rudá's iroh/QUIC transport. The few TailRemote details Rudá lacks are small and need measurement before anyone builds them.

1. **Not a drop-in.** TailRemote is a C11 WebRTC host engine for browser viewers. Rudá is native-to-native over iroh/QUIC (ADR 0001). Its code cannot be linked into Rudá without replacing the transport. Its licence is AGPL-3.0 (`LICENSE`, line 1). Rudá's `deny.toml` rejects any licence not on its allow-list, and says so for LGPL (line 48), so code copying is out. Ideas only.
2. **Rudá already has the big architecture items.** Congestion control (BBRv3 with a delay-based layer on top, `crates/ruda-transport/src/iroh.rs:103-112`), per-frame priority streams with oldest-first order and deadline resets (`iroh.rs:560-575`, `crates/ruda-media/src/viewer.rs:20`), long-term-reference recovery, and first/last-byte delay stamping (`iroh.rs:667-668`, `crates/ruda-media/src/engine/receive.rs:126-127`). TailRemote does these too, in a different form.
3. **Send syscalls: parity on macOS, a gap Rudá can close.** TailRemote sends one UDP packet per `sendto` (`tailrtc/src/tailrtc_media.c:636`). Rudá on macOS does the same today: `noq-udp` compiles a batched `sendmsg_x` path, but it is off until a caller runs `set_apple_fast_path` (`noq-udp-1.6.0/src/unix.rs:207`, `:376-390`), and no dependency or Rudá crate calls it. GSO on Linux and Windows is a separate path.
4. **Two small TailRemote details Rudá lacks** (section 3): explicit encoder frame-delay count and a capture interval with headroom, plus a possible faster LAN ramp. Each is an estimate until measured.
5. **TailRemote's headline numbers are self-reported** on one M3 Pro, with a libwebrtc receiver, and they are not glass-to-glass. They do not compare to Rudá's measured 58–66 ms prototype glass-to-glass (existing note, section 1).

## Versions checked and maturity

| Item | Version / state | Source |
|---|---|---|
| TailRemote | `f35f252`, 571 commits, one author (Lewis Orton), history starts 2026-12-07, release v2.4.0 | `git log` on the clone; `CHANGELOG.md` |
| TailRemote licence | AGPL-3.0 | `LICENSE` line 1; `tailrtc/README.md:74` |
| TailRTC engine | C11, about 11.7k lines in `tailrtc/src` + `include` | `wc -l` on the clone |
| TailRemote CI | `ci-checks.yml`, `build-windows.yml`, `release.yml` | `.github/workflows/` |
| Tests | C tests incl. `test_bwe_chaos.c`; Swift `MediaTransportTests` with an impairment proxy | `tailrtc/tests/`, `macos/Tests/MediaTransportTests/` |
| Rudá | `7632cf4`, Rust, MIT OR Apache-2.0 | `Cargo.toml:8`, `deny.toml:48` |
| noq / noq-udp / noq-proto | 1.6.0, read from the local cargo registry | `~/.cargo/registry/src/…/noq-*-1.6.0` |

Maturity: the code is real and tested, but the project is about two weeks old and has one maintainer. Its speed claims come from that maintainer's own benchmark. The benchmark harness is in the repo (`macos/Tests/MediaTransportTests/BlackBoxReceiverPeer.swift`) but needs a slim libwebrtc build first (`docs/DEVELOPMENT.md:38-42`). I did not build it.

## 1. What TailRemote does, and where Rudá stands

Each row: what TailRemote does (code), what Rudá does (code), and the verdict.

| Area | TailRemote (code) | Rudá (code) | Verdict |
|---|---|---|---|
| Transport | Own UDP socket, ICE/STUN, DTLS 1.2, SRTP, RTP/RTCP (`tailrtc/src/tailrtc_transport.c`, `srtp_wrap.c`, `rtp_rtcp.c`) | iroh QUIC, one uni stream per frame (`crates/ruda-transport/src/iroh.rs:560-580`) | Different stack. Rudá gets reliability, encryption and NAT traversal from QUIC. |
| Congestion control | GCC-style trendline over TWCC, `bwe.c:8-21`, burst grouping at 5 ms (`bwe.c:343-376`) | BBRv3 (`iroh.rs:109`) plus frame-level delay trend and 85% cut (`crates/ruda-media/src/rate.rs:1-20`) | Parity in intent. TailRemote's per-packet TWCC is finer-grained than Rudá's per-frame first/last-byte stamps. |
| Pacing | App token bucket. Rate = target × 1.75, or × 2.5 when `clean_lan` (RTT < 15 ms) and 40 ms burst; `tailrtc_media.c:131-175`, `is_clean_lan_path` at `:90-94` | noq token-bucket pacer and BBR pacing rate (`noq-proto-1.6.0/src/connection/pacing.rs:8`, `congestion/bbr3/mod.rs:309-311`). No app-level pacer. | Rudá gets pacing from QUIC. TailRemote's LAN rule is the one idea to look at (section 3, item 4). |
| Loss recovery | NACK + RTX from a 2048-entry history (`tailrtc_internal.h:468-469`, `tailrtc_media.c:242-320`), PLI/FIR | Reliable QUIC streams, 250 ms deadline then reset (`viewer.rs:20`), LTR with acks (`crates/ruda-codec/src/macos.rs:575-576`, `:646-652`) | Different. Rudá's QUIC retransmit costs one RTT per loss in the stream but needs no history buffer. No FEC in either: TailRemote has none (`grep` found none); Rudá rejected FEC (existing note, section 9). |
| Packetisation | RFC 6184 / 7798 packets written straight into a slab slot (`tailrtc_send.c:30-80`) | One frame = one QUIC stream, no RTP (`viewer.rs`, `iroh.rs:560`) | Rudá has no packetiser to slow down. |
| Buffers / copies | Pre-allocated 2048-slot SPSC slab, 1500 B slots (`tailrtc_internal.h:41-46`, `slab.c`). The README says 1024 (`tailrtc/README.md:10`, `:33`): doc drift. | Encoder output copied into a fresh `Vec` per access unit: zero-fill plus copy (`crates/ruda-codec/src/macos.rs:303-308`). Frames are `Vec<u8>` (`viewer.rs:33-37`). | Small gap in Rudá (section 3, item 5). Each copy is cheap relative to 16 ms. |
| Encoder (macOS) | Low-latency rate control for H.264 only (`TailRTCBackend+Video.swift:189-190`); RealTime, no reordering, `MaxFrameDelayCount` 0 (H.264) or 1 (4K HEVC), `PrioritizeEncodingSpeedOverQuality`, `MaxAllowedFrameQP` 51 (`:263-285`). Errors ignored. | Low-latency rate control, RealTime, no reordering, 2 temporal layers, LTR, optional max QP (`macos.rs:474-478`, `:526-538`, `:575-600`). No `MaxFrameDelayCount`. | Rudá matches except for the frame-delay count (section 3, item 1). |
| Encoder input | Contiguous `CMBlockBuffer` used in place, scratch copy only if not contiguous (`TailRTCBackend+Video.swift:550-597`) | Encoded bytes copied to `Vec` (`macos.rs:303-308`) | Output side only. Rudá's input is zero-copy `CVPixelBuffer` (`crates/ruda-capture/src/macos/mod.rs:48-49`). |
| Capture (macOS) | `minimumFrameInterval` = 0.85/fps, `queueDepth` 6, cursor on/off (`MediaCapture.swift:314-316`, `:374-377`) | `minimumFrameInterval` = 1/fps, `queueDepth` 5 (`crates/ruda-capture/src/macos/mod.rs:407-417`) | Rudá lacks the 15% interval headroom (section 3, item 2). |
| Socket | `SO_SNDBUF` and `SO_RCVBUF` 1 MiB (`tailrtc/src/tailrtc.c:313-315`), non-blocking | 7 MiB for both (`netwatch-0.20.3/src/udp.rs:34`, `:900-906`) | Rudá ahead. |
| Syscalls | One `sendto` per packet (`tailrtc_media.c:636`); `poll`/`select` with pacer wait (`tailrtc_transport.c:431-463`) | macOS: one syscall per datagram, batched path off (`noq-udp-1.6.0/src/unix.rs:207`, `:376-390`). GSO on Linux and Windows | Parity on macOS. Batching is available (section 3, item 3). |
| Threading | One I/O thread with a wake pipe (`tailrtc_transport.c:752`, `tailrtc_send.c:65-70`); the encoder thread wakes it every 32 packets | Tokio tasks; the capture thread polls at 1 ms (existing note, section 4) | Wake-on-event is the same idea as Rudá's known item 8 in the existing note. |
| Audio | Opus (AudioToolbox on macOS, `TailOpus` elsewhere); priority ring bypasses the video pacer (`tailrtc.c` audio path, `shared/TailOpus.c`) | Opus 10 ms, one datagram per frame (`crates/ruda-media/src/audio_send.rs:1`) | Whether QUIC sends datagrams ahead of stream data was not checked (unverified). |
| Input | SCTP-over-DTLS DataChannel, reliable ordered (`tailrtc/src/sctp*.c`) | Control bi-stream at `CONTROL_PRIORITY` (`iroh.rs:435`) | Parity in intent. |
| Tailscale enforcement | Engine rejects non-`100.64/10` candidates | Not applicable: iroh dials by key, relays for fallback (ADR 0001) | Not relevant to speed. |

Things that are not speed:

- Browser interop (SRTP, DTLS, SDP BUNDLE), TailRemote's browser viewer, the 0.5 MB binary size. Rudá has no browser viewer.
- The Tailscale allow-list and the TailHTTP benchmarks.

## 2. Headline numbers: what they show and what they do not

TailRemote's README (`README.md:146-168`) reports, on an Apple M3 Pro with its own harness:

- 1440p120 HEVC steady p99 11.7 ms vs 87.3 ms for libwebrtc M158.
- 1440p60 step 20→4→15 Mbps p95 126 ms vs 1,723 ms.
- 8.2× FPS under 3% loss and 80 ms RTT.

Why I do not treat these as evidence for Rudá:

- **Self-reported (not run by me).** The harness is in-repo but needs a slim libwebrtc build. I did not build it.
- **A one-way receiver metric, not glass-to-glass.** The p99 is measured at the libwebrtc receiver on a LAN path (`BlackBoxReceiverPeer.swift`). It does not include Rudá-style capture-to-draw. Rudá's own measured prototype is 58–66 ms glass-to-glass on an M4 (existing note, section 1).
- **The competitor is one sender.** Both TailRemote and libwebrtc send into the same libwebrtc receiver. The gains come from TailRemote's sender pacing and congestion response, not from a faster codec path. Rudá's encoder and VideoToolbox settings are close to TailRemote's (section 1).
- **The large step-test gains come from congestion response.** Rudá has the same class of mechanism (`rate.rs`, 85% cut, deadline resets). Whether Rudá matches it is a measurement, not a code question.

So the honest reading: TailRemote shows that a tightly tuned C sender beats libwebrtc in its own harness. It does not show a gap that Rudá, on its own transport, would close by copying TailRemote.

## 3. Ranked: what Rudá lacks, by gain against effort

No gain below is measured. "Gain" is an estimate unless marked otherwise.

| # | TailRemote technique (code) | Rudá today (code) | Expected gain | Effort | Next step |
|---|---|---|---|---|---|
| 1 | Explicit `MaxFrameDelayCount` (0 for H.264, 1 for 4K HEVC): `TailRTCBackend+Video.swift:280-281` | Not set: `macos.rs:526-538` | Possibly one frame of encoder hold, about 8–16 ms at 60 fps (estimate). VideoToolbox behaviour when unset was not checked on hardware. | S | Probe: set 0 on H.264, log the encode-to-callback delay at 60 fps with a static and a moving screen. |
| 2 | 0.85/fps capture interval with `queueDepth` headroom: `MediaCapture.swift:374-377` | Exact 1/fps: `ruda-capture/src/macos/mod.rs:407-412` | Smoother cadence. May stop the OS from dropping to half-rate under timing jitter (inference). Existing note item 12 says the same for Windows. | S | Log SCK frame intervals at 60 and 120 fps with 1/fps and 0.85/fps. |
| 3 | None (not a TailRemote technique; found while comparing): Apple `sendmsg_x`/`recvmsg_x` batching | Compiled in, never enabled: `noq-udp unix.rs:376-390` | Less CPU at high bitrate, a few percent of one core at 50 Mbps (estimate). Little latency change. | M: iroh and netwatch expose no switch that I found, so it needs a patch or an upstream change. The APIs are private Apple APIs and "may crash on unsupported OS versions". | Profile send CPU first. |
| 4 | Clean-LAN mode: pacing × 2.5 and 40 ms burst when RTT < 15 ms (`tailrtc_media.c:90-94`, `:138-147`) | BBRv3 ramp plus rate.rs ramp (`rate.rs`, `iroh.rs:109`) | Faster ramp to the preset on a LAN, so the first seconds of a Share look better (estimate). The risk is queueing on a LAN, which BBR avoids on purpose. | M | Measure time-to-preset on a clean LAN with the current code first. Only change rate.rs if the ramp is slow. |
| 5 | Encoder output without zero-fill and extra copy, using the contiguous block pointer: `TailRTCBackend+Video.swift:550-557` | `vec![0u8; len]` then copy: `macos.rs:303-308` | Tens of microseconds per frame at 4K (estimate). Negligible against 16 ms. | S | Only if profiling shows the encoder callback. |
| 6 | Per-packet wake of the I/O thread every 32 packets (`tailrtc_send.c:65-70`) | Known gap: capture polls at 1 ms, driver polls at 2 ms (existing note, section 4) | Up to about 2 ms on the send path (existing note estimate). | M | Already item 8 in the existing note. Nothing new from TailRemote. |

Items 1 and 2 are cheap to probe. Item 3 needs a dependency patch. Item 4 changes rate control, so it needs the measurement first.

Not worth taking from TailRemote:

- Its NACK/RTX history and RTP packetiser. Rudá's QUIC retransmit and deadline resets already cover the job, and a second retransmit layer would add complexity.
- FEC. TailRemote has none (`grep` for `ulpfec`, `flexfec`, `fec` in `tailrtc/src` found nothing). Rudá rejected it on cost (existing note, section 9).
- Its slab ring. A per-frame `Vec` costs little at 60 fps (estimate). The slab only pays off if allocation shows in a profile.
- Its C code. The licence and the language both rule it out for Rudá.

## 4. Where Rudá is ahead of TailRemote

- **Socket buffers.** 7 MiB against 1 MiB (`netwatch-0.20.3/src/udp.rs:34`).
- **Congestion control on QUIC.** Rudá runs BBRv3 (`iroh.rs:109`) with a pacer in QUIC (`pacing.rs:8`). TailRemote tunes a pacer by hand. BBR is the better-studied choice on a path with cross-traffic.
- **Reliable delivery with deadlines.** A frame that misses its deadline is reset (`viewer.rs:20`, `iroh.rs:560-580`). TailRemote's NACK has to find the packet in a history ring. Both are sound; Rudá's needs less code.
- **Long-term references with acks** (`macos.rs:575-600`, `:646-652`). TailRemote has no LTR. Rudá recovers a loss without an IDR when the encoder supports it.
- **Capture frames are retained, not copied** (`ruda-capture/src/macos/mod.rs:48-49` retains a `CVPixelBuffer`). TailRemote also hands its capture buffer to VideoToolbox without a copy (`TailRTCBackend+Video.swift:345` onward, not traced line by line), so this is parity, not a win.

## 5. Open questions

- Does VideoToolbox buffer frames when `MaxFrameDelayCount` is unset on this Mac? Needs item 1's probe.
- Does noq send datagrams (audio) ahead of stream data when both are queued? Not checked. Matters for audio latency under congestion.
- How much send CPU does Rudá spend per datagram on macOS? Decides item 3.
- Is `PrioritizeEncodingSpeedOverQuality` a no-op on this OS? The existing note saw -12900 on macOS 27 (probe). TailRemote sets it and ignores the result (`Swift:282`), so it tells us nothing either.

## 6. Suggested next steps

1. Run items 1 and 2 as one short probe branch against Rudá's bench (`crates/ruda-bench`). Keep the code change out of the main branch until a gain is measured.
2. Only if item 4 shows a slow ramp on a clean LAN, look at rate.rs.
3. Update the existing note `screen-share-optimization.md`. It is stale on three points that are now in code: `set_incremental(false)` is set (`iroh.rs:567`, commit `8cd70f6`), first/last-byte stamps are in (`iroh.rs:667-668`, commit `c1e1b05`), and the capture queue depth is 5, not 4 (`macos/mod.rs:417`).
4. If the user wants TailRemote's ideas beyond this list, the most useful reading is `tailrtc/src/bwe.c` (TWCC burst grouping, `:343-376`) and `tailrtc/src/tailrtc_media.c` (`:131-200`, pacer). Read only, no code copy under AGPL.

## 7. What I could not verify

- Any TailRemote benchmark number. I did not build or run `tailrtc`, the Swift harness or the libwebrtc reference.
- The Rudá probe numbers in this note are from the existing notes, not re-run.
- Whether TailRemote's `clean_lan` mode helps on a real LAN.
- noq's datagram-versus-stream scheduling order.
- TailRemote's Windows socket path beyond `tailrtc.c`.

## 8. Probe results (2026-12-23)

Apple M4, macOS 27.0.1, 120 Hz display. Temporary code, removed afterwards. These results replace the estimates for items 1 and 2 above.

### Item 1: `MaxFrameDelayCount` is not usable

`VTSessionSetProperty` returned -12900 (property not supported) for 0 and for 1, on H.264 and HEVC sessions with low-latency rate control. `encode()` already waits for the same frame's output, so the encoder holds no frame. Encode time at 60 fps paced, p50: about 6.6 ms at 720p and 9.4 ms at 1440p, the same in every variant. **Drop this item.**

### Item 2: capture interval, `0.95/fps` lands on target

1920x1080 capture of the main Display with a 120 Hz animated window, 8 s per run, 3 runs each. Delivered fps:

| Target | `1/fps` (today) | `0.95/fps` | `0.92/fps` | `0.85/fps` |
|---|---|---|---|---|
| 60 | 56.7 to 57.3 | 59.9 | 59.9 to 60.0 | 62.5 to 63.1 |
| 30 | 29.2 to 29.3 | 30.0 to 30.1 | 30.5 to 30.9 | 34.1 to 34.2 |

Median frame interval at 60: 17.2 ms today, 16.6 ms with `0.95`. TailRemote's `0.85` overshoots. **Recommended: `0.95/fps`** in `crates/ruda-capture/src/macos/mod.rs` (`setMinimumFrameInterval`). Gain is smoother, on-target cadence, not lower encode or network latency.

Not tested: a 60 Hz display, a 120 fps target, window and picker Sources. A first run without the animated window had uncontrolled content and was discarded.
