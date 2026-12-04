# Installers, auto-update and stable macOS permission identity without paid signing

Type: research
Status: resolved
Blocked by: none

## Question

How should a Rust/GPUI app be packaged and auto-updated on macOS and Windows from GitHub Releases, without paid code signing? Compare tools (Velopack, `cargo-packager` + its updater, `self_update`, Sparkle/WinSparkle, cargo-bundle, WiX/NSIS/DMG). Crucially: does a stable self-signed certificate keep macOS TCC grants (Screen Recording, audio capture) across updates, versus ad-hoc signing that resets them? What do Gatekeeper and Windows SmartScreen do with unsigned or self-signed builds, and what first-run steps must users take?

## Answer

- **Tools:** Velopack (Rust crate 1.2.161, Sep 2026) is the closest fit. It has a native Rust SDK, a built-in `GithubSource`, a per-user Windows `Setup.exe` (no UAC; MSI optional), a macOS `.pkg` plus portable zip, delta updates, and signing that accepts any keychain identity with notarization skipped. Its downsides: `vpk` needs .NET 8 in CI, and there is no publisher-key signature on updates (only HTTPS plus hashes). The runner-up is cargo-packager 0.11.8 with cargo-packager-updater 0.2.3, which gives DMG/`.app`/NSIS/MSI, mandatory signed updates, a hand-hosted `latest.json` release asset, and no deltas, but has had slower releases. The rest cover only part of the job: self_update (binary or `.app` swap, no installer), Sparkle/WinSparkle (mature, EdDSA, but two FFI integrations, one per OS) and cargo-bundle (bundles only, no updater or signing).
- **Self-signed identity on macOS: works, ad-hoc does not.** TCC stores the app's Designated Requirement and checks each new version against it (Apple TN3127). An ad-hoc DR is a `cdhash` that changes with every build; Apple DTS confirmed in 2025 and 2026 that this resets Screen Recording grants. A self-signed DR is `identifier "<id>" and certificate leaf = H"<cert sha1>"`. I verified locally on macOS 27.0.1 that two different builds get an identical DR. Grants should therefore persist across updates as long as the same certificate and bundle id are used. They reset if the certificate is lost, rotated or re-issued. End-to-end TCC persistence through a real update is still untested and needs a prototype.
- **Gatekeeper and SmartScreen:** the self-signed certificate gives no trust. `spctl` rejects it, and Microsoft documents self-signed as "same behavior as no signature". Updates fetched by the app's own HTTP client are not quarantined and get no Mark of the Web, so on both OSes the warning appears only on the first install. The exception is Windows 11 Smart App Control in enforcement mode, which blocks unsigned code everywhere with no per-app override.
- **First-run steps:**
  - macOS 15+: open the app, then System Settings › Privacy & Security › **Open Anyway** › **Open** (Control-click was removed in Sequoia), then grant Screen & System Audio Recording on the first Share.
  - Windows: SmartScreen › **More info** › **Run anyway**. If Smart App Control is On, the user must turn it off.
- **Risks:**
  - Certificate loss or rotation means every user re-grants permissions.
  - Hardened-runtime library validation with no Team ID, if any dylib is bundled.
  - Possible App Management or admin prompts when Velopack swaps an app in `/Applications`.
  - Recurring macOS Screen Recording re-confirmation regardless of signing.
  - Smart App Control can lock some Windows users out.
  - Unsigned Windows files restart SmartScreen reputation on every release.
  - The Homebrew official cask route closes for non-notarized apps (disable scheduled for Sep 2026).
  - The GitHub API limit is 60 req/h per IP.

Findings: ../research/packaging-update-identity.md
