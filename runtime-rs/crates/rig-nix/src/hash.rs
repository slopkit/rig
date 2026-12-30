//! SHA-256 hashes as nix spells them: SRI (`sha256-<base64>`), or
//! `sha256:<nix32|base16|base64>`. Nix and Lix print a NAR hash in different
//! forms, so rig reads any of them and writes one: SRI everywhere, and the
//! `sha256:<nix32>` a narinfo traditionally carries.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

use crate::Error;

pub(crate) const NIX32: &[u8; 32] = b"0123456789abcdfghijklmnpqrsvwxyz";

/// Parse any SHA-256 spelling into its 32 bytes.
pub fn parse_sha256(raw: &str) -> Result<[u8; 32], Error> {
    let bad = || Error::new(format!("'{raw}' is not a sha256 hash"));
    let body = if let Some(b64) = raw.strip_prefix("sha256-") {
        return to_array(STANDARD.decode(b64).map_err(|_| bad())?).ok_or_else(bad);
    } else {
        raw.strip_prefix("sha256:").unwrap_or(raw)
    };
    let bytes = match body.len() {
        64 => decode_hex(body),
        52 => decode_nix32(body),
        44 => STANDARD.decode(body).ok(),
        _ => None,
    };
    bytes.and_then(to_array).ok_or_else(bad)
}

/// `sha256-<base64>`.
pub fn to_sri(hash: &[u8; 32]) -> String {
    format!("sha256-{}", STANDARD.encode(hash))
}

/// `sha256:<nix32>`, as a narinfo spells `NarHash`.
pub fn to_nix32_prefixed(hash: &[u8; 32]) -> String {
    format!("sha256:{}", encode_nix32(hash))
}

/// Normalize any spelling to SRI.
pub fn normalize_sri(raw: &str) -> Result<String, Error> {
    parse_sha256(raw).map(|hash| to_sri(&hash))
}

fn to_array(bytes: Vec<u8>) -> Option<[u8; 32]> {
    bytes.try_into().ok()
}

fn decode_hex(raw: &str) -> Option<Vec<u8>> {
    (0..raw.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(raw.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn encode_nix32(hash: &[u8]) -> String {
    let len = (hash.len() * 8 - 1) / 5 + 1;
    let mut out = String::with_capacity(len);
    for n in (0..len).rev() {
        let b = n * 5;
        let (i, j) = (b / 8, b % 8);
        let low = hash[i] as u32 >> j;
        let high = if i + 1 < hash.len() {
            (hash[i + 1] as u32) << (8 - j)
        } else {
            0
        };
        out.push(NIX32[((low | high) & 0x1f) as usize] as char);
    }
    out
}

fn decode_nix32(raw: &str) -> Option<Vec<u8>> {
    let size = raw.len() * 5 / 8;
    let mut hash = vec![0u8; size];
    for (n, c) in raw.bytes().rev().enumerate() {
        let digit = NIX32.iter().position(|&x| x == c)? as u32;
        let b = n * 5;
        let (i, j) = (b / 8, b % 8);
        hash[i] |= (digit << j) as u8;
        let carry = digit >> (8 - j);
        if i + 1 < size {
            hash[i + 1] |= carry as u8;
        } else if carry != 0 {
            return None;
        }
    }
    Some(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    // `nix hash convert` of the empty string's sha256.
    const HEX: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const NIX32_FORM: &str = "0mdqa9w1p6cmli6976v4wi0sw9r4p5prkj7lzfd1877wk11c9c73";
    const SRI: &str = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";

    #[test]
    fn every_spelling_reads_the_same_bytes() {
        let want = parse_sha256(HEX).unwrap();
        assert_eq!(parse_sha256(&format!("sha256:{NIX32_FORM}")).unwrap(), want);
        assert_eq!(parse_sha256(SRI).unwrap(), want);
        assert_eq!(to_sri(&want), SRI);
        assert_eq!(to_nix32_prefixed(&want), format!("sha256:{NIX32_FORM}"));
    }

    #[test]
    fn junk_is_refused() {
        assert!(parse_sha256("sha256-nope").is_err());
        assert!(parse_sha256("sha256:zz").is_err());
        assert!(parse_sha256(&format!("sha256:{}", "e".repeat(52))).is_err());
    }
}
