# Testing

How Rudá is tested. The rule: the sans-IO core and a deterministic simulation run in CI; hardware, real latency and real NATs are probe-and-skip in CI and gated on the [release checklist](release-checklist.md).

## Build requirements

`ruda-codec` builds libopus from the source bundled in `opusic-sys` (through the `opus` crate) and links it statically, so every machine that builds the workspace needs `cmake` and a C compiler. GitHub-hosted `ubuntu`, `macos` and `windows` runners ship both, so the workflows install nothing. Locally on macOS, `brew install cmake`. To check the Windows target from macOS with `cargo xwin`, the build also needs `ninja` and an `llvm-lib` on `PATH`.

## Layers

| Layer | Where | What it covers |
|---|---|---|
| Unit and property | `ruda-proto`, `ruda-room`, `ruda-media` (`RateController`, `KeyframeGate`, `LayerSelector`) | Deterministic tests and `proptest`. Room invariants: at most 8 Members, only the Owner admits, roster epoch only increases, one Share per Member. |
| Fuzz | `crates/ruda-proto/fuzz` | One `cargo-fuzz` target per decoder against the receive limits. |
| Protocol compatibility | `ruda-proto` golden vectors | See `docs/protocol.md`. |
| Fakes | `fake` feature of `ruda-capture`, `ruda-codec`, `ruda-media`; `mem` feature of `ruda-transport` | Frames without pixels that carry id, timestamp, layer and keyframe flag; `MemTransport` with programmable loss, delay, bandwidth and direct/relayed path. |
| Simulation | `ruda-sim` | N Peers in one thread on virtual time and a seeded RNG: admission, Owner leave and grace, pair drop and Rejoin, slow Viewer (floor, base layer, pause), keyframe merge, Source change, HEVC downgrade, still Share answered from the Kept Frame, refined until its frames are tiny or a second passes, and kept live by idle repeats, and `tests/chaos.rs` (random drops, joins, loss). Asserts no frame waits longer than one frame interval and no queue grows. |
| Real transport | `crates/ruda-transport/tests/iroh.rs` | Real iroh against its in-process test relay on loopback (no n0 network): handshake, ALPN, `Incompatible`, forced relay, relay-to-direct upgrade, oldest-first frames within a priority, superseded resets, a frame given up on while the Peer's 32 streams are in use takes no stream, first and last byte times. |
| UI | `crates/ruda` view-model tests | GPUI `TestAppContext`, no screenshots. |
| NAT and link conditions | `crates/ruda-transport/patchbay` | Nightly, Linux only, see below. |
| Hardware (`hw`) | `crates/*/tests/hw*.rs` | Real ScreenCaptureKit, WGC, VideoToolbox and Media Foundation. |
| Latency and encoder output | `crates/ruda-bench` | Per-preset p50/p95 against recorded budgets, plus frame size, drops, bitrate and a scene-change quality scenario. By hand before a release. |

## CI jobs

Every PR (`.github/workflows/ci.yml`):

- `fmt`, `clippy -D warnings`, `cargo-deny` (licenses, LGPL rejected), packaging checks.
- A fast ubuntu job runs the sans-IO crates and the sim, with coverage reported and no threshold.
- Full build and tests on `blacksmith-6vcpu-macos-26` and `blacksmith-2vcpu-windows-2025`. `hw` tests are not run there.
- Real iroh loopback tests on ubuntu, macOS and Windows.

Nightly:

- `.github/workflows/fuzz.yml`: every `ruda-proto` decoder target for a short run.
- `.github/workflows/nightly.yml`, job `chaos`: all `ruda-sim` scenarios over 200 seeds, starting from a seed that changes daily (`RUDA_SIM_SEED_START`).
- `.github/workflows/nightly.yml`, job `patchbay`: the NAT and link-condition tests.

There is no self-hosted runner: fork PRs could reach it and TCC churns. Revisit only if the manual hardware runs become a burden.

### Replaying a simulation seed

A failing scenario prints its seed and a replay command:

```sh
RUDA_SIM_SEED=1234 cargo test -p ruda-sim random_drops_joins_and_loss_keep_the_invariants
```

