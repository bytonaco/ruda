# Building with Forge (optional)

[Forge](https://github.com/0xtlt/forge) is a drop-in `cargo` wrapper with its own
`rustc` codegen backend and a shared build cache in `~/.forge/store`. Ruda does not
depend on it. It is an opt-in way to speed up local builds.

## Scope

- Local development builds and tests only.
- CI: the `transport` and `platform` jobs in `ci.yml` and the nightly `chaos` job use
  Forge on Linux and macOS through `.github/actions/setup-forge` (pinned release,
  store cached; CI compiles with `--llvm`, so Forge only supplies the store). Windows jobs, clippy, `cargo llvm-cov`, fuzz and patchbay
  stay on `cargo`.
- Release builds and `release.yml` stay on plain `cargo` (LLVM). Forge
  is young; shipped binaries must come from the standard toolchain.
- `rust-toolchain.toml` pins `1.100.1`, which Forge ships a backend for. Keep the
  pin and Forge's stable backend version in step.

## Install

Read `install.sh` first, then run it:

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/0xtlt/forge/main/install.sh -o install-forge.sh
less install-forge.sh
sh install-forge.sh
forge doctor
```

## Use

Type `forge` where you would type `cargo`:

```sh
forge build --workspace
forge test --workspace --all-features
```

## Check before trusting it

Run the full suite with both and compare, especially for:

- the `ruda_zero_copy` cfg path
- the Windows WGC capture crate (Forge's native Windows support is experimental)
- the Apple framework crates (`objc2-*`)

If a test passes with `cargo` and fails with `forge`, it is a Forge bug. Use `cargo`.
