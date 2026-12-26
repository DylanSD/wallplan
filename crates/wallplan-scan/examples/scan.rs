//! `cargo run --release -p wallplan-scan --example scan -- <root> [out.ndjson]`: scan a codebase and print
//! the summary (for trying the scanner without the CLI).
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let root = args.next().unwrap_or_else(|| ".".into());
    let out = args.next().map(std::path::PathBuf::from);
    let r = wallplan_scan::scan(&wallplan_scan::ScanOptions { root: root.into(), out, ..Default::default() })?;
    println!("{}", r.summary);
    eprintln!("{} files, {} packages, {:.2}s -> {}", r.scan.files.len(), r.scan.packages.len(), r.seconds, r.out_file.display());
    Ok(())
}
