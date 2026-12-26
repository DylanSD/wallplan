//! wallplan-viewer: the browser viewer (HTML, JS, CSS, the bundled ELK layout engine and fonts) embedded in the
//! binary, and the function that assembles the page. Used by the server (live page) and the build (a
//! self-contained index.html / export).

pub struct Page<'a> {
    pub title: &'a str,
    /// JSON object the page boots from. Live: {"server":true,"token":"…","api":"/api"}. Export: {"server":false}.
    pub boot_json: &'a str,
    /// The whole graph inline, for a self-contained file. None when the page loads boards from the server.
    pub inline_graph_json: Option<&'a str>,
}

/// The complete HTML page.
pub fn render(page: &Page) -> String {
    format!("<!DOCTYPE html><title>{}</title><script>window.WALLPLAN_BOOT={};</script>", page.title, page.boot_json)
}

/// A static asset by path (e.g. "ui/20-health.js"), with its MIME type.
pub fn asset(_path: &str) -> Option<(&'static [u8], &'static str)> {
    None
}
