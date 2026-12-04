# Packaging, auto-update and stable macOS permission identity without paid signing

Ticket: [06-packaging-update-identity](../issues/06-packaging-update-identity.md). Researched 2026-12-04. The research machine runs macOS 27.0.1 (26A434). Versions and dates are given inline.

## Question

How should a Rust/GPUI app be packaged and auto-updated on macOS and Windows from GitHub Releases without paid code signing? Which tools fit? Does a stable self-signed certificate keep macOS TCC grants (Screen Recording, audio capture) across updates when ad-hoc signing does not? What do Gatekeeper and SmartScreen do with unsigned or self-signed builds, and what must users do on first run?

## TL;DR

- **macOS identity: yes, a self-signed certificate gives a stable identity. Ad-hoc signing does not.** TCC stores the app's Designated Requirement (DR) and checks each new version against it. An ad-hoc DR is a `cdhash`, so it changes with every build. A self-signed DR is `identifier "<bundle id>" and certificate leaf = H"<cert SHA-1>"`, which stays the same as long as the same certificate signs every build. I confirmed this locally (§1.3). The grant then lasts until the certificate is replaced or lost.
- **The certificate does not help with Gatekeeper.** `spctl` rejects self-signed code just as it rejects unsigned code. Since macOS 15, users can't Control-click to open it. They have to click **Open Anyway** in System Settings › Privacy & Security once per install. Updates downloaded by the app itself are not quarantined by default, so this step happens only once.
- **The certificate does not help on Windows either.** Microsoft documents that a self-signed file gets the same SmartScreen result as an unsigned one: "Windows protected your PC", then *More info* › *Run anyway*. Unsigned files start each new version with zero reputation. If Smart App Control is in enforcement mode on Windows 11, it blocks unknown unsigned code outright, and the user can't override that for one app.
- **Best tool fit: Velopack** (Rust crate 1.2.161, 2026-09-29). It is the only candidate with a native Rust SDK that covers both OSes and has a built-in `GithubSource`, installers (Windows `Setup.exe`, optional MSI; macOS `.pkg` plus a portable zip), delta updates, and signing that accepts any keychain identity while skipping notarization. **Runner-up: cargo-packager 0.11.8 with cargo-packager-updater 0.2.3.** It produces DMG/`.app`/NSIS/MSI and signs updates with minisign, but needs a static JSON manifest and has had slower releases (last release 2025-11). self_update, Sparkle/WinSparkle and cargo-bundle each cover only part of the job (§4).

## 1. macOS: code identity and TCC

### 1.1 How TCC recognises "the same app"

Apple TN3127 *Inside Code Signing: Requirements* (revised 2024-04-02) works through a microphone example. A software update replaces v1.2 with v1.3, and the TN asks how macOS can tell that v1.3 is the "same code". Its answer: "macOS solves this problem by recording your app's DR in its database of apps authorized to access the microphone. Each time your app tries to access the microphone, macOS checks that this version of the app satisfies the original DR." It continues: "Unsigned code has no DR. Ad hoc signed code ... has a DR but it's tied to that specific version of the code. In both cases macOS can't reliably track the identity of the code." ([TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements))

TN3127 also says `codesign` "applies a default designated requirement based on the code signing identity you supply". These defaults ensure that "a privilege, like microphone access, acquired by an existing version of your app is still available to a new version." (same source)