`RUDA_SIM_SEEDS=<n>` widens the sweep and `RUDA_SIM_SEED_START=<seed>` moves its first seed.

## Patchbay (NAT and link conditions)

`crates/ruda-transport/patchbay` is a separate package, outside the workspace, because patchbay needs Linux user and network namespaces. It runs real iroh through `ruda-transport` in a virtual network with a relay on `https://relay.test`:

- `easy_nat_gets_a_direct_path`: two port-restricted-cone (home router) NATs start relayed and become direct.
- `symmetric_nat_stays_relayed_then_upgrades`: two symmetric NATs stay relayed with traffic flowing; when one side's second uplink behind an open NAT comes up, the path upgrades to direct.
- `link_conditions_degrade_rtt_without_dropping_the_connection`: a ladder from congested wifi to the edge of coverage; the connection keeps carrying traffic, the path does not flap and the measured RTT follows the link. Floor, base layer, pause and no IDR on a path change are policy checked by the `ruda-sim` scenarios on the same `Stats` shape; patchbay only proves the real transport produces the numbers they run on.

Run it on a Linux host with user namespaces, `nftables` and `iproute2`:

```sh
cd crates/ruda-transport/patchbay
cargo test -- --test-threads=1
```

On macOS or a host without user namespaces, run it in a Linux VM or container with the same tools (for example `lima` or `docker run --privileged`, with `kernel.apparmor_restrict_unprivileged_userns=0` on Ubuntu 24.04 and later), or use the `patchbay` CLI from the patchbay project, which brings up a suitable container. Logs and per-device traces land under `target/testdir-current`.

The suite was type-checked for Linux but has not been run on a hosted runner. If the nightly `patchbay` job cannot run there (user namespaces refused), delete the job and run the suite by hand in a Linux VM before each release; the release checklist already lists it.

## Hardware tests (`hw`)

Real capture and codec tests sit behind the `hw` feature and `#[ignore]`. Each starts with a probe (permission, hardware H.264, a capturable Display) and skips with a logged reason, so a skip never fails CI. They run for real on a Mac with Screen Recording permission granted to the terminal, and on a Windows box with a GPU:

```sh
cargo test --workspace --features hw -- --ignored --nocapture
```

Read the output: a skipped test prints `skipped: <reason>` and still passes. They cover capture start/stop/resize, encode/decode round trips per preset, temporal layers, LTR recovery and the HEVC probe. Hosted runners have no reliable GPU (macOS VM VideoToolbox is unverified; Windows has no GPU and, on the Server SKU, no Media Foundation), so these are a release-checklist item, not CI.

## Latency bench (`ruda-bench`)

`ruda-bench` runs the real capture, encode, wire framing and decode pipeline of this machine in one process, per preset, and checks the latency of each decoded frame against recorded budgets. It is built from the latency-loop prototype (`prototype/latency-loop`, RESULTS.md).

```sh
cargo run --release -p ruda-bench                   # Smooth, Balanced, Light, 20 s each
cargo run --release -p ruda-bench -- --preset balanced --duration 30
```

Keep something moving on the main Display (a video or a clock) while it runs: capture only delivers frames when the screen changes. It needs Screen Recording permission on macOS.

Exit codes: `0` within budget, `1` over budget or too few frames, `2` usage, `3` skipped (no permission or hardware). A skip is not a pass.

### Encoder output

Under the latency table, each run prints what the encoder produced after the warm-up, per preset:

```text
preset      sent   size p50   size p95   size max  dropped  kbit/s avg  quality dB   (sizes in KB)
balanced     118       0.6       40.6       47.4        0        1444         -
```

- `sent`, `size p50/p95/max`: the wire frames (header included) the Sharer handed on, nearest-rank percentiles. A frame the send slot replaced before it was sent is not counted.
- `dropped`: frames the encoder skipped (`ShareHandle::dropped_frames`).
- `kbit/s avg`: bytes sent over the measured duration.
- `quality dB`: `-`. A live screen has no reference picture, and neither VideoToolbox nor Media Foundation reports a QP through Rudá's encoder wrapper. A figure a platform cannot give is `-`, never `0`. Use the scenario below for quality.

