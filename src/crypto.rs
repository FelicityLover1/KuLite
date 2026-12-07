use std::collections::BTreeMap;
use std::io::Read;

use aes::{Aes128, Aes256};
use base64::prelude::*;
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use flate2::read::ZlibDecoder;
use md5::{Digest, Md5};
use num_bigint::BigUint;
use sha1::Sha1;
use windows::Win32::System::Com::CoCreateGuid;

pub const LITE_APPID: &str = "3116";
pub const LITE_CLIENTVER: &str = "11440";
pub const SRC_APPID: &str = "2919";
pub const WX_LITE_APPID: &str = "wx72b795aca60ad321";
pub const WX_LITE_SECRET: &str = "33e486041e5e25729a4e3d2da7502f9a";

pub const ANDROID_SALT: &str = "LnT6xpN3khm36zse0QzvmgTZ3waWdRSA";
pub const WEB_SALT: &str = "NVPh5oo715z5DIWAeQlhMDsWXXQV4hwt";
pub const LITE_SIGN_KEY_SALT: &str = "185672dd44712f60bb1736df5a377e82";

pub const LITE_T1_KEY: &[u8] = b"5e4ef500e9597fe004bd09a46d8add98";
pub const LITE_T1_IV: &[u8] = b"04bd09a46d8add98";
pub const LITE_T2_KEY: &[u8] = b"fd14b35e3f81af3817a20ae7adae7020";
pub const LITE_T2_IV: &[u8] = b"17a20ae7adae7020";
pub const LITE_TOKEN_KEY: &[u8] = b"c24f74ca2820225badc01946dba4fdf7";
pub const LITE_TOKEN_IV: &[u8] = b"adc01946dba4fdf7";

// 酷狗概念版 1024-bit RSA 公钥模数 N（免引重量级 rsa crate）
const LITE_RSA_N_HEX: &str =
    "c40a2d0da76511f3bb1cc2bbd3afbd8bea83b4d6b05b6c13eb8920c53f1af767\
     9b32ba0d0edb843240ef1b836efed3ee240734c14c1399fd6594d16af22f5252\
     5d14d72e0155c6dcc8638d4f7bb94f3a0b1f4c29f991972f2a160a25eb0a9e72\
     4336be7f69bbd319ffab1c6dd8470b021dc434f3faba89f4a2a01b33bdbdd08b";
const LITE_RSA_KEY_BYTES: usize = 128;

const KRC_XOR_KEY: [u8; 16] = [
    64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105,
];

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;
type Aes256CbcEnc = cbc::Encryptor<Aes256>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let clean = hex.trim();
    if clean.len() % 2 != 0 {
        return Err("hex length must be even".into());
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for i in (0..clean.len()).step_by(2) {
        let b = u8::from_str_radix(&clean[i..i + 2], 16).map_err(|e| e.to_string())?;
        out.push(b);
    }
    Ok(out)
}

pub fn md5_hex<T: AsRef<[u8]>>(data: T) -> String {
    let mut h = Md5::new();
    h.update(data);
    bytes_to_hex(&h.finalize())
}

pub fn sha1_hex<T: AsRef<[u8]>>(data: T) -> String {
    let mut h = Sha1::new();
    h.update(data);
    bytes_to_hex(&h.finalize())
}

fn random_16_bytes() -> [u8; 16] {
    unsafe {
        if let Ok(g) = CoCreateGuid() {
            let mut out = [0u8; 16];
            out[0..4].copy_from_slice(&g.data1.to_be_bytes());
            out[4..6].copy_from_slice(&g.data2.to_be_bytes());
            out[6..8].copy_from_slice(&g.data3.to_be_bytes());
            out[8..16].copy_from_slice(&g.data4);
            return out;
        }
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1);
    t.to_le_bytes()
}

pub fn generate_guid() -> String {
    let mut b = random_16_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn generate_mac() -> String {
    let b = random_16_bytes();
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        b[0] & 0xfe,
        b[1],
        b[2],
        b[3],
        b[4],
        b[5]
    )
}

pub fn random_alnum(len: usize, lowercase: bool) -> String {
    let charset: &[u8] = if lowercase {
        b"0123456789abcdefghijklmnopqrstuvwxyz"
    } else {
        b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"
    };
    let mut out = String::with_capacity(len);
    while out.len() < len {
        for b in random_16_bytes() {
            if out.len() >= len {
                break;
            }
            out.push(charset[(b as usize) % charset.len()] as char);
        }
    }
    out
}

pub fn calculate_mid(guid: &str) -> String {
    let hex_str = md5_hex(guid.as_bytes());
    BigUint::parse_bytes(hex_str.as_bytes(), 16)
        .map(|n| n.to_str_radix(10))
        .unwrap_or_else(|| "0".to_string())
}

