mod changelog;
mod ci;
mod nsis;
mod package;
mod signing;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};

use crate::changelog::{extract_version_section, filter_changelog_for_manifest};
use crate::ci::WINDOWS_RELEASE_WORKFLOW_YML;
use crate::package::{package_windows_release, PackageOptions};
use crate::signing::{
    file_sha256, generate_keypair, load_private_key, parse_public_key, sign_bytes, verify_bytes,
    verify_matches_mygo_json,
};

fn print_usage() {
    eprintln!(
        "\
Lilt Rust build/release automation (xtask)

USAGE:
  cargo run -p xtask -- <COMMAND> [OPTIONS]

COMMANDS:
  changelog       Filter CHANGELOG.md for GitHub release notes or in-app update manifest
  package         Build portable .zip, NSIS .nsi/.exe, SHA256SUMS, and Ed25519 manifest/signatures
  keygen          Generate a MyGo-compatible Ed25519 keypair
  sign            Sign a file (e.g. SHA256SUMS) with MYGO_UPDATER_PRIVATE_KEY
  verify          Verify a file signature against an Ed25519 public key
  ci-workflow     Print or write the Windows-only GitHub Actions release workflow YAML
"
    );
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(());
    };

    match cmd {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "changelog" => cmd_changelog(&args[1..]),
        "package" => cmd_package(&args[1..]),
        "keygen" => cmd_keygen(&args[1..]),
        "sign" => cmd_sign(&args[1..]),
        "verify" => cmd_verify(&args[1..]),
        "ci-workflow" => cmd_ci_workflow(&args[1..]),
        other => bail!("unknown xtask subcommand '{other}'"),
    }
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .with_context(|| format!("missing value for {flag}"))
}

fn cmd_changelog(args: &[String]) -> Result<()> {
    let mut input = PathBuf::from("../CHANGELOG.md");
    let mut version = String::from("0.7.0");
    let mut manifest_mode = false;
    let mut output: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--input" => input = PathBuf::from(next_arg(args, &mut i, "--input")?),
            "--version" => version = next_arg(args, &mut i, "--version")?,
            "--manifest" => manifest_mode = true,
            "--output" => output = Some(PathBuf::from(next_arg(args, &mut i, "--output")?)),
            other => bail!("unknown flag '{other}' for changelog"),
        }
        i += 1;
    }

    let raw = std::fs::read_to_string(&input)
        .with_context(|| format!("reading {}", input.display()))?;
    let source = if manifest_mode {
        filter_changelog_for_manifest(&raw)
    } else {
        raw
    };
    let notes = extract_version_section(&source, &version)
        .with_context(|| format!("no section found for version '{version}'"))?;

    if let Some(out_path) = output {
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&out_path, format!("{notes}\n"))?;
    } else {
        println!("{notes}");
    }
    Ok(())
}

fn cmd_package(args: &[String]) -> Result<()> {
    let mut opts = PackageOptions {
        version: env!("CARGO_PKG_VERSION").to_string(),
        target: if cfg!(target_arch = "aarch64") {
            "windows-arm64".to_string()
        } else {
            "windows-amd64".to_string()
        },
        exe_path: PathBuf::from("target/release/lilt-desktop.exe"),
        out_dir: PathBuf::from("dist"),
        repo_root: PathBuf::from(".."),
        private_key: None,
        skip_nsis: false,
        makensis_path: None,
        verify_mygo_json: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" => opts.version = next_arg(args, &mut i, "--version")?,
            "--target" => opts.target = next_arg(args, &mut i, "--target")?,
            "--exe" => opts.exe_path = PathBuf::from(next_arg(args, &mut i, "--exe")?),
            "--out-dir" => opts.out_dir = PathBuf::from(next_arg(args, &mut i, "--out-dir")?),
            "--repo-root" => opts.repo_root = PathBuf::from(next_arg(args, &mut i, "--repo-root")?),
            "--private-key" => opts.private_key = Some(next_arg(args, &mut i, "--private-key")?),
            "--makensis" => opts.makensis_path = Some(PathBuf::from(next_arg(args, &mut i, "--makensis")?)),
            "--skip-nsis" => opts.skip_nsis = true,
            "--verify-mygo-json" => opts.verify_mygo_json = true,
            other => bail!("unknown flag '{other}' for package"),
        }
        i += 1;
    }

    let result = package_windows_release(&opts)?;
    println!("zip: {}", result.portable_zip.display());
    println!("nsis-script: {}", result.nsis_script.display());
    if let Some(inst) = result.nsis_installer {
        println!("installer: {}", inst.display());
    }
    println!("sha256sums: {}", result.sha256sums.display());
    if let Some(manifest) = result.manifest_path {
        println!("manifest: {}", manifest.display());
    }
    Ok(())
}