Apple DTS answered the same question for Screen Recording. In Aug 2025 Quinn "The Eskimo!" wrote: "Ad hoc signed code does not include a stable DR, and thus macOS is unable to tell that version N+1 of your app is the 'same code' as version N." He recommends a stable identity, "ideally one issued by Apple" ([forums #795739](https://developer.apple.com/forums/thread/795739)). In a March 2026 thread on macOS 26, ScreenCaptureKit grants reset after every ad-hoc build and persisted once the developer switched to a stable identity. Quinn confirmed the diagnosis ("Correct.") ([forums #819406](https://developer.apple.com/forums/thread/819406)).

Audio capture uses the same mechanism. On macOS 26 the pane is named "Screen & System Audio Recording" ([forums #807898](https://developer.apple.com/forums/thread/807898)). Both ScreenCaptureKit audio and Core Audio taps are TCC-gated, so they are keyed to the DR in the same way.

### 1.2 Apple's position on self-signed identities

Apple's documents never mention self-signed certificates in the TCC context. Their recommendation is Apple Development, Developer ID or Apple Distribution. Apple's Code Signing Guide does document creating a self-signed root identity in Keychain Access with certificate type "Code Signing" ([Code Signing Tasks](https://developer.apple.com/library/mac/documentation/Security/Conceptual/CodeSigningGuide/Procedures/Procedures.html)). Community tools ship this way on purpose to keep TCC grants across rebuilds: yabai's HEAD install docs, and skhd.zig, which says grants "persist across rebuilds as long as you sign each new build with the same certificate" ([yabai wiki](https://github.com/koekeishiya/yabai/wiki/Installing-yabai-(from-HEAD)), [skhd.zig CODE_SIGNING.md](https://raw.githubusercontent.com/jackielii/skhd.zig/main/docs/CODE_SIGNING.md)). These are secondary sources. The mechanism is the primary-sourced DR behaviour in §1.1.

### 1.3 Local experiment (macOS 27.0.1, 2026-12-04)

Setup: a self-signed certificate made with OpenSSL (`CN=Ruda Test Signing`, EKU `codeSigning`), imported into a throwaway keychain. Two different binaries (`v1`, `v2`) were each signed with `-i com.example.ruda`.

| Signing | `codesign -d -r-` output |
|---|---|
| self-signed, v1 | `designated => identifier "com.example.ruda" and certificate leaf = H"58c5fefd…0f50"` |
| self-signed, v2 | `designated => identifier "com.example.ruda" and certificate leaf = H"58c5fefd…0f50"` (identical) |
| ad-hoc (`-s -`), v1 | `designated => cdhash H"4cef4e9c…b617"` |
| ad-hoc (`-s -`), v2 | `designated => cdhash H"6bf73e9b…b375"` (different) |

Other observations:
- `security find-identity` reports the identity as `CSSMERR_TP_NOT_TRUSTED`, but `codesign` still signs with it.
- `codesign --verify` passes and reports "satisfies its Designated Requirement".
- v1 satisfies a requirement string copied from the self-signed DR (`codesign -v -R=...`).
- `--timestamp --options runtime`, the flags Velopack and cargo-packager pass, also work with the self-signed identity. Apple's timestamp server stamped it.
- `spctl --assess --type execute` returned **rejected**, so the certificate gives no Gatekeeper benefit.

This proves the DR is stable. It does not prove TCC behaviour end to end: no grant was actually tested across an update. That still needs a prototype (§7).

### 1.4 What keeps or breaks the self-signed identity

- **Keeps it:** the same certificate (hence the same leaf SHA-1) and the same `CFBundleIdentifier` on every release, including CI builds. CI needs the `.p12` and its password as secrets. cargo-packager supports `APPLE_CERTIFICATE` and `APPLE_CERTIFICATE_PASSWORD` env vars for a temporary keychain; Velopack has `--keychain`.
- **Breaks it:** losing or rotating the certificate, an expired certificate that has to be re-issued, or a changed bundle id. Every user then has to grant Screen Recording again. Give the certificate a long validity and back up the private key.
- **Untested idea:** sign a leaf from your own root CA and supply a custom DR that pins the root (`certificate root = H"…"`), so the leaf could be rotated later. TN3127 says custom DRs are allowed, but this was not tested here.
- **Hardened runtime and library validation:** with `--options runtime`, library validation applies. Sparkle's docs warn that an ad-hoc-signed app may fail to load Sparkle.framework because of this ([Sparkle docs](https://sparkle-project.org/documentation/)). A self-signed app has no Team ID, so any bundled dylib or framework may need `com.apple.security.cs.disable-library-validation`, or the app has to avoid dylibs altogether. A mostly static Rust/GPUI binary is less exposed, but this needs testing.

### 1.5 Recurring Screen Recording prompts, separate from signing

- macOS 15 release notes: apps that use the deprecated `CGDisplayStream` or `CGWindowListCreateImage` "can trigger system alerts", and "developers need to migrate to `ScreenCaptureKit` and `SCContentSharingPicker`" (120910350).
- macOS 15.1 added the MDM key `forceBypassScreenCaptureAlert` (131327961) ([macOS 15 notes](https://developer.apple.com/documentation/macos-release-notes/macos-15-release-notes), [15.1 notes](https://developer.apple.com/documentation/macos-release-notes/macos-15_1-release-notes)).
- Press coverage reports a roughly monthly "continue to allow" re-confirmation in Sequoia. It is secondary and from 2024 ([MacRumors](https://www.macrumors.com/2024/08/15/macos-sequoia-screen-recording-app-permissions/), [TidBITS](https://tidbits.com/2024/08/19/apple-reduces-excessive-sequoia-permission-requests-shifts-to-monthly)).
- I found no primary source on whether the picker avoids these prompts on macOS 26/27. That is the capture ticket's question. The prompts happen whatever the signing.

## 2. macOS: Gatekeeper and first run

- Apple Developer News, 2024-08-06: "In macOS Sequoia, users will no longer be able to Control-click to override Gatekeeper when opening software that isn't signed correctly or notarized. They'll need to visit System Settings > Privacy & Security" ([Apple](https://developer.apple.com/news/?id=saqachfa)).
- Apple Support 102445 (published 2026-05-27) gives the flow: try to open the app, then System Settings › Privacy & Security › scroll down › **Open Anyway**, then **Open** at the next warning. After that "the app is saved as an exception" and opens normally. The setting may be unavailable on managed Macs ([support.apple.com/102445](https://support.apple.com/en-us/102445)).
- **Updates:** quarantine is opt-in for the downloading program. Quinn: "Quarantine in typically an opt-in system, so programs that download things have to explicitly set it" ([forums #730314](https://developer.apple.com/forums/thread/730314)). Apple's `LSFileQuarantineEnabled` key controls "whether the files this app creates are quarantined by default" ([Apple docs](https://developer.apple.com/documentation/bundleresources/information-property-list/lsfilequarantineenabled)). An updater that downloads over plain HTTP from Rust, without that key, should produce unquarantined bundles, so Gatekeeper should not prompt again on update. This is not tested here.
- **Velopack in `/Applications`:** its macOS updater "uses AppleScript to request elevation" when replacing an app in `/Applications` ([Velopack macOS docs](https://docs.velopack.io/packaging/operating-systems/macos)). The user may see an admin prompt on update, depending on install location.
- **Unverified:** whether macOS 13+ App Management protection affects self-replacement for a non-notarized app with no Team ID. Prototype this.
- **Homebrew cask is not a workaround.** Homebrew deprecated casks that fail Gatekeeper in 5.0.0 (2025-11-12) and said they "remain on track to be disabled in September 2026" in 6.0.0 (2026-06-11) ([Homebrew 6.0.0](https://brew.sh/2026/06/11/homebrew-6.0.0/), [5.0.0](https://brew.sh/2025/11/12/homebrew-5.0.0)). An own tap is still possible but must now be explicitly trusted by the user.

## 3. Windows: SmartScreen, Smart App Control, MOTW

From Microsoft Learn, *SmartScreen reputation for Windows app developers* (ms.date 2026-05-04, updated 2026-08-17) ([link](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)):
- No signature: "Windows protected your PC". The user must choose "Run anyway", and enterprise policy can block that.
- Self-signed certificate: "Same behavior as no signature".
- "When a file is not signed, SmartScreen reputation must build for each new version of your files, starting with zero reputation."
- EV certificates "no longer bypass SmartScreen".
- Microsoft's recommended paid path is Artifact Signing (formerly Trusted Signing), which "starts at $9.99/month". It is out of scope per the map, and listed only as a fact.

Smart App Control (Microsoft Learn, ms.date 2026-09-30) ([link](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview)):
- In enforcement mode, "apps cannot be run unless they are recognized by Microsoft's app intelligence services, or they are signed with a trusted certificate", meaning a CA in the Trusted Root Program. Self-signed does not count.
- The page offers no per-app override. The user would have to turn SAC off.
- Secondary reports say SAC can be re-enabled without reinstalling Windows since the spring-2026 updates for 24H2/25H2 ([Neowin](https://www.neowin.net/news/this-windows-11-feature-no-longer-requires-clean-installing-the-system-to-activate-it/)). Older guidance said a reinstall was required.

Mark of the Web: SmartScreen checks *downloaded* files. The mark is written by the downloading client, for example browsers through `IAttachmentExecute` ([IAttachmentExecute](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-iattachmentexecute); MOTW mechanics are secondary: [Wikipedia](https://en.wikipedia.org/wiki/Mark_of_the_Web), [MITRE T1553.005](https://attack.mitre.org/techniques/T1553/005/)). So:
- The first installer downloaded from a browser gets the SmartScreen prompt.
- Updates fetched by the app's own HTTP client should not get MOTW, so there is no repeat prompt.
- Smart App Control, however, "signature checks apply to all executable files, not just those downloaded from the Internet". On a SAC-enforcing machine, every unsigned update binary may be blocked.

## 4. Tool comparison

Repo and crate data was pulled 2026-12-04 via `gh api` and crates.io.

| Tool | Platforms | Installer output | Updater & GitHub Releases | Update integrity | Signing without Apple ID | Rust fit | Status |
|---|---|---|---|---|---|---|---|
| **Velopack** ([docs](https://docs.velopack.io), [repo](https://github.com/velopack/velopack)) | Win, macOS, Linux | Win: one-click `Setup.exe` → `%LocalAppData%\{packId}`, per-user, no UAC; optional `--msi` (WiX) per-user/machine. macOS: `.pkg` (user picks `/Applications` or `~/Applications`) plus a portable `.zip` that can be repackaged into a DMG ([installer docs](https://docs.velopack.io/packaging/installer)) | Built in: `UpdateManager` with `GithubSource::new(repo_url, token, prerelease)`, 60 unauthenticated req/h per IP ([source](https://github.com/velopack/velopack/blob/develop/src/lib-rust/src/sources/github.rs), [GitHub rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api)); `vpk upload` publishes; delta packages | Feed hashes. The app is not separately key-signed; trust rests on HTTPS to GitHub plus the hashes | `--signAppIdentity` takes any keychain identity; with no `--notaryProfile` it logs "signed but not notarized" and continues; passes `--timestamp --options runtime` ([OsxPackCommandRunner.cs](https://github.com/velopack/velopack/blob/develop/src/vpk/Velopack.Packaging.Unix/Commands/OsxPackCommandRunner.cs), [OsxBuildTools.cs](https://github.com/velopack/velopack/blob/develop/src/vpk/Velopack.Packaging.Unix/OsxBuildTools.cs)); Windows `--signParams`/`--signTemplate` optional | Native crate `velopack`; `VelopackApp::build().run()` first in `main` ([Rust guide](https://docs.velopack.io/getting-started/rust)); accepts an existing `.app` via `--packDir`. `vpk` CLI needs .NET 8 SDK on the build machine | crate 1.2.161 (2026-09-29), 1.3.x prerelease; repo pushed 2026-12-03; MIT; App Sandbox unsupported |
| **cargo-packager + cargo-packager-updater** ([repo](https://github.com/crabnebula-dev/cargo-packager)) | Win, macOS, Linux | macOS `.app`, `.dmg`; Win NSIS `.exe`, WiX `.msi` | Built in, but needs a JSON endpoint (`version`, `url`, `signature`, `format`); host `latest.json` as a release asset at `/releases/latest/download/<asset>` ([updater README](https://github.com/crabnebula-dev/cargo-packager/blob/main/crates/updater/README.md), [GitHub docs](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases)). No deltas | Mandatory minisign-style `.sig` checked against an embedded `pubkey` | `signing_identity` takes any identity; notarization is skipped with a warning if no credentials ([app/mod.rs](https://github.com/crabnebula-dev/cargo-packager/blob/main/crates/packager/src/package/app/mod.rs)); Windows `certificate_thumbprint` or `sign_command` | Pure Rust/cargo subcommand, config in `Cargo.toml`; from the Tauri/CrabNebula lineage | cargo-packager 0.11.8 (2025-11-27); updater 0.2.3 (2025-07-21); repo pushed 2026-12-03 |
| **self_update** ([repo](https://github.com/jaemk/self_update)) | any | none | GitHub backend built in; replaces the running exe; newer versions can swap a whole macOS `.app` (`bundle_path_in_archive`) | Optional `signatures` (zipsign) and `checksums` features | n/a, does no signing | Pure Rust library, CLI-oriented defaults (interactive confirmation unless `no_confirm`) | 1.3.4 (2026-12-01) |
| **Sparkle** (macOS) ([docs](https://sparkle-project.org/documentation/)) | macOS | none (pairs with DMG/zip) | Appcast XML (`SUFeedURL`), which can be a release asset; deltas | Mandatory EdDSA (`SUPublicEDKey`); also checks that the new app's Apple signature is valid; Developer-ID team match is only a key-rotation fallback ([SUUpdateValidator.m](https://github.com/sparkle-project/Sparkle/blob/2.x/Sparkle/SUUpdateValidator.m)) | Works with any valid signature; library validation may block the framework under ad-hoc signing | Obj-C framework; needs FFI/embedding and an rpath; no maintained Rust crate (the `sparkle` crate on crates.io is unrelated GL bindings) | 2.10.1 (2026-10-25), 2.11.0-beta.1 |
| **WinSparkle** ([repo](https://github.com/vslavik/winsparkle)) | Windows | none (downloads and runs your installer) | Sparkle-compatible appcast | Mandatory EdDSA | n/a | C DLL API through FFI | v0.9.4 (2026-07-21) |
| **cargo-bundle** ([repo](https://github.com/burtonageo/cargo-bundle)) | macOS, Linux, Win (msi "experimental") | `.app`, `.deb`, `.rpm`, `.AppImage`, `.msi` | none | n/a | none built in | cargo subcommand | 0.12.0 (2026-09-20) |
| **Raw WiX / NSIS / `hdiutil` DMG** | each OS | full control | none | n/a | manual | glue scripts; Zed, the reference GPUI app, uses its own `script/bundle-mac` with `codesign` + `hdiutil` and falls back to ad-hoc `--sign -` ([zed bundle-mac](https://github.com/zed-industries/zed/blob/main/script/bundle-mac)) | — |

Observations:
- Only Velopack and cargo-packager give both an installer and an updater on both OSes from one Rust project.
- Velopack fits "GitHub Releases + per-user install + no UAC on Windows" most directly.
- cargo-packager has stronger update authenticity (a mandatory signature key) and DMG output, but needs a hand-maintained manifest.
- Sparkle/WinSparkle are mature but mean two separate FFI integrations.
- Every option leaves macOS signing to the developer's chosen identity, so the self-signed DR approach works with any of them.

## 5. Options (facts for the decision, not a decision)

1. **Velopack everywhere.** Self-signed `.app` (fixed bundle id plus long-lived certificate); `.pkg` plus zip on macOS; unsigned `Setup.exe` on Windows; `GithubSource` reading releases; an off toggle simply never calls `check_for_updates`.
2. **cargo-packager everywhere.** Self-signed `.app` in a DMG; NSIS on Windows; `latest.json` plus minisign `.sig` as release assets.
3. **Hybrid.** Sparkle on macOS and WinSparkle on Windows, with their own appcasts and EdDSA. This means two FFI integrations.
4. **Windows signing.** Self-signed adds nothing on Windows (§3). The only things that change SmartScreen or SAC behaviour are a CA-issued certificate (for example Artifact Signing at $9.99/month) or the Microsoft Store. Both are excluded by the current map scope.

## 6. First-run user steps (no paid signing)

**macOS** (15+, including 26 and 27):
1. Download the DMG, `.pkg` or zip and try to open it (or the app). macOS blocks it.
2. Go to System Settings › Privacy & Security, scroll down, click **Open Anyway**, then **Open** ([Apple](https://support.apple.com/en-us/102445)). For a `.pkg` this may happen for the installer, and possibly again for the app. Not verified.
3. On the first Share, grant **Screen & System Audio Recording** when prompted (the system may require an app relaunch). With a stable self-signed DR this grant should survive auto-updates.
4. Alternative for technical users: `xattr -dr com.apple.quarantine /Applications/Rudá.app`. This is a common practice; I did not find an Apple doc that recommends it.

**Windows:**
1. Run the downloaded `Setup.exe`. SmartScreen shows "Windows protected your PC". Click **More info** › **Run anyway** ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)).
2. If Smart App Control is **On** (enforcement), the app is blocked with no per-app override. The user must turn SAC off in Windows Security › App & browser control ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview)).
3. Managed or enterprise PCs may block "Run anyway" entirely.

## 7. Risks and open items to verify with a prototype

- **End-to-end TCC persistence.** Grant Screen Recording to v1 (self-signed), auto-update to v2 with the chosen tool, and confirm there is no re-prompt on the current macOS (27.x). Also try in-place file copy versus bundle swap. skhd.zig reports that overwriting a binary in place can invalidate a grant.
- **Certificate loss or rotation** forces every user to grant permissions again. Back up the key and choose a long validity. The root-pinned custom DR idea is untested.
- **Hardened runtime library validation** with no Team ID, if any dylib or framework is bundled.
- **App Management / self-replacement** on macOS 13+ for a non-notarized app: does Velopack's `/Applications` swap trigger App Management or an admin prompt?
- **Periodic Screen Recording re-confirmation** on macOS 15+ does not depend on signing. Check whether the `SCContentSharingPicker` path avoids it (capture ticket).
- **Smart App Control** can make the Windows build unusable for some users without disabling a security feature. Unsigned files also restart SmartScreen reputation from zero on every release.
- **Velopack update integrity** rests on HTTPS plus feed hashes, with no publisher key. cargo-packager, Sparkle and WinSparkle require a signature key. If authenticity beyond GitHub/TLS matters, factor that in.
- **GitHub unauthenticated API limit** is 60 req/h per IP, which affects `GithubSource`. It is fine for per-user checks but matters behind shared NAT. Static `/releases/latest/download/` asset URLs avoid the API.
- **Build tooling:** Velopack's `vpk` needs the .NET 8 SDK in CI. MSI output requires a Windows build host.
