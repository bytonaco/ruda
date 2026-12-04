# Windows screen and per-app audio capture from Rust

Type: research
Status: resolved
Blocked by: none

## Question

How can a Rust app on Windows enumerate and capture monitors, single windows and whole applications, and capture audio per process so the user can switch individual apps on and off? Cover: Windows.Graphics.Capture vs DXGI Desktop Duplication (latency, cursor, yellow border, excluding Rudá itself), WASAPI process loopback (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, include/exclude process tree) and its minimum Windows build, how to capture audio of an app that spans several processes, and the state of Rust crates (`windows`, `windows-capture`, others). Note the zero-copy path (D3D11 texture) into a hardware encoder.

## Answer

- **Video API options.**
  - Windows.Graphics.Capture (WGC) captures monitors and single windows (Win32 interop `CreateForWindow`/`CreateForMonitor`, 1903+) as D3D11 textures. It has a cursor toggle (19041+) and a yellow border by default. The border can be disabled via `IsBorderRequired` plus `GraphicsCaptureAccess.RequestAccessAsync(Borderless)` (20348+, so Windows 11 in practice). `IncludeSecondaryWindows`, `MinUpdateInterval` and dirty regions need Windows 11 24H2 (26100).
  - DXGI Desktop Duplication (DDA) is monitor-only (Windows 8+). It has no border and no consent prompt, returns the cursor as a separate shape that Rudá must draw, and adds failure modes: hybrid-GPU adapter mismatch, a 4-client limit, and ACCESS_LOST on mode or desktop switches.
  - Microsoft publishes no latency figures for either API; measure them in the latency spike.
- **Whole application**: Windows has no native API. Options are WGC on the main window (+ secondary windows on 24H2), per-window captures composited by Rudá, or a monitor capture.
- **Excluding Rudá**: `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on Rudá's own windows (19041+). Microsoft does not say which capture APIs it covers, so test it against WGC and DDA.
- **Per-app audio**: WASAPI process loopback (`AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK` via `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK)`) has two modes, INCLUDE or EXCLUDE target process tree, with one PID per client. It is not tied to an endpoint, and the app must choose the format (no `GetMixFormat`). Microsoft documents a minimum of 20348; OBS ships it from 19041.
  - **Multi-process apps** (Chromium, Electron, Spotify): include-tree on the PID that owns the window catches child audio processes. Per-tab separation isn't possible. Find which PIDs are playing via `IAudioSessionManager2` + `IAudioSessionControl2::GetProcessId`, then map them to an app root through the parent chain.
- **Options for per-app toggles**:
  - (a) One include-tree client per enabled app, mixed in Rudá. This naturally excludes Rudá's own playback.
  - (b) One exclude-tree client on Rudá's PID, for "all audio except Rudá".
  - Classic endpoint loopback captures Rudá's own playback too, which causes echo.
- **Zero-copy path**: capture texture on the encoder's D3D11 device → BGRA→NV12 on the GPU (`VideoProcessorBlt` or a shader) → hardware MFT via `IMFDXGIDeviceManager` + `MFCreateDXGISurfaceBuffer`, or a vendor SDK (NVENC, AMF, QSV) taking D3D11 textures directly. Copy out of the WGC pool into Rudá's own texture ring rather than holding pool frames during the encode.
- **Crates**:
  - `windows` 0.101.0 (2026-11-30) is the newest release, but GPUI, `windows-capture` 2.0.1, `wasapi` 0.28.0 and `cpal` are all on 0.62. Keep one version workspace-wide so an `ID3D11Device` can be shared.
  - `windows-capture` covers WGC and DDA with raw texture access, but its encoder is file-oriented (MediaTranscoder) and not RTC-grade.
  - `wasapi` already has `new_application_loopback_client(pid, include_tree)`; `false` means EXCLUDE.
- **Minimum build per feature**:
  - Windows 8: DDA, `MFCreateDXGISurfaceBuffer`, `VideoProcessorBlt`
  - 17134: WGC core
  - 18362: WGC from HWND/HMONITOR
  - 19041: cursor toggle, `WDA_EXCLUDEFROMCAPTURE` (OBS-observed floor for process loopback)
  - 20348: process loopback (documented), borderless WGC
  - 26100: secondary windows, `MinUpdateInterval`, dirty regions
  - Windows 10 reached end of support on 2025-10-14.
- **Open risks**:
  - Undocumented borderless behaviour for unpackaged apps, and the Windows 11 "Screenshot borders" setting
  - No whole-app capture API
  - Audio renderers outside the process tree (brokers, launchers, Store apps)
  - `WDA_EXCLUDEFROMCAPTURE` coverage unverified
  - DDA on hybrid GPUs
  - `windows` crate 0.62 vs 0.101 split, including the `PROPVARIANT` drop change

Findings: ../research/windows-capture-audio.md
