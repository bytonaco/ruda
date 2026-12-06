# PROTOTYPE results — Validate open platform claims on real machines (joaotonaco/ruda#25)

Rig: MacBook (Apple M4), macOS 27.0.1 (26A434), Rust 1.100.1, GPUI at Zed rev `1cb7fa6`.
Scope of the first session: macOS claims only. The Windows claims were run in a second session for [Validate open Windows platform claims on a real machine](https://github.com/joaotonaco/ruda/issues/31). Rig and results are in the "Windows" section below.

| Claim | Result |
|---|---|
| GPUI draws colour emoji (Fingerprint) — macOS | **PASS** |
| GPUI draws colour emoji — Windows | **PASS** |
| per-app language reaches `CFLocaleCopyPreferredLanguages` with only `CFBundleLocalizations` | **PASS with a caveat**: the API sees it, but System Settings lists the app only when `.lproj` folders exist |
| Core Audio taps capture browser / Electron helpers when grouped by app | **PASS**, if grouped by responsible PID (or bundle-ID prefix), not by the main process alone |
| TCC grants survive a real Velopack update signed with the self-signed cert | **PASS** |
| `WDA_EXCLUDEFROMCAPTURE` hides a GPUI window from WGC (by eye) | **PASS** |
| WASAPI include-tree loopback captures browser/Electron helpers | **PASS**, if grouped by process-tree root (Edge, Discord; Chrome not installed) |
| AMD / Intel MF encoders expose NVIDIA's knobs | **UNTESTED** (AMD iGPU disabled, no Intel GPU) |

## 1. GPUI colour emoji (macOS) — `src/bin/emoji.rs`

`cargo run --release --bin emoji`. All 64 SAS emoji render in colour (Apple Color Emoji fallback), at 28 px and 40 px and inline with text.
The VS16 sequences (☁️ ❤️ ☂️ ✏️ ☎️ ✈️) render as colour emoji, not as text glyphs. Screenshot: `results/emoji-macos.png`.

## 2. Per-app language — `src/bin/locale.rs`, `locale-bundle.sh`

Bundle `dev.ruda.prototype.localeprobe` with `CFBundleDevelopmentRegion=en` and `CFBundleLocalizations=[en, es, pt-BR]`. Log: `results/locale-probe.txt`.

- Baseline: `CFLocaleCopyPreferredLanguages` = `[en-BR, pt-BR]`, and the bundle resolves to `en`.
- **Variant A (only `CFBundleLocalizations`, no `.lproj`)**: System Settings › Language & Region › Applications › + **does not list the app**. The user can't pick it.
  The same preference written by hand (`defaults write <id> AppleLanguages -array es`) does reach the API: CF = `[es]`, `preferredLocalizations` = `[es]`. So the API side works, but users have no way to set it.
- **Variant B (+ `en.lproj`, `es.lproj`, `pt-BR.lproj`, each with `InfoPlist.strings`)**: the app is listed and Español can be picked.
  Settings writes `AppleLanguages = (es-BR, en, en-BR, pt-BR)`. Then CF = `[es-BR, en, en-BR, pt-BR]`, `NSLocale.current` = `es_BR`, and `preferredLocalizations` = `[es]`.
- Spec impact: ship an `.lproj` folder for **every** supported locale, `en` included. Rudá already ships translated `InfoPlist.strings`, so this costs nothing. Settings writes a region-qualified tag (`es-BR`). The existing `es-*`→`es` mapping handles it.

## 3. Core Audio process taps on helper processes — `src/bin/taps.rs`, `taps-bundle.sh`

Ad-hoc bundle `dev.ruda.prototype.tapprobe` with `NSAudioCaptureUsageDescription`. The probe lists Core Audio process objects (pid, bundle ID, responsible pid, `IsRunningOutput`), then taps for 5 s with `CATapDescription initStereoMixdownOfProcesses` + a private aggregate device.
Logs: `results/taps-*.txt`.

Who owns the audio-output process object:

| App | Process playing (`out=1`) | Main process has an audio object? |
|---|---|---|
| Google Chrome | `com.google.Chrome.helper` ("Google Chrome Helper") | **no** |
| Discord (Electron) | `com.hnc.Discord.helper` ("Discord Helper") | yes, silent |
| Yab (Chromium-style) | `dev.serafim.fast.core` ("YabCore") | yes, silent |
| WebKit apps (seen: Raycast) | `com.apple.WebKit.GPU` (shared name, not the app's prefix) | — |

Tap results (dBFS RMS while audio played):

| Grouping | Chrome | Discord | Yab |
|---|---|---|---|
| main process only | silent (no object) | silent | silent |
| bundle ID == app or prefix `app.` | −20 | −15 | −17 |
| responsible PID == main app pid | −18 | −15 | −16 |
| `bundleIDs` = [app] (macOS 26+) | silent | silent | silent |
| `bundleIDs` = [app + every helper ID] | −20 | −15 | (paused) |
| `bundleIDs` = [`dev.serafim.fast.core`] | | | −18 |

- macOS 27 `CATapDescription` responds to `setBundleIDs:` and `setProcessRestoreEnabled:`. It matches **exact** bundle IDs only, not prefixes.
- **Group by responsible PID** (`responsibility_get_pid_responsible_for_pid` on each process object's pid). This is the only grouping that also catches `com.apple.WebKit.GPU`: its responsible pid is the host app, while its bundle ID shares no prefix with it.
  Take the main pid from the process objects or from `NSRunningApplication`. Watch out: a Squirrel-installed Discord launched from `~/Library/Application Support` returned pid −1 from `runningApplicationsWithBundleIdentifier`. So map responsible pid → app with `NSRunningApplication(processIdentifier:)` instead.
- The process list is a snapshot. A helper spawned later (new audio service) is missed until the tap's list is updated: re-enumerate on `kAudioHardwarePropertyProcessObjectList` changes (live-editable per the research).
- Safari itself was not played; the WebKit.GPU→host mapping was seen on Raycast only.

## 4. TCC over a real Velopack update — `src/bin/tccapp.rs`, `tcc-release.sh`

Velopack 1.2.161 (vpk + `velopack` crate). A throwaway self-signed identity "Ruda Proto Signing" (OpenSSL, EKU codeSigning, own keychain, `CSSMERR_TP_NOT_TRUSTED`) signs the app via `vpk --signAppIdentity`. That means hardened runtime and Velopack's default entitlements. Installed with Velopack's `Setup.pkg` → `~/Applications/RudaTccProbe.app`.
Each launch logs DR, CDHash, `CGPreflightScreenCaptureAccess`, and a 2 s global audio tap while `afplay` plays a tone. Log: `results/tcc-update.log`.

| Step | DR | CDHash | Screen | Audio tap |
|---|---|---|---|---|
| 1.0.0 after granting both | `identifier "dev.ruda.prototype.tccprobe" and certificate leaf = H"53898bd1…ffbb"` | `27332bcf…` | true | non-silent |
| Velopack update → 1.0.1 (auto restart) | same | `ac3600a4…` | true | non-silent |
| control: installed app re-signed ad-hoc | `cdhash H"7bfbe1f5…"` | `7bfbe1f5…` | **false** | non-silent (see below) |
| control: audio reset, user clicks Don't Allow | ad-hoc | | false | **silent (peak 0.0000)** |
| clean rerun: re-signed with cert, both reset and re-granted | self-signed DR | `c469b297…` | true | non-silent |
| Velopack update → 1.0.2, user watching | same | `105f8823…` | **true** | **non-silent**, **no prompt** |

- Both grants survive a Velopack update when the DR is the same, with no prompt (user watched the 1.0.2 update).
- Controls: ad-hoc signing drops Screen Recording, and a denied audio grant gives a silent tap, so both gates are real.
- Inconclusive: right after the ad-hoc re-sign, the audio tap stayed non-silent, and the user reported a prompt around then. Whether AudioCapture checks the code requirement as strictly as ScreenCapture was not isolated. It doesn't affect the claim.
- Velopack packing on macOS needs `Contents/Resources` in a pre-built `.app`, and rejects `--bundleId` together with `--plist`. `vpk` 1.2.161 needs `DOTNET_ROLL_FORWARD=Major` on .NET 11. `codesign` finds the identity only through the user keychain search list.

# Windows — Validate open Windows platform claims on a real machine (joaotonaco/ruda#31)

Rig: AMD Ryzen 5 5600G + NVIDIA GeForce RTX 5060 (driver 32.0.16.2147), two 1920x1080 monitors, Windows 11 25H2 (26200.10075), Rust 1.100.1, GPUI at Zed rev `1cb7fa6`. The Ryzen's Radeon iGPU is disabled in Device Manager (`CM_PROB_DISABLED`), and there is no Intel GPU.

## 5. `WDA_EXCLUDEFROMCAPTURE` vs WGC: `src/bin/exclude.rs`

`cargo run --release --bin exclude [-- --control]`. The probe opens a magenta GPUI window and, on the UI thread, calls `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` on its HWND. Then it grabs a WGC frame of the window's monitor and one of the window itself. Logs: `results/exclude*.txt`. Frames: `results/wgc-*.png`.

| | affinity readback | WGC monitor frame: magenta px in window rect | WGC window item |
|---|---|---|---|
| control (no affinity) | `0x0` | 285,736 (window visible) | 1 frame, window visible |
| excluded | `0x11` | **0**. Checked by eye: the window is gone and the content behind it shows through, no black box | `CreateForWindow` succeeds but **delivers no frames** |

- **PASS.** An excluded GPUI window is missing from WGC monitor capture. Unlike older `WDA_MONITOR`, it is not painted black. Setting the affinity unpackaged on a GPUI HWND needs no extra setup.
- Rudá must set it on **every** window it opens (main, pop-outs, fullscreen Viewers, dialogs and admission cards if those are separate HWNDs). The affinity is per-HWND.
- A Window Source pointing at a Rudá window would just stall, so the Windows picker should leave Rudá's own windows out.
- WGC sends a frame only when content changes: a static window gives one frame. Don't treat "no new frame" as an error (this matches the stall rules in "Define failure and reconnect behaviour").

## 6. WASAPI process loopback (include-tree) on helper processes: `src/bin/loopback.rs`

`cargo run --release --bin loopback -- msedge.exe Discord.exe` while each app plays sound. The probe lists the process tree (Chromium `--type` from command lines), render-session owners on the default device, and the dBFS RMS (3 s) that a process-loopback client hears for each target. Process loopback has **no single-process mode**: it is either include-tree or exclude-tree. Logs: `results/loopback-*.txt`.

Who owns the render session:

| App | Session owner | Root (top of same-exe tree) |
|---|---|---|
| Microsoft Edge | `utility (audio.mojom.AudioService)` child of the browser main | browser main; its parent (launcher) has exited |
| Discord (Squirrel, `app-1.0.9271`) | a `renderer` in run 1; the `AudioService` utility in run 2 (both carried sessions) | `Discord.exe` main; its parent (`Update.exe`) has exited |
| Discord (`DiscordPhoenix\app`, a second install running alongside) | none | separate root, parent `explorer.exe` |

Levels heard (dBFS RMS):

| Target | Edge | Discord (run 2, continuous audio) |
|---|---|---|
| include-tree on app root | −57.5 | −44.7 |
| include-tree on the session-owner leaf | −53.3 | AudioService −45.1, renderer silent |
| include-tree on the other Discord root (Phoenix) | | silent |
| exclude-tree on own pid ("all except Rudá") | −44.9 (everything) | |

- **PASS, if grouped by process-tree root.** Include-tree on the app's root process catches whichever helper is playing. Over the two runs Discord's audio moved from a renderer to the AudioService, so targeting the leaf that owns the session breaks. Windows gives the tree for free: no responsible-PID lookup like macOS needs.
- **Group by root, not by exe name.** Two unrelated `Discord.exe` trees (two installs) were running at once, and only one played. To get an app entry: take each session owner (or windowed process), walk `ParentProcessId` up while the parent has the **same executable path**, and use the top one as the include-tree target. A parent that has already exited is normal (Edge launcher, Squirrel `Update.exe`) and harmless.
- The basic "Share audio" toggle (all except Rudá) is just exclude-tree on Rudá's own pid. It heard both apps.
- Chrome was not installed. Edge runs the same Chromium audio architecture (out-of-process `AudioService` under the browser main), so Chrome is expected to behave the same but was not run.
- Not tested: whether include-tree picks up a helper that spawns **after** the client starts (on macOS the tap list is a snapshot). By design the mode targets "the process and its descendants", so late children are probably covered. Check it in implementation.

## 7. GPUI colour emoji (Windows): `src/bin/emoji.rs`

`cargo run --release --bin emoji`. The user judged it by eye: **PASS**. All 64 SAS emoji render in colour, the VS16 sequences (☁️ ❤️ ☂️ ✏️ ☎️ ✈️) included, both in the 40 px Fingerprint row and inline in text.

## 8. AMD / Intel MF encoders: `latency-loop probe` (prototype/latency-loop)

Output: `results/encoders-probe-win.txt`. `AMDh264Encoder` and `AMDh265Encoder` are registered as hardware MFTs, but the Radeon iGPU is disabled in Device Manager, so DXGI doesn't expose it and the probe can't open them. No Intel GPU here. **UNTESTED** for both. NVIDIA re-ran unchanged: low latency, 2 temporal layers, LTR, infinite GOP and all six RC modes are accepted for H.264 and HEVC. The [Define codecs, quality presets and advanced settings](https://github.com/joaotonaco/ruda/issues/12) hedge stays: use a vendor SDK only for missing knobs.
