//! QRC encrypted lyric decoder (modified DES-EDE + zlib) and GB18030/GBK fallback decoding.

use std::io::Read;

use encoding_rs::GB18030;
use flate2::read::ZlibDecoder;
use thiserror::Error;

const MAX_QRC_SIZE: usize = 4 << 20;

#[derive(Debug, Error)]
pub enum QrcError {
    #[error("qqmusic: malformed QRC ciphertext")]
    MalformedCiphertext,
    #[error("qqmusic: decompress QRC: {0}")]
    Decompress(#[from] std::io::Error),
    #[error("qqmusic: QRC payload too large")]
    PayloadTooLarge,
    #[error("qqmusic: invalid QRC text encoding")]
    InvalidEncoding,
}

/// Decodes QQ Music's cloud lyric payload: hex -> modified DES-EDE -> zlib -> UTF-8.
///
/// QQ reverses bytes within 32-bit words, alters S2[23]=15 and S4[53]=10, and
/// shifts PC-2's D-half selection by one bit compared to standard FIPS 46-3 DES.
pub fn decode_qrc(s: &str) -> Result<String, QrcError> {
    if s.is_empty() {
        return Ok(String::new());
    }
    let mut ciphertext = hex::decode(s).map_err(|_| QrcError::MalformedCiphertext)?;
    if ciphertext.is_empty() || ciphertext.len() % 8 != 0 {
        return Err(QrcError::MalformedCiphertext);
    }

    let keys = &*QRC_KEYS;
    for chunk in ciphertext.chunks_exact_mut(8) {
        let raw = u64::from_be_bytes(chunk.try_into().expect("8-byte chunk"));
        let mut block = qrc_swap_words(raw);
        block = qrc_crypt_block(block, &keys[2], true);
        block = qrc_crypt_block(block, &keys[1], false);
        block = qrc_crypt_block(block, &keys[0], true);
        let out = qrc_swap_words(block);
        chunk.copy_from_slice(&out.to_be_bytes());
    }

    let decoder = ZlibDecoder::new(ciphertext.as_slice());
    let mut limited = decoder.take((MAX_QRC_SIZE + 1) as u64);
    let mut text = Vec::new();
    limited.read_to_end(&mut text)?;
    if text.len() > MAX_QRC_SIZE {
        return Err(QrcError::PayloadTooLarge);
    }
    String::from_utf8(text).map_err(|_| QrcError::InvalidEncoding)
}

/// Decodes UTF-8 bytes directly, or falls back to GB18030 (superset of GBK) when invalid UTF-8.
pub fn decode_gbk_or_utf8(bytes: &[u8]) -> Result<String, QrcError> {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok(s.to_owned());
    }
    let (decoded, had_errors) = GB18030.decode_without_bom_handling(bytes);
    if had_errors {
        return Err(QrcError::InvalidEncoding);
    }
    Ok(decoded.into_owned())
}

#[inline]
fn qrc_swap_words(v: u64) -> u64 {
    let hi = ((v >> 32) as u32).swap_bytes() as u64;
    let lo = (v as u32).swap_bytes() as u64;
    (hi << 32) | lo
}

static QRC_KEYS: std::sync::LazyLock<[[u64; 16]; 3]> = std::sync::LazyLock::new(|| {
    const KEY: &[u8; 24] = b"!@#)(*$%123ZXC!@!@#)(NHL";
    let mut keys = [[0u64; 16]; 3];
    for (i, subkeys) in keys.iter_mut().enumerate() {
        let key_chunk: [u8; 8] = KEY[i * 8..(i + 1) * 8].try_into().expect("8-byte key");
        let v = qrc_permute(qrc_swap_words(u64::from_be_bytes(key_chunk)), &QRC_PC1);
        let mut left = ((v >> 28) as u32) & 0x0fff_ffff;
        let mut right = (v as u32) & 0x0fff_ffff;
        for (round, &shift) in QRC_ROTATIONS.iter().enumerate() {
            left = ((left << shift) | (left >> (28 - shift))) & 0x0fff_ffff;
            right = ((right << shift) | (right >> (28 - shift))) & 0x0fff_ffff;
            // QQ selects the D half one bit below standard PC-2.
            let mut subkey = 0u64;
            for (j, &pos) in QRC_PC2.iter().enumerate() {
                let bit = if j < 24 {
                    (u64::from(left) >> (pos - 28)) & 1
                } else if pos > 0 {
                    (u64::from(right) >> (pos - 1)) & 1
                } else {
                    0
                };
                subkey = (subkey << 1) | bit;
            }
            subkeys[round] = subkey;
        }
    }
    keys
});