fn cmd_keygen(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        bail!("unexpected arguments for keygen");
    }
    let (priv_b64, pub_b64) = generate_keypair();
    println!("MYGO_UPDATER_PRIVATE_KEY={priv_b64}");
    println!("updates.publicKey={pub_b64}");
    Ok(())
}

fn cmd_sign(args: &[String]) -> Result<()> {
    let mut file: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut key: Option<String> = None;
    let mut mygo_json: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => file = Some(PathBuf::from(next_arg(args, &mut i, "--file")?)),
            "--out" => out = Some(PathBuf::from(next_arg(args, &mut i, "--out")?)),
            "--private-key" => key = Some(next_arg(args, &mut i, "--private-key")?),
            "--verify-mygo-json" => mygo_json = Some(PathBuf::from(next_arg(args, &mut i, "--verify-mygo-json")?)),
            other => bail!("unknown flag '{other}' for sign"),
        }
        i += 1;
    }

    let file = file.context("--file is required")?;
    let signing_key = load_private_key(key.as_deref())?
        .context("missing private key (pass --private-key or set MYGO_UPDATER_PRIVATE_KEY)")?;
    if let Some(cfg) = mygo_json {
        verify_matches_mygo_json(&signing_key, &cfg)?;
    }

    let data = std::fs::read(&file)?;
    let sig = sign_bytes(&signing_key, &data);
    let digest = file_sha256(&file)?;
    let out_path = out.unwrap_or_else(|| PathBuf::from(format!("{}.sig", file.display())));
    std::fs::write(&out_path, format!("{sig}\n"))?;
    println!("sha256: {}", hex::encode(digest));
    println!("signature: {}", out_path.display());
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<()> {
    let mut file: Option<PathBuf> = None;
    let mut sig_file: Option<PathBuf> = None;
    let mut pub_key: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => file = Some(PathBuf::from(next_arg(args, &mut i, "--file")?)),
            "--sig" => sig_file = Some(PathBuf::from(next_arg(args, &mut i, "--sig")?)),
            "--public-key" => pub_key = Some(next_arg(args, &mut i, "--public-key")?),
            other => bail!("unknown flag '{other}' for verify"),
        }
        i += 1;
    }

    let file = file.context("--file is required")?;
    let sig_file = sig_file.context("--sig is required")?;
    let pub_key = pub_key.context("--public-key is required")?;

    let key = parse_public_key(&pub_key)?;
    let payload = std::fs::read(&file)?;
    let sig_b64 = std::fs::read_to_string(&sig_file)?;
    verify_bytes(&key, &payload, &sig_b64)?;
    println!("verified: {}", file.display());
    Ok(())
}

