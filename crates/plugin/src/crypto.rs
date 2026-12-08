use crate::host::rr::source::host_crypto::BlockMode;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit, block_padding::Pkcs7};
use base64::{Engine, alphabet, engine::general_purpose};
use encoding_rs::Encoding;

pub(crate) const MAX_INPUT: usize = 8 * 1024 * 1024;

pub(crate) fn check_input(len: usize) -> wasmtime::Result<()> {
    if len > MAX_INPUT {
        return Err(wasmtime::Error::msg("host input limit exceeded"));
    }
    Ok(())
}

pub(crate) fn aes(
    encrypt: bool,
    mode: BlockMode,
    key: &[u8],
    iv: &[u8],
    data: &[u8],
) -> Result<Vec<u8>, String> {
    if data.len() > MAX_INPUT {
        return Err("AES input limit exceeded".into());
    }
    macro_rules! cbc {
        ($aes:ty) => {{
            if encrypt {
                cbc::Encryptor::<$aes>::new_from_slices(key, iv)
                    .map(|cipher| cipher.encrypt_padded_vec_mut::<Pkcs7>(data))
                    .map_err(|_| "invalid AES IV".to_owned())
            } else {
                cbc::Decryptor::<$aes>::new_from_slices(key, iv)
                    .map_err(|_| "invalid AES IV".to_owned())?
                    .decrypt_padded_vec_mut::<Pkcs7>(data)
                    .map_err(|_| "invalid AES ciphertext or padding".to_owned())
            }
        }};
    }
    macro_rules! ecb {
        ($aes:ty) => {{
            if encrypt {
                ecb::Encryptor::<$aes>::new_from_slice(key)
                    .map(|cipher| cipher.encrypt_padded_vec_mut::<Pkcs7>(data))
                    .map_err(|_| "invalid AES key".to_owned())
            } else {
                ecb::Decryptor::<$aes>::new_from_slice(key)
                    .map_err(|_| "invalid AES key".to_owned())?
                    .decrypt_padded_vec_mut::<Pkcs7>(data)
                    .map_err(|_| "invalid AES ciphertext or padding".to_owned())
            }
        }};
    }
    match (mode, key.len()) {
        (BlockMode::Cbc, 16) => cbc!(aes::Aes128),
        (BlockMode::Cbc, 24) => cbc!(aes::Aes192),
        (BlockMode::Cbc, 32) => cbc!(aes::Aes256),
        (BlockMode::Ecb, 16) => ecb!(aes::Aes128),
        (BlockMode::Ecb, 24) => ecb!(aes::Aes192),
        (BlockMode::Ecb, 32) => ecb!(aes::Aes256),
        _ => Err("invalid AES key".into()),
    }
}

pub(crate) fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    const CONFIG: general_purpose::GeneralPurposeConfig =
        general_purpose::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent);
    let alphabet = if text.bytes().any(|byte| matches!(byte, b'-' | b'_')) {
        &alphabet::URL_SAFE
    } else {
        &alphabet::STANDARD
    };
    general_purpose::GeneralPurpose::new(alphabet, CONFIG)
        .decode(text)
        .map_err(|_| "invalid base64".to_owned())
}

pub(crate) fn charset(label: &str) -> Result<&'static Encoding, String> {
    Encoding::for_label(label.as_bytes()).ok_or_else(|| "unknown character encoding".into())
}

pub(crate) fn url_encode(text: &str) -> String {
    use std::fmt::Write;

    let mut output = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

pub(crate) fn url_decode(text: &str) -> Result<String, String> {
    let mut bytes = text.bytes();
    let mut output = Vec::with_capacity(text.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes.next().and_then(|byte| char::from(byte).to_digit(16));
            let low = bytes.next().and_then(|byte| char::from(byte).to_digit(16));
            let (Some(high), Some(low)) = (high, low) else {
                return Err("invalid percent escape".into());
            };
            output.push((high * 16 + low) as u8);
        } else {
            output.push(byte);
        }
    }
    String::from_utf8(output).map_err(|_| "invalid UTF-8 in URL encoding".into())
}