These columns come from the frames already on the wire, so they add no work to the timed loop and the latency numbers, budgets and exit codes are the same as before. They never affect the exit code.

### Scene-change scenario (`--scenario text-pages`)

```sh
cargo run --release -p ruda-bench -- --scenario text-pages                      # three presets, 2 s per page
cargo run --release -p ruda-bench -- --scenario text-pages --preset light --still 4
cargo run --release -p ruda-bench -- --scenario text-pages --max-qp 40      # `off`, or a QP of 1 to 51, instead of the preset's own
```

It runs the real hardware encoder and decoder at 1920x1080 and the preset's frame rate and bitrate, on generated pictures: a page of pseudo text (A) for `--still` seconds (default 2), then a different page (B) for as long. It captures nothing, so it needs no Screen Recording permission and no motion on screen, and it has no latency budget: nothing in it is timed, and the exit code is `0` unless the encoder or decoder fails (`1`) or is missing (`3`). Pages come from a fixed seed, so a run repeats up to the encoder's own variation.

```text
preset    A dB   first KB  first dB  settled KB  settled dB  frames to settle  dropped
light     29.7      133.0      24.9        26.6        30.2                36       29
```

- `A dB`: luma PSNR of page A's last picture.
- `first KB`, `first dB`: size and PSNR of the first page B picture the encoder did not drop.
- `settled KB`, `settled dB`: the same for page B's last picture.
- `frames to settle`: frames of page B until a picture came within 0.5 dB of the settled PSNR.
- `dropped`: page B frames the encoder skipped.

PSNR is luma only, between the generated page and the decoded picture read back from the GPU. The read-back runs between frames and is not timed. Windows reads the picture back as BGRA and converts it to luma, so its figures can differ from macOS by a fraction of a dB. The text is synthetic: compare runs of the same build and machine, and do not read the numbers as a real-screen figure.

After the table it prints one line per encoder opened, naming the settings the driver refused (`Video encoder ... refused: nothing`), so a max QP the driver refused is not read as one that did nothing.

### Maximum QP

A maximum QP on Smooth and Balanced (`ruda_media::text_max_qp`, one knob per platform, starting from 40) is meant to make a page of text readable on the first frame after a scene change. Light never has one. An encoder that refuses it keeps working without it and the refusal is in the log line above (`max QP`). It ships only on a platform where `text-pages` supports it: no frame drops after the change, latency inside the budgets below, and a gain.

Recorded results, `ruda-bench --scenario text-pages`, 1920x1080, 2 s per page, hardware encoder, three runs each (identical to the figure shown):

| Platform | Preset | Max QP | first KB | first dB | settled dB | dropped |
|---|---|---|---|---|---|---|
| macOS (M4, VideoToolbox) | Smooth | off | 320.9 | 49.6 | 50.1 | 0 |
| macOS | Smooth | 40 | 320.2 | 49.6 | 50.1 | 0 |
| macOS | Balanced | off | 317.1 | 50.1 | 50.5 | 0 |
| macOS | Balanced | 40 | 321.2 | 49.9 | 50.3 | 0 |
| macOS | Balanced | 32 | 317.4 | 50.1 | 50.5 | 0 |
| macOS | Light (never capped) | off | 133.0 | 24.9 | 30.2 | 29 |
| macOS | Light (for reference) | 40 | 193.7 | 30.3 | 32.9 | 44 |