pub fn signature_android_params(params: &BTreeMap<String, String>, body: &str) -> String {
    let mut s = String::with_capacity(params.len() * 24 + body.len() + 64);
    s.push_str(ANDROID_SALT);
    for (k, v) in params {
        s.push_str(k);
        s.push('=');
        s.push_str(v);
    }
    s.push_str(body);
    s.push_str(ANDROID_SALT);
    md5_hex(s.as_bytes())
}

pub fn signature_web_params(params: &BTreeMap<String, String>, body: &str) -> String {
    let mut pairs: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
    pairs.sort();
    let mut s = String::with_capacity(pairs.len() * 24 + body.len() + 64);
    s.push_str(WEB_SALT);
    for p in pairs {
        s.push_str(&p);
    }
    s.push_str(body);
    s.push_str(WEB_SALT);
    md5_hex(s.as_bytes())
}

pub fn sign_key(hash: &str, mid: &str, userid: u64, appid: &str) -> String {
    md5_hex(format!("{hash}{LITE_SIGN_KEY_SALT}{appid}{mid}{userid}").as_bytes())
}

pub fn sign_params_key(data: &str) -> String {
    md5_hex(format!("{LITE_APPID}{ANDROID_SALT}{LITE_CLIENTVER}{data}").as_bytes())
}

pub fn aes256_cbc_encrypt_hex(plain: &[u8], key32: &[u8], iv16: &[u8]) -> Result<String, String> {
    let enc = Aes256CbcEnc::new_from_slices(key32, iv16).map_err(|e| format!("{e:?}"))?;
    let mut buf = vec![0u8; plain.len() + 16];
    let ct = enc
        .encrypt_padded_b2b_mut::<Pkcs7>(plain, &mut buf)
        .map_err(|e| format!("{e:?}"))?;
    Ok(bytes_to_hex(ct))
}

pub fn crypto_aes_encrypt_auto(plain: &str) -> Result<(String, String), String> {
    let temp_key = random_alnum(16, true);
    let key_md5 = md5_hex(temp_key.as_bytes());
    let iv = &key_md5[16..32];
    let hex = aes256_cbc_encrypt_hex(plain.as_bytes(), key_md5.as_bytes(), iv.as_bytes())?;
    Ok((hex, temp_key))
}

pub fn crypto_aes_decrypt(cipher_hex: &str, temp_key: &str) -> Result<String, String> {
    let key_md5 = md5_hex(temp_key.as_bytes());
    let iv = &key_md5[16..32];
    let mut ct_buf = hex_to_bytes(cipher_hex)?;
    let dec = Aes256CbcDec::new_from_slices(key_md5.as_bytes(), iv.as_bytes())
        .map_err(|e| format!("{e:?}"))?;
    let pt = dec
        .decrypt_padded_mut::<Pkcs7>(&mut ct_buf)
        .map_err(|e| format!("{e:?}"))?;
    String::from_utf8(pt.to_vec()).map_err(|e| e.to_string())
}

pub fn playlist_aes_encrypt(plain: &str) -> Result<(String, String), String> {
    let key6 = random_alnum(6, true);
    let digest = md5_hex(key6.as_bytes());
    let enc = Aes128CbcEnc::new_from_slices(&digest.as_bytes()[0..16], &digest.as_bytes()[16..32])
        .map_err(|e| format!("{e:?}"))?;
    let mut buf = vec![0u8; plain.len() + 16];
    let ct = enc
        .encrypt_padded_b2b_mut::<Pkcs7>(plain.as_bytes(), &mut buf)
        .map_err(|e| format!("{e:?}"))?;
    Ok((BASE64_STANDARD.encode(ct), key6))
}

pub fn playlist_aes_decrypt_bytes(cipher_bytes: &[u8], key6: &str) -> Result<String, String> {
    let digest = md5_hex(key6.as_bytes());
    let mut buf = cipher_bytes.to_vec();
    let dec = Aes128CbcDec::new_from_slices(&digest.as_bytes()[0..16], &digest.as_bytes()[16..32])
        .map_err(|e| format!("{e:?}"))?;
    let pt = dec
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|e| format!("{e:?}"))?;
    String::from_utf8(pt.to_vec()).map_err(|e| e.to_string())
}

fn rsa_modpow_block(block: &[u8]) -> Result<String, String> {
    let n = BigUint::parse_bytes(LITE_RSA_N_HEX.as_bytes(), 16).ok_or("RSA N parse error")?;
    let e = BigUint::from(65537u32);
    let m = BigUint::from_bytes_be(block);
    let c = m.modpow(&e, &n);
    let mut out = c.to_bytes_be();
    if out.len() < LITE_RSA_KEY_BYTES {
        let mut padded = vec![0u8; LITE_RSA_KEY_BYTES - out.len()];
        padded.append(&mut out);
        out = padded;
    }
    Ok(bytes_to_hex(&out))
}

