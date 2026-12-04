# Windows screen and per-app audio capture from Rust

Research for [issue 02](../issues/02-windows-capture-audio.md). Written 2026-12-04. It reports facts and options only and decides no product questions. The standing priority is latency > CPU/GPU/battery > bandwidth > image quality.

## TL;DR

- **Video**: Windows.Graphics.Capture (WGC) is the only API that does monitors **and** single windows, gives a D3D11 texture, can composite the cursor and can (on newer builds) turn off the yellow border. DXGI Desktop Duplication (DDA) is monitor-only, has no border, and hands back the cursor separately. Both deliver GPU textures, so either can feed a hardware encoder with no CPU copy.
- **Whole application**: Windows has no "capture all windows of app X" API (unlike macOS ScreenCaptureKit). The closest options are WGC window capture with `IncludeSecondaryWindows` (Windows 11 24H2), or one capture per window composited by Rudá.
- **Excluding Rudá**: `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` on Rudá's own windows (Windows 10 2004+).
- **Per-app audio**: WASAPI process loopback (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`) captures one process **tree**, either included or excluded. Microsoft documents build 20348 as the minimum, and OBS enables it from 19041. For "switch apps on and off", open one include-tree client per enabled app and mix inside Rudá. Excluding Rudá's own playback takes exclude-tree on Rudá's PID.
- **Rust**: `windows` (Microsoft) covers everything. `windows-capture` 2.0.1 wraps WGC and DDA well. `wasapi` 0.28.0 already exposes process loopback. The ecosystem (GPUI, `windows-capture`, `wasapi`, `cpal`) is on `windows` 0.62, while `windows` 0.101 shipped 2026-11-30.

## 1. Video capture APIs

### 1.1 Windows.Graphics.Capture (WGC)

| Feature | Min build | Source |
|---|---|---|
| `GraphicsCaptureSession` / `Direct3D11CaptureFramePool` | 1803 (17134) | [GraphicsCaptureSession](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession) |
| `IGraphicsCaptureItemInterop::CreateForWindow(HWND)` / `CreateForMonitor(HMONITOR)` (no picker, Win32) | 1903 (18362) | [IGraphicsCaptureItemInterop](https://learn.microsoft.com/en-us/windows/win32/api/windows.graphics.capture.interop/nn-windows-graphics-capture-interop-igraphicscaptureiteminterop) |
| `IsCursorCaptureEnabled` | 2004 (19041) | [GraphicsCaptureSession version history](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession) |
| `IsBorderRequired` + `GraphicsCaptureAccess.RequestAccessAsync(Borderless)` | 20348 ("Windows 10, version 2104") → in practice Windows 11 21H2 (22000)+ for consumers | [IsBorderRequired](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.isborderrequired), [RequestAccessAsync](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscaptureaccess.requestaccessasync) |
| `IncludeSecondaryWindows` | Windows 11 24H2 (26100) | [IncludeSecondaryWindows](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.includesecondarywindows) |
| `MinUpdateInterval`, `DirtyRegionMode` | 26100 (doc monikers start at winrt-26100) | [MinUpdateInterval](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.minupdateinterval), [DirtyRegionMode](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.dirtyregionmode) |

Key facts:
- **Frames are D3D11 surfaces.** The pool format is `B8G8R8A8_UNORM`, or `R16G16B16A16_FLOAT` for HDR content (otherwise HDR looks washed out). Each frame carries `SystemRelativeTime` (QPC), which can be used for A/V sync. The surface keeps the pool's size, so read `ContentSize` and crop when the window resizes, and call `Recreate` on the pool after a resize or device loss ([Screen capture docs, updated 2026-12-02](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture)).
- **Yellow border.** By default the system draws a yellow border around every captured item ([same](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture)). To turn it off, the app needs user consent via `RequestAccessAsync(GraphicsCaptureAccessKind.Borderless)`. If the user denies it, setting the property to false "will succeed, but the value will be ignored", and if any other app on the device sets `IsBorderRequired=true` on the same item, the border shows anyway ([IsBorderRequired](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.isborderrequired)). Packaged apps must declare the `graphicsCaptureWithoutBorder` capability (`uap11`) ([capability declarations](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/app-capability-declarations)). **Unpackaged Win32 apps are not covered by the docs.** Third-party projects disagree on whether the setter alone works or whether `RequestAccessAsync` (with or without a prompt) is needed, and Windows 11 has a user-facing "Screenshot borders" privacy toggle for desktop apps. `windows-capture` just calls `SetIsBorderRequired(false)` without requesting access ([src/graphics_capture_api.rs](https://github.com/NiiightmareXD/windows-capture/blob/main/src/graphics_capture_api.rs)). **This needs a prototype on a current Windows 11 build.**
- **Programmatic capture without the picker.** For a packaged app, creating an item from `WindowId`/`DisplayId` requires the `graphicsCaptureProgrammatic` capability ([capability declarations](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/app-capability-declarations)). An unpackaged Win32 app uses `IGraphicsCaptureItemInterop` with an HWND or HMONITOR, so Rudá can build its own Source picker.
- **Window capture** captures one top-level HWND, even when it is occluded. `IncludeSecondaryWindows` (24H2) adds intersecting `WS_POPUP`/`WS_EX_TOOLWINDOW` windows such as menus and tooltips, clipped to the main window's bounds, and can be toggled during capture ([IncludeSecondaryWindows](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.includesecondarywindows)).
- **Frame pacing.** Frames arrive when DWM composes new content. `MinUpdateInterval` (26100+) caps the rate in the OS rather than dropping frames in Rudá. Dirty regions (26100+) can skip unchanged frames.

### 1.2 DXGI Desktop Duplication (DDA)

([Desktop Duplication API](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api), [DuplicateOutput1](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_5/nf-dxgi1_5-idxgioutput5-duplicateoutput1))

- **Scope**: Windows 8+. Captures whole outputs (monitors) only; there is no window capture.
- **Format**: `AcquireNextFrame` returns an `ID3D11Texture2D`. With `DuplicateOutput` it is always BGRA8. `DuplicateOutput1` can return the fullscreen app's native format (e.g. R10G10B10A2) and skip a conversion.
- **Dirty and move rects** come with every frame.
- **Cursor**: it is either already composited or reported separately (`PointerPosition`, `GetFramePointerShape`). When reported separately, Rudá must draw it. That is extra work, but it also makes "hide cursor" free and lets the cursor be sent as metadata.
- **Constraints**:
  - The D3D device must be created on the adapter the output is attached to. This is a known problem on hybrid-GPU laptops.
  - At most 4 concurrent duplication clients (`DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`).
  - Mode changes, desktop switches and UAC (secure desktop needs LOCAL_SYSTEM) cause `ACCESS_LOST` or `UNSUPPORTED`, and the app must re-create the duplication.
  - Rotated outputs come back un-rotated.
- **No yellow border, no consent prompt.**

### 1.3 Comparison

| | WGC | DDA |
|---|---|---|
| Monitor | yes | yes |
| Single window | yes (works occluded) | no (crop of monitor only, includes overlapping windows) |
| "Whole app" | main window (+ secondary windows on 24H2) | no |
| Cursor | composited, toggle (19041+) | separate shape + position; app draws |
| Yellow border | yes unless borderless consent (20348+/Win11) | never |
| Output | D3D11 texture (BGRA8 or FP16) | D3D11 texture (BGRA8 or native via `DuplicateOutput1`) |
| Rate control | `MinUpdateInterval` (26100+) | app polls `AcquireNextFrame(timeout)` |
| Failure modes | item closed, device lost → `Recreate` | ACCESS_LOST on mode/desktop switch, hybrid GPU, 4-client limit |
| Latency | Both sit right after DWM composition. Microsoft publishes **no latency figures** for either; measuring is left to the end-to-end latency spike. | |

### 1.4 Excluding Rudá from capture

`SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (0x11): the window "does not appear at all" in captures. The value is supported from Windows 10 2004 (19041); earlier builds fall back to `WDA_MONITOR`, which shows the window as a black box. It works only while DWM is composing, it applies to top-level windows owned by the calling process, and Microsoft states it is not a security guarantee ([SetWindowDisplayAffinity](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity)). The docs say it protects against "a specific set of public operating system features and APIs" but do not name which ones; treat DDA and WGC coverage as **to be verified** in a prototype. Side effect: Rudá's own windows also disappear from every other screenshot or recording tool.

## 2. Per-process audio: WASAPI process loopback

([AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS](https://learn.microsoft.com/en-us/windows/win32/api/audioclientactivationparams/ns-audioclientactivationparams-audioclient_process_loopback_params), [ApplicationLoopback sample](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/), [sample source](https://github.com/microsoft/windows-classic-samples/tree/main/Samples/ApplicationLoopback))

- **Activation**: `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, IID_IAudioClient, PROPVARIANT{VT_BLOB → AUDIOCLIENT_ACTIVATION_PARAMS{ActivationType = PROCESS_LOOPBACK, TargetProcessId, ProcessLoopbackMode}})`. The completion callback runs on an MTA thread.
- **Modes**:
  - `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`: capture only that process and its children.
  - `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`: capture all system audio *except* that tree.
  - There is no "this process only, without children" mode, and one client takes exactly **one** target PID.
- **Not tied to an endpoint**: there is no need to follow default-device changes or open one client per speaker. If the target renders nothing, the capture receives silence ([sample page](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/)).
- **Format**:
  - The app chooses it. `GetMixFormat` returns "not implemented" in this mode ([wasapi docs](https://docs.rs/wasapi/latest/wasapi/struct.AudioClient.html)).
  - The sample uses 16-bit PCM, 44.1 kHz, stereo. OBS uses 32-bit float with the channel count of its output.
  - `Initialize` is called with `AUDCLNT_SHAREMODE_SHARED` and `LOOPBACK | EVENTCALLBACK | AUTOCONVERTPCM`, with duration and periodicity set to 0 ([LoopbackCapture.cpp](https://github.com/microsoft/windows-classic-samples/blob/main/Samples/ApplicationLoopback/cpp/LoopbackCapture.cpp)).
  - For a 48 kHz Opus pipeline, ask for 48 kHz float directly and let the audio engine resample.
- **Minimum build**:
  - Microsoft documents **Windows 10 build 20348**.
  - OBS registers its "Application Audio Capture" source from **19041**, with the comment "MS says 20348, but process filtering seems to work earlier" ([obs-studio plugin-main.cpp](https://github.com/obsproject/obs-studio/blob/master/plugins/win-wasapi/plugin-main.cpp)).
  - Windows 10 22H2 (19045) reached end of support on 2025-10-14 ([lifecycle](https://learn.microsoft.com/en-us/lifecycle/products/windows-10-home-and-pro)), so a Windows 11 floor (22000+) covers the documented requirement.

### 2.1 Apps that span several processes

- Browsers, Electron apps (Discord, Slack, Teams, VS Code) and Spotify play audio from a child process (for Chromium, the audio service utility process) whose parent is the main process that owns the window. Include-tree on the PID of the window's owner (`GetWindowThreadProcessId`) captures it. This is exactly what OBS does: it resolves PID from the chosen window and uses `INCLUDE_TARGET_PROCESS_TREE` ([win-wasapi.cpp](https://github.com/obsproject/obs-studio/blob/master/plugins/win-wasapi/win-wasapi.cpp)). Per-tab separation inside a browser is **not** possible this way.
- To discover which processes are actually playing audio, enumerate sessions per render endpoint with `IAudioSessionManager2::GetSessionEnumerator` and `RegisterSessionNotification`, then call `IAudioSessionControl2::GetProcessId` on each ([IAudioSessionManager2](https://learn.microsoft.com/en-us/windows/win32/api/audiopolicy/nn-audiopolicy-iaudiosessionmanager2)). `GetProcessId` returns `AUDCLNT_S_NO_SINGLE_PROCESS` when a session spans several processes (it then gives the creating PID) ([GetProcessId](https://learn.microsoft.com/en-us/windows/win32/api/audiopolicy/nf-audiopolicy-iaudiosessioncontrol2-getprocessid)). Map those PIDs to an "app" by executable path and the parent chain (Toolhelp snapshot `th32ParentProcessID`), and target the topmost ancestor that belongs to the same app.
- **Edge cases, unverified**: audio rendered by a process that is *not* a descendant (broker or service processes, apps started by a launcher stub, some packaged apps) is missed by include-tree. The docs do not say how orphaned descendants are handled when an intermediate parent exits. Prototype against Chrome, Edge, Discord, Spotify, a game launcher and a Store app.

### 2.2 Options for "switch individual apps on and off"

1. **N include-tree clients, mixed in Rudá.** Open one client per enabled app root PID, all in the same requested format (e.g. 48 kHz float stereo), and sum them in Rudá. Toggling an app opens or closes one client. Rudá's own playback is naturally excluded. The cost is N event-driven capture threads (or one thread waiting on N events) plus a cheap mix and drift handling between clients.
2. **One exclude-tree client on Rudá's PID** ("everything except Rudá"). This is the cheapest "all system audio" mode without echo of the Viewer playback, but it cannot exclude a *second* app, because there is only one TargetProcessId per client.
3. **Classic endpoint loopback** (`AUDCLNT_STREAMFLAGS_LOOPBACK` on the render device). It is available everywhere but includes Rudá's own playback, which causes echo, so it is not suitable on its own.

Options 1 and 2 can coexist, for example a basic "all audio" setting using option 2 and an advanced per-app setting using option 1.

## 3. Zero-copy path into a hardware encoder

Both WGC and DDA give an `ID3D11Texture2D` on a D3D11 device Rudá controls. With a GPU-only path, the steps are:

1. **Same device or shared texture.** Create the capture with the same `ID3D11Device` the encoder uses. Otherwise copy via a shared NT handle (`IDXGIResource1::CreateSharedHandle`, a GPU-side copy). DDA requires that device to live on the output's adapter.
2. **Color conversion on the GPU.** BGRA → NV12 (or P010 for 10-bit) with the D3D11 video processor (`ID3D11VideoContext::VideoProcessorBlt`, Windows 8+ ([doc](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11videocontext-videoprocessorblt))) or a small compute shader. Hardware encoders commonly expect NV12, and some vendor SDKs accept ARGB directly.
3. **Encoder input**, one of:
   - **Media Foundation hardware MFT** (enumerate with `MFT_ENUM_FLAG_HARDWARE`). Hardware MFTs are asynchronous (`MF_TRANSFORM_ASYNC`) ([Hardware MFTs](https://learn.microsoft.com/en-us/windows/win32/medfound/hardware-mfts)). Give the MFT the device through `IMFDXGIDeviceManager` (`MFT_MESSAGE_SET_D3D_MANAGER`) and wrap each texture with `MFCreateDXGISurfaceBuffer(IID_ID3D11Texture2D, tex, …)` (Windows 8+ ([doc](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mfcreatedxgisurfacebuffer))). This route is vendor-neutral.
   - **Vendor SDKs** (NVENC, AMF, Intel VPL/QSV). These accept D3D11 textures directly and give finer low-latency controls (zero-latency modes, intra refresh, reference invalidation). Choosing among them belongs to the codecs ticket.
4. **Frame pool depth.** `windows-capture` creates its WGC pool with **1 buffer** and its own D3D11 device (`create_d3d_device`, `BGRA_SUPPORT`). It exposes the device in the frame-arrived context and the texture via `Frame::as_raw_texture()` ([capture.rs](https://github.com/NiiightmareXD/windows-capture/blob/main/src/capture.rs), [Frame docs](https://docs.rs/windows-capture/latest/windows_capture/frame/struct.Frame.html)). A low-latency pipeline should `CopyResource` into its own small ring of textures (GPU copy) rather than hold the pool frame across the encode.
5. **Not suitable for RTC.** `windows-capture`'s built-in encoder uses WinRT `MediaTranscoder` with `MediaStreamSource` and writes to container files ([encoder.rs](https://github.com/NiiightmareXD/windows-capture/blob/main/src/encoder.rs)).

## 4. Rust crate state (checked 2026-12-04 on crates.io and docs.rs)

| Crate | Version (date) | What it gives Rudá | Notes |
|---|---|---|---|
| [`windows`](https://github.com/microsoft/windows-rs) (Microsoft) | 0.101.0 (2026-11-30); previous 0.62.2 (2025-10-06) | Full WGC, DXGI, D3D11, Media Foundation, WASAPI and Core Audio bindings | Release 101 unified crate versions, requires Rust 1.85, and changed `PROPVARIANT` to **no longer clear on drop** ([release notes](https://github.com/microsoft/windows-rs/releases)). That matters for the loopback activation blob. |
| [`windows-capture`](https://github.com/NiiightmareXD/windows-capture) | 2.0.1 (2026-08-08), MIT | WGC (monitor, window, picker) + DDA. Settings for cursor, border, `MinUpdateInterval`, dirty regions, secondary windows; `Window::enumerate`, `process_id`; raw `ID3D11Texture2D` | Depends on `windows` ^0.62.2. Checks feature presence via `ApiInformation`. Does not call `RequestAccessAsync`. No audio capture. |
| [`wasapi`](https://github.com/HEnquist/wasapi-rs) | 0.28.0 (2026-11-28) | `AudioClient::new_application_loopback_client(pid, include_tree)`; event-driven shared capture | `include_tree=false` maps to **EXCLUDE**_TARGET_PROCESS_TREE, not "this process only" ([api.rs](https://github.com/HEnquist/wasapi-rs/blob/master/src/api.rs)). `get_mixformat` is not implemented for this client type. Depends on `windows` ^0.62.2. |
| [`cpal`](https://github.com/RustAudio/cpal) | 0.18.2 (2026-08-16) | Cross-platform device I/O | No process-loopback API found; depends on `windows` ^0.62. |
| [`xcap`](https://github.com/nashaofu/xcap) | 0.9.11 (2026-11-28) | Screenshot-oriented, cross-platform | Less suited to streaming. |
| [`scap`](https://github.com/helmerapp/scap) | 0.0.8 (2025-08-04) | Cross-platform capture wrapper | Last release over a year ago. |
| [`crabgrab`](https://github.com/AugmendTech/CrabGrab) | 0.4.0 (2024-06-14) | Cross-platform capture wrapper | Stale. |

**Version alignment**: GPUI (Zed) pins `windows = "0.62"` and renders with DirectX 11 on Windows (`crates/gpui_windows/src/directx_renderer.rs`) ([zed Cargo.toml](https://github.com/zed-industries/zed/blob/main/Cargo.toml)). COM interface types from two different `windows` versions are distinct Rust types. To share one `ID3D11Device` across capture, encoder and GPUI without raw-pointer casts, keep the whole workspace on **one** `windows` version, which today means 0.62.x.

## 5. Open risks

1. **Borderless WGC for unpackaged apps.** Undocumented: does the setter alone work, does `RequestAccessAsync(Borderless)` prompt, and how does the Windows 11 "Screenshot borders" setting interact? Packaging (MSIX vs plain installer, see the packaging tickets) may change the answer.
2. **Whole-app capture** has no native API. Multi-window apps need per-window captures plus compositing, or a monitor capture.
3. **Process-tree coverage** for apps whose audio renderer is not a descendant of the window owner, and behaviour when intermediate parents exit.
4. **Process loopback below build 20348** works per OBS but is undocumented. A Windows 11 floor avoids the question.
5. **`WDA_EXCLUDEFROMCAPTURE` coverage** of DDA and WGC is not stated explicitly by Microsoft; it needs a test.
6. **DDA on hybrid-GPU laptops** (adapter mismatch) and the 4-client limit, if DDA is used at all.
7. **Latency numbers** for WGC vs DDA are not published, so they must be measured in the end-to-end latency spike.
8. **The `windows` crate split** (0.62 ecosystem vs 0.101), plus the `PROPVARIANT` drop-semantics change when upgrading.

## Minimum Windows build per feature (summary)

| Feature | Build |
|---|---|
| DDA, `MFCreateDXGISurfaceBuffer`, D3D11 video processor | Windows 8 |
| WGC core | 17134 (1803) |
| WGC from HWND/HMONITOR (Win32 interop) | 18362 (1903) |
| WGC cursor toggle, `WDA_EXCLUDEFROMCAPTURE` | 19041 (2004) |
| Process loopback (documented) | 20348; OBS uses 19041 |
| WGC borderless (`IsBorderRequired`, `GraphicsCaptureAccess`) | 20348 (Win11 22000+ for consumer SKUs) |
| WGC `IncludeSecondaryWindows`, `MinUpdateInterval`, `DirtyRegionMode` | 26100 (Windows 11 24H2) |
