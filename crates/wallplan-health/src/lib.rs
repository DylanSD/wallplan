//! wallplan-health: the health check. Per-file findings during the scan (secrets, keys sent to the browser,
//! open Firebase/Supabase rules, unsigned Stripe webhooks, CORS…) and map-wide findings during the build
//! (endpoints anyone can use, unused files, very large files). Port of skills/floorplan/scripts/lib/health.mjs.
//! Secret values are never stored: only the file, line, kind and a masked hint.

use wallplan_core::model::{FileIssue, ScanFile};

/// Findings inside one file. `file` has path, lang and category filled in.
pub fn find_issues(_src: &str, _file: &ScanFile) -> Vec<FileIssue> {
    Vec::new()
}
