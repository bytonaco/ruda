# PROTOTYPE results — Validate open platform claims on real machines (joaotonaco/ruda#25)

Rig: MacBook (Apple M4), macOS 27.0.1 (26A434), Rust 1.100.1, GPUI at Zed rev `1cb7fa6`.
Scope this session: macOS claims only. Windows claims and AMD/Intel encoders were not run (no rig access / no hardware).

| Claim | Result |
|---|---|
| GPUI draws colour emoji (Fingerprint) — macOS | **PASS** |
| GPUI draws colour emoji — Windows | **UNTESTED** (code path exists: `gpui_windows` `TranslateColorGlyphRun`) |
| per-app language reaches `CFLocaleCopyPreferredLanguages` with only `CFBundleLocalizations` | **PASS with a caveat**: the API sees it, but System Settings lists the app only when `.lproj` folders exist |
| Core Audio taps capture browser / Electron helpers when grouped by app | **PASS**, if grouped by responsible PID (or bundle-ID prefix), not by the main process alone |
| TCC grants survive a real Velopack update signed with the self-signed cert | **PASS** |
| `WDA_EXCLUDEFROMCAPTURE` hides a GPUI window from WGC (by eye) | **UNTESTED** (Windows) |
| WASAPI include-tree loopback captures browser/Electron helpers | **UNTESTED** (Windows) |
| AMD / Intel MF encoders expose NVIDIA's knobs | **UNTESTED** (no hardware) |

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
