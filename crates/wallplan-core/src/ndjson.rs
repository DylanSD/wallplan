//! NDJSON: one JSON record per line, each tagged with its type in `"t"`.
//!
//! Scans and graphs are written this way so neither side ever holds one giant JSON document as text: a
//! writer streams records as it makes them, and a reader (Rust, or the viewer over HTTP) handles each line as
//! it arrives. The first record is always the header (`"t":"meta"`).
//!
//! ```text
//! {"t":"meta","version":1,"root":"/code/shop",...}
//! {"t":"file","path":"api/app.py",...}
//! {"t":"edge","from":"api/app.py","to":"api/db.py"}
//! ```

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::io::{self, BufRead, BufWriter, Write};

pub struct Writer<W: Write> {
    out: BufWriter<W>,
    pub records: u64,
}

impl<W: Write> Writer<W> {
    pub fn new(w: W) -> Self {
        Writer { out: BufWriter::with_capacity(1 << 16, w), records: 0 }
    }

    /// Write one record of type `t`. The value must serialise to a JSON object.
    pub fn record<T: Serialize>(&mut self, t: &str, value: &T) -> io::Result<()> {
        let mut v = serde_json::to_value(value).map_err(io::Error::other)?;
        match &mut v {
            Value::Object(map) => {
                // put "t" first so a reader can dispatch on a prefix if it likes
                let mut ordered = serde_json::Map::with_capacity(map.len() + 1);
                ordered.insert("t".into(), Value::String(t.into()));
                ordered.extend(std::mem::take(map));
                serde_json::to_writer(&mut self.out, &Value::Object(ordered)).map_err(io::Error::other)?;
            }
            _ => return Err(io::Error::other(format!("ndjson record {t} is not an object"))),
        }
        self.out.write_all(b"\n")?;
        self.records += 1;
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    pub fn into_inner(self) -> io::Result<W> {
        self.out.into_inner().map_err(|e| e.into_error())
    }
}

/// One record read back: its type and the rest of the object.
pub struct Record {
    pub t: String,
    pub value: Value,
}

impl Record {
    pub fn into<T: DeserializeOwned>(self) -> serde_json::Result<T> {
        serde_json::from_value(self.value)
    }
}

/// Read records one line at a time. Blank lines are skipped; a bad line is an error naming its line number.
pub fn read<R: BufRead>(r: R) -> impl Iterator<Item = io::Result<Record>> {
    r.lines().enumerate().filter_map(|(i, line)| {
        let line = match line {
            Ok(l) => l,
            Err(e) => return Some(Err(e)),
        };
        if line.trim().is_empty() {
            return None;
        }
        Some(match serde_json::from_str::<Value>(&line) {
            Ok(Value::Object(mut map)) => {
                let t = map.remove("t").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                Ok(Record { t, value: Value::Object(map) })
            }
            Ok(_) => Err(io::Error::other(format!("line {}: not a JSON object", i + 1))),
            Err(e) => Err(io::Error::other(format!("line {}: {e}", i + 1))),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Symbol;

    #[test]
    fn round_trip() {
        let mut w = Writer::new(Vec::new());
        w.record("sym", &Symbol { name: "a".into(), kind: "function".into(), line: 3, default: false, ..Default::default() }).unwrap();
        w.record("sym", &Symbol { name: "b".into(), kind: "class".into(), line: 9, default: true, ..Default::default() }).unwrap();
        let bytes = w.into_inner().unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        assert!(text.starts_with("{\"t\":\"sym\""));
        let recs: Vec<_> = read(&bytes[..]).collect::<Result<_, _>>().unwrap();
        assert_eq!(recs.len(), 2);
        let s: Symbol = recs.into_iter().nth(1).unwrap().into().unwrap();
        assert!(s.default);
    }

    #[test]
    fn bad_line_names_its_number() {
        let input = b"{\"t\":\"a\"}\n\nnot json\n";
        let errs: Vec<_> = read(&input[..]).filter_map(|r| r.err()).collect();
        assert!(errs[0].to_string().starts_with("line 3"));
    }
}
