//! Small encoding, randomness and formatting helpers shared by the AI clients.
//! Kept in-tree so the AI feature adds no runtime dependencies.

use std::time::{SystemTime, UNIX_EPOCH};

use super::crypto;

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_with(data: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut chunks = data.chunks_exact(3);
    for chunk in &mut chunks {
        let value = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | chunk[2] as u32;
        out.push(alphabet[((value >> 18) & 63) as usize] as char);
        out.push(alphabet[((value >> 12) & 63) as usize] as char);
        out.push(alphabet[((value >> 6) & 63) as usize] as char);
        out.push(alphabet[(value & 63) as usize] as char);
    }
    let rest = chunks.remainder();
    match rest.len() {
        1 => {
            let value = (rest[0] as u32) << 16;
            out.push(alphabet[((value >> 18) & 63) as usize] as char);
            out.push(alphabet[((value >> 12) & 63) as usize] as char);
            if pad {
                out.push('=');
                out.push('=');
            }
        }
        2 => {
            let value = ((rest[0] as u32) << 16) | ((rest[1] as u32) << 8);
            out.push(alphabet[((value >> 18) & 63) as usize] as char);
            out.push(alphabet[((value >> 12) & 63) as usize] as char);
            out.push(alphabet[((value >> 6) & 63) as usize] as char);
            if pad {
                out.push('=');
            }
        }
        _ => {}
    }
    out
}

pub fn base64_encode(data: &[u8]) -> String {
    encode_with(data, B64_STD, true)
}

pub fn base64url_encode(data: &[u8]) -> String {
    encode_with(data, B64_URL, false)
}

fn decode_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

fn base64_decode_impl(text: &str, allow_padding: bool) -> Result<Vec<u8>, String> {
    let mut values = Vec::with_capacity(text.len());
    let mut padding = 0usize;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if byte == b'=' {
            if !allow_padding && padding == 0 {
                // URL-safe unpadded JWK values never need padding, but accepting
                // padded input from providers is harmless.
            }
            padding += 1;
            if padding > 2 {
                return Err("Invalid base64 padding.".to_string());
            }
            continue;
        }
        if padding > 0 {
            return Err("Invalid base64 text after padding.".to_string());
        }
        let value = decode_value(byte).ok_or_else(|| "Invalid base64 character.".to_string())?;
        values.push(value);
    }
    if values.len() % 4 == 1 {
        return Err("Invalid base64 length.".to_string());
    }
    let mut out = Vec::with_capacity(values.len() * 3 / 4);
    let mut index = 0;
    while index + 4 <= values.len() {
        let chunk = &values[index..index + 4];
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        out.push((chunk[1] << 4) | (chunk[2] >> 2));
        out.push((chunk[2] << 6) | chunk[3]);
        index += 4;
    }
    match values.len() - index {
        2 => {
            out.push((values[index] << 2) | (values[index + 1] >> 4));
        }
        3 => {
            out.push((values[index] << 2) | (values[index + 1] >> 4));
            out.push((values[index + 1] << 4) | (values[index + 2] >> 2));
        }
        _ => {}
    }
    Ok(out)
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    base64_decode_impl(text, true)
}

pub fn base64url_decode(text: &str) -> Result<Vec<u8>, String> {
    base64_decode_impl(text, true)
}

/// Percent-encode a URL query value (`%20` for spaces, RFC 3986 unreserved set).
pub fn url_encode(text: &str) -> String {
    percent_encode(text, false)
}

/// Encode a value for `application/x-www-form-urlencoded` (`+` for spaces).
pub fn form_encode_value(text: &str) -> String {
    percent_encode(text, true)
}

fn percent_encode(text: &str, plus_spaces: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            b' ' if plus_spaces => out.push('+'),
            _ => {
                out.push('%');
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
    out
}

/// Decode a `application/x-www-form-urlencoded` or query component.
pub fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if index + 2 >= bytes.len() {
                    return Err("Incomplete percent escape.".to_string());
                }
                let high = (bytes[index + 1] as char)
                    .to_digit(16)
                    .ok_or_else(|| "Invalid percent escape.".to_string())?;
                let low = (bytes[index + 2] as char)
                    .to_digit(16)
                    .ok_or_else(|| "Invalid percent escape.".to_string())?;
                out.push(((high << 4) | low) as u8);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "Query text is not valid UTF-8.".to_string())
}

pub fn build_query(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(key, value)| format!("{}={}", url_encode(key), url_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn form_body(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                form_encode_value(key),
                form_encode_value(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Constant-time equality for short secrets (OAuth state values).
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

pub fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    crypto::random_bytes(len)
}

/// URL-safe random string without padding (for PKCE verifiers, state, nonce).
pub fn random_token(byte_len: usize) -> Result<String, String> {
    Ok(base64url_encode(&random_bytes(byte_len)?))
}

/// Random UUIDv4 in canonical hyphenated lowercase form.
pub fn random_uuid_v4() -> Result<String, String> {
    let mut bytes = random_bytes(16)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex[0..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..16].concat()
    ))
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_standard_vectors() {
        for (raw, encoded) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(raw), encoded);
            assert_eq!(base64_decode(encoded).unwrap(), raw);
            assert_eq!(base64url_decode(encoded).unwrap(), raw);
        }
        assert_eq!(base64url_encode(&[0xfb, 0xff, 0xbf]), "-_-_");
        assert_eq!(base64url_decode("-_-_").unwrap(), vec![0xfb, 0xff, 0xbf]);
    }

    #[test]
    fn base64_rejects_garbage() {
        assert!(base64_decode("a").is_err());
        assert!(base64_decode("ab=c").is_err());
        assert!(base64_decode("****").is_err());
    }

    #[test]
    fn query_and_form_encoding() {
        assert_eq!(
            build_query(&[
                ("redirect_uri", "http://127.0.0.1:1455/auth/callback"),
                ("scope", "openid profile email"),
            ]),
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback&scope=openid%20profile%20email"
        );
        assert_eq!(
            form_body(&[("grant_type", "authorization_code"), ("code_verifier", "a b~c")]),
            "grant_type=authorization_code&code_verifier=a+b~c"
        );
        assert_eq!(url_encode("a+b"), "a%2Bb");
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"samf"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }

    #[test]
    fn random_uuid_and_tokens() {
        let uuid = random_uuid_v4().unwrap();
        let parts: Vec<&str> = uuid.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![8, 4, 4, 4, 12]);
        assert!(uuid.starts_with(|c: char| c.is_ascii_hexdigit()));
        assert_eq!(&uuid[14..15], "4");
        assert!(matches!(&uuid[19..20], "8" | "9" | "a" | "b"));
        let token = random_token(32).unwrap();
        assert_eq!(token.len(), 43);
        let bytes = random_bytes(12).unwrap();
        assert_eq!(bytes.len(), 12);
        assert_ne!(random_token(16).unwrap(), random_token(16).unwrap());
    }
}
