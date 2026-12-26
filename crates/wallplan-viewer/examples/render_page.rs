//! Writes a viewer page, for the browser tests in tests/browser (and for looking at a map by hand).
//!
//! ```text
//! cargo run -p wallplan-viewer --example render_page -- live <out.html> [token]
//! cargo run -p wallplan-viewer --example render_page -- export <graph.json> <out.html>
//! ```
use wallplan_viewer::{render, Page};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (html, out) = match args.first().map(String::as_str) {
        Some("live") if args.len() >= 2 => {
            let token = args.get(2).cloned().unwrap_or_else(|| "t0k".into());
            let boot = serde_json::json!({ "server": true, "token": token, "api": "/api" }).to_string();
            (render(&Page { title: "wallplan (test server)", boot_json: &boot, inline_graph_json: None }), &args[1])
        }
        Some("export") if args.len() >= 3 => {
            let graph = std::fs::read_to_string(&args[1]).unwrap_or_else(|e| panic!("{}: {e}", args[1]));
            let title = serde_json::from_str::<serde_json::Value>(&graph)
                .ok()
                .and_then(|g| g["project"]["name"].as_str().map(|s| format!("{s} map")))
                .unwrap_or_else(|| "map".into());
            (render(&Page { title: &title, boot_json: r#"{"server":false}"#, inline_graph_json: Some(&graph) }), &args[2])
        }
        _ => {
            eprintln!("usage: render_page live <out.html> [token] | render_page export <graph.json> <out.html>");
            std::process::exit(2);
        }
    };
    std::fs::write(out, html).unwrap_or_else(|e| panic!("{out}: {e}"));
}