fn qrc_crypt_block(block: u64, keys: &[u64; 16], decrypt: bool) -> u64 {
    let v = qrc_permute(block, &QRC_IP);
    let mut left = (v >> 32) as u32;
    let mut right = v as u32;
    for round in 0..16 {
        let key_idx = if decrypt { 15 - round } else { round };
        let x = qrc_permute(u64::from(right), &QRC_EXPANSION) ^ keys[key_idx];
        let mut substituted = 0u32;
        for (box_idx, sbox) in QRC_SBOXES.iter().enumerate() {
            let part = ((x >> (42 - 6 * box_idx)) & 63) as usize;
            let row = ((part & 32) >> 4) | (part & 1);
            let col = (part >> 1) & 15;
            substituted = (substituted << 4) | u32::from(sbox[row][col]);
        }
        let next_right = left ^ (qrc_permute(u64::from(substituted), &QRC_P) as u32);
        left = right;
        right = next_right;
    }
    qrc_permute((u64::from(right) << 32) | u64::from(left), &QRC_FP)
}

#[inline]
fn qrc_permute(v: u64, positions: &[u8]) -> u64 {
    let mut result = 0u64;
    for &pos in positions {
        result = (result << 1) | ((v >> pos) & 1);
    }
    result
}

const QRC_IP: [u8; 64] = [
    6, 14, 22, 30, 38, 46, 54, 62,
    4, 12, 20, 28, 36, 44, 52, 60,
    2, 10, 18, 26, 34, 42, 50, 58,
    0, 8, 16, 24, 32, 40, 48, 56,
    7, 15, 23, 31, 39, 47, 55, 63,
    5, 13, 21, 29, 37, 45, 53, 61,
    3, 11, 19, 27, 35, 43, 51, 59,
    1, 9, 17, 25, 33, 41, 49, 57,
];

const QRC_FP: [u8; 64] = [
    24, 56, 16, 48, 8, 40, 0, 32,
    25, 57, 17, 49, 9, 41, 1, 33,
    26, 58, 18, 50, 10, 42, 2, 34,
    27, 59, 19, 51, 11, 43, 3, 35,
    28, 60, 20, 52, 12, 44, 4, 36,
    29, 61, 21, 53, 13, 45, 5, 37,
    30, 62, 22, 54, 14, 46, 6, 38,
    31, 63, 23, 55, 15, 47, 7, 39,
];

const QRC_EXPANSION: [u8; 48] = [
    0, 31, 30, 29, 28, 27, 28, 27,
    26, 25, 24, 23, 24, 23, 22, 21,
    20, 19, 20, 19, 18, 17, 16, 15,
    16, 15, 14, 13, 12, 11, 12, 11,
    10, 9, 8, 7, 8, 7, 6, 5,
    4, 3, 4, 3, 2, 1, 0, 31,
];

const QRC_P: [u8; 32] = [
    16, 25, 12, 11, 3, 20, 4, 15,
    31, 17, 9, 6, 27, 14, 1, 22,
    30, 24, 8, 18, 0, 5, 29, 23,
    13, 19, 2, 26, 10, 21, 28, 7,
];

const QRC_PC1: [u8; 56] = [
    7, 15, 23, 31, 39, 47, 55, 63,
    6, 14, 22, 30, 38, 46, 54, 62,
    5, 13, 21, 29, 37, 45, 53, 61,
    4, 12, 20, 28, 1, 9, 17, 25,
    33, 41, 49, 57, 2, 10, 18, 26,
    34, 42, 50, 58, 3, 11, 19, 27,
    35, 43, 51, 59, 36, 44, 52, 60,
];

const QRC_PC2: [u8; 48] = [
    42, 39, 45, 32, 55, 51, 53, 28,
    41, 50, 35, 46, 33, 37, 44, 52,
    30, 48, 40, 49, 29, 36, 43, 54,
    15, 4, 25, 19, 9, 1, 26, 16,
    5, 11, 23, 8, 12, 7, 17, 0,
    22, 3, 10, 14, 6, 20, 27, 24,
];

const QRC_SBOXES: [[[u8; 16]; 4]; 8] = [
    // S-box 1
    [
        [14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7],
        [0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8],
        [4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0],
        [15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13],
    ],
    // S-box 2 (QQ: S2[23] = 15)
    [
        [15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10],
        [3, 13, 4, 7, 15, 2, 8, 15, 12, 0, 1, 10, 6, 9, 11, 5],
        [0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15],
        [13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9],
    ],
    // S-box 3
    [
        [10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8],
        [13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1],
        [13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7],
        [1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12],
    ],
    // S-box 4 (QQ: S4[53] = 10)
    [
        [7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15],
        [13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9],
        [10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4],
        [3, 15, 0, 6, 10, 10, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14],
    ],
    // S-box 5
    [
        [2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9],
        [14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6],
        [4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14],
        [11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3],
    ],
    // S-box 6
    [
        [12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11],
        [10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8],
        [9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6],
        [4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13],
    ],
    // S-box 7
    [
        [4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1],
        [13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6],
        [1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2],
        [6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12],
    ],
    // S-box 8
    [
        [13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7],
        [1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2],
        [7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8],
        [2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11],
    ],
];

const QRC_ROTATIONS: [u8; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
