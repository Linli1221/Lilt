# Lilt Rust Release & Packaging Automation (`xtask`)

Windows-first build, packaging, changelog filtering, and Ed25519 artifact signing for `lilt-rs`, preserving compatibility with `mygo.json` (`updates.publicKey`) and `Amamiya23/Lilt` GitHub Releases.

## Commands

Run from `lilt-rs/`:

- **Filter changelog** (strips `### 下载指南` and `>` blockquotes for in-app update manifests):
  ```powershell
  cargo run -p xtask -- changelog --version 0.7.0 --manifest --input ../CHANGELOG.md
  ```
- **Package & sign Windows release** (portable `.zip`, UTF-8 BOM NSIS `.nsi` + `.exe` when `makensis` is installed, `SHA256SUMS`, `SHA256SUMS.sig`, `*.sig`, and `update-<target>.json`):
  ```powershell
  $env:MYGO_UPDATER_PRIVATE_KEY = "<base64-key>"
  cargo run -p xtask -- package --version 0.7.0 --target windows-amd64 --exe target/release/lilt-desktop.exe --out-dir dist --repo-root .. --verify-mygo-json
  ```
- **Generate Ed25519 keypair** (64-byte MyGo-compatible private key + 32-byte `updates.publicKey`):
  ```powershell
  cargo run -p xtask -- keygen
  ```
- **Sign / Verify individual artifacts**:
  ```powershell
  cargo run -p xtask -- sign --file dist/windows-amd64/SHA256SUMS --verify-mygo-json ../mygo.json
  cargo run -p xtask -- verify --file dist/windows-amd64/SHA256SUMS --sig dist/windows-amd64/SHA256SUMS.sig --public-key "vNnYE6P6rNrupbggTNO1do2zPVVucUBpE0px82vyCHQ="
  ```
- **Print Windows-only GitHub Actions CI workflow**:
  ```powershell
  cargo run -p xtask -- ci-workflow
  ```

See [windows-release.yml](workflows/windows-release.yml) for the full `windows-latest` CI workflow.
