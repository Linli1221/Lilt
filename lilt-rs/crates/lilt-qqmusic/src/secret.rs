//! Windows Credential Manager + AES-256-GCM encrypted session file persistence,
//! bit-compatible with Go v0.7.0 (`mygo.Secrets` + `qqmusic-session.d/<sha256>`).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use parking_lot::Mutex;
use rand::RngCore;
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const DEFAULT_SERVICE_NAME: &str = "dev.amamiya.qqmusic";
pub const QQ_SESSION_SECRET: &str = "qqmusic-session";
pub const MAX_SECRET_SIZE: usize = 2560;
pub const SESSION_FILE_PREFIX: &[u8] = b"lilt-encrypted-session-v1:";
pub const SESSION_FILE_KEY_LEN: usize = 32;
pub const SESSION_FILE_DIR: &str = "qqmusic-session.d";
pub const MAX_SESSION_SIZE: usize = 64 << 10;
const GCM_NONCE_LEN: usize = 12;
const GCM_TAG_LEN: usize = 16;
const GCM_OVERHEAD: usize = GCM_NONCE_LEN + GCM_TAG_LEN;

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("credential not found")]
    NotFound,
    #[error("session exceeds credential store limit")]
    SessionTooLarge,
    #[error("invalid encrypted session reference")]
    InvalidReference,
    #[error("encrypted session file is missing")]
    MissingEncryptedFile,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("crypto error")]
    Crypto,
    #[error("credential manager error: {0}")]
    Platform(String),
}

pub trait SessionSecrets: Send + Sync {
    fn get(&self, key: &str) -> Result<Vec<u8>, SecretError>;
    fn set(&self, key: &str, value: &[u8]) -> Result<(), SecretError>;
    fn delete(&self, key: &str) -> Result<(), SecretError>;
}

/// In-memory credential store for deterministic offline unit tests.
#[derive(Debug, Default)]
pub struct MemorySecrets {
    entries: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemorySecrets {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SessionSecrets for MemorySecrets {
    fn get(&self, key: &str) -> Result<Vec<u8>, SecretError> {
        self.entries
            .lock()
            .get(key)
            .cloned()
            .ok_or(SecretError::NotFound)
    }

    fn set(&self, key: &str, value: &[u8]) -> Result<(), SecretError> {
        if value.len() > MAX_SECRET_SIZE {
            return Err(SecretError::SessionTooLarge);
        }
        self.entries.lock().insert(key.to_string(), value.to_vec());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.entries.lock().remove(key);
        Ok(())
    }
}

/// Windows Credential Manager store matching `mygo.Secrets` (`target = "<service>/<account>"`,
/// `CRED_TYPE_GENERIC`, `CRED_PERSIST_ENTERPRISE`, `UserName = account`).
#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
pub struct WindowsCredentialStore {
    service: String,
}

#[cfg(target_os = "windows")]
impl Default for WindowsCredentialStore {
    fn default() -> Self {
        Self::new(DEFAULT_SERVICE_NAME)
    }
}

#[cfg(target_os = "windows")]
impl WindowsCredentialStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn target(&self, account: &str) -> Vec<u16> {
        to_wide(&format!("{}/{}", self.service, account))
    }
}

#[cfg(target_os = "windows")]
impl SessionSecrets for WindowsCredentialStore {
    fn get(&self, key: &str) -> Result<Vec<u8>, SecretError> {
        use windows::core::PCWSTR;
        use windows::Win32::Security::Credentials::{
            CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
        };

        let target = self.target(key);
        let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
        let res = unsafe {
            CredReadW(
                PCWSTR(target.as_ptr()),
                CRED_TYPE_GENERIC,
                Some(0),
                &mut cred_ptr,
            )
        };
        if let Err(err) = res {
            // ERROR_NOT_FOUND = 1168 (HRESULT 0x80070490)
            if err.code().0 as u32 & 0xffff == 1168 {
                return Err(SecretError::NotFound);
            }
            return Err(SecretError::Platform(format!("read: {err}")));
        }
        let out = unsafe {
            let cred = &*cred_ptr;
            if cred.CredentialBlobSize == 0 || cred.CredentialBlob.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(
                    cred.CredentialBlob as *const u8,
                    cred.CredentialBlobSize as usize,
                )
                .to_vec()
            }
        };
        unsafe { CredFree(cred_ptr.cast()) };
        Ok(out)
    }

    fn set(&self, key: &str, value: &[u8]) -> Result<(), SecretError> {
        use windows::core::PWSTR;
        use windows::Win32::Security::Credentials::{
            CredWriteW, CREDENTIALW, CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC,
        };

        if value.len() > MAX_SECRET_SIZE {
            return Err(SecretError::SessionTooLarge);
        }
        let mut target = self.target(key);
        let mut user = to_wide(key);
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            Persist: CRED_PERSIST_ENTERPRISE,
            UserName: PWSTR(user.as_mut_ptr()),
            CredentialBlobSize: value.len() as u32,
            CredentialBlob: if value.is_empty() {
                std::ptr::null_mut()
            } else {
                value.as_ptr() as *mut u8
            },
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }
            .map_err(|err| SecretError::Platform(format!("write: {err}")))
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        use windows::core::PCWSTR;
        use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};

        let target = self.target(key);
        match unsafe { CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, Some(0)) } {
            Ok(()) => Ok(()),
            Err(err) if (err.code().0 as u32 & 0xffff) == 1168 => Ok(()),
            Err(err) => Err(SecretError::Platform(format!("delete: {err}"))),
        }
    }
}

