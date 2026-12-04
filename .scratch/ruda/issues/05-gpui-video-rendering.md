# GPUI video rendering, Windows support and app shell

Type: research
Status: resolved
Blocked by: none

## Question

Can GPUI render decoded video frames (several streams in a grid, up to 60 fps, ideally zero-copy from a hardware decoder's GPU texture) with acceptable CPU cost on macOS (Metal) and Windows (DirectX)? Find: GPUI APIs for custom/surface elements or external textures, how Zed or others display video or images per frame, current GPUI Windows support status, using GPUI outside the Zed repo (crate availability, versioning, licence), multi-window (pop-out, fullscreen), and system tray/menu bar support.

## Answer

- **Verdict**: feasible on macOS with zero-copy rendering today. Feasible on Windows only with a CPU copy, unless Rudá patches GPUI.
- **macOS**: `gpui::surface(CVPixelBuffer)` / `Window::paint_surface` draws an IOSurface-backed `CVPixelBuffer` through `CVMetalTextureCache` with no CPU copy. Zed's screen-share viewer uses it. Constraint: only NV12 full range (`420YpCbCr8BiPlanarFullRange`, asserted), with a hard-coded BT.601 full-range matrix. VideoToolbox output must be requested in that format, or GPUI patched. `NativeView` (macOS-only) can also embed an `NSView`, for example one hosting `AVSampleBufferDisplayLayer`.
- **Windows**: GPUI is production-grade (Zed stable on Windows since 2025-10-15; D3D11 + DirectComposition + DirectWrite). But `surface()` is cfg'd to macOS/iOS, the DirectX `draw_surfaces` is a no-op, and `NativeView` fails. Zed's Windows viewer does a CPU I420→ARGB conversion, builds a `RenderImage`, and calls `img()`, so each frame is uploaded into the atlas. Zero-copy needs a `gpui_windows` patch that draws an NV12 `ID3D11Texture2D`, mirroring the Metal path. No such path is upstream: PR #66046 (open) also copies on Windows, and composition PR #62379 was closed unmerged.
- **Using GPUI outside Zed**: crates.io `gpui` is 0.2.2 from 2025-10-22, which is stale. `main` split into `gpui` + `gpui_platform` + per-OS crates that are not published. Options: a git dependency pinned to a Zed rev, a snapshot crate such as `gpui-pre`, or a vendored fork. GPUI is Apache-2.0 and pre-1.0 with breaking changes. Zed's `call` and `livekit_client` are GPL-3.0, so study them but don't copy.
- **Shell**: multiple windows (`open_window`, `WindowKind::Floating`/`PopUp`), fullscreen (`toggle_fullscreen`, `WindowBounds::Fullscreen`), menus, Dock menu / jump list and notifications are all supported. There is **no tray or status-item API** upstream (PR #13098 closed); options are Tauri's `tray-icon` (integration unverified), community forks, or a patch.
- **Risks**: maintaining the Windows zero-copy patch; Windows CPU cost growing with grid size (up to 7 Shares × 60 fps); macOS pixel-format and colour limits; GPUI version churn; no measured multi-stream numbers (needs the latency spike).

Findings: ../research/gpui-video-rendering.md
