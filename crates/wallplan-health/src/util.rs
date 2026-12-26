//! Small helpers the checks share (ports of lineIndex, blockComments, callArgs… from Floorplan's common.mjs).

use crate::re;
use serde_json::{Map, Value};

/// 1-based line of a byte offset, by binary search over the line starts.
pub struct LineIndex {
    starts: Vec<usize>,
}
impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        LineIndex { starts }
    }
    pub fn at(&self, offset: usize) -> u32 {
        match self.starts.binary_search(&offset) {
            Ok(i) => i as u32 + 1,
            Err(i) => i as u32,
        }
    }
}

/// Shannon entropy in bits per character.
pub fn entropy(s: &str) -> f64 {
    let mut counts: std::collections::HashMap<char, usize> = std::collections::HashMap::new();
    let mut n = 0usize;
    for c in s.chars() {
        *counts.entry(c).or_default() += 1;
        n += 1;
    }
    if n == 0 {
        return 0.0;
    }
    let mut e = 0.0;
    for &k in counts.values() {
        let p = k as f64 / n as f64;
        e -= p * p.log2();
    }
    e
}

re!(SNAKE, r"([a-z0-9])([A-Z])");
/// camelCase → snake_case, lower-cased.
pub fn snake(s: &str) -> String {
    SNAKE.replace(s, |m| format!("{}_{}", m.at(1), m.at(2))).to_lowercase()
}

pub fn chars(s: &str) -> usize {
    s.chars().count()
}

pub fn plural(n: usize, w: &str, ws: Option<&str>) -> String {
    if n == 1 {
        format!("{n} {w}")
    } else {
        match ws {
            Some(p) => format!("{n} {p}"),
            None => format!("{n} {w}s"),
        }
    }
}

/// [start, end] of every /* … */ comment; an unclosed one runs to the end.
pub fn block_comments(src: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = src.find("/*");
    while let Some(a) = i {
        let e = src[a + 2..].find("*/").map(|x| x + a + 2);
        let end = e.map(|x| x + 2).unwrap_or(src.len());
        out.push((a, end));
        i = if e.is_none() { None } else { src[end..].find("/*").map(|x| x + end) };
    }
    out
}

/// Blank a span to spaces, keeping line breaks (and byte length: multi-byte chars become as many spaces).
pub fn blank(s: &str) -> String {
    s.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }).collect()
}

pub fn blank_block_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut from = 0;
    for (a, b) in block_comments(src) {
        out.push_str(&src[from..a]);
        out.push_str(&blank(&src[a..b]));
        from = b;
    }
    out.push_str(&src[from..]);
    out
}

/// The top-level arguments of a JS call whose `(` ends just before `start`. None when it isn't closed within
/// `limit` bytes or a bracket doesn't match.
pub fn call_args(src: &str, start: usize, limit: usize) -> Option<Vec<String>> {
    let b = src.as_bytes();
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut from = start;
    let mut i = start;
    let end = src.len().min(start + limit);
    while i < end {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' | b'`' => quote = c,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    if c != b')' {
                        return None;
                    }
                    args.push(re::sl(src, from, i).to_string());
                    return Some(args.into_iter().filter(|a| !a.trim().is_empty()).collect());
                }
            }
            b',' if depth == 0 => {
                args.push(re::sl(src, from, i).to_string());
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The basename of a path.
pub fn base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// Read at most `max` bytes of a file, as text (lossy).
pub fn read_head(path: &std::path::Path, max: usize) -> Option<String> {
    use std::io::Read;
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(max as u64).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// A JSON object built from pairs, skipping nulls.
pub fn obj(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    let mut m = Map::new();
    for (k, v) in pairs {
        if !v.is_null() {
            m.insert(k.to_string(), v);
        }
    }
    m
}

/// Field helpers on a finding.
pub trait Get {
    fn s(&self, k: &str) -> Option<&str>;
    fn b(&self, k: &str) -> bool;
    fn n(&self, k: &str) -> u64;
    fn list(&self, k: &str) -> Vec<String>;
}
impl Get for Map<String, Value> {
    fn s(&self, k: &str) -> Option<&str> {
        self.get(k).and_then(|v| v.as_str())
    }
    fn b(&self, k: &str) -> bool {
        match self.get(k) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Null) | None => false,
            Some(Value::String(s)) => !s.is_empty(),
            Some(_) => true,
        }
    }
    fn n(&self, k: &str) -> u64 {
        self.get(k).and_then(|v| v.as_u64()).unwrap_or(0)
    }
    fn list(&self, k: &str) -> Vec<String> {
        self.get(k)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default()
    }
}

/// Days since 1970-01-01 for a civil date (UTC).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Milliseconds since the epoch, now.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// "June 5, 2025" for a time in ms (UTC).
pub fn long_date(ms: i64) -> String {
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let (y, m, d) = civil_from_days(ms.div_euclid(86_400_000));
    format!("{} {}, {}", MONTHS[(m - 1) as usize], d, y)
}

/// `1,234` (en-US grouping).
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Standard / URL-safe base64 decoding, lenient about padding (Node's Buffer.from(…, 'base64')).
pub fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// `^[A-Za-z_]\w*$`
pub fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(x) if x.is_ascii_alphabetic() || x == '_') && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}
