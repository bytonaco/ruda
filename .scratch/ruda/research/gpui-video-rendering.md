# GPUI video rendering, Windows support and app shell

Research for [issue 05](../issues/05-gpui-video-rendering.md). Date: 2026-12-04.

Primary source: the `zed-industries/zed` repo, shallow clone of `main` at commit `e0c88ef2133859cfe0259df9db2b80570588cda4` (committed 2026-12-04). File paths below are relative to that repo. Other sources: the crates.io API, GitHub PRs on `zed-industries/zed`, the Zed blog and gpui.rs.

## Summary

- **macOS**: feasible, with zero-copy rendering. GPUI has a `surface()` element that draws a `CVPixelBuffer` straight from its IOSurface through `CVMetalTextureCache`, with no CPU copy. It accepts only NV12 full-range (`420YpCbCr8BiPlanarFullRange`) and converts with a hard-coded BT.601 full-range matrix. Zed's screen-share viewer uses this path.
- **Windows**: GPUI itself is production-ready (Zed has shipped on Windows since October 2025). But it has **no video surface path**: the DirectX renderer's `draw_surfaces` is an empty stub. Zed's own Windows screen-share viewer converts every frame on the CPU (I420 to 32-bit RGB) and uploads it into the sprite atlas with `UpdateSubresource`. That approach works but is not zero-copy, and its CPU cost grows with pixels × fps × number of streams.
- **Consuming GPUI**: the crates.io `gpui` crate is stuck at **0.2.2 (published 2025-10-22)**. `main` has since split into `gpui` plus `gpui_platform` and per-OS crates, which are not on crates.io. In practice the app needs a git dependency pinned to a Zed commit, or a community snapshot crate. GPUI is Apache-2.0. Zed's `livekit_client` and `call` crates are GPL-3.0-or-later.
- **Multi-window and fullscreen**: supported. **System tray / menu bar status item**: not in upstream GPUI. It needs a side crate or a fork.

## 1. APIs for drawing video frames

### 1a. `surface()` element (macOS/iOS only, zero-copy)

- `crates/gpui/src/elements/surface.rs`: `pub fn surface(source: impl Into<SurfaceSource>) -> Surface` is behind `#[cfg(any(target_os = "macos", target_os = "ios"))]`. `SurfaceSource` has one variant, `Surface(CFRetained<CVPixelBuffer>)`. Supports `object_fit`. The source has `// TODO: Add support for corner_radii`.
- `crates/gpui/src/window.rs` `Window::paint_surface(bounds, CFRetained<CVPixelBuffer>)` (macOS/iOS only) inserts a `PaintSurface` primitive into the scene (`crates/gpui/src/scene.rs`, `struct PaintSurface`). Custom elements can call it too.
- `crates/gpui_apple/src/metal_renderer.rs` `draw_surfaces`:
  - calls `CVMetalTextureCache::create_texture_from_image` per plane (Y as `R8Unorm`, CbCr as `RG8Unorm`), with no CPU copy;
  - **asserts** `pixel_format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` (`"unsupported surface pixel format"`);
  - keeps the textures alive until the GPU finishes the frame.
- `crates/gpui_apple/src/shaders.metal` `surface_fragment`: a fixed YCbCr-to-RGB matrix with coefficients 1.402 / 0.3441 / 0.7141 / 1.772, which is **BT.601 full range**. Consequences:
  - VideoToolbox decoder output is often *video range* (`...VideoRange`, `'420v'`) and BT.709. That output must either be requested as full-range NV12, converted, or handled by patching GPUI.
  - Otherwise frames fail the assert or show slightly wrong colours.
- Open upstream PR #67679, "gpui: Support single-plane BGRA CVPixelBuffers in surface rendering", would add BGRA. It was still open on 2026-12-04, and an earlier attempt (#61291) was closed.

