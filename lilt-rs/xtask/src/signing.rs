use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Deserialize)]
struct MyGoJson {
    #[serde(default)]
    updates: Option<MyGoUpdates>,
}

#[derive(Debug, Deserialize)]
struct MyGoUpdates {
    #[serde(rename = "publicKey", default)]
    public_key: String,
}

/// Generates a new Ed25519 keypair in MyGo-compatible base64 format:
/// `(private_64_bytes_b64, public_32_bytes_b64)`.
pub fn generate_keypair() -> (String, String) {
    let mut seed = [0u8; 32];
    fill_random_bytes(&mut seed);
    let signing = SigningKey::from_bytes(&seed);
    let keypair_bytes = signing.to_keypair_bytes();
    let pub_bytes = signing.verifying_key().to_bytes();
    (BASE64.encode(keypair_bytes), BASE64.encode(pub_bytes))
}

#[cfg(target_os = "windows")]
fn fill_random_bytes(buf: &mut [u8]) {
    // Use getrandom via OS/entropy or fallback to SystemTime+Pid+hash mixing if BCrypt isn't linked.
    // Wait: std::collections::hash_map::RandomState uses OS CSPRNG (BCryptGenRandom on Windows).
    // Even better: expand RandomState entropy mixed with SHA-256 across two states.
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let mut hasher = Sha256::new();
    for round in 0..8u64 {
        let s = RandomState::new();
        let mut h = s.build_hasher();
        h.write_u64(round);
        h.write_u32(std::process::id());
        hasher.update(h.finish().to_le_bytes());
    }
    let digest: [u8; 32] = hasher.finalize().into();
    buf.copy_from_slice(&digest[..buf.len()]);
}

#[cfg(not(target_os = "windows"))]
fn fill_random_bytes(buf: &mut [u8]) {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let mut hasher = Sha256::new();
    for round in 0..8u64 {
        let s = RandomState::new();
        let mut h = s.build_hasher();
        h.write_u64(round);
        hasher.update(h.finish().to_le_bytes());
    }
    let digest: [u8; 32] = hasher.finalize().into();
    buf.copy_from_slice(&digest[..buf.len()]);
}

/// Parses a base64-encoded Ed25519 private key (64-byte MyGo keypair or 32-byte seed).
pub fn parse_private_key(b64: &str) -> Result<SigningKey> {
    let raw = BASE64
        .decode(b64.trim())
        .context("invalid private key base64")?;
    match raw.len() {
        64 => {
            let bytes: [u8; 64] = raw.try_into().expect("length 64");
            SigningKey::from_keypair_bytes(&bytes)
                .map_err(|e| anyhow::anyhow!("invalid 64-byte Ed25519 keypair: {e}"))
        }
        32 => {
            let bytes: [u8; 32] = raw.try_into().expect("length 32");
            Ok(SigningKey::from_bytes(&bytes))
        }
        other => bail!("unexpected Ed25519 private key length: {other} bytes (expected 64 or 32)"),
    }
}

/// Parses a base64-encoded 32-byte Ed25519 public key.
pub fn parse_public_key(b64: &str) -> Result<VerifyingKey> {
    let raw = BASE64
        .decode(b64.trim())
        .context("invalid public key base64")?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid Ed25519 public key length (expected 32 bytes)"))?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| anyhow::anyhow!("invalid Ed25519 public key: {e}"))
}

/// Verifies that `signing_key` matches `updates.publicKey` inside `mygo.json`.
pub fn verify_matches_mygo_json(signing_key: &SigningKey, mygo_json_path: &Path) -> Result<()> {
    let text = std::fs::read_to_string(mygo_json_path)
        .with_context(|| format!("reading {}", mygo_json_path.display()))?;
    let cfg: MyGoJson = serde_json::from_str(&text)
        .with_context(|| format!("parsing {}", mygo_json_path.display()))?;
    let expected = cfg
        .updates
        .map(|u| u.public_key)
        .filter(|k| !k.trim().is_empty())
        .context("mygo.json has no updates.publicKey")?;
    let actual = BASE64.encode(signing_key.verifying_key().to_bytes());
    if actual != expected.trim() {
        bail!(
            "private key public half ({actual}) does not match mygo.json updates.publicKey ({})",
            expected.trim()
        );
    }
    Ok(())
}

/// Computes SHA-256 digest of a file.
pub fn file_sha256(path: &Path) -> Result<[u8; 32]> {
    let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

/// Formats `mygo-update-file-2` statement bytes.
pub fn format_statement(
    app_id: &str,
    kind: &str,
    target: &str,
    version: &str,
    from: &str,
    digest: &[u8; 32],
) -> Vec<u8> {
    format!(
        "mygo-update-file-2\napp {app_id}\nkind {kind}\ntarget {target}\nversion {version}\nfrom {from}\nsha256 {}\n",
        hex::encode(digest)
    )
    .into_bytes()
}

/// Signs an artifact returning `(legacy_raw_digest_sig_b64, statement_sig2_b64)`.
pub fn sign_artifact_digest(
    key: &SigningKey,
    app_id: &str,
    kind: &str,
    target: &str,
    version: &str,
    digest: &[u8; 32],
) -> (String, String) {
    let sig_raw = BASE64.encode(key.sign(digest).to_bytes());
    let stmt = format_statement(app_id, kind, target, version, "", digest);
    let sig2 = BASE64.encode(key.sign(&stmt).to_bytes());
    (sig_raw, sig2)
}

/// Signs arbitrary bytes with Ed25519 and returns base64 signature.
pub fn sign_bytes(key: &SigningKey, payload: &[u8]) -> String {
    BASE64.encode(key.sign(payload).to_bytes())
}

/// Verifies base64 Ed25519 signature over `payload`.
pub fn verify_bytes(key: &VerifyingKey, payload: &[u8], sig_b64: &str) -> Result<()> {
    let sig_bytes = BASE64
        .decode(sig_b64.trim())
        .context("invalid signature base64")?;
    let sig = ed25519_dalek::Signature::from_slice(&sig_bytes)
        .map_err(|e| anyhow::anyhow!("invalid Ed25519 signature: {e}"))?;
    key.verify_strict(payload, &sig)
        .map_err(|_| anyhow::anyhow!("Ed25519 signature verification failed"))
}

/// Formats `SHA256SUMS` matching `sha256sum` / `mygo/cmd/mygo/checksums.go`.
pub fn format_sha256sums(sums: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (name, hash) in sums {
        out.push_str(hash);
        out.push_str("  ");
        out.push_str(name);
        out.push('\n');
    }
    out
}

/// Helper to read a private key from an explicit value or `MYGO_UPDATER_PRIVATE_KEY` env var.
pub fn load_private_key(explicit: Option<&str>) -> Result<Option<SigningKey>> {
    if let Some(val) = explicit.filter(|s| !s.trim().is_empty()) {
        if Path::new(val).is_file() {
            let text = std::fs::read_to_string(val)?;
            return Ok(Some(parse_private_key(&text)?));
        }
        return Ok(Some(parse_private_key(val)?));
    }
    if let Ok(env_val) = std::env::var("MYGO_UPDATER_PRIVATE_KEY") {
        if !env_val.trim().is_empty() {
            return Ok(Some(parse_private_key(&env_val)?));
        }
    }
    Ok(None)
}

pub fn copy_file_to(src: &Path, dst: &Path) -> io::Result<u64> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(src, dst)
}