#[cfg(target_os = "windows")]
fn to_wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn default_secret_dir() -> Result<PathBuf, SecretError> {
    let paths = lilt_core::AppPaths::resolve()
        .map_err(|e| SecretError::Platform(e.to_string()))?;
    Ok(paths.user_data_dir.join(SESSION_FILE_DIR))
}

pub fn session_file_key(entry: &[u8]) -> Result<Option<[u8; SESSION_FILE_KEY_LEN]>, SecretError> {
    let Some(raw) = entry.strip_prefix(SESSION_FILE_PREFIX) else {
        return Ok(None);
    };
    let key: [u8; SESSION_FILE_KEY_LEN] = raw
        .try_into()
        .map_err(|_| SecretError::InvalidReference)?;
    Ok(Some(key))
}

pub fn session_file_path(dir: &Path, key: &[u8; SESSION_FILE_KEY_LEN]) -> PathBuf {
    let digest = Sha256::digest(key);
    dir.join(hex::encode(digest))
}

pub fn seal_session_ciphertext(key: &[u8; SESSION_FILE_KEY_LEN], plaintext: &[u8]) -> Result<Vec<u8>, SecretError> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SecretError::Crypto)?;
    let mut nonce_bytes = [0u8; GCM_NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| SecretError::Crypto)?;
    let mut out = Vec::with_capacity(GCM_NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn open_session_ciphertext(key: &[u8; SESSION_FILE_KEY_LEN], data: &[u8]) -> Result<Vec<u8>, SecretError> {
    if data.len() < GCM_OVERHEAD {
        return Err(SecretError::Crypto);
    }
    let (nonce_bytes, ct) = data.split_at(GCM_NONCE_LEN);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SecretError::Crypto)?;
    let nonce = Nonce::from_slice(nonce_bytes);
    cipher.decrypt(nonce, ct).map_err(|_| SecretError::Crypto)
}

pub fn read_session_secret(
    store: &dyn SessionSecrets,
    secret_dir: &dyn Fn() -> Result<PathBuf, SecretError>,
) -> Result<Vec<u8>, SecretError> {
    let entry = store.get(QQ_SESSION_SECRET)?;
    let Some(key) = session_file_key(&entry)? else {
        return Ok(entry);
    };
    let dir = secret_dir()?;
    let path = long_fs_path(&session_file_path(&dir, &key))?;
    let file = match OpenOptions::new().read(true).open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(SecretError::MissingEncryptedFile);
        }
        Err(e) => return Err(SecretError::Io(e)),
    };
    let limit = MAX_SESSION_SIZE + GCM_OVERHEAD;
    let mut buf = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut buf)?;
    if buf.len() > limit {
        return Err(SecretError::SessionTooLarge);
    }
    open_session_ciphertext(&key, &buf)
}

pub fn write_session_secret(
    store: &dyn SessionSecrets,
    secret_dir: &dyn Fn() -> Result<PathBuf, SecretError>,
    data: &[u8],
) -> Result<(), SecretError> {
    if data.len() > MAX_SESSION_SIZE {
        return Err(SecretError::SessionTooLarge);
    }
    let prior = match store.get(QQ_SESSION_SECRET) {
        Ok(v) => Some(v),
        Err(SecretError::NotFound) => None,
        Err(e) => return Err(e),
    };

    let mut new_file_path: Option<PathBuf> = None;
    let entry: Vec<u8> = if data.len() > MAX_SECRET_SIZE {
        let mut key = [0u8; SESSION_FILE_KEY_LEN];
        rand::rng().fill_bytes(&mut key);
        let dir = secret_dir()?;
        let path = session_file_path(&dir, &key);
        let ciphertext = seal_session_ciphertext(&key, data)?;
        write_session_file(&path, &ciphertext)?;
        new_file_path = Some(path);
        let mut ref_entry = Vec::with_capacity(SESSION_FILE_PREFIX.len() + SESSION_FILE_KEY_LEN);
        ref_entry.extend_from_slice(SESSION_FILE_PREFIX);
        ref_entry.extend_from_slice(&key);
        ref_entry
    } else {
        data.to_vec()
    };

    // Publish the new key only after the ciphertext is durable.
    if let Err(err) = store.set(QQ_SESSION_SECRET, &entry) {
        if let Some(ref p) = new_file_path {
            if let Ok(lp) = long_fs_path(p) {
                let _ = fs::remove_file(lp);
            }
        }
        return Err(err);
    }
    if let Some(old_entry) = prior {
        remove_session_file(&old_entry, secret_dir);
    }
    Ok(())
}