**Zero-copy path on macOS**: a VideoToolbox `VTDecompressionSession` outputs IOSurface-backed `CVPixelBuffer`s. Ask for `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` with IOSurface properties, and the buffers can go straight to `surface()`. Zed does exactly this for WebRTC native buffers: `crates/livekit_client/src/livekit_client/playback.rs` `video_frame_buffer_from_webrtc` retains `native.get_cv_pixel_buffer()` directly. Only for I420 software buffers does it fall back to `i420_to_nv12` into a `CVPixelBufferPool`, which is one CPU copy.

### 1b. `img()` with `RenderImage` (all platforms, CPU upload)

- `crates/gpui/src/assets.rs`: `RenderImage` is "A cached and processed image, in BGRA format" holding `image::Frame`s.
- `crates/gpui/src/window.rs` `paint_image` puts each `RenderImage` into the sprite atlas (`get_or_insert_with`) keyed by `ImageId`. Every new frame is therefore a new atlas tile and a full CPU-to-GPU upload:
  - Windows: `crates/gpui_windows/src/directx_atlas.rs` `UpdateSubresource`, atlas up to 16384².
  - macOS: `crates/gpui_apple/src/metal_atlas.rs` `replaceRegion`.
- Old frames must be released explicitly with `Window::drop_image`. Zed's viewer keeps the current and previous frame and drops older ones (`crates/livekit_client/src/remote_video_track_view.rs`). A newer `WindowImageAtlasCache` in `window.rs` also evicts tiles that are no longer used.
- Upload cost per frame: 1080p ≈ 8.3 MB, 1440p ≈ 14.7 MB, 4K ≈ 33 MB. Before that comes a CPU YUV-to-RGB conversion: Zed calls libwebrtc `to_argb` into a freshly allocated `Vec` each frame (`playback.rs`, non-macOS `video_frame_buffer_from_webrtc`).

### 1c. `NativeView` (macOS only): embedding a platform view

