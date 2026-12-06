# Sans-IO core in a layered workspace, single process, latest-wins frame slots

Rudá is a Cargo workspace of seven crates layered along its seams. `ruda-proto` depends on no other workspace crate and does no IO; its only dependencies are the `minicbor` codec for control messages and `thiserror` for its error types. `ruda-transport` wraps iroh behind a trait. `ruda-room` holds Room, admission, roster and subscription logic as a sans-IO state machine: events go in, commands come out, and it never sees iroh or media types. `ruda-capture` and `ruda-codec` are thin platform wrappers with cfg-gated `macos`/`windows` modules. `ruda-media` owns the Share pipelines and a sans-IO policy for rate control, keyframe merging and per-Viewer layer and pause decisions. Only the `ruda` binary knows GPUI and wires everything together. Logic that decides things is kept free of IO so it can be tested deterministically without networks, clocks or GPUs. Everything runs in one process, and video moves between threads through latest-wins single slots, never queues, because latency beats every other priority.

## Considered Options

- **Async actors that own their IO** (Room logic inside tokio tasks): less wiring, but the logic can only be tested against real or mocked transports and timers.
- **Helper processes** (capture and codecs isolated so a driver crash can't kill the Room): adds IPC hops and cross-process frame sharing (IOSurface / NT shared handles), costing latency and complexity. A failing HW codec is caught as an error and recreated in-process instead.
- **Frame queues between pipeline stages**: smooth over jitter, but every queued frame is added glass-to-glass delay.

## Consequences

- Threads have fixed roles. The GPUI main thread runs UI only. A 2-worker tokio runtime runs iroh, the Room driver and one send task per Viewer. Each Share's capture/encode runs on dedicated threads, as does each subscribed Share's decode. No async runs on media threads, and no GPUI call is made off the main thread.
- Frames cross threads as platform-native handles (`CVPixelBuffer` / `ID3D11Texture2D`). There is no cross-platform pixel abstraction.
- One encoded frame (`Arc`) fans out to every Viewer. One decode serves every window showing that Share.
- No panic may cross an FFI callback. Capture and codec callbacks catch it and report it as an error.
