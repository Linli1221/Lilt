use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::error::Result;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Lexically collapses `.` and `..` components without requiring the path to exist on disk.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut normal_depth = 0usize;
    for comp in path.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                out.push(comp.as_os_str());
                normal_depth = 0;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if normal_depth > 0 {
                    out.pop();
                    normal_depth -= 1;
                } else if !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(part) => {
                out.push(part);
                normal_depth += 1;
            }
        }
    }
    out
}

/// Converts an absolute Windows path to a lexically normalized `\\?\` extended-length path.
#[cfg(target_os = "windows")]
pub fn long_path(path: &Path) -> PathBuf {
    let normalized = normalize_lexical(path);
    let s = normalized.to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        return normalized;
    }
    if let Some(unc) = s.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{unc}"));
    }
    if normalized.is_absolute() {
        return PathBuf::from(format!(r"\\?\{s}"));
    }
    normalized
}

#[cfg(not(target_os = "windows"))]
pub fn long_path(path: &Path) -> PathBuf {
    normalize_lexical(path)
}

/// Atomically writes `data` to `path` by writing to a sibling temp file,
/// flushing to disk (`FlushFileBuffers` via `File::sync_all`), and replacing
/// `path` atomically (`MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH` on Windows).
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let abs_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    if let Some(parent) = abs_path.parent() {
        fs::create_dir_all(long_path(parent))?;
    }

    let parent = abs_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = abs_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(long_path(&tmp_path))?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        replace_file(&tmp_path, &abs_path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(long_path(&tmp_path));
    }
    write_result
}

/// Atomically serializes `value` as pretty-printed JSON (2-space indent, matching Go's `saveJSONFile`).
pub fn write_json_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let data = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &data)
}

/// Atomically serializes `value` as compact JSON.
pub fn write_json_compact_atomic<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    write_atomic(path, &data)
}

#[cfg(target_os = "windows")]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let from_wide: Vec<u16> = long_path(from)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to_wide: Vec<u16> = long_path(to)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        MoveFileExW(
            PCWSTR(from_wide.as_ptr()),
            PCWSTR(to_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
}

#[cfg(not(target_os = "windows"))]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}
