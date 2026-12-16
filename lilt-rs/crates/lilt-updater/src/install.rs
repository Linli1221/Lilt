use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ed25519_dalek::VerifyingKey;
use lilt_core::{LiltError, Result, UpdateProgress, UpdateRelease};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use zip::ZipArchive;

use crate::crypto::{verify_file_statement, verify_raw_digest, UpdateFileStatement};

/// Maximum update archive download size (1 GiB, matching MyGo `MaxArchiveSize`).
pub const MAX_ARCHIVE_SIZE: u64 = 1 << 30;
/// Maximum extracted archive size (8 GiB, matching MyGo `MaxUnpackedSize`).
pub const MAX_UNPACKED_SIZE: u64 = 8 << 30;
const FILE_LIST_NAME: &str = ".mygo-files";

/// Validates that update URLs use HTTPS, except loopback HTTP for local mock-server testing.
pub fn validate_update_url(raw_url: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw_url)
        .map_err(|e| LiltError::Update(format!("invalid update URL '{raw_url}': {e}")))?;
    let scheme = url.scheme();
    if scheme == "https" {
        return Ok(url);
    }
    if scheme == "http" && is_loopback_host(url.host_str()) {
        return Ok(url);
    }
    Err(LiltError::Update(format!(
        "refusing insecure update URL '{raw_url}': HTTPS is required"
    )))
}

fn is_loopback_host(host: Option<&str>) -> bool {
    let Some(h) = host else {
        return false;
    };
    let h = h.trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    h.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Downloads `url` into `dest_path`, streaming chunks and emitting throttled progress updates.
/// Returns `(bytes_written, sha256_digest)`.
pub async fn stream_download_verified(
    client: &reqwest::Client,
    raw_url: &str,
    expected_size: u64,
    dest_path: &Path,
    on_progress: &Arc<dyn Fn(UpdateProgress) + Send + Sync>,
) -> Result<(u64, [u8; 32])> {
    let url = validate_update_url(raw_url)?;
    if expected_size > MAX_ARCHIVE_SIZE {
        return Err(LiltError::Update(format!(
            "update archive size {expected_size} exceeds maximum {MAX_ARCHIVE_SIZE}"
        )));
    }
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| LiltError::Network(format!("download request failed: {e}")))?
        .error_for_status()
        .map_err(|e| LiltError::Network(format!("download returned HTTP error: {e}")))?;

    let total = if expected_size > 0 {
        expected_size
    } else {
        resp.content_length().unwrap_or(0)
    };
    if total > MAX_ARCHIVE_SIZE {
        return Err(LiltError::Update(format!(
            "update content length {total} exceeds maximum {MAX_ARCHIVE_SIZE}"
        )));
    }

    let mut file = File::create(dest_path)?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| LiltError::Network(format!("stream read error: {e}")))?
    {
        let next_total = downloaded.saturating_add(chunk.len() as u64);
        if next_total > MAX_ARCHIVE_SIZE || (expected_size > 0 && next_total > expected_size) {
            return Err(LiltError::Update(format!(
                "downloaded payload exceeds expected size ({next_total} > {expected_size})"
            )));
        }
        file.write_all(&chunk)?;
        hasher.update(&chunk);
        downloaded = next_total;

        if last_emit.elapsed() >= Duration::from_millis(50) || (total > 0 && downloaded >= total) {
            last_emit = Instant::now();
            let fraction = if total > 0 {
                (downloaded as f32 / total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            on_progress(UpdateProgress {
                downloaded,
                total,
                fraction,
            });
        }
    }
    file.flush()?;
    file.sync_all()?;

    if expected_size > 0 && downloaded != expected_size {
        return Err(LiltError::Update(format!(
            "downloaded {downloaded} bytes, expected {expected_size}"
        )));
    }

    let digest: [u8; 32] = hasher.finalize().into();
    on_progress(UpdateProgress {
        downloaded,
        total: if total > 0 { total } else { downloaded },
        fraction: 1.0,
    });
    Ok((downloaded, digest))
}

/// Derives the MyGo `UpdateFileStatement` kind from the asset extension.
pub fn artifact_statement_kind(asset_name: &str) -> &'static str {
    if asset_name.to_ascii_lowercase().ends_with(".exe") {
        "installer"
    } else {
        "archive"
    }
}

