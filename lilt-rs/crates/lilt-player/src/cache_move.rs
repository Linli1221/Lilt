use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use lilt_core::atomic::long_path;

use crate::cache::{
    replace_file, Cache, COVERS_SUBDIR, HOME_SUBDIR, LYRICS_SUBDIR, PLAYLISTS_SUBDIR,
    PURCHASED_SUBDIR,
};
use crate::cache_migration::{
    abs_path, copy_file_to_dir, same_directory, same_existing_dir, MigrationError, MigrationFile,
    MigrationResult,
};

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
struct MovedFile {
    source: PathBuf,
    target: PathBuf,
    backup: Option<PathBuf>,
}

/// Transactional cache move supporting rollback on failure and cleanup on commit.
pub struct CacheMove {
    source_dir: Option<PathBuf>,
    files: Vec<MovedFile>,
    rename_fn: Option<fn(&Path, &Path) -> io::Result<()>>,
}

impl CacheMove {
    pub(crate) fn new(
        source_dir: Option<PathBuf>,
        rename_fn: Option<fn(&Path, &Path) -> io::Result<()>>,
    ) -> Self {
        Self {
            source_dir,
            files: Vec::new(),
            rename_fn,
        }
    }

    pub(crate) fn move_file(
        &mut self,
        file: &MigrationFile,
        dest_dir: &Path,
        cancel: Option<&AtomicBool>,
        advance: &mut dyn FnMut(u64),
    ) -> MigrationResult<()> {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(MigrationError::Cancelled);
        }
        let Some(name) = file.path.file_name() else {
            return Err(MigrationError::Message("missing file name".into()));
        };
        let dest = dest_dir.join(name);
        let mut entry = MovedFile {
            source: file.path.clone(),
            target: dest.clone(),
            backup: None,
        };

        match fs::symlink_metadata(long_path(&dest)) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(MigrationError::Message(format!(
                        "destination is not a regular file: {}",
                        dest.display()
                    )));
                }
                let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
                let backup = dest_dir.join(format!(".lilt-migrate-backup-{}-{seq}", std::process::id()));
                // Ensure backup filename is uniquely reservable.
                drop(
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(long_path(&backup))?,
                );
                fs::remove_file(long_path(&backup))?;
                fs::rename(long_path(&dest), long_path(&backup))?;
                entry.backup = Some(backup);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }

        if let Err(err) = self.move_cache_file(file, dest_dir, cancel, advance) {
            if let Some(backup) = &entry.backup {
                let _ = fs::rename(long_path(backup), long_path(&dest));
            }
            return Err(err);
        }
        self.files.push(entry);
        Ok(())
    }

    fn move_cache_file(
        &self,
        file: &MigrationFile,
        dest_dir: &Path,
        cancel: Option<&AtomicBool>,
        advance: &mut dyn FnMut(u64),
    ) -> MigrationResult<()> {
        let Some(name) = file.path.file_name() else {
            return Err(MigrationError::Message("missing file name".into()));
        };
        let dest = dest_dir.join(name);
        let rename_res = match self.rename_fn {
            Some(f) => f(&file.path, &dest),
            None => fs::rename(long_path(&file.path), long_path(&dest)),
        };
        match rename_res {
            Ok(()) => {
                advance(file.size);
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(MigrationError::SourceMissing(file.path.clone()));
            }
            Err(_) => {}
        }

        copy_file_to_dir(file, dest_dir, cancel, advance)?;
        if let Err(remove_err) = fs::remove_file(long_path(&file.path)) {
            let _ = fs::remove_file(long_path(&dest));
            return Err(remove_err.into());
        }
        Ok(())
    }

    /// Restores all moved files and any pre-existing destination backups.
    pub fn rollback(&mut self) -> io::Result<()> {
        let mut first_err: Option<io::Error> = None;
        for entry in self.files.iter().rev() {
            let res = (|| -> io::Result<()> {
                let meta = fs::metadata(long_path(&entry.target))?;
                let file = MigrationFile {
                    path: entry.target.clone(),
                    size: meta.len(),
                    modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                };
                let Some(src_dir) = entry.source.parent() else {
                    return Err(io::Error::other("missing source parent"));
                };
                self.move_cache_file(&file, src_dir, None, &mut |_| {})
                    .map_err(|e| io::Error::other(e.to_string()))?;
                if let Some(backup) = &entry.backup {
                    replace_file(backup, &entry.target)?;
                }
                Ok(())
            })();
            if let Err(e) = res {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        self.files.clear();
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Removes destination backups and abandoned `.part` files, then prunes empty cache directories.
    pub fn commit(&mut self) -> io::Result<()> {
        let mut first_err: Option<io::Error> = None;
        for entry in &self.files {
            if let Some(backup) = &entry.backup {
                if let Err(e) = fs::remove_file(long_path(backup)) {
                    if e.kind() != io::ErrorKind::NotFound && first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        if let Some(source) = &self.source_dir {
            for sub in [
                COVERS_SUBDIR,
                LYRICS_SUBDIR,
                PLAYLISTS_SUBDIR,
                PURCHASED_SUBDIR,
                HOME_SUBDIR,
                "",
            ] {
                let dir = if sub.is_empty() {
                    source.clone()
                } else {
                    source.join(sub)
                };
                if let Ok(entries) = fs::read_dir(long_path(&dir)) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.extension().and_then(|s| s.to_str()) == Some("part")
                            && entry.file_type().is_ok_and(|ft| ft.is_file())
                        {
                            if let Err(e) = fs::remove_file(long_path(&p)) {
                                if e.kind() != io::ErrorKind::NotFound && first_err.is_none() {
                                    first_err = Some(e);
                                }
                            }
                        }
                    }
                }
                let _ = fs::remove_dir(long_path(&dir));
            }
            if let Some(parent) = source.parent() {
                if parent.file_name().and_then(|n| n.to_str()) == Some("Lilt") {
                    let _ = fs::remove_dir(long_path(parent));
                }
            }
        }
        self.files.clear();
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Cache {
    /// Moves complete cache entries to `target`, rolling back automatically on failure.
    pub fn move_to(
        self: &Arc<Self>,
        target: &Arc<Self>,
        cancel: Option<&AtomicBool>,
        progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> MigrationResult<CacheMove> {
        self.move_to_with_rename(target, cancel, progress, None)
    }

    pub fn move_to_with_rename(
        self: &Arc<Self>,
        target: &Arc<Self>,
        cancel: Option<&AtomicBool>,
        progress: Option<&mut dyn FnMut(u64, u64)>,
        rename_fn: Option<fn(&Path, &Path) -> io::Result<()>>,
    ) -> MigrationResult<CacheMove> {
        let mut source_opt = Some(self.directory().to_path_buf());
        if let (Ok(a), Ok(b)) = (abs_path(self.directory()), abs_path(target.directory())) {
            if same_directory(&a, &b) || same_existing_dir(&a, &b) {
                source_opt = None;
            }
        }
        let mut mv = CacheMove::new(source_opt, rename_fn);
        if let Err(e) = self.transfer_to(target, cancel, progress, Some(&mut mv)) {
            let _ = mv.rollback();
            return Err(e);
        }
        Ok(mv)
    }
}
