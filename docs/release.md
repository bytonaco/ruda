# Releasing Rudá

Pushing a `vX.Y.Z` tag runs `.github/workflows/release.yml`: checks, then a macOS and a Windows job that build, pack with Velopack (`vpk pack`, deltas from the previous release via `vpk download github`) and hand their `Releases/` folder to one `publish` job, which uploads the `osx` then the `win` channel to one stable GitHub Release (`vpk upload github --merge`, `--publish` on the last) so the two never race. The tag must equal the workspace version in `Cargo.toml`; bump it first.

Outputs: macOS universal `.pkg` and portable zip (app signed with the self-signed certificate); Windows x64 per-user `Setup.exe` (no UAC) and portable zip, unsigned.

## macOS signing identity

TCC grants (Screen Recording, audio capture) are keyed to the code signature's designated requirement. One long-lived self-signed certificate keeps it stable across updates, so it is created once and never rotated.

Create it once (common name `Ruda Release`, code-signing usage, 100-year validity):

```sh
cat > ruda.cnf <<'EOF'
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = Ruda Release
[ext]
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
basicConstraints = critical, CA:false
EOF
openssl req -x509 -newkey rsa:2048 -nodes -days 36500 -config ruda.cnf -keyout ruda.key -out ruda.crt
openssl pkcs12 -export -legacy -inkey ruda.key -in ruda.crt -out ruda.p12
```

Repository secrets: `MACOS_CERT_P12_BASE64` (`base64 < ruda.p12`) and `MACOS_CERT_PASSWORD`.

### Offline backup

Losing the key means a new identity, which resets every user's permissions once. Back it up when created:

1. Keep `ruda.p12` and its password (never in the same place) on at least two offline media, such as encrypted USB drives in separate locations, or a password manager's secure attachment plus one paper copy of the password.
2. Delete `ruda.key`, `ruda.crt` and `ruda.cnf` from the working machine; shred the loose key.
3. Once a year, restore the backup and check it: `openssl pkcs12 -in ruda.p12 -noout` prompts for the password and succeeds.
4. To rebuild the CI secret, base64-encode the backed-up `.p12` again.

The `.pkg` itself is not signed: a self-signed certificate cannot sign installers in a way Gatekeeper accepts, and users take the Open Anyway path regardless.

## Manual checks (not covered by CI)

The full list, ticked before each stable tag, is [release-checklist.md](release-checklist.md); the testing strategy is in [testing.md](testing.md). Short form:

- Install and uninstall on macOS and on Windows.
- `ruda://` link opens Rudá at the join step on both.
- Update from the previous release keeps macOS permissions.

## Installer localization: what vpk can and cannot do

Checked against the Velopack CLI reference. `vpk pack` has no locale option on either OS.

- macOS pkg: `--instWelcome` takes one file, so `packaging/macos/welcome.html` carries en, es and pt-BR sections in it. The pkg's other dialogs (license, install type, buttons) follow the user's macOS language through Apple's installer.
- macOS app: `InfoPlist.strings` for en, es and pt-BR ship in the bundle's `Resources`.
- Windows `Setup.exe`: Velopack's setup UI is a fixed English splash; `--instWelcome` and the dialog options apply only to the MSI, which we do not ship. So es/pt-BR Windows installer dialogs cannot be shipped with vpk today.