fn cmd_ci_workflow(args: &[String]) -> Result<()> {
    let mut output: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" => output = Some(PathBuf::from(next_arg(args, &mut i, "--output")?)),
            other => bail!("unknown flag '{other}' for ci-workflow"),
        }
        i += 1;
    }

    if let Some(path) = output {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, WINDOWS_RELEASE_WORKFLOW_YML)?;
        println!("wrote {}", path.display());
    } else {
        print!("{WINDOWS_RELEASE_WORKFLOW_YML}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signing::verify_bytes;
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use ed25519_dalek::VerifyingKey;
    use sha2::{Digest, Sha256};

    #[test]
    fn changelog_filters_download_guide_and_blockquotes() {
        let sample = std::fs::read_to_string("../../CHANGELOG.md").unwrap();
        let filtered = filter_changelog_for_manifest(&sample);
        assert!(!filtered.contains("### 下载指南"));
        assert!(!filtered.contains("感谢 [@FQDianYan]"));
        let notes = extract_version_section(&filtered, "0.7.0").unwrap();
        assert!(notes.contains("全新重设计搜索页面"));
        assert!(!notes.contains("lilt-setup-0.7.0"));
    }

    #[test]
    fn full_package_zip_nsis_sha256sums_and_ed25519_signing() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("LICENSE"), b"GPL-3.0").unwrap();
        std::fs::write(repo.join("README.md"), b"# Lilt").unwrap();
        std::fs::write(
            repo.join("CHANGELOG.md"),
            "## 0.7.0\n\n- Rust rewrite\n\n> Credit\n\n### 下载指南\n\n| table |\n",
        )
        .unwrap();

        let fake_exe = dir.path().join("lilt-desktop.exe");
        std::fs::write(&fake_exe, b"MZ-fake-exe-payload").unwrap();

        let (priv_b64, pub_b64) = generate_keypair();
        std::fs::write(
            repo.join("mygo.json"),
            serde_json::json!({
                "version": "0.7.0",
                "updates": { "publicKey": pub_b64 }
            })
            .to_string(),
        )
        .unwrap();

        let out_dir = dir.path().join("dist");
        let output = package_windows_release(&PackageOptions {
            version: "0.7.0".into(),
            target: "windows-amd64".into(),
            exe_path: fake_exe,
            out_dir: out_dir.clone(),
            repo_root: repo,
            private_key: Some(priv_b64),
            skip_nsis: true,
            makensis_path: None,
            verify_mygo_json: true,
        })
        .unwrap();

        assert!(output.portable_zip.is_file());
        assert!(output.nsis_script.is_file());
        assert!(output.sha256sums.is_file());
        let manifest_path = output.manifest_path.expect("manifest should be written");
        assert!(manifest_path.is_file());

        // Verify NSIS UTF-8 BOM + expected install paths
        let nsis_bytes = std::fs::read(&output.nsis_script).unwrap();
        assert_eq!(&nsis_bytes[..3], &[0xEF, 0xBB, 0xBF]);
        let nsis_text = std::str::from_utf8(&nsis_bytes[3..]).unwrap();
        assert!(nsis_text.contains(r#"InstallDir "$LOCALAPPDATA\Programs\Lilt""#));
        assert!(nsis_text.contains(r#"Software\Microsoft\Windows\CurrentVersion\Uninstall\dev.amamiya.qqmusic"#));
        assert!(nsis_text.contains("CloseApp"));

        // Verify SHA256SUMS + SHA256SUMS.sig
        let sums = std::fs::read_to_string(&output.sha256sums).unwrap();
        let sums_sig = std::fs::read_to_string(output.sha256sums.with_extension("sig")).unwrap();
        let pub_bytes: [u8; 32] = BASE64.decode(pub_b64).unwrap().try_into().unwrap();
        let vk = VerifyingKey::from_bytes(&pub_bytes).unwrap();
        verify_bytes(&vk, sums.as_bytes(), &sums_sig).unwrap();

        // Verify manifest JSON & signature2
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["version"], "0.7.0");
        assert_eq!(manifest["notes"], "- Rust rewrite");
        let zip_bytes = std::fs::read(&output.portable_zip).unwrap();
        let zip_digest: [u8; 32] = Sha256::digest(&zip_bytes).into();
        let stmt = crate::signing::format_statement(
            "dev.amamiya.qqmusic",
            "archive",
            "windows-amd64",
            "0.7.0",
            "",
            &zip_digest,
        );
        verify_bytes(&vk, &stmt, manifest["signature2"].as_str().unwrap()).unwrap();
    }
}
