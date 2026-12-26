//! Build a map from a Floorplan scan.json, for comparing with Floorplan's own build.
//! usage: cargo run -p wallplan-build --example floorplan_build -- <root> <map_dir> <scan.json> <out_dir>
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let scan = wallplan_build::compat::read_floorplan_scan(std::path::Path::new(&a[2]))?;
    let opts = wallplan_build::BuildOptions { root: a[0].clone().into(), map_dir: a[1].clone().into(), ..Default::default() };
    let out = wallplan_build::build(&opts, &scan)?;
    println!("{}", out.report);
    if out.ok() {
        let w = wallplan_build::write_outputs(&out, std::path::Path::new(&a[3]))?;
        println!("{}", w.report.join("\n"));
    }
    Ok(())
}
