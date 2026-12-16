use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};
use lilt_core::{LiltError, Result};
use sha2::{Digest, Sha256};

/// Default Ed25519 public key from `mygo.json` (`updates.publicKey`).
pub const DEFAULT_PUBLIC_KEY_BASE64: &str = "vNnYE6P6rNrupbggTNO1do2zPVVucUBpE0px82vyCHQ=";

/// Metadata describing an update artifact for MyGo `signature2` statement verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateFileStatement<'a> {
    pub app: &'a str,
    pub kind: &'a str,
    pub target: &'a str,
    pub version: &'a str,
    pub from: &'a str,
}

impl<'a> UpdateFileStatement<'a> {
    /// Formats the canonical `mygo-update-file-2` statement signed by `Signature2`.
    pub fn format_bytes(&self, sha256_digest: &[u8; 32]) -> Vec<u8> {
        format!(
            "mygo-update-file-2\napp {}\nkind {}\ntarget {}\nversion {}\nfrom {}\nsha256 {}\n",
            self.app,
            self.kind,
            self.target,
            self.version,
            self.from,
            hex::encode(sha256_digest),
        )
        .into_bytes()
    }
}

/// Decodes a base64-encoded 32-byte Ed25519 public key (matching `mygo.json`).
pub fn parse_public_key(b64: &str) -> Result<VerifyingKey> {
    let raw = BASE64
        .decode(b64.trim())
        .map_err(|e| LiltError::Update(format!("invalid update public key base64: {e}")))?;
    let bytes: [u8; 32] = raw
        .try_into()
        .map_err(|_| LiltError::Update("invalid update public key length (expected 32 bytes)".into()))?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|e| LiltError::Update(format!("invalid Ed25519 public key: {e}")))
}

/// Decodes a base64-encoded 64-byte Ed25519 signature.
pub fn parse_signature(b64: &str) -> Result<Signature> {
    let raw = BASE64
        .decode(b64.trim())
        .map_err(|e| LiltError::Update(format!("invalid update signature base64: {e}")))?;
    Signature::from_slice(&raw)
        .map_err(|e| LiltError::Update(format!("invalid Ed25519 signature: {e}")))
}

/// Verifies an Ed25519 signature over an arbitrary message payload.
pub fn verify_bytes(key: &VerifyingKey, message: &[u8], signature_base64: &str) -> Result<()> {
    let sig = parse_signature(signature_base64)?;
    key.verify_strict(message, &sig)
        .map_err(|_| LiltError::Update("update signature verification failed".into()))
}

/// Verifies a `Signature2` over the canonical `mygo-update-file-2` statement.
pub fn verify_file_statement(
    key: &VerifyingKey,
    statement: &UpdateFileStatement<'_>,
    sha256_digest: &[u8; 32],
    signature_base64: &str,
) -> Result<()> {
    let payload = statement.format_bytes(sha256_digest);
    verify_bytes(key, &payload, signature_base64)
}

/// Verifies a legacy `Signature` over the raw 32-byte SHA-256 digest.
pub fn verify_raw_digest(
    key: &VerifyingKey,
    sha256_digest: &[u8; 32],
    signature_base64: &str,
) -> Result<()> {
    verify_bytes(key, sha256_digest, signature_base64)
}

/// Parses a `SHA256SUMS` file (`<64-hex>  <filename>` or `<64-hex> *<filename>`) into `filename -> lowercase hex`.
pub fn parse_sha256sums(content: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in content.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.len() < 67 {
            continue;
        }
        let (hash, rest) = trimmed.split_at(64);
        if !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')) {
            continue;
        }
        let Some(after_space) = rest.strip_prefix(' ') else {
            continue;
        };
        let filename = match after_space.as_bytes().first() {
            Some(b' ' | b'*') => &after_space[1..],
            _ => continue,
        };
        if !filename.is_empty() {
            out.insert(filename.to_string(), hash.to_ascii_lowercase());
        }
    }
    out
}

/// Computes lowercase hex SHA-256 for a byte slice.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex::encode(digest)
}
