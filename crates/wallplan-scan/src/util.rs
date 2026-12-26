//! Posix path helpers that behave like Node's `path.posix`, and small shared bits.

use std::collections::HashMap;
use std::hash::Hash;

/// `path.posix.normalize`: `.` and `..` folded, repeated slashes collapsed, a trailing slash kept.
pub fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let absolute = p.starts_with('/');
    let trailing = p.ends_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if matches!(out.last(), Some(s) if *s != "..") {
                    out.pop();
                } else if !absolute {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    let mut s = out.join("/");
    if s.is_empty() && !absolute {
        s = ".".into();
    }
    if trailing && !s.is_empty() {
        s.push('/');
    }
    if absolute {
        format!("/{s}")
    } else {
        s
    }
}

/// `path.posix.join`
pub fn join(parts: &[&str]) -> String {
    let joined = parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("/");
    if joined.is_empty() {
        return ".".into();
    }
    normalize(&joined)
}

pub fn join2(a: &str, b: &str) -> String {
    join(&[a, b])
}

/// `path.posix.dirname`
pub fn dirname(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    match t.rfind('/') {
        None => ".".into(),
        Some(0) => "/".into(),
        Some(i) => t[..i].to_string(),
    }
}

/// `path.posix.basename`
pub fn basename(p: &str) -> &str {
    let t = p.trim_end_matches('/');
    t.rsplit('/').next().unwrap_or(t)
}

/// `path.posix.basename(p, ext)`
pub fn basename_ext<'a>(p: &'a str, ext: &str) -> &'a str {
    let b = basename(p);
    if b != ext && b.ends_with(ext) {
        &b[..b.len() - ext.len()]
    } else {
        b
    }
}

/// The folder of a file path, `""` at the top (routes.mjs's `dir`).
pub fn dir_of(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[..i],
        None => "",
    }
}

/// A map that remembers insertion order, like a JavaScript `Map`.
#[derive(Debug, Clone)]
pub struct OrderedMap<K, V> {
    pub entries: Vec<(K, V)>,
    index: HashMap<K, usize>,
}

impl<K: Hash + Eq + Clone, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        OrderedMap { entries: Vec::new(), index: HashMap::new() }
    }
}

impl<K: Hash + Eq + Clone, V> OrderedMap<K, V> {
    pub fn get(&self, k: &K) -> Option<&V> {
        self.index.get(k).map(|&i| &self.entries[i].1)
    }
    pub fn get_mut(&mut self, k: &K) -> Option<&mut V> {
        self.index.get(k).map(|&i| &mut self.entries[i].1)
    }
    pub fn contains(&self, k: &K) -> bool {
        self.index.contains_key(k)
    }
    /// Set a value, keeping the key's first position.
    pub fn set(&mut self, k: K, v: V) {
        if let Some(&i) = self.index.get(&k) {
            self.entries[i].1 = v;
        } else {
            self.index.insert(k.clone(), self.entries.len());
            self.entries.push((k, v));
        }
    }
    pub fn entry_or(&mut self, k: K, f: impl FnOnce() -> V) -> &mut V {
        let i = match self.index.get(&k) {
            Some(&i) => i,
            None => {
                self.index.insert(k.clone(), self.entries.len());
                self.entries.push((k, f()));
                self.entries.len() - 1
            }
        };
        &mut self.entries[i].1
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &(K, V)> {
        self.entries.iter()
    }
}

/// JSON truthiness, as JavaScript sees it.
pub fn truthy(v: &serde_json::Value) -> bool {
    use serde_json::Value::*;
    match v {
        Null => false,
        Bool(b) => *b,
        Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `s.padEnd(n)` / `padStart(n)` counting characters.
pub fn pad_end(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len >= n {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(n - len))
    }
}
pub fn pad_start(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len >= n {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(n - len))
    }
}

/// Byte offset → 1-based line number, from one pass over the text.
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
    pub fn line(&self, offset: usize) -> u32 {
        (self.starts.partition_point(|&s| s <= offset)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn posix() {
        assert_eq!(normalize("a/./b/../c"), "a/c");
        assert_eq!(normalize("../a"), "../a");
        assert_eq!(normalize("a/b/"), "a/b/");
        assert_eq!(normalize("a/.."), ".");
        assert_eq!(join(&[".", "x"]), "x");
        assert_eq!(join(&["a", ""]), "a");
        assert_eq!(join(&[".", ""]), ".");
        assert_eq!(join(&["a/b", "../../.."]), "..");
        assert_eq!(dirname("a/b/c.ts"), "a/b");
        assert_eq!(dirname("c.ts"), ".");
        assert_eq!(dirname("/c"), "/");
        assert_eq!(basename("a/b.rs"), "b.rs");
        assert_eq!(basename_ext("a/b.rs", ".rs"), "b");
        let li = LineIndex::new("a\nb\nc");
        assert_eq!(li.line(0), 1);
        assert_eq!(li.line(2), 2);
        assert_eq!(li.line(4), 3);
    }
}
