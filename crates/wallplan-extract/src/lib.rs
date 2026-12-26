//! wallplan-extract: what one file defines, imports, serves and calls. See docs/rust/CONTRACT.md.

use wallplan_core::model::{Call, HostRef, Import, Route, Symbol};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extracted {
    pub doc: Option<String>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    pub routes: Vec<Route>,
    pub calls: Vec<Call>,
    pub hosts: Vec<HostRef>,
}

/// Facts for one file. Never panics; unknown languages give an empty result.
pub fn extract(_src: &str, _lang: &str, _path: &str) -> Extracted {
    Extracted::default()
}
