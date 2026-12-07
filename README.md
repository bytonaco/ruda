# Rudá

Peer-to-peer screen sharing for macOS 14.2+ and Windows 11. No accounts, no servers, no telemetry.

## Install

Download from the [latest release](../../releases/latest):

- macOS: `Ruda-osx-Setup.pkg` or the portable zip.
- Windows: `Ruda-win-Setup.exe` (installs for your user, no admin prompt) or the portable zip.

Rudá updates itself from GitHub Releases.

Rudá is not paid-signed or notarized, so both systems warn on first launch. The steps below get past it once.

### macOS: Privacy & Security > Open Anyway

1. Open the installer (or the app). macOS says it cannot verify it. Click Done.
2. Open System Settings > Privacy & Security and scroll to Security.
3. Click **Open Anyway** next to the Rudá message and confirm with your password.

![Open Anyway in Privacy & Security](docs/images/macos-open-anyway.png)

On first share, grant Screen Recording (and audio) when asked. The grants survive updates.

### Windows: SmartScreen > Run anyway

1. Run `Setup.exe`. SmartScreen shows "Windows protected your PC". Click **More info**.
2. Click **Run anyway**.

![Run anyway in SmartScreen](docs/images/windows-run-anyway.png)

Rudá cannot run under Smart App Control, which blocks every unsigned app with no override. Turning Smart App Control off is permanent until Windows is reset, so decide whether you want that before installing.

## Invite links

`ruda://` links open Rudá at the join step.

## Releasing

See [docs/release.md](docs/release.md).
