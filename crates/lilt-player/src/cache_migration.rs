use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

use lilt_core::atomic::long_path;
use lilt_core::cache::CachedLyrics;
use lilt_core::StreamInfo;

use crate::cache::{
    replace_file, Cache, COVERS_SUBDIR, COVER_EXT, HOME_SUBDIR, HOME_EXT, LYRICS_SUBDIR, LYRIC_EXT,
    PLAYLISTS_SUBDIR, PLAYLIST_EXT, PURCHASED_SUBDIR, PURCHASED_EXT,
};
use crate::cache_move::CacheMove;

static MIGRATE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub(crate) struct MigrationFile {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

#[derive(Debug, Clone)]
struct MigrationSong {
    audio: MigrationFile,
    meta: MigrationFile,
}

#[derive(Debug, Clone)]
struct MigrationAsset {
    subdir: &'static str,
    file: MigrationFile,
}

#[derive(Debug)]
pub enum MigrationError {
    Cancelled,
    SourceMissing(PathBuf),
    Io(io::Error),
    Message(String),
}

impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("cache migration cancelled"),
            Self::SourceMissing(p) => write!(f, "migration source disappeared: {}", p.display()),
            Self::Io(e) => e.fmt(f),
            Self::Message(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for MigrationError {}

impl From<io::Error> for MigrationError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub type MigrationResult<T> = std::result::Result<T, MigrationError>;

/// Cleanup handle returned after copying cache entries; calling `cleanup()` removes
/// only the entries that were successfully copied.
pub struct CopyCleanup {
    source: ArcCache,
    copied_songs: Vec<MigrationSong>,
    copied_assets: Vec<MigrationAsset>,
    cleaned: bool,
}

type ArcCache = std::sync::Arc<Cache>;

impl CopyCleanup {
    pub fn cleanup(&mut self) -> io::Result<()> {
        if self.cleaned {
            return Ok(());
        }
        self.cleaned = true;
        self.source.wait();
        let mut first_err: Option<io::Error> = None;

        for song in &self.copied_songs {
            if let Err(e) = fs::remove_file(long_path(&song.audio.path)) {
                if e.kind() != io::ErrorKind::NotFound {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                    continue;
                }
            }
            if let Err(e) = fs::remove_file(long_path(&song.meta.path)) {
                if e.kind() != io::ErrorKind::NotFound && first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        for asset in &self.copied_assets {
            if let Err(e) = fs::remove_file(long_path(&asset.file.path)) {
                if e.kind() != io::ErrorKind::NotFound && first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }

        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl Cache {
    /// Copies complete songs, covers, lyrics, playlists, purchased, and home caches to `target`.
    pub fn copy_to(
        self: &ArcCache,
        target: &ArcCache,
        cancel: Option<&AtomicBool>,
        progress: Option<&mut dyn FnMut(u64, u64)>,
    ) -> MigrationResult<CopyCleanup> {
        let (cleanup, _) = self.transfer_to(target, cancel, progress, None)?;
        Ok(cleanup)
    }

    pub(crate) fn transfer_to(
        self: &ArcCache,
        target: &ArcCache,
        cancel: Option<&AtomicBool>,
        mut progress: Option<&mut dyn FnMut(u64, u64)>,
        mut move_tx: Option<&mut CacheMove>,
    ) -> MigrationResult<(CopyCleanup, u64)> {
        let check_cancel = || -> MigrationResult<()> {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                Err(MigrationError::Cancelled)
            } else {
                Ok(())
            }
        };

        check_cancel()?;
        self.wait();
        target.wait();

        let source_dir = abs_path(self.directory())?;
        let target_dir = abs_path(target.directory())?;

        if same_directory(&source_dir, &target_dir) {
            return Ok((
                CopyCleanup {
                    source: ArcCache::clone(self),
                    copied_songs: Vec::new(),
                    copied_assets: Vec::new(),
                    cleaned: false,
                },
                0,
            ));
        }

        fs::create_dir_all(long_path(&target_dir))?;
        if !source_dir.exists() {
            return Ok((
                CopyCleanup {
                    source: ArcCache::clone(self),
                    copied_songs: Vec::new(),
                    copied_assets: Vec::new(),
                    cleaned: false,
                },
                0,
            ));
        }

        if same_existing_dir(&source_dir, &target_dir) {
            return Ok((
                CopyCleanup {
                    source: ArcCache::clone(self),
                    copied_songs: Vec::new(),
                    copied_assets: Vec::new(),
                    cleaned: false,
                },
                0,
            ));
        }

        let mut songs = Vec::new();
        let mut total = 0u64;

        for entry in fs::read_dir(long_path(&source_dir))? {
            check_cancel()?;
            let entry = entry?;
            let path = entry.path();
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            if ext != "mp3" && ext != "flac" {
                continue;
            }
            let Ok(info) = entry.metadata() else {
                continue;
            };
            if !info.is_file() {
                continue;
            }
            let meta_path = path.with_extension("json");
            let Ok(meta_bytes) = fs::read(long_path(&meta_path)) else {
                continue;
            };
            let Ok(st) = serde_json::from_slice::<StreamInfo>(&meta_bytes) else {
                continue;
            };
            if st.size <= 0
                || st.size as u64 != info.len()
                || st.format != ext
                || !Cache::keepable(&st.level, &st.format)
            {
                continue;
            }
            let Ok(meta_info) = fs::metadata(long_path(&meta_path)) else {
                continue;
            };

            let song = MigrationSong {
                audio: MigrationFile {
                    path,
                    size: info.len(),
                    modified: info.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                },
                meta: MigrationFile {
                    path: meta_path,
                    size: meta_info.len(),
                    modified: meta_info.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                },
            };
            total += song.audio.size + song.meta.size;
            songs.push(song);
        }

        let mut assets = Vec::new();
        for (subdir, ext, validate_lyrics) in [
            (COVERS_SUBDIR, COVER_EXT, false),
            (LYRICS_SUBDIR, LYRIC_EXT, true),
            (PLAYLISTS_SUBDIR, PLAYLIST_EXT, false),
            (PURCHASED_SUBDIR, PURCHASED_EXT, false),
            (HOME_SUBDIR, HOME_EXT, false),
        ] {
            let (found, bytes) =
                collect_migration_assets(&source_dir.join(subdir), subdir, ext, validate_lyrics)?;
            total += bytes;
            assets.extend(found);
        }

        let mut done = 0u64;
        if let Some(cb) = progress.as_deref_mut() {
            cb(0, total);
        }

        let mut copied_songs = Vec::new();
        for song in songs {
            let mut complete = true;
            for file in [&song.audio, &song.meta] {
                check_cancel()?;
                let res = transfer_file(
                    file,
                    &target_dir,
                    cancel,
                    &mut |n| {
                        done += n;
                        if let Some(cb) = progress.as_deref_mut() {
                            cb(done, total);
                        }
                    },
                    move_tx.as_deref_mut(),
                );
                match res {
                    Ok(()) => {}
                    Err(MigrationError::SourceMissing(_)) if move_tx.is_none() => {
                        done += file.size;
                        if let Some(cb) = progress.as_deref_mut() {
                            cb(done, total);
                        }
                        complete = false;
                    }
                    Err(e) => return Err(e),
                }
            }
            if complete {
                copied_songs.push(song);
            }
        }

        let mut copied_assets = Vec::new();
        for asset in assets {
            check_cancel()?;
            let dest_dir = target_dir.join(asset.subdir);
            fs::create_dir_all(long_path(&dest_dir))?;
            let res = transfer_file(
                &asset.file,
                &dest_dir,
                cancel,
                &mut |n| {
                    done += n;
                    if let Some(cb) = progress.as_deref_mut() {
                        cb(done, total);
                    }
                },
                move_tx.as_deref_mut(),
            );
            match res {
                Ok(()) => copied_assets.push(asset),
                Err(MigrationError::SourceMissing(_)) if move_tx.is_none() => {
                    done += asset.file.size;
                    if let Some(cb) = progress.as_deref_mut() {
                        cb(done, total);
                    }
                }
                Err(e) => return Err(e),
            }
        }

        check_cancel()?;
        Ok((
            CopyCleanup {
                source: ArcCache::clone(self),
                copied_songs,
                copied_assets,
                cleaned: false,
            },
            total,
        ))
    }
}

fn transfer_file(
    file: &MigrationFile,
    dest_dir: &Path,
    cancel: Option<&AtomicBool>,
    advance: &mut dyn FnMut(u64),
    move_tx: Option<&mut CacheMove>,
) -> MigrationResult<()> {
    if let Some(tx) = move_tx {
        tx.move_file(file, dest_dir, cancel, advance)
    } else {
        copy_file_to_dir(file, dest_dir, cancel, advance)
    }
}

pub(crate) fn copy_file_to_dir(
    file: &MigrationFile,
    dir: &Path,
    cancel: Option<&AtomicBool>,
    advance: &mut dyn FnMut(u64),
) -> MigrationResult<()> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(MigrationError::Cancelled);
    }
    let mut source = match File::open(long_path(&file.path)) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(MigrationError::SourceMissing(file.path.clone()));
        }
        Err(e) => return Err(e.into()),
    };

    let seq = MIGRATE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".lilt-migrate-{}-{seq}.tmp", std::process::id()));
    let mut temp = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(long_path(&tmp_path))?;

    let copy_res = (|| -> MigrationResult<()> {
        let mut buf = [0u8; 64 * 1024];
        let mut copied = 0u64;
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(MigrationError::Cancelled);
            }
            let n = source.read(&mut buf)?;
            if n == 0 {
                break;
            }
            temp.write_all(&buf[..n])?;
            copied += n as u64;
            advance(n as u64);
        }
        if copied != file.size {
            return Err(MigrationError::Message(format!(
                "copied {copied} bytes, expected {}",
                file.size
            )));
        }
        temp.set_modified(file.modified)?;
        temp.sync_all()?;
        Ok(())
    })();

    drop(temp);
    if let Err(e) = copy_res {
        let _ = fs::remove_file(long_path(&tmp_path));
        return Err(e);
    }

    let Some(name) = file.path.file_name() else {
        let _ = fs::remove_file(long_path(&tmp_path));
        return Err(MigrationError::Message("missing source file name".into()));
    };
    let dest_path = dir.join(name);
    if let Err(e) = replace_file(&tmp_path, &dest_path) {
        let _ = fs::remove_file(long_path(&tmp_path));
        return Err(e.into());
    }
    Ok(())
}