/// Verifies downloaded artifact SHA-256 and Ed25519 signature (supporting both `signature2` statement and raw digest `signature`).
pub fn verify_downloaded_artifact(
    public_key: &VerifyingKey,
    app_id: &str,
    target: &str,
    release: &UpdateRelease,
    actual_digest: &[u8; 32],
    signature2: Option<&str>,
) -> Result<()> {
    let actual_hex = hex::encode(actual_digest);
    if !release.sha256_hex.is_empty() && !actual_hex.eq_ignore_ascii_case(&release.sha256_hex) {
        return Err(LiltError::Update(format!(
            "SHA-256 mismatch for {}: got {}, expected {}",
            release.asset_name, actual_hex, release.sha256_hex
        )));
    }

    let kind = artifact_statement_kind(&release.asset_name);

    if let Some(sig2) = signature2.filter(|s| !s.trim().is_empty()) {
        let stmt = UpdateFileStatement {
            app: app_id,
            kind,
            target,
            version: &release.version,
            from: "",
        };
        verify_file_statement(public_key, &stmt, actual_digest, sig2)?;
        return Ok(());
    }

    if !release.signature_base64.trim().is_empty() {
        // Try statement verification first, then raw digest signature for legacy manifests.
        let stmt = UpdateFileStatement {
            app: app_id,
            kind,
            target,
            version: &release.version,
            from: "",
        };
        if verify_file_statement(public_key, &stmt, actual_digest, &release.signature_base64)
            .is_ok()
        {
            return Ok(());
        }
        verify_raw_digest(public_key, actual_digest, &release.signature_base64)?;
        return Ok(());
    }

    Err(LiltError::Update(
        "missing Ed25519 signature on update artifact".into(),
    ))
}

/// Extracts a `.zip` archive safely into `dest_dir`, rejecting path traversal and excessive unpacked sizes.
pub fn extract_zip_safe(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let file = File::open(archive_path)?;
    let mut zip = ZipArchive::new(file)
        .map_err(|e| LiltError::Update(format!("invalid update zip archive: {e}")))?;
    fs::create_dir_all(dest_dir)?;

    let mut total_unpacked: u64 = 0;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| LiltError::Update(format!("failed reading zip entry {i}: {e}")))?;
        let raw_name = entry
            .name()
            .map_err(|e| LiltError::Update(format!("invalid zip entry name: {e}")))?;
        let rel = sanitize_archive_rel_path(&raw_name)?;
        let out_path = dest_dir.join(&rel);

        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out_file = File::create(&out_path)?;
        let copied = io::copy(&mut entry, &mut out_file)?;
        total_unpacked = total_unpacked.saturating_add(copied);
        if total_unpacked > MAX_UNPACKED_SIZE {
            return Err(LiltError::Update(format!(
                "update archive unpacks beyond {MAX_UNPACKED_SIZE} bytes"
            )));
        }
        out_file.sync_all()?;
    }
    Ok(())
}

fn sanitize_archive_rel_path(name: &str) -> Result<PathBuf> {
    let normalized = name.replace('\\', "/");
    let path = Path::new(&normalized);
    let mut rel = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(LiltError::Update(format!(
                    "unsafe path in update archive: {name}"
                )));
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err(LiltError::Update(format!(
            "empty path in update archive: {name}"
        )));
    }
    Ok(rel)
}

/// Replaces entries in `install_dir` from `unpacked_dir`, moving replaced/running files to `.<name>.old-<pid>`
/// (which Windows allows even while the `.exe` is running) and rolling back on error.
pub fn swap_directory_files(
    unpacked_dir: &Path,
    install_dir: &Path,
    running_entry: Option<&str>,
) -> Result<()> {
    let mut new_names = Vec::new();
    let mut new_set = HashSet::new();
    for entry in fs::read_dir(unpacked_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == FILE_LIST_NAME {
            continue;
        }
        new_set.insert(name.clone());
        new_names.push(name);
    }
    if new_names.is_empty() {
        return Err(LiltError::Update("update archive is empty".into()));
    }

    let pid = std::process::id();
    let suffix = format!(".old-{pid}");
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut placed: Vec<(PathBuf, PathBuf)> = Vec::new();

    let rollback = |placed: Vec<(PathBuf, PathBuf)>, moved: Vec<(PathBuf, PathBuf)>| {
        for (src, dst) in placed.into_iter().rev() {
            let _ = fs::rename(&dst, &src);
        }
        for (dst, aside) in moved.into_iter().rev() {
            let _ = fs::rename(&aside, &dst);
        }
    };

    // Remove obsolete files from the previous manifest list (preserving user data).
    let mut kept_old = Vec::new();
    for old_name in read_installed_entries(install_dir) {
        if new_set.contains(&old_name) || running_entry == Some(old_name.as_str()) {
            continue;
        }
        let dst = install_dir.join(&old_name);
        if dst.exists() {
            let aside = install_dir.join(format!(".{old_name}{suffix}"));
            if fs::rename(&dst, &aside).is_ok() {
                moved.push((dst, aside));
            } else {
                kept_old.push(old_name);
            }
        }
    }

    let mut recorded = new_names.clone();
    recorded.extend(kept_old);
    write_installed_entries(unpacked_dir, &recorded)?;

    let mut to_place = new_names;
    to_place.push(FILE_LIST_NAME.to_string());

    for name in to_place {
        let src = unpacked_dir.join(&name);
        let dst = install_dir.join(&name);
        if dst.exists() {
            let aside = install_dir.join(format!(".{name}{suffix}"));
            if let Err(err) = fs::rename(&dst, &aside) {
                rollback(placed, moved);
                return Err(err.into());
            }
            moved.push((dst.clone(), aside));
        }
        if let Err(err) = move_or_copy(&src, &dst) {
            rollback(placed, moved);
            return Err(err);
        }
        placed.push((src, dst));
    }

    for (_, aside) in moved {
        let _ = remove_path_best_effort(&aside);
    }
    Ok(())
}

