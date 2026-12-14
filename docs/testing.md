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
| Simulation | `ruda-sim` | N Peers in one thread on virtual time and a seeded RNG: admission, Owner leave and grace, pair drop and Rejoin, slow Viewer (floor, base layer, pause), keyframe merge, Source change, HEVC downgrade, and `tests/chaos.rs` (random drops, joins, loss). Asserts no frame waits longer than one frame interval and no queue grows. |
| Real transport | `crates/ruda-transport/tests/iroh.rs` | Real iroh against its in-process test relay on loopback (no n0 network): handshake, ALPN, `Incompatible`, forced relay, relay-to-direct upgrade, oldest-first frames within a priority, superseded resets. |
| UI | `crates/ruda` view-model tests | GPUI `TestAppContext`, no screenshots. |
| NAT and link conditions | `crates/ruda-transport/patchbay` | Nightly, Linux only, see below. |
| Hardware (`hw`) | `crates/*/tests/hw*.rs` | Real ScreenCaptureKit, WGC, VideoToolbox and Media Foundation. |
| Latency | `crates/ruda-bench` | Per-preset p50/p95 against recorded budgets. By hand before a release. |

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
