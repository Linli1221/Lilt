use std::path::Path;
use std::sync::Arc;

use lilt_qqmusic::error::SessionError;
use lilt_qqmusic::secret::{
    delete_session_secret, read_session_secret, session_rename_path, write_session_secret,
    MemorySecrets, SecretError, SessionSecrets, MAX_SECRET_SIZE, SESSION_FILE_DIR,
};
use lilt_qqmusic::{ClientConfig, QqError, QqMusicClient};
use tempfile::tempdir;

#[test]
fn test_session_rename_path() {
    let cases = [
        (r"C:/data/dir/../session", r"\\?\C:\data\session"),
        (
            r"\\server\share\data\session",
            r"\\?\UNC\server\share\data\session",
        ),
        (
            r"\\?\UNC\server\share\data\session",
            r"\\?\UNC\server\share\data\session",
        ),
    ];
    for (input, want) in cases {
        let got = session_rename_path(Path::new(input)).unwrap();
        assert_eq!(got, want, "input={input}");
    }
}

#[test]
fn test_windows_session_secret_long_path() {
    let tmp = tempdir().unwrap();
    let dir = tmp
        .path()
        .join("a".repeat(125))
        .join("b".repeat(125))
        .join(SESSION_FILE_DIR);
    assert!(
        dir.to_string_lossy().len() > 260,
        "test session directory must exceed MAX_PATH"
    );

    let store = MemorySecrets::new();
    let payload = vec![b'x'; MAX_SECRET_SIZE + 1];
    let dir_clone = dir.clone();
    write_session_secret(&store, &|| Ok(dir_clone.clone()), &payload).unwrap();

    // Verify Credential Manager entry holds the v1 reference prefix + 32-byte key.
    let raw_entry = store.get("qqmusic-session").unwrap();
    assert!(raw_entry.starts_with(b"lilt-encrypted-session-v1:"));
    assert_eq!(raw_entry.len(), b"lilt-encrypted-session-v1:".len() + 32);

    let got = read_session_secret(&store, &|| Ok(dir.clone())).unwrap();
    assert_eq!(got, payload);

    // Deleting cleans up both the secret entry and the encrypted file on disk.
    delete_session_secret(&store, &|| Ok(dir.clone())).unwrap();
    assert!(matches!(
        store.get("qqmusic-session"),
        Err(SecretError::NotFound)
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn test_windows_credential_store_roundtrip() {
    use lilt_qqmusic::auth_device::random_hex;
    use lilt_qqmusic::WindowsCredentialStore;

    let service = format!("dev.amamiya.qqmusic.rust-test.{}", random_hex(8));
    let store = WindowsCredentialStore::new(service);
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("user-data").join(SESSION_FILE_DIR);

    struct Cleanup(WindowsCredentialStore, std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let dir = self.1.clone();
            let _ = delete_session_secret(&self.0, &|| Ok(dir.clone()));
        }
    }
    let _cleanup = Cleanup(store.clone(), dir.clone());

    assert!(matches!(
        store.get("qqmusic-session"),
        Err(SecretError::NotFound)
    ));

    // Exact MAX_SECRET_SIZE succeeds; MAX_SECRET_SIZE + 1 is rejected by raw CredWriteW wrapper.
    let max_buf = vec![b'x'; MAX_SECRET_SIZE];
    store.set("qqmusic-session", &max_buf).unwrap();
    assert_eq!(store.get("qqmusic-session").unwrap(), max_buf);

    let over_buf = vec![b'x'; MAX_SECRET_SIZE + 1];
    assert!(matches!(
        store.set("qqmusic-session", &over_buf),
        Err(SecretError::SessionTooLarge)
    ));

    // Full write_session_secret + read_session_secret roundtrip using AES-GCM file persistence.
    let large_session = format!(
        r#"{{"musicid":"10001","musickey":"test-key","loginType":2,"access_token":"{}"}}"#,
        "tok".repeat(MAX_SECRET_SIZE / 2)
    );
    write_session_secret(&store, &|| Ok(dir.clone()), large_session.as_bytes()).unwrap();
    let restored = read_session_secret(&store, &|| Ok(dir.clone())).unwrap();
    assert_eq!(restored, large_session.as_bytes());
}

#[derive(Debug)]
struct FailingSecrets;

impl SessionSecrets for FailingSecrets {
    fn get(&self, _key: &str) -> Result<Vec<u8>, SecretError> {
        Err(SecretError::Platform("private-storage-value".into()))
    }
    fn set(&self, _key: &str, _value: &[u8]) -> Result<(), SecretError> {
        unreachable!()
    }
    fn delete(&self, _key: &str) -> Result<(), SecretError> {
        unreachable!()
    }
}

#[tokio::test]
async fn test_restore_session_failure_classification() {
    let tmp = tempdir().unwrap();

    // 1. NotFound -> Ok(false), no error
    let c_empty = QqMusicClient::with_config(ClientConfig::for_mock_server(
        "http://127.0.0.1:1",
        tmp.path().to_path_buf(),
    ));
    assert!(!c_empty.restore_session().await.unwrap());

    // 2. Storage error -> needs_reload, message redacted
    let mut cfg_fail = ClientConfig::for_mock_server("http://127.0.0.1:1", tmp.path().to_path_buf());
    cfg_fail.secrets = Arc::new(FailingSecrets);
    let c_fail = QqMusicClient::with_config(cfg_fail);
    let err = c_fail.restore_session().await.unwrap_err();
    assert!(err.session_needs_reload());
    assert!(!err.session_needs_login());
    assert!(!err.to_string().contains("private-"));

    // 3. Invalid JSON / expired without refresh / unsupported family -> needs_login
    for bad_json in [
        "",
        r#"{"musickey":"private-key""#,
        r#"{"musicid":"10001","musickey":"private-key","loginType":2,"musickeyCreateTime":1,"keyExpiresIn":1}"#,
        r#"{"musicid":"10001","musickey":"private-key","loginType":3,"refresh_token":"private-token"}"#,
    ] {
        let store = Arc::new(MemorySecrets::new());
        store.set("qqmusic-session", bad_json.as_bytes()).unwrap();
        let mut cfg = ClientConfig::for_mock_server("http://127.0.0.1:1", tmp.path().to_path_buf());
        cfg.secrets = store;
        let client = QqMusicClient::with_config(cfg);
        let err = client.restore_session().await.unwrap_err();
        assert!(matches!(err, QqError::Session(SessionError { .. })));
        assert!(err.session_needs_login(), "payload={bad_json}");
        assert!(!err.session_needs_reload());
        assert!(!err.to_string().contains("private-"));
        assert_eq!(client.session_snapshot().music_key, "");
    }
}
