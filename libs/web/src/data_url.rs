//! `data:` URLs (RFC 2397): `data:[<media type>][;base64],<data>`, as pages
//! use them for small inline images.

use alloc::string::String;
use alloc::vec::Vec;

/// Largest decoded `data:` URL accepted.
pub const MAX_DATA_URL: usize = 4 << 20;

/// The media type (lower case, without parameters; empty if none was given)
/// and the bytes of a `data:` URL. Base64 data may contain whitespace and may
/// lack padding; other data is percent-decoded. None if `url` is not a
/// well-formed `data:` URL or decodes to more than [`MAX_DATA_URL`] bytes.
pub fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.trim_start();
    if rest.len() < 5 || !rest[..5].eq_ignore_ascii_case("data:") {
        return None;
    }
    let (head, body) = rest[5..].split_once(',')?;
    let mut params = head.split(';');
    let mime = params.next().unwrap_or("").trim().to_ascii_lowercase();
    let b64 = params.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    let data = if b64 { base64(body)? } else { percent(body)? };
    (data.len() <= MAX_DATA_URL).then_some((mime, data))
}

/// Standard or URL-safe base64; whitespace and percent-encoded padding are
/// tolerated, as in browsers.
fn base64(s: &str) -> Option<Vec<u8>> {
    let s = s.replace("%3D", "=").replace("%3d", "=");
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut n) = (0u32, 0u32);
    let mut pad = false;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad = true;
                continue;
            }
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' => continue,
            _ => return None,
        };
        // Nothing may follow padding.
        if pad {
            return None;
        }
        acc = acc << 6 | u32::from(v);
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
            if out.len() > MAX_DATA_URL {
                return None;
            }
        }
    }
    // A single leftover character (6 bits) cannot be a whole byte.
    if n >= 6 {
        return None;
    }
    Some(out)
}

fn percent(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(h) = b.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(core::str::from_utf8(h).ok()?, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
        if out.len() > MAX_DATA_URL {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_and_percent() {
        assert_eq!(data_url("data:image/png;base64,iVBORw0KGgo="), Some(("image/png".into(), b"\x89PNG\r\n\x1a\n".to_vec())));
        assert_eq!(data_url("DATA:text/plain,a%20b%2Cc"), Some(("text/plain".into(), b"a b,c".to_vec())));
        assert_eq!(data_url("data:,hi"), Some((String::new(), b"hi".to_vec())));
        // Whitespace, no padding, URL-safe alphabet, upper-case parameter.
        assert_eq!(data_url("data:image/gif;BASE64,R0lG\n ODlh"), Some(("image/gif".into(), b"GIF89a".to_vec())));
        assert_eq!(data_url("data:;base64,-_8"), Some((String::new(), vec![0xfb, 0xff])));
        assert_eq!(data_url("data:;base64,YQ%3D%3D"), Some((String::new(), b"a".to_vec())));
        assert_eq!(data_url("data:Image/PNG;charset=x;base64,YQ"), Some(("image/png".into(), b"a".to_vec())));
    }

    #[test]
    fn refuses_bad_ones() {
        assert_eq!(data_url("http://x/,y"), None);
        assert_eq!(data_url("data:image/png;base64"), None); // no comma
        assert_eq!(data_url("data:;base64,a"), None); // one leftover character
        assert_eq!(data_url("data:;base64,YQ==YQ"), None); // data after padding
        assert_eq!(data_url("data:;base64,Y*Q"), None);
        assert_eq!(data_url("dat"), None);
        // Too large once decoded.
        let big = alloc::format!("data:;base64,{}", "A".repeat(MAX_DATA_URL / 3 * 4 + 8));
        assert_eq!(data_url(&big), None);
        let big = alloc::format!("data:,{}", "a".repeat(MAX_DATA_URL + 1));
        assert_eq!(data_url(&big), None);
        // A lone or broken % stays as it is.
        assert_eq!(data_url("data:,100%"), Some((String::new(), b"100%".to_vec())));
        assert_eq!(data_url("data:,%zz"), Some((String::new(), b"%zz".to_vec())));
    }
}
