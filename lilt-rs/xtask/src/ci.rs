//! Windows-only Rust CI workflow template matching `.github/workflows/release.yml` semantics.

pub const WINDOWS_RELEASE_WORKFLOW_YML: &str = r#"name: Windows Release (Lilt Rust)

on:
  push:
    tags: ["v*"]
  workflow_dispatch:

permissions:
  contents: write

jobs:
  windows-release:
    strategy:
      fail-fast: false
      matrix:
        include:
          - name: windows-amd64
            target: x86_64-pc-windows-msvc
            mygo_target: windows-amd64
          - name: windows-arm64
            target: aarch64-pc-windows-msvc
            mygo_target: windows-arm64
    runs-on: windows-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          targets: ${{ matrix.target }}
      - name: Install NSIS
        run: choco install nsis -y
      - name: Run Rust test suite
        if: matrix.mygo_target == 'windows-amd64'
        working-directory: lilt-rs
        run: cargo test --workspace --exclude lilt-desktop
      - name: Build lilt-desktop release binary
        working-directory: lilt-rs
        run: cargo build --release --target ${{ matrix.target }} -p lilt-desktop
      - name: Package & sign Windows release artifacts
        working-directory: lilt-rs
        env:
          MYGO_UPDATER_PRIVATE_KEY: ${{ secrets.MYGO_UPDATER_PRIVATE_KEY }}
        run: |
          $ver = "${{ github.ref_name }}".TrimStart('v')
          if (-not $ver) { $ver = "0.7.0" }
          cargo run -p xtask -- package `
            --version $ver `
            --target ${{ matrix.mygo_target }} `
            --exe "target/${{ matrix.target }}/release/lilt-desktop.exe" `
            --out-dir dist `
            --repo-root .. `
            --verify-mygo-json
      - name: Upload build artifacts
        uses: actions/upload-artifact@v4
        with:
          name: lilt-${{ matrix.mygo_target }}
          path: |
            lilt-rs/dist/${{ matrix.mygo_target }}/*.zip
            lilt-rs/dist/${{ matrix.mygo_target }}/*.exe
            lilt-rs/dist/${{ matrix.mygo_target }}/SHA256SUMS*
            lilt-rs/dist/${{ matrix.mygo_target }}/update-*.json
            lilt-rs/dist/${{ matrix.mygo_target }}/*.sig
"#;
