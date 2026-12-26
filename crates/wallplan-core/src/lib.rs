//! wallplan-core: the pieces every stage shares.
//!
//! - [`model`]: the scan's records, architecture.json, descriptions, and the graph the viewer draws
//! - [`glob`]: Floorplan-compatible globs
//! - [`classify`]: file categories and languages
//! - [`discover`]: finding repos and listing their files with git
//! - [`ndjson`]: streaming records, one per line

pub mod classify;
pub mod discover;
pub mod glob;
pub mod model;
pub mod ndjson;

use sha1::{Digest, Sha1};

/// First 12 hex characters of the SHA-1 of `s`, as Floorplan uses for content fingerprints.
pub fn short_hash(s: impl AsRef<[u8]>) -> String {
    let mut h = Sha1::new();
    h.update(s.as_ref());
    hex::encode(h.finalize())[..12].to_string()
}

/// Count non-blank lines.
pub fn loc(src: &str) -> u64 {
    src.lines().filter(|l| !l.trim().is_empty()).count() as u64
}

/// `12.3k`-style number, as in the summaries.
pub fn fmt_num(n: u64) -> String {
    if n >= 10_000 {
        format!("{}k", (n as f64 / 1000.0).round() as u64)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

/// JSON with `//` and `/* */` comments and trailing commas (tsconfig.json and friends) as plain JSON.
pub fn strip_json_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        if c == b',' {
            let mut j = i + 1;
            while j < b.len() && (b[j] as char).is_whitespace() {
                j += 1;
            }
            if j < b.len() && (b[j] == b'}' || b[j] == b']') {
                i += 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashes_and_numbers() {
        assert_eq!(short_hash("abc").len(), 12);
        assert_eq!(fmt_num(2361), "2.4k");
        assert_eq!(fmt_num(12_500), "13k");
        assert_eq!(loc("a\n\n  \nb\n"), 2);
    }
    #[test]
    fn json_comments() {
        let s = strip_json_comments("{\n // c\n \"a\": \"x//y\", /* b */ \"b\": [1,2,],\n}");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["a"], "x//y");
        assert_eq!(v["b"][1], 2);
    }
}
