//! Worksheets from a graph.json, for comparing with Floorplan's describe.mjs.
//! usage: cargo run -p wallplan-build --example floorplan_describe -- <root> <map_dir> <scan.json> <graph.json>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let scan = wallplan_build::compat::read_floorplan_scan(std::path::Path::new(&a[2]))?;
    let graph = wallplan_build::read_graph(std::path::Path::new(&a[3]))?;
    let opts = wallplan_build::BuildOptions { root: a[0].clone().into(), map_dir: a[1].clone().into(), ..Default::default() };
    let out = wallplan_build::describe_worksheets(&opts, &Default::default(), &graph, Some(&scan))?;
    println!("{}", out.report);
    Ok(())
}