- `crates/gpui/src/window/native_view.rs`: `unsafe fn NativeView::new(view: NonNull<c_void>, window, cx)` embeds an `NSView` beneath GPUI content. The view is opaque, GPUI decides its frame, elements painted later cover it, and input is routed to it.
- The doc comment says: "Only macOS shows native views so far … `NativeView::new` fails on every other platform." The default `PlatformWindow::attach_native_view` returns `None` (`crates/gpui/src/platform.rs`).
- Option this opens on macOS: an `NSView` hosting an `AVSampleBufferDisplayLayer`, which lets the system compositor present decoded frames outside GPUI's frame loop.
- An upstream PR to extend native composition to Windows/Linux (#62379, "gpui: Add native window composition support", covering WebView2 and others) was **closed without merging** on 2026-11-21.

### 1d. Windows: no external-texture path

- `crates/gpui_windows/src/directx_renderer.rs` `fn draw_surfaces(&mut self, surfaces: &[PaintSurface]) -> Result<()> { if surfaces.is_empty() { return Ok(()); } Ok(()) }` is a no-op. `PaintSurface` has no Windows payload field (`scene.rs`).
- How the renderer is built:
  - D3D11 at feature level 11_1/11_0/10_1, created with `D3D11_CREATE_DEVICE_BGRA_SUPPORT` (`crates/gpui_windows/src/directx_devices.rs`);
  - presents through DirectComposition with `CreateSwapChainForComposition` and `DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL` (`directx_renderer.rs`);
  - paces frames with `DwmFlush` / `DCompositionWaitForCompositorClock` (`crates/gpui_windows/src/vsync.rs`).
- The `ID3D11Device` is not exposed publicly. The `HWND` is reachable through `raw_window_handle::HasWindowHandle for Window` (`window.rs`).
- Ways to get zero-copy on Windows. All of them are work outside upstream GPUI:
  1. **Patch or fork `gpui_windows`.** Add a Windows `SurfaceSource` variant carrying an NV12 `ID3D11Texture2D`, or a shared NT handle opened on GPUI's device. Then implement `draw_surfaces` with two SRVs (R8 / R8G8) and a YUV-to-RGB pixel shader, mirroring the Metal path. This fits well because Media Foundation / D3D11VA decoders output NV12 D3D11 textures. Cross-device textures need `ID3D11Device1::OpenSharedResource1` and keyed-mutex or fence synchronisation.
  2. **Separate DirectComposition visual or child HWND per video tile**, with its own swap chain fed by the decoder. GPUI has no public hook for inserting visuals into its DComp tree, and the native-composition PR was not merged. Layering GPUI overlays above the video would therefore be hard.
  3. **Stay on `img()`** and accept the CPU conversion plus upload. Zed does this today, and so does the open PR #66046 (below).
- Open upstream PR #66046, "video_viewer: Add video player for macOS and Windows" (opened 2026-10-23, still open), says on Windows "frames are copied into a GPUI image because there's no surface element there", and that the Windows side "builds but hasn't been run". It confirms there is no upstream Windows surface path as of today.
- A closed upstream PR #60573, "gpui: external compositor — zero-copy composition of externally rendered wgpu textures" (closed 2026-07-08), was another unmerged attempt at external textures. Windows uses the native DirectX renderer, not `gpui_wgpu`, so that work would not have applied there anyway.

### 1e. Frame pacing and CPU cost of re-rendering

- Zed's viewer pattern (`remote_video_track_view.rs`): a background stream of decoded frames goes into `cx.spawn_in(window, …)`, which sets `latest_frame` and calls `cx.notify()`. `render()` then returns `surface(frame)` on macOS or `img(frame)` elsewhere.
- Every notify rebuilds that view's element tree for the next frame. With N streams at 60 fps, up to N×60 notifies per second are coalesced into vsync-driven window frames: `CADisplayLink` on macOS 14+ (`crates/gpui_macos/src/window.rs`) and DWM vsync on Windows.
- To keep the rest of the UI from re-rendering, put each tile in its own entity and embed it with `Entity::cached(style)` / `AnyView::cached` (`crates/gpui/src/view.rs`). These reuse the subtree "until the entity is notified", but they need a definite size.
- GPUI still draws and presents the whole window scene each frame. The added GPU cost per surface is small, one textured quad.
- No public benchmark of GPUI multi-stream video CPU cost was found. This belongs in the planned latency spike.

## 2. How Zed displays remote video

- `crates/call/src/call_impl/mod.rs` creates `RemoteVideoTrackView`s for shared screens. They render inside a workspace pane item, so each viewer is an ordinary GPUI entity that can be moved between panes and windows.
- `crates/livekit_client/src/remote_video_track_view.rs` and `crates/livekit_client/src/livekit_client/playback.rs`: see sections 1a, 1b and 1e above.
  - macOS: `RemoteVideoFrame = CFRetained<CVPixelBuffer>`, drawn with `surface()`. Zero-copy for native buffers, one `i420_to_nv12` copy otherwise. The buffer pool is created with `kCVPixelBufferIOSurfaceCoreAnimationCompatibilityKey` and NV12 full-range.
  - Windows/Linux: `RemoteVideoFrame = Arc<gpui::RenderImage>`, made with `buffer.to_argb(...)` (CPU) and drawn with `img()`. The source has a comment: "TODO: Unclear why providing argb_image to RgbaImage works properly."
- Licence: `livekit_client` and `call` are **GPL-3.0-or-later** (their `Cargo.toml` files). Rudá can study them but should not copy them unless it accepts GPL. `gpui` and `gpui_platform` are **Apache-2.0**.

## 3. GPUI Windows support status

- Zed shipped on Windows as stable on **2025-10-15** (Zed blog, "Windows When? Windows Now", https://zed.dev/blog/zed-for-windows-is-here; stable 0.208.4 release notes say "Support for Windows!"). The blog commits to a full-time Windows team.
- In the repo, `crates/gpui_windows` implements Win32 windowing, a DirectX 11 renderer with DirectComposition, DirectWrite text, IME/keyboard, clipboard, dialogs, Direct Manipulation (touchpad), jump lists ("dock menus", `destination_list.rs`), system notifications and vsync.
- The GPUI README says no Cargo features are needed on Windows: "Windowing uses Win32 and text uses DirectWrite".
- Gaps relevant to Rudá on Windows: no `surface()` / `paint_surface` (both are `cfg`'d to macOS/iOS), a no-op `draw_surfaces`, and no `NativeView`. Video on Windows is therefore `img()`-only unless GPUI is patched.

## 4. Using GPUI outside the Zed repo

- **crates.io** (API queried 2026-12-04):
  - `gpui` max version **0.2.2, published 2025-10-22**. Owners are Zed staff plus `github:zed-industries:crates-io`. Licence Apache-2.0.
  - `main` is still at `version = "0.2.2"` in `crates/gpui/Cargo.toml`, but its code has moved on a lot. Platform code is split into `gpui_platform`, `gpui_macos`, `gpui_windows`, `gpui_apple`, `gpui_wgpu` and others, and none of those Zed crates are on crates.io. The crates.io name `gpui_macos` belongs to an unrelated third party (Rhein-Industries), not Zed.
  - The workspace default is `publish = false` (root `Cargo.toml`). The `gpui_*` crates inherit it, and `gpui_macros` is `publish = false`.
- **README** (`crates/gpui/README.md`): add `gpui` and optionally `gpui_platform`, then start with `gpui_platform::application().run(|cx| …)`. It also warns "still pre-1.0. There will often be breaking changes between versions", and that GPUI needs the latest stable Rust.
- **gpui.rs** (fetched 2026-12-04): "For the near future, GPUI is tied to Zed, so contributions will need to be made there and kept in sync with it." The site gives no version or install guidance.
- **Practical options**:
  - a git dependency on `zed-industries/zed` pinned to a commit `rev`, with both `gpui` and `gpui_platform` from that rev;
  - a community snapshot such as `gpui-pre` 0.3.15 (2026-11-30, owner `huacnlee`, "gpui-pre snapshot of zed@a36d485"), which `gpui-component` 0.12.0 (Longbridge) depends on;
  - a vendored fork, which is required anyway if Rudá patches the Windows surface path.
- **Licence**: GPUI crates are Apache-2.0. Zed app crates are mostly GPL-3.0-or-later (for example `call`, `livekit_client`, and the proposed `video_viewer`).

## 5. Multi-window, pop-out, fullscreen

- `App::open_window(WindowOptions, …)` (`crates/gpui/src/app.rs`) can be called any number of times. `WindowKind` (`crates/gpui/src/platform.rs`) offers `Normal`, `PopUp` (above all windows), `AnchoredPopup`, `Floating` (above its parent) and `Dialog`/modal kinds. There is an example `crates/gpui/examples/move_entity_between_windows.rs`.
- Fullscreen: `PlatformWindow::toggle_fullscreen` / `is_fullscreen` (`platform.rs`) and `Window::is_fullscreen` (`window.rs`). `WindowOptions` also accepts initial bounds, including fullscreen.
- Caveats:
  - A `surface()` / `img()` element can render in any window. The same `CVPixelBuffer` can feed several windows because it is only retained.
  - A `RenderImage` gets an atlas tile per window, so it uploads once per window that shows it.
  - A `NativeView` "stays attached to the window it was created in" (`native_view.rs`).

## 6. System tray and menu bar

- **Upstream GPUI has no tray or status-item API.** Searching `gpui`, `gpui_macos` and `gpui_windows` for `NSStatusItem`, `Shell_NotifyIcon` or `tray` finds nothing.
- What it does have:
  - app menus (`set_menus`, example `set_menus.rs`);
  - a macOS Dock menu and Windows jump list (`App::set_dock_menu`, `crates/gpui_windows/src/destination_list.rs`);
  - system notifications (`system_notifications.rs` in both platform crates);
  - an `ActivationPolicy` (`Regular` / `Accessory`) in `crates/gpui_macos/src/platform.rs`, used for headless mode.
- An upstream tray PR (#13098, "linux: Implement tray icons") was **closed unmerged on 2024-08-22**. Maintainers were reluctant to add APIs Zed itself does not use.
- Options:
  - Tauri's `tray-icon` crate (0.28.0, 2026-12-03), which needs the main thread's native event loop. GPUI runs `NSApplication` on macOS and a Win32 message loop on Windows, so it should coexist, but integration is **unverified**.
  - Community GPUI forks or crates that advertise tray support: `adabraka-gpui`, `fc-gpui`, `gpui-tray` (Tryanks). Their quality and maintenance were not checked.
  - Patching `gpui_macos` / `gpui_windows`.

## 7. Feasibility against the standing priority (latency > CPU/GPU/battery > bandwidth > quality)

| Platform | Path | Copies per frame | Status |
|---|---|---|---|
| macOS | VideoToolbox → IOSurface `CVPixelBuffer` (NV12 full range) → `surface()` | 0 | Upstream; used by Zed |
| macOS | decoder → `AVSampleBufferDisplayLayer` in `NativeView` | 0, system compositor | Upstream API; Rudá-side code |
| Windows | D3D11VA / MF → NV12 `ID3D11Texture2D` → patched `gpui_windows` surface | 0 (shared texture) | Needs a GPUI fork or patch |
| Windows | decoder → CPU readback → YUV→BGRA → `img()` atlas upload | 2–3 plus GPU readback | Upstream; Zed does this (from software decode) |

Main risks:

1. **No Windows zero-copy upstream.** Following the standing priority would mean maintaining a `gpui_windows` patch (about the size of the Metal `draw_surfaces` plus one HLSL shader) or upstreaming one. The CPU path's cost grows with Viewers' grid size: up to 7 remote Shares in an 8-Member Room.
2. **Format and colour constraints on macOS**: only NV12 full range, with a BT.601 matrix. HDR, 10-bit, BGRA and BT.709 frames need a GPUI patch or a conversion step.
3. **Version churn**: crates.io is 13 months stale, `main` is pre-1.0 with frequent breaking changes (crate split in 2026), and Rudá would have to pin a Zed git rev.
4. **No tray upstream**: it needs a side crate or a fork.
5. **No measured numbers** for N×60 fps notifies in GPUI. Validate in the end-to-end latency spike.

## Sources

- Zed repo @ `e0c88ef2133859cfe0259df9db2b80570588cda4`: `crates/gpui/src/elements/surface.rs`, `crates/gpui/src/scene.rs`, `crates/gpui/src/window.rs`, `crates/gpui/src/window/native_view.rs`, `crates/gpui/src/assets.rs`, `crates/gpui/src/view.rs`, `crates/gpui/src/platform.rs`, `crates/gpui/src/app.rs`, `crates/gpui/README.md`, `crates/gpui/Cargo.toml`, `crates/gpui_apple/src/metal_renderer.rs`, `crates/gpui_apple/src/shaders.metal`, `crates/gpui_windows/src/directx_renderer.rs`, `crates/gpui_windows/src/directx_devices.rs`, `crates/gpui_windows/src/directx_atlas.rs`, `crates/gpui_windows/src/vsync.rs`, `crates/gpui_windows/src/destination_list.rs`, `crates/gpui_macos/src/platform.rs`, `crates/livekit_client/src/remote_video_track_view.rs`, `crates/livekit_client/src/livekit_client/playback.rs`, `crates/livekit_client/Cargo.toml`, `crates/call/Cargo.toml`.
- GitHub PRs (zed-industries/zed): #66046 (open), #67679 (open), #61291 (closed), #62379 (closed 2026-11-21), #60573 (closed 2026-07-08), #13098 (closed 2024-08-22).
- crates.io API, 2026-12-04: `gpui`, `gpui_macos`, `gpui-pre`, `gpui-component`, `tray-icon`.
- Zed blog, "Windows When? Windows Now" (2025-10-15): https://zed.dev/blog/zed-for-windows-is-here
- https://www.gpui.rs/ (fetched 2026-12-04).
