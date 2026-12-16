use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;
use serde::Serialize;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::changelog::{collect_release_notes, filter_changelog_for_manifest, ReleaseNoteEntry};
use crate::nsis::{compile_nsis, find_makensis, render_nsis_script, write_nsis_script_utf8_bom, NsisConfig};
use crate::signing::{
    copy_file_to, file_sha256, format_sha256sums, load_private_key, sign_artifact_digest,
    sign_bytes, verify_matches_mygo_json,
};

pub const DEFAULT_APP_ID: &str = "dev.amamiya.qqmusic";
pub const DEFAULT_GITHUB_REPO: &str = "Amamiya23/Lilt";

#[derive(Debug, Clone)]
pub struct PackageOptions {
    pub version: String,
    pub target: String,
    pub exe_path: PathBuf,
    pub out_dir: PathBuf,
    pub repo_root: PathBuf,
    pub private_key: Option<String>,
    pub skip_nsis: bool,
    pub makensis_path: Option<PathBuf>,
    pub verify_mygo_json: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changelog: Vec<ReleaseNoteEntry>,
    pub date: String,
    pub url: String,
    pub size: u64,
    pub signature: String,
    pub signature2: String,
}

#[derive(Debug, Clone)]
pub struct PackageOutput {
    pub portable_zip: PathBuf,
    pub nsis_script: PathBuf,
    pub nsis_installer: Option<PathBuf>,
    pub sha256sums: PathBuf,
    pub manifest_path: Option<PathBuf>,
}

