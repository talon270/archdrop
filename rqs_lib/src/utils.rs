use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::anyhow;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use hkdf::Hkdf;
use num_bigint::{BigUint, ToBigInt};
use p256::elliptic_curve::rand_core::OsRng;
use p256::elliptic_curve::sec1::FromEncodedPoint;
use p256::{EncodedPoint, PublicKey, SecretKey};
use rand::{Rng, RngCore};
use sha2::Sha256;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum DeviceType {
    Unknown = 0,
    Phone = 1,
    Tablet = 2,
    Laptop = 3,
}

#[allow(dead_code)]
impl DeviceType {
    pub fn from_raw_value(value: u8) -> Self {
        match value {
            0 => DeviceType::Unknown,
            1 => DeviceType::Phone,
            2 => DeviceType::Tablet,
            3 => DeviceType::Laptop,
            _ => DeviceType::Unknown,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemoteDeviceInfo {
    pub name: String,
    pub device_type: DeviceType,
}

impl RemoteDeviceInfo {
    pub fn serialize(&self) -> Vec<u8> {
        // 1 byte: Version(3 bits)|Visibility(1 bit)|Device Type(3 bits)|Reserved(1 bit)
        let mut endpoint_info: Vec<u8> = vec![((self.device_type.clone() as u8) << 1) & 0b111];

        // 16 bytes: unknown random bytes
        endpoint_info.extend((0..16).map(|_| rand::rng().random_range(0..=255)));

        // Device name in UTF-8 prefixed with 1-byte length
        let mut name_chars = self.name.as_bytes().to_vec();
        if name_chars.len() > 255 {
            name_chars.truncate(255);
        }
        endpoint_info.push(name_chars.len() as u8);
        endpoint_info.extend(name_chars);

        endpoint_info
    }
}

pub fn gen_mdns_name(endpoint_id: [u8; 4]) -> String {
    let mut name_b = Vec::new();

    let pcp: [u8; 1] = [0x23];
    name_b.extend_from_slice(&pcp);

    name_b.extend_from_slice(&endpoint_id);

    let service_id: [u8; 3] = [0xFC, 0x9F, 0x5E];
    name_b.extend_from_slice(&service_id);

    let unknown_bytes: [u8; 2] = [0x00, 0x00];
    name_b.extend_from_slice(&unknown_bytes);

    URL_SAFE_NO_PAD.encode(&name_b)
}

pub fn gen_mdns_endpoint_info(device_type: u8, device_name: &str) -> String {
    let mut record = Vec::new();

    // 1 byte: Version(3 bits)|Visibility(1 bit)|Device Type(3 bits)|Reserved(1 bits)
    // Device types: unknown=0, phone=1, tablet=2, laptop=3
    record.push(device_type << 1);

    let unknown_bytes = rand::rng().random::<[u8; 16]>();
    record.extend_from_slice(&unknown_bytes);

    let device_name = device_name.as_bytes();
    let length = device_name.len() as u8;
    record.push(length);
    record.extend_from_slice(device_name);

    URL_SAFE_NO_PAD.encode(&record)
}

pub fn parse_mdns_endpoint_info(encoded_str: &str) -> Result<(DeviceType, String), anyhow::Error> {
    let decoded_bytes = URL_SAFE_NO_PAD.decode(encoded_str)?;
    if decoded_bytes.len() < 19 {
        return Err(anyhow!("Invalid data length"));
    }

    let device_type = (decoded_bytes[0] >> 1) & 0x7;
    let name_length = decoded_bytes[17] as usize;
    if 18 + name_length > decoded_bytes.len() {
        return Err(anyhow!("Invalid name length"));
    }

    let device_name_bytes = &decoded_bytes[18..18 + name_length];
    let device_name = String::from_utf8(device_name_bytes.to_vec())?;

    Ok((DeviceType::from_raw_value(device_type), device_name))
}

pub async fn stream_read_exact(
    socket: &mut TcpStream,
    buf: &mut [u8],
) -> Result<(), anyhow::Error> {
    match socket.read_exact(buf).await {
        Ok(_) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn gen_ecdsa_keypair() -> (SecretKey, PublicKey) {
    let secret_key = SecretKey::random(&mut OsRng);
    let public_key = secret_key.public_key();

    (secret_key, public_key)
}

/// The other side's public key, from UKEY2's two signed big integers.
/// Such an integer may carry an extra leading 0x00, and it drops the leading zeros of a small
/// coordinate. Upstream copied the short form as it was, so about 1 connection in 128 failed for
/// each coordinate. Pad to 32 bytes instead.
pub fn peer_public_key(x: &[u8], y: &[u8]) -> Result<PublicKey, anyhow::Error> {
    let mut point = vec![0x04];
    for c in [x, y] {
        let c = &c[c.iter().take_while(|b| **b == 0).count()..];
        if c.len() > 32 {
            return Err(anyhow!("Key coordinate is {} bytes long", c.len()));
        }
        point.resize(point.len() + 32 - c.len(), 0);
        point.extend_from_slice(c);
    }
    let point = EncodedPoint::from_bytes(point)?;
    Option::from(PublicKey::from_encoded_point(&point)).ok_or_else(|| anyhow!("Not a point on the curve"))
}

pub fn encode_point(unsigned: Bytes) -> Result<Vec<u8>, anyhow::Error> {
    let big_int = BigUint::from_bytes_be(&unsigned)
        .to_bigint()
        .ok_or_else(|| anyhow!("Failed to convert to bigint"))?;

    Ok(big_int.to_signed_bytes_be())
}

pub fn hkdf_extract_expand(
    salt: &[u8],
    input: &[u8],
    info: &[u8],
    output_len: usize,
) -> Result<Vec<u8>, anyhow::Error> {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), input);
    let mut okm = vec![0u8; output_len];
    hkdf.expand(info, &mut okm)
        .map_err(|e| anyhow!("HKDF expand failed: {}", e))?;
    Ok(okm)
}

pub fn to_four_digit_string(bytes: &Vec<u8>) -> String {
    let k_hash_modulo = 9973;
    let k_hash_base_multiplier = 31;

    let mut hash = 0;
    let mut multiplier = 1;
    for &byte in bytes {
        let byte = byte as i8 as i32;
        hash = (hash + byte * multiplier) % k_hash_modulo;
        multiplier = (multiplier * k_hash_base_multiplier) % k_hash_modulo;
    }

    format!("{:04}", hash.abs())
}

pub fn gen_random(size: usize) -> Vec<u8> {
    let mut data = vec![0; size];
    rand::rng().fill_bytes(&mut data);

    data
}

/// Leaves room in the 255 bytes of a Linux file name for " (12)" and ".part".
const LONGEST_NAME: usize = 240;

/// The name of a file, from a name that a stranger chose. Never a path, never empty.
pub fn safe_name(offered: &str) -> String {
    let last = offered.rsplit('/').next().unwrap_or_default();
    let name: String = last.chars().filter(|c| !c.is_control()).collect();
    let name = name.trim();
    if matches!(name, "" | "." | "..") {
        return "file".into();
    }
    if name.len() <= LONGEST_NAME {
        return name.into();
    }
    let (_, ending) = split_name(name);
    let ending = if ending.len() > 20 { "" } else { ending };
    let mut end = LONGEST_NAME - ending.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ending}", &name[..end])
}

/// "a.tar.gz" is "a.tar" and ".gz". ".bashrc" has no ending.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Make a new empty file, under this name or the first free one like it: "a (1).pdf". Never opens an
/// existing file, not even one that appears at the same moment.
pub fn reserve(folder: &Path, name: &str) -> std::io::Result<(PathBuf, File)> {
    let (stem, ending) = split_name(name);
    let mut path = folder.join(name);
    for n in 1.. {
        match File::create_new(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            made => return made.map(|file| (path, file)),
        }
        path = folder.join(format!("{stem} ({n}){ending}"));
    }
    unreachable!("there is always a next number")
}

pub fn create_text_preview(text: &str, max_chars: usize) -> String {
    // Flatten newlines so the preview renders cleanly on a single line
    let single_line = text.lines().next().unwrap_or("").trim();

    let char_count = single_line.chars().count();
    if char_count <= max_chars {
        single_line.to_string()
    } else {
        let truncated: String = single_line.chars().take(max_chars).collect();
        format!("{truncated}…")
    }
}

/// AES-256-CBC with PKCS#7 padding. These crates use the processor's AES instructions; `libaes`, which
/// upstream uses, does not.
pub fn aes_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, anyhow::Error> {
    use cbc::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
    let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, iv)?;
    Ok(cipher.encrypt_padded_vec_mut::<Pkcs7>(data))
}

pub fn aes_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, anyhow::Error> {
    use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    let cipher = cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv)?;
    cipher.decrypt_padded_vec_mut::<Pkcs7>(data).map_err(|_| anyhow!("The message cannot be decrypted"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Find a key whose x starts with a zero byte, and hand it over the way UKEY2 does.
    #[test]
    fn a_key_that_starts_with_zeros_is_read() {
        use p256::elliptic_curve::sec1::ToEncodedPoint;
        loop {
            let key = gen_ecdsa_keypair().1;
            let p = key.to_encoded_point(false);
            let (x, y) = (p.x().unwrap(), p.y().unwrap());
            if x[0] != 0 {
                continue;
            }
            let signed = |c: &[u8]| encode_point(Bytes::copy_from_slice(c)).unwrap();
            assert!(signed(x).len() < 33);
            assert_eq!(peer_public_key(&signed(x), &signed(y)).unwrap(), key);
            assert!(peer_public_key(&[1; 40], y).is_err());
            assert!(peer_public_key(&[1; 32], &[1; 32]).is_err());
            return;
        }
    }

    #[test]
    fn test_gen_and_parse_mdns_info() {
        let device_name = "a_device_name";
        let device_type = DeviceType::Laptop;

        dbg!(&device_type);
        dbg!(device_type.clone() as u8);

        let info = gen_mdns_endpoint_info(device_type.clone() as u8, device_name);
        let parse_info = parse_mdns_endpoint_info(&info).unwrap();

        assert_eq!(parse_info.1, device_name);
        assert_eq!(parse_info.0, device_type);
    }

    /// Both halves of a test transfer use the same code, so only an outside answer can show a mistake.
    /// The two answers are from `openssl enc -aes-256-cbc`.
    #[test]
    fn encryption_agrees_with_openssl() {
        let key: Vec<u8> = (0..32).collect();
        let iv: Vec<u8> = (0xf0..=0xff).collect();
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        for (text, answer) in [
            ("androp to phone", "e2962fd9512786ef3ec9dbb73f5f65f1"),
            ("sixteen bytes ok", "d25da70faa67ed72612bcf1b58c4c917acadb781df127efcfe5a6af9c39b940b"),
        ] {
            let secret = aes_encrypt(&key, &iv, text.as_bytes()).unwrap();
            assert_eq!(hex(&secret), answer);
            assert_eq!(aes_decrypt(&key, &iv, &secret).unwrap(), text.as_bytes());
        }
        assert!(aes_decrypt(&key, &iv, b"not 16 bytes").is_err());
    }
}
