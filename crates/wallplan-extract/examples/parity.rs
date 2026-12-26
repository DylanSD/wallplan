//! Runs the extractor over an NDJSON file of inputs (`{"src", "lang", "path"}` or `{"file", "lang", "path"}`
//! per line) and prints one Floorplan-shaped result per line, for parity/compare.mjs.
//!
//!     cargo run -p wallplan-extract --release --example parity -- inputs.ndjson [--no-ts] > rust.ndjson

use rayon::prelude::*;
use std::io::{BufRead, Write};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let input = args.get(1).expect("inputs.ndjson");
    let ts = !args.iter().any(|a| a == "--no-ts");
    let lines: Vec<String> = std::io::BufReader::new(std::fs::File::open(input).expect("open")).lines().map_while(Result::ok).collect();
    let out: Vec<String> = lines
        .par_iter()
        .enumerate()
        .map(|(i, l)| {
            let v: serde_json::Value = serde_json::from_str(l).expect("json");
            let lang = v["lang"].as_str().unwrap_or("");
            let path = v["path"].as_str().unwrap_or("");
            let src = match v.get("src").and_then(|s| s.as_str()) {
                Some(s) => s.to_string(),
                None => std::fs::read(v["file"].as_str().unwrap_or("")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default(),
            };
            if std::env::var_os("PARITY_TRACE").is_some() {
                eprintln!("{i} {lang} {path} {}", src.len());
            }
            let t = std::time::Instant::now();
            let r = wallplan_extract::extract_with(&src, lang, path, wallplan_extract::Options { tree_sitter: ts });
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let mut j = r.to_floorplan_json();
            j["_i"] = i.into();
            j["_ms"] = ms.into();
            j["_parser"] = r.parser.into();
            j.to_string()
        })
        .collect();
    let mut w = std::io::BufWriter::new(std::io::stdout().lock());
    for o in out {
        let _ = writeln!(w, "{o}");
    }
}
