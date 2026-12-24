# Release checklist

Ticked by hand before each stable `vX.Y.Z` tag, on real machines. CI cannot check these (see [testing](testing.md)); the release procedure itself is in [release](release.md). Copy this list into the release PR or tracking issue and tick it there. A build from the release branch is enough to run it.

Machines: a Mac (Apple Silicon, current macOS), a Windows 11 PC with a GPU, and a second location for the NAT pair (home network and a phone hotspot).

## Before you start

- [ ] CI is green on the commit to be tagged, including the last nightly (`fuzz`, `chaos`, `patchbay`).
- [ ] The workspace version in `Cargo.toml` matches the tag.

## Automated checks run by hand

- [ ] `hw` tests pass, with none skipped for a reason you can fix, on the Mac and on the Windows PC: `cargo test --workspace --features hw -- --ignored --nocapture`.
- [ ] `ruda-bench` is within budget on the Mac and on the Windows PC: `cargo run --release -p ruda-bench`. Note the p50/p95 per preset in the release notes. Budgets: [testing](testing.md#budgets).
- [ ] If the nightly `patchbay` job does not run on hosted runners, the patchbay suite passes in a Linux VM ([testing](testing.md#patchbay-nat-and-link-conditions)).

## First run and permissions

- [ ] macOS, fresh user account or after `tccutil reset ScreenCapture`: the first Share asks for Screen Recording, and Rudá explains what to do after the grant. Audio capture asks for its permission.
- [ ] macOS: opening the `.pkg` needs the Open Anyway path, and the steps in the install notes match what the OS shows.
- [ ] Windows: SmartScreen shows the unsigned warning, More info then Run anyway installs, and the steps in the install notes match.
- [ ] Windows: the first Share captures without a prompt.

## Install, uninstall, update

- [ ] macOS: install the `.pkg`; Rudá starts; uninstall removes the app.
- [ ] Windows: install `Setup.exe` (per-user, no UAC prompt); Rudá starts; uninstall from Settings removes it.
- [ ] `ruda://` invite link opens Rudá at the join step on both.
- [ ] Update from the previous stable release on both OSes. On macOS, Screen Recording and audio permissions are still granted after the update (no new prompt).

## Network

- [ ] A real NAT pair: a Member at home and a Member on a phone hotspot join one Room and Share both ways. Note whether the path became direct.
- [ ] Forced relay (the relay-only setting): the Room and a Share still work and the path shows relayed.
- [ ] Own relay: set a self-hosted relay URL, join with it, and a Share works through it.

## Media

- [ ] Windows HEVC with the Store HEVC extension installed: a Share between two Members uses HEVC.
- [ ] Windows HEVC without the extension: the Room falls back to H.264 and the Share works.
- [ ] Per-app audio with Chrome, Edge and Discord on both OSes: the Share carries only the chosen app's audio.
- [ ] Sounds, on both OSes: with a Share of all audio live and watched, another Member joining is heard once on each device and is not in the Share's audio.
- [ ] Multi-monitor: change the Source to another Display during a Share; the Viewer follows without a restart.

## Locales

- [ ] English, Spanish and Portuguese (Brazil): switch the OS language, restart, and walk home, join, Share dialog, admission card and settings. No missing or English fallback strings.
