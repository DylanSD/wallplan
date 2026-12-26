//! Refresh against a Floorplan scan.json and the previous graph.json.
//! usage: cargo run -p wallplan-build --example floorplan_refresh -- <root> <map_dir> <scan.json> <old graph.json>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let scan = wallplan_build::compat::read_floorplan_scan(std::path::Path::new(&a[2]))?;
    let old = wallplan_build::read_graph(std::path::Path::new(&a[3]))?;
    let opts = wallplan_build::BuildOptions { root: a[0].clone().into(), map_dir: a[1].clone().into(), ..Default::default() };
    let out = wallplan_build::refresh(&opts, &old, &scan)?;
    println!("{}", out.report);
    Ok(())
}