/// Packages Windows release artifacts: portable zip, NSIS script/installer, SHA256SUMS, and Ed25519 signatures.
pub fn package_windows_release(opts: &PackageOptions) -> Result<PackageOutput> {
    let target_dir = opts.out_dir.join(&opts.target);
    std::fs::create_dir_all(&target_dir)?;

    let arch = if opts.target.ends_with("arm64") {
        "arm64"
    } else {
        "amd64"
    };

    // Stage directory contents
    let stage_dir = target_dir.join("stage");
    if stage_dir.exists() {
        std::fs::remove_dir_all(&stage_dir)?;
    }
    std::fs::create_dir_all(&stage_dir)?;

    let staged_exe = stage_dir.join("lilt.exe");
    copy_file_to(&opts.exe_path, &staged_exe)
        .with_context(|| format!("copying executable {}", opts.exe_path.display()))?;

    let mut payload_files = vec![staged_exe.clone()];
    for doc in ["LICENSE", "THIRD_PARTY_NOTICES.md", "README.md"] {
        let src = opts.repo_root.join(doc);
        if src.is_file() {
            let dst = stage_dir.join(doc);
            copy_file_to(&src, &dst)?;
            payload_files.push(dst);
        }
    }

    // 1. Portable ZIP archive
    let zip_name = format!("lilt-{}-{}.zip", opts.version, opts.target);
    let zip_path = target_dir.join(&zip_name);
    create_zip_from_files(&zip_path, &stage_dir, &payload_files)?;

    // 2. NSIS installer script (+ compile if makensis available)
    let installer_name = format!("lilt-setup-{}-{arch}.exe", opts.version);
    let installer_path = target_dir.join(&installer_name);
    let icon_candidate = opts
        .repo_root
        .join("lilt-rs")
        .join("apps")
        .join("lilt-desktop")
        .join("assets")
        .join("lilt.ico");
    let nsis_cfg = NsisConfig {
        app_name: "Lilt".to_string(),
        identifier: DEFAULT_APP_ID.to_string(),
        version: opts.version.clone(),
        exe_name: "lilt.exe".to_string(),
        publisher: "Amamiya23".to_string(),
        out_installer: installer_path.clone(),
        payload_files: payload_files.clone(),
        icon_path: icon_candidate.is_file().then_some(icon_candidate),
    };
    let nsis_script_path = target_dir.join(format!("lilt-setup-{}-{arch}.nsi", opts.version));
    let script_text = render_nsis_script(&nsis_cfg);
    write_nsis_script_utf8_bom(&nsis_script_path, &script_text)?;

    let built_installer = if !opts.skip_nsis {
        if let Some(makensis) = opts.makensis_path.clone().or_else(find_makensis) {
            compile_nsis(&makensis, &nsis_script_path)?;
            Some(installer_path)
        } else {
            eprintln!("note: makensis not found; generated NSIS script at {}", nsis_script_path.display());
            None
        }
    } else {
        None
    };

    // 3. SHA256SUMS
    let mut sums = BTreeMap::new();
    let zip_digest = file_sha256(&zip_path)?;
    sums.insert(zip_name.clone(), hex::encode(zip_digest));

    if let Some(inst) = &built_installer {
        let inst_digest = file_sha256(inst)?;
        sums.insert(installer_name.clone(), hex::encode(inst_digest));
    }

    let sums_text = format_sha256sums(&sums);
    let sums_path = target_dir.join("SHA256SUMS");
    std::fs::write(&sums_path, sums_text.as_bytes())?;

    // 4. Optional Ed25519 signing + update-<target>.json
    let mut manifest_path = None;
    if let Some(signing_key) = load_private_key(opts.private_key.as_deref())? {
        if opts.verify_mygo_json {
            let mygo_json = opts.repo_root.join("mygo.json");
            if mygo_json.is_file() {
                verify_matches_mygo_json(&signing_key, &mygo_json)?;
            }
        }

        // Sign SHA256SUMS and individual artifacts
        let sums_sig = sign_bytes(&signing_key, sums_text.as_bytes());
        std::fs::write(target_dir.join("SHA256SUMS.sig"), format!("{sums_sig}\n"))?;

        let (zip_sig, zip_sig2) = sign_artifact_digest(
            &signing_key,
            DEFAULT_APP_ID,
            "archive",
            &opts.target,
            &opts.version,
            &zip_digest,
        );
        std::fs::write(
            target_dir.join(format!("{zip_name}.sig")),
            format!("{zip_sig2}\n"),
        )?;

        if let Some(inst) = &built_installer {
            let inst_digest = file_sha256(inst)?;
            let (_, inst_sig2) = sign_artifact_digest(
                &signing_key,
                DEFAULT_APP_ID,
                "installer",
                &opts.target,
                &opts.version,
                &inst_digest,
            );
            std::fs::write(
                target_dir.join(format!("{installer_name}.sig")),
                format!("{inst_sig2}\n"),
            )?;
        }

        // Read & filter CHANGELOG.md
        let changelog_path = opts.repo_root.join("CHANGELOG.md");
        let (notes, history) = if changelog_path.is_file() {
            let raw = std::fs::read_to_string(&changelog_path)?;
            let filtered = filter_changelog_for_manifest(&raw);
            let (curr, hist) = collect_release_notes(&filtered, &opts.version);
            (curr.unwrap_or_default(), hist)
        } else {
            (String::new(), Vec::new())
        };

        let zip_size = std::fs::metadata(&zip_path)?.len();
        let manifest = UpdateManifest {
            version: opts.version.clone(),
            notes,
            changelog: history,
            date: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            url: format!(
                "https://github.com/{DEFAULT_GITHUB_REPO}/releases/download/v{}/{zip_name}",
                opts.version
            ),
            size: zip_size,
            signature: zip_sig,
            signature2: zip_sig2,
        };
        let manifest_file = target_dir.join(format!("update-{}.json", opts.target));
        let mut json = serde_json::to_string_pretty(&manifest)?;
        json.push('\n');
        std::fs::write(&manifest_file, json)?;
        manifest_path = Some(manifest_file);
    }

    Ok(PackageOutput {
        portable_zip: zip_path,
        nsis_script: nsis_script_path,
        nsis_installer: built_installer,
        sha256sums: sums_path,
        manifest_path,
    })
}

fn create_zip_from_files(out_zip: &Path, base_dir: &Path, files: &[PathBuf]) -> Result<()> {
    let f = File::create(out_zip).with_context(|| format!("creating {}", out_zip.display()))?;
    let mut zw = ZipWriter::new(f);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for path in files {
        let rel = path.strip_prefix(base_dir).unwrap_or(path);
        let name = rel.to_string_lossy().replace('\\', "/");
        zw.start_file(name, options)?;
        let mut src = File::open(path)?;
        io::copy(&mut src, &mut zw)?;
    }
    zw.finish()?;
    Ok(())
}