/// Raw RSA (right zero-padded to 128 bytes, matching KuGouMusicApi cryptoRSAEncrypt)
pub fn crypto_rsa_encrypt_lite(plain: &str) -> Result<String, String> {
    let raw = plain.as_bytes();
    if raw.len() > LITE_RSA_KEY_BYTES {
        return Err("RSA input exceeds key size".into());
    }
    let mut padded = [0u8; LITE_RSA_KEY_BYTES];
    padded[..raw.len()].copy_from_slice(raw);
    rsa_modpow_block(&padded)
}

/// Standard PKCS#1 v1.5 RSA (matching KuGouMusicApi rsaEncrypt2)
pub fn rsa_encrypt_pkcs1_v15_lite(plain: &str) -> Result<String, String> {
    let raw = plain.as_bytes();
    if raw.len() + 11 > LITE_RSA_KEY_BYTES {
        return Err("PKCS1v15 input too long".into());
    }
    let ps_len = LITE_RSA_KEY_BYTES - raw.len() - 3;
    let mut em = Vec::with_capacity(LITE_RSA_KEY_BYTES);
    em.push(0x00);
    em.push(0x02);
    while em.len() < 2 + ps_len {
        for b in random_16_bytes() {
            if b != 0 && em.len() < 2 + ps_len {
                em.push(b);
            }
        }
    }
    em.push(0x00);
    em.extend_from_slice(raw);
    rsa_modpow_block(&em)
}

pub fn decode_krc_lyrics(base64_str: &str) -> Result<String, String> {
    let raw = BASE64_STANDARD
        .decode(base64_str.trim())
        .map_err(|e| e.to_string())?;
    if raw.len() < 4 {
        return Err("lyric payload too short".into());
    }
    if &raw[0..4] != b"krc1" {
        if let Ok(plain) = String::from_utf8(raw.clone()) {
            return Ok(plain.trim_start_matches('\u{feff}').to_string());
        }
    }
    let mut decrypted = raw[4..].to_vec();
    for (i, b) in decrypted.iter_mut().enumerate() {
        *b ^= KRC_XOR_KEY[i % 16];
    }
    const MAX_LYRIC_BYTES: u64 = 512 * 1024;
    let decoder = ZlibDecoder::new(&decrypted[..]);
    let mut limited = decoder.take(MAX_LYRIC_BYTES + 1);
    let mut text = String::new();
    limited
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > MAX_LYRIC_BYTES {
        return Err("lyric too large".into());
    }
    Ok(clean_krc_to_lrc(text.trim_start_matches('\u{feff}')))
}

pub fn clean_krc_to_lrc(krc: &str) -> String {
    let mut lines = Vec::new();
    for line in krc.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[ti:")
            || line.starts_with("[ar:")
            || line.starts_with("[al:")
            || line.starts_with("[offset:")
        {
            lines.push(line.to_string());
            continue;
        }
        if let Some(end) = line.find(']') {
            if line.starts_with('[') && end > 1 {
                let tp = &line[1..end];
                if let Some(comma) = tp.find(',') {
                    if let Ok(ms) = tp[..comma].parse::<u64>() {
                        let min = ms / 60000;
                        let sec = (ms % 60000) / 1000;
                        let cs = (ms % 1000) / 10;
                        let mut pure = String::new();
                        let mut in_tag = false;
                        for ch in line[end + 1..].chars() {
                            match ch {
                                '<' => in_tag = true,
                                '>' => in_tag = false,
                                _ if !in_tag => pure.push(ch),
                                _ => {}
                            }
                        }
                        if !pure.trim().is_empty() {
                            lines.push(format!("[{min:02}:{sec:02}.{cs:02}]{}", pure.trim()));
                        }
                    }
                }
            }
        }
    }
    if lines.is_empty() {
        krc.to_string()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crypto_roundtrip() {
        assert_eq!(md5_hex(b"hello"), "5d41402abc4b2a76b9719d911017c592");
        let (ct, k) = crypto_aes_encrypt_auto(r#"{"mobile":"13800138000"}"#).unwrap();
        assert_eq!(crypto_aes_decrypt(&ct, &k).unwrap(), r#"{"mobile":"13800138000"}"#);
        let raw_rsa = crypto_rsa_encrypt_lite(r#"{"clienttime":1700000000,"token":"abc"}"#).unwrap();
        assert_eq!(raw_rsa.len(), 256);
        let pkcs_rsa = rsa_encrypt_pkcs1_v15_lite(r#"{"aes":"123456","uid":1,"token":"t"}"#).unwrap();
        assert_eq!(pkcs_rsa.len(), 256);
    }
}
