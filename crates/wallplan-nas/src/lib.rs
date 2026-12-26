//! wallplan-nas: share maps and user data between devices through nasd, a small HTTP file API on a NAS.
//!
//! - [`client`]: a blocking nasd client (timeouts on every call; errors never carry the key or address);
//! - [`version`]: what a map was built from (git commit, uncommitted changes, inputs) and the project's name;
//! - [`sync`]: one map folder synced with its project folder: maps by version, the user database (merged, under a
//!   lock), architecture.json and descriptions.
//!
//! Configuration comes from the environment or `~/.config/wallplan/` (never from the repo): `WALLPLAN_NAS_URL` /
//! `nasd-url`, `NASD_KEY` / `nasd-key`. `WALLPLAN_NAS=0` turns syncing off.

pub mod client;
pub mod sync;
pub mod version;

pub use client::{Config, Nas, NasError, Off};
pub use sync::{DbPull, DbPush, InputChange, LockInfo, MapKey, State, Sync};
pub use version::{code_version, device_name, inputs_hash, project_slug, CodeVersion};

/// Connect with the configured NAS and check that it answers. `Err` says why there's no sync this run.
pub fn connect(cfg: Result<Config, Off>) -> Result<Nas, String> {
    let cfg = cfg.map_err(|o| o.to_string())?;
    let nas = Nas::new(&cfg).map_err(|e| e.to_string())?;
    nas.health().map_err(|e| e.to_string())?;
    Ok(nas)
}