- macOS: **off**. VideoToolbox accepts the setting, but on this scenario the uncapped first frame is already as sharp (49.6 dB) and as large (about 320 KB) as the capped one, so the cap gains nothing here. The 24 to 35 dB gain in the earlier probe came from a denser page than this generated one; the generated page is not that page. A 320 KB frame is also about 0.5 s on a 5 Mbps link, past the 250 ms `SEND_DEADLINE`. IDRs now get a deadline sized for them (see `tests/large_idr.rs` below), so in `ruda-sim` such a first IDR arrives once with no loop, but the Viewer still sends one answered `Stall` request before it lands; `a_capped_first_idr_on_a_link_at_the_preset_bitrate_arrives_once` asserts no request at all and stays ignored for that (its uncapped twin passes). The live latency run was not repeated, as nothing changed in the live path with the cap off. Turn it on by setting `MACOS_MAX_QP` in `crates/ruda-media/src/settings.rs`, once a denser page shows a gain and the deadline is handled.
- Windows: **off**, not measured, no Windows GPU in this run. `CODECAPI_AVEncVideoMaxQP` is wired in `MfEncoder` (set before encoding, refusal logged) but untested. To measure: run the table above on an NVIDIA/AMD/Intel GPU with `--max-qp off` and `--max-qp 40`, record it here, then set `WINDOWS_MAX_QP`.

### Budgets

The release budgets are glass to glass on loopback: about 70 ms p50 on macOS and about 25 ms p50 on Windows. The prototype measured a drawn barcode to the Viewer's rendered pixels: macOS 58 to 66 ms p50 and 66 to 75 ms p95 (M4); Windows 17 ms p50 and 18 ms p95 (RTX 5060).

The bench times each frame from its capture stamp to the Viewer's decoded frame on one clock, so it does not see the stages before capture and after decode. The recorded bench budgets (`crates/ruda-bench/src/lib.rs`, `budget`) are the release budget less those stages:

| Platform | Preset | p50 | p95 |
|---|---|---|---|
| macOS | Smooth, Balanced, Light | 40 ms | 60 ms |
| Windows | Smooth | 11 ms | 17 ms |
| Windows | Balanced, Light | 12 ms | 18 ms |

macOS: ScreenCaptureKit adds about 30 ms between a pixel being drawn and its capture. Windows: about 9 ms draw to capture plus about 5 ms readback and render wait.

The numbers are derived from the prototype, not from a first `ruda-bench` run on a release build. On the first release run, record the measured p50/p95 next to the budget in the release notes, and tighten a budget only with a recorded run to back it. A regression that blows a budget is a release blocker until explained.

## Congested link (`ruda-sim`, `tests/congestion.rs`)

A Balanced Share (5 Mbps, 30 fps) to one Viewer whose link drops to 3 Mbps with 20 ms of delay, measured over the 10 s after the cap, 16 seeds. Frame delay is capture to shown, on virtual time with 5 ms steps.

| | Frames shown | Delay p50 | Delay p95 | Delay max | Deadline resets | Superseded resets |
|---|---|---|---|---|---|---|
| Before (#74): round-robin within a priority, nothing reset when superseded | 245–266 | 55–58 ms | 68–72 ms | 93–97 ms | 14–17 | 0 |
| After: oldest first, superseded frames reset, shed frames cut the rate | 286–290 | 52–55 ms | 63 ms | 78–95 ms | 0 | 10–13 |

"Before" ran the same scenario with `MemTransport` sharing bandwidth round-robin among frames of the top priority, as QUIC does with incremental streams. Resetting superseded enhancement frames without also telling rate control made things worse (about 15 fps shown, p50 100 ms, bitrate stuck at 5 Mbps): the reset frames hid the congestion that deadline resets used to report.

CI catches only structural queueing, through the `ruda-sim` assertions that no frame waits in a slot longer than one frame interval and no queue grows.

## Large IDR on a slow link (`ruda-sim`, `tests/large_idr.rs`)

A Balanced Share whose IDRs are 15 average frames' worth (316 KB at 5 Mbps, as single frames of 145 to 316 KB appeared in a VideoToolbox run), on a link carrying exactly 5 Mbps with 20 ms of delay. `Sim::set_keyframe_frames` sizes the fake IDRs. Before the size-aware deadline the IDR needed about 0.5 s on the wire, was reset at 250 ms and asked for again: four IDRs instead of one on seed 0. The scenarios check that the IDR arrives once, that a stall it answers causes no other, that a later loss is still recovered, also when the lost frame was sent behind the IDR still on its way, and that a second Viewer on a fast link sees no frame delayed past 100 ms meanwhile.
