//! Benchmark: generate a synthetic graph NDJSON (default 200k files, 1M links), import it, time some boards.
//!
//!     cargo run --release -p wallplan-store --example bench_import -- [files] [links] [dir]

use std::io::{BufWriter, Write};
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let files: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200_000);
    let links: usize = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);
    let dir = std::path::PathBuf::from(args.get(3).cloned().unwrap_or_else(|| {
        std::env::temp_dir()
            .join("wallplan-bench")
            .display()
            .to_string()
    }));
    std::fs::create_dir_all(&dir)?;
    let graph = dir.join("graph.ndjson");
    let db = dir.join("wallplan.db");
    let _ = std::fs::remove_file(&db);
    let _ = std::fs::remove_file(dir.join("wallplan.db-wal"));

    // 10 top nodes x 10 children; 400 packages (crates) each with 5 sub-packages
    let t = Instant::now();
    let mut w = BufWriter::new(std::fs::File::create(&graph)?);
    writeln!(
        w,
        r#"{{"t":"meta","schema":"wallplan/graph@1","compat":"floorplan/graph@1","meta":{{"rootName":"bench"}},"project":{{"name":"Bench","summary":"synthetic"}}}}"#
    )?;
    for top in 0..10 {
        writeln!(
            w,
            r#"{{"t":"node","id":"t{top}","parent":null,"label":"Top {top}","kind":"service","summary":"top level {top}"}}"#
        )?;
        for c in 0..10 {
            writeln!(
                w,
                r#"{{"t":"node","id":"t{top}c{c}","parent":"t{top}","label":"Child {top}.{c}","kind":"module","summary":"child"}}"#
            )?;
        }
    }
    for p in 0..400 {
        writeln!(
            w,
            r#"{{"t":"package","id":"pkg:crates/c{p}","dir":"crates/c{p}","name":"c{p}","kind":"cargo"}}"#
        )?;
        for s in 0..5 {
            writeln!(
                w,
                r#"{{"t":"package","id":"pkg:crates/c{p}/m{s}","dir":"crates/c{p}/m{s}","name":"m{s}","kind":"folder","parent":"pkg:crates/c{p}"}}"#
            )?;
        }
    }
    let path = |i: usize| {
        let p = i % 400;
        let s = (i / 400) % 6;
        if s == 5 {
            format!("crates/c{p}/src/f{i}.rs")
        } else {
            format!("crates/c{p}/m{s}/src/f{i}.rs")
        }
    };
    let pkg = |i: usize| {
        let p = i % 400;
        let s = (i / 400) % 6;
        if s == 5 {
            format!("pkg:crates/c{p}")
        } else {
            format!("pkg:crates/c{p}/m{s}")
        }
    };
    for i in 0..files {
        // a crate's files all belong to one child node
        let p = i % 400;
        let node = format!("t{}c{}", (p / 10) % 10, p % 10);
        writeln!(
            w,
            r#"{{"t":"file","p":"{}","n":"{node}","r":null,"l":"rust","loc":{},"name":"File {i}","d":"does thing {i}","pkg":"{}","s":[["main","function",1,0,""]]}}"#,
            path(i),
            20 + i % 300,
            pkg(i)
        )?;
    }
    for i in 0..(files / 50) {
        writeln!(
            w,
            r#"{{"t":"route","f":"{}","m":"GET","p":"/api/r{i}","l":3,"h":null,"name":"Route {i}","d":""}}"#,
            path(i * 50)
        )?;
    }
    let mut x: u64 = 0x9E3779B97F4A7C15;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..links {
        let a = (rnd() as usize) % files;
        // mostly local links (same crate), some across
        let b = if rnd() % 4 == 0 {
            (rnd() as usize) % files
        } else {
            (a + 400 * (1 + (rnd() as usize) % 20)) % files
        };
        if a == b {
            continue;
        }
        writeln!(
            w,
            r#"{{"t":"link","a":"f:{}","b":"f:{}","k":"import","w":{}}}"#,
            path(a),
            path(b),
            1 + rnd() % 3
        )?;
    }
    writeln!(w, r#"{{"t":"end"}}"#)?;
    w.flush()?;
    drop(w);
    let size = std::fs::metadata(&graph)?.len();
    println!(
        "generated {} ({:.1} MB) in {:.2}s",
        graph.display(),
        size as f64 / 1e6,
        t.elapsed().as_secs_f64()
    );

    let mut store = wallplan_store::Store::open(&db)?;
    store.add_comment("n:t0", None, "me", "keep this")?;
    store.set_edit("n:t1", "label", "Renamed")?;
    let stats = store.import_graph_file(&graph)?;
    println!(
        "import: {} nodes, {} packages, {} files, {} routes, {} links in {:.2}s",
        stats.nodes, stats.packages, stats.files, stats.routes, stats.links, stats.seconds
    );
    let t = Instant::now();
    let stats2 = store.import_graph_file(&graph)?;
    println!(
        "re-import (replacing): {:.2}s (wall {:.2}s)",
        stats2.seconds,
        t.elapsed().as_secs_f64()
    );
    println!(
        "db size {:.1} MB",
        std::fs::metadata(&db)?.len() as f64 / 1e6
    );

    for r in [
        None,
        Some("n:t0"),
        Some("n:t0c0"),
        Some("pkg:crates/c0@n:t0c0"),
        Some("pkg:crates/c0/m0@n:t0c0"),
        Some("pkg:crates/c0"),
    ] {
        let t = Instant::now();
        let b = store.board(r)?;
        println!(
            "board {:<26} {:>4} cards {:>5} links  {:>7.1} ms",
            r.unwrap_or("(top)"),
            b.children.len(),
            b.links.len(),
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    let first_folder = store
        .board(Some("pkg:crates/c0/m0@n:t0c0"))?
        .children
        .iter()
        .find(|c| c.kind_of == "folder")
        .map(|c| c.r#ref.clone());
    if let Some(f) = first_folder {
        let t = Instant::now();
        let b = store.board(Some(&f))?;
        println!(
            "board {:<26} {:>4} cards {:>5} links  {:>7.1} ms",
            f,
            b.children.len(),
            b.links.len(),
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    let t = Instant::now();
    let hits = store.search("File 1234", 20)?;
    println!(
        "search: {} hits in {:.1} ms",
        hits.len(),
        t.elapsed().as_secs_f64() * 1000.0
    );
    let t = Instant::now();
    let mut sink = std::io::sink();
    let n = store.write_graph_ndjson(&mut BufWriter::new(&mut sink))?;
    println!(
        "stream graph.ndjson: {n} records in {:.2}s",
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let _ = store.meta_summary()?;
    println!("meta: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}