fn move_or_copy(src: &Path, dst: &Path) -> Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            if src.is_dir() {
                copy_dir_recursive(src, dst)?;
                fs::remove_dir_all(src)?;
            } else {
                fs::copy(src, dst)?;
                fs::remove_file(src)?;
            }
            Ok(())
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn remove_path_best_effort(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn read_installed_entries(install_dir: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(install_dir.join(FILE_LIST_NAME)) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn write_installed_entries(dir: &Path, entries: &[String]) -> Result<()> {
    let mut content = entries.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    fs::write(dir.join(FILE_LIST_NAME), content)?;
    Ok(())
}

/// Removes `.old-<pid>` leftovers left behind by Windows self-replacement from prior PIDs.
pub fn clean_update_leftovers(install_dir: &Path) {
    let current_pid = std::process::id().to_string();
    let Ok(entries) = fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_leftover_name(&name, &current_pid) {
            let _ = remove_path_best_effort(&entry.path());
        }
    }
}

fn is_leftover_name(name: &str, current_pid: &str) -> bool {
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((_, pid_part)) = rest.rsplit_once(".old-") else {
        return false;
    };
    !pid_part.is_empty()
        && pid_part.len() <= 10
        && pid_part.bytes().all(|b| b.is_ascii_digit())
        && pid_part != current_pid
}

/// Installs an artifact into `install_dir` (extracting `.zip` via `swap_directory_files` or launching silent NSIS `.exe /S`).
pub fn install_verified_artifact(
    artifact_path: &Path,
    asset_name: &str,
    install_dir: &Path,
    running_exe_name: Option<&str>,
) -> Result<()> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        let stage = TempDir::new_in(install_dir)
            .or_else(|_| TempDir::new())
            .map_err(LiltError::Io)?;
        let unpacked = stage.path().join("app");
        extract_zip_safe(artifact_path, &unpacked)?;
        swap_directory_files(&unpacked, install_dir, running_exe_name)?;
        Ok(())
    } else if lower.ends_with(".exe") {
        launch_silent_nsis(artifact_path, install_dir)
    } else {
        Err(LiltError::Update(format!(
            "unsupported Windows update package format: {asset_name}"
        )))
    }
}

/// Launches an NSIS setup executable silently (`/S /D=<install_dir>`).
pub fn launch_silent_nsis(installer_path: &Path, install_dir: &Path) -> Result<()> {
    let mut cmd = Command::new(installer_path);
    cmd.arg("/S")
        .arg(format!("/D={}", install_dir.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = cmd
        .status()
        .map_err(|e| LiltError::Update(format!("failed to launch NSIS installer: {e}")))?;
    if !status.success() {
        return Err(LiltError::Update(format!(
            "NSIS installer exited with status {status}"
        )));
    }
    Ok(())
}

/// Updates `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\<identifier>\DisplayVersion`
/// when the app is installed at `install_dir`, matching `mygo/internal/update/uninstall_windows.go`.
#[cfg(target_os = "windows")]
pub fn refresh_uninstall_entry(install_dir: &Path, identifier: &str, version: &str) -> Result<()> {
    if identifier.is_empty()
        || identifier.contains(['\\', '/'])
        || version.is_empty()
    {
        return Ok(());
    }
    let key_path = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{identifier}");
    let Ok(key) = windows_registry::CURRENT_USER.options().read().write().open(&key_path) else {
        return Ok(());
    };
    let Ok(location) = key.get_string("InstallLocation") else {
        return Ok(());
    };
    let clean_loc = Path::new(location.trim().trim_matches('"'));
    if !clean_loc.as_os_str().is_empty()
        && clean_loc
            .to_string_lossy()
            .eq_ignore_ascii_case(&install_dir.to_string_lossy())
    {
        key.set_string("DisplayVersion", version)
            .map_err(|e| LiltError::Update(format!("failed updating DisplayVersion: {e}")))?;
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn refresh_uninstall_entry(
    _install_dir: &Path,
    _identifier: &str,
    _version: &str,
) -> Result<()> {
    Ok(())
}

/// Relaunches `exe_path` detached from stdio streams.
pub fn relaunch_executable(exe_path: &Path, args: &[String]) -> Result<()> {
    let mut cmd = Command::new(exe_path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = exe_path.parent() {
        cmd.current_dir(dir);
    }
    cmd.spawn()
        .map_err(|e| LiltError::Update(format!("failed to relaunch {}: {e}", exe_path.display())))?;
    Ok(())
}