pub fn delete_session_secret(
    store: &dyn SessionSecrets,
    secret_dir: &dyn Fn() -> Result<PathBuf, SecretError>,
) -> Result<(), SecretError> {
    let entry = store.get(QQ_SESSION_SECRET).ok();
    store.delete(QQ_SESSION_SECRET)?;
    if let Some(old_entry) = entry {
        remove_session_file(&old_entry, secret_dir);
    }
    Ok(())
}

fn remove_session_file(entry: &[u8], secret_dir: &dyn Fn() -> Result<PathBuf, SecretError>) {
    if let Ok(Some(key)) = session_file_key(entry) {
        if let Ok(dir) = secret_dir() {
            let p = session_file_path(&dir, &key);
            if let Ok(lp) = long_fs_path(&p) {
                let _ = fs::remove_file(lp);
            }
        }
    }
}

pub fn write_session_file(path: &Path, ciphertext: &[u8]) -> Result<(), SecretError> {
    let dir = path
        .parent()
        .ok_or_else(|| SecretError::Io(std::io::Error::other("missing parent directory")))?;
    prepare_session_directory(dir)?;
    let tmp_name = format!(".session-{}", random_hex_suffix());
    let tmp_path = dir.join(tmp_name);
    let tmp_long = long_fs_path(&tmp_path)?;

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_long)?;
        f.write_all(ciphertext)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_long);
        return Err(SecretError::Io(e));
    }

    if let Err(e) = durable_session_rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_long);
        return Err(SecretError::Io(e));
    }
    Ok(())
}

fn random_hex_suffix() -> String {
    let mut b = [0u8; 8];
    rand::rng().fill_bytes(&mut b);
    hex::encode(b)
}

pub fn prepare_session_directory(dir: &Path) -> Result<(), SecretError> {
    let long_dir = long_fs_path(dir)?;
    match fs::metadata(&long_dir) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => {
            return Err(SecretError::Platform(
                "qqmusic: session directory is not a directory".into(),
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(SecretError::Io(e)),
    }

    let Some(parent) = dir.parent() else {
        return Err(SecretError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "root directory missing",
        )));
    };
    if parent == dir {
        return Err(SecretError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "root directory missing",
        )));
    }
    prepare_session_directory(parent)?;

    let tmp_dir = parent.join(format!(".session-dir-{}", random_hex_suffix()));
    let tmp_long = long_fs_path(&tmp_dir)?;
    fs::create_dir(&tmp_long)?;
    if let Err(err) = durable_session_rename(&tmp_dir, dir) {
        let _ = fs::remove_dir(&tmp_long);
        if let Ok(meta) = fs::metadata(&long_dir) {
            if meta.is_dir() {
                return Ok(());
            }
        }
        return Err(SecretError::Io(err));
    }
    Ok(())
}

/// Converts a path to a Windows `\\?\` or `\\?\UNC\` extended-length path with lexical cleaning,
/// matching Go's `sessionRenamePath`.
pub fn session_rename_path(path: &Path) -> std::io::Result<String> {
    let raw = path.to_string_lossy().replace('/', r"\");
    if raw.starts_with(r"\\?\") || raw.starts_with(r"\\.\") || raw.starts_with(r"\??\") {
        return Ok(raw);
    }
    let abs = if Path::new(&raw).is_absolute() {
        PathBuf::from(&raw)
    } else {
        std::env::current_dir()?.join(&raw)
    };
    let cleaned = lexical_clean(&abs);
    let cleaned_str = cleaned.to_string_lossy();
    if let Some(share) = cleaned_str.strip_prefix(r"\\") {
        Ok(format!(r"\\?\UNC\{share}"))
    } else {
        Ok(format!(r"\\?\{cleaned_str}"))
    }
}

fn long_fs_path(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        Ok(PathBuf::from(session_rename_path(path)?))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(path.to_path_buf())
    }
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => parts.push(comp),
            },
            Component::Prefix(p) => {
                if let Prefix::UNC(server, share) = p.kind() {
                    let _ = (server, share);
                }
                parts.push(comp);
            }
            _ => parts.push(comp),
        }
    }
    parts.iter().collect()
}

#[cfg(target_os = "windows")]
pub fn durable_session_rename(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};

    let src = to_wide(&session_rename_path(from)?);
    let dst = to_wide(&session_rename_path(to)?);
    unsafe { MoveFileExW(PCWSTR(src.as_ptr()), PCWSTR(dst.as_ptr()), MOVEFILE_WRITE_THROUGH) }
        .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
}

#[cfg(not(target_os = "windows"))]
pub fn durable_session_rename(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

/// Shared trait-object handle helper for default platform secret storage.
pub fn default_secret_store() -> Arc<dyn SessionSecrets> {
    #[cfg(target_os = "windows")]
    {
        Arc::new(WindowsCredentialStore::default())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Arc::new(MemorySecrets::default())
    }
}
