use std::fs;
use std::path::PathBuf;

use lilt_qqmusic::{decode_gbk_or_utf8, decode_qrc};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/qqmusic")
        .join(name)
}

fn read_hex_fixture(name: &str) -> String {
    fs::read_to_string(fixture_path(name))
        .expect("fixture file must exist")
        .trim()
        .to_string()
}

#[test]
fn test_decode_qrc_cloud() {
    let encrypted = read_hex_fixture("qrc_qingtian.hex");
    let text = decode_qrc(&encrypted).expect("qingtian QRC must decode");
    assert!(
        text.contains("[29264,3446]故(29264,390)事(29654,392)"),
        "decoded lyric lost absolute word times: {}",
        &text[..text.len().min(200)]
    );
    assert!(text.contains("LyricContent="));
}

#[test]
fn test_decode_qrc_invalid() {
    assert_eq!(decode_qrc("").unwrap(), "");
    for input in ["not-hex", "00", "0000000000000000"] {
        assert!(
            decode_qrc(input).is_err(),
            "accepted corrupt QRC {input:?}"
        );
    }
}

#[test]
fn test_decode_qrc_lrc_and_translation() {
    for fixture in ["qrc_lrc_only.hex", "qrc_kimi_trans.hex"] {
        let encrypted = read_hex_fixture(fixture);
        let text = decode_qrc(&encrypted).expect("LRC/translation fixture must decode");
        assert!(
            text.contains("[00:") || text.contains("[01:"),
            "not readable LRC for {fixture}: {}",
            &text[..text.len().min(120)]
        );
        assert!(
            !text.contains("LyricContent="),
            "{fixture} unexpectedly contained QRC XML envelope"
        );
    }
}

#[test]
fn test_decode_qrc_japanese_and_checksum_rejection() {
    let encrypted = read_hex_fixture("qrc_kimi.hex");
    let text = decode_qrc(&encrypted).expect("kimi QRC must decode");
    assert!(text.contains("LyricContent="));
    assert!(text.contains("[ti:君をのせて]"));
    let word_count = regex::Regex::new(r"\(\d+,\d+\)")
        .unwrap()
        .find_iter(&text)
        .count();
    assert!(word_count >= 10, "expected >=10 timed words, got {word_count}");

    // Flip one hex nibble in the middle: zlib checksum must reject damaged stream.
    let mut corrupt = encrypted.into_bytes();
    let mid = corrupt.len() / 2;
    corrupt[mid] = if corrupt[mid] == b'0' { b'1' } else { b'0' };
    let corrupt_str = String::from_utf8(corrupt).unwrap();
    assert!(
        decode_qrc(&corrupt_str).is_err(),
        "accepted damaged cloud lyric"
    );
}

#[test]
fn test_gbk_or_utf8_decoding() {
    assert_eq!(decode_gbk_or_utf8("周杰伦".as_bytes()).unwrap(), "周杰伦");
    // "周杰伦" in GBK: D6 DC BD DC C2 D7
    let gbk_bytes = [0xD6, 0xDC, 0xBD, 0xDC, 0xC2, 0xD7];
    assert_eq!(decode_gbk_or_utf8(&gbk_bytes).unwrap(), "周杰伦");
}
