use url::Url;

use crate::error::QqError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlacStreamInfo {
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
}

pub fn valid_stream_domain(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if (u.scheme() != "http" && u.scheme() != "https")
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == "qqmusic.qq.com" || host.ends_with(".qqmusic.qq.com") || host.ends_with(".qq.com")
}

pub fn read_flac_info(input: &[u8]) -> Result<FlacStreamInfo, QqError> {
    let mut pos = 0usize;
    if input.len() < 10 {
        return Err(QqError::Unavailable);
    }
    if &input[..3] == b"ID3" {
        for &v in &input[6..10] {
            if v & 0x80 != 0 {
                return Err(QqError::Unavailable);
            }
        }
        let mut size = 10usize
            + ((usize::from(input[6]) << 21)
                | (usize::from(input[7]) << 14)
                | (usize::from(input[8]) << 7)
                | usize::from(input[9]));
        if input[3] == 4 && (input[5] & 0x10) != 0 {
            size += 10;
        }
        pos = size;
    }
    if input.len() < pos + 4 + 4 + 34 {
        return Err(QqError::Unavailable);
    }
    if &input[pos..pos + 4] != b"fLaC" {
        return Err(QqError::Unavailable);
    }
    pos += 4;
    let block_type = input[pos] & 0x7f;
    let block_len = ((usize::from(input[pos + 1])) << 16)
        | ((usize::from(input[pos + 2])) << 8)
        | usize::from(input[pos + 3]);
    if block_type != 0 || block_len != 34 {
        return Err(QqError::Unavailable);
    }
    pos += 4;
    let packed = u64::from_be_bytes(input[pos + 10..pos + 18].try_into().unwrap());
    let sample_rate = (packed >> 44) as u32;
    let channels = (((packed >> 41) & 0x7) as u8) + 1;
    let bits_per_sample = (((packed >> 36) & 0x1f) as u8) + 1;
    Ok(FlacStreamInfo {
        sample_rate,
        channels,
        bits_per_sample,
    })
}

pub fn parse_content_range_total(header_val: &str) -> i64 {
    let Some((span, total)) = header_val.split_once('/') else {
        return 0;
    };
    if !span.starts_with("bytes 0-") {
        return 0;
    }
    total.trim().parse::<i64>().unwrap_or(0).max(0)
}