fn collect_migration_assets(
    dir: &Path,
    subdir: &'static str,
    want_ext: &str,
    validate_lyrics: bool,
) -> MigrationResult<(Vec<MigrationAsset>, u64)> {
    let entries = match fs::read_dir(long_path(dir)) {
        Ok(it) => it,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(e.into()),
    };

    let want_trimmed = want_ext.trim_start_matches('.');
    let mut out = Vec::new();
    let mut total = 0u64;

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some(want_trimmed) {
            continue;
        }
        let Ok(info) = entry.metadata() else {
            continue;
        };
        if !info.is_file() || info.len() == 0 {
            continue;
        }
        if validate_lyrics {
            let Ok(bytes) = fs::read(long_path(&path)) else {
                continue;
            };
            if serde_json::from_slice::<CachedLyrics>(&bytes).is_err() {
                continue;
            }
        }
        total += info.len();
        out.push(MigrationAsset {
            subdir,
            file: MigrationFile {
                path,
                size: info.len(),
                modified: info.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            },
        });
    }
    Ok((out, total))
}

pub(crate) fn abs_path(p: &Path) -> io::Result<PathBuf> {
    if p.is_absolute() {
        Ok(clean_lexical(p))
    } else {
        Ok(clean_lexical(&std::env::current_dir()?.join(p)))
    }
}

fn clean_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

pub fn same_directory(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        if a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) {
            return true;
        }
    }
    false
}

pub fn same_existing_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(long_path(a)), fs::canonicalize(long_path(b))) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}
