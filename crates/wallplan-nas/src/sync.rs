//! Syncing one map folder with its project folder on the NAS:
//!
//! ```text
//! <project>/maps/<version>/<inputs>/   graph.json.gz, graph.ndjson.gz, scan.ndjson.gz, index.html.gz, map.json
//! <project>/branches/<branch>.json     the latest map of each branch
//! <project>/shared/architecture.json   inputs people write, synced like the database
//! <project>/shared/descriptions/*.json
//! <project>/wallplan.db                user data only (comments, edits, positions, flows, ...)
//! <project>/wallplan.db.lock           who is writing wallplan.db / shared/ right now
//! ```
//!
//! Maps are immutable: uploaded under a temporary name and moved into place without overwriting (another device
//! that got there first wins; theirs is the same map). The database and inputs are written under the lock: merge
//! the NAS's copy in when it changed since our last sync, upload to a temporary name, move it over.
//! What was last synced is kept in `<map>/.cache/nas.json`.

use crate::client::Nas;
use crate::version::{input_files, CodeVersion};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wallplan_store::{MergeStats, Store};

/// Files of a map, as (path in the map folder, name on the NAS, gzipped).
pub const MAP_FILES: &[(&str, &str)] = &[
    ("graph.json", "graph.json.gz"),
    ("graph.ndjson", "graph.ndjson.gz"),
    (".cache/scan.ndjson", "scan.ndjson.gz"),
    ("index.html", "index.html.gz"),
];

/// A map's identity on the NAS: the code version and the inputs it was built from.
#[derive(Debug, Clone, PartialEq)]
pub struct MapKey {
    pub code: CodeVersion,
    pub inputs: String,
}

impl MapKey {
    pub fn dir(&self) -> String {
        format!("maps/{}/{}", self.code.version, self.inputs)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct InputState {
    /// The NAS's version of the file (`size@modified`) when last synced.
    pub remote: String,
    /// sha256 of the file's content when last synced.
    pub sha: String,
}

/// What was last synced (`<map>/.cache/nas.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub project: String,
    /// ETag of the NAS's wallplan.db when last synced.
    #[serde(default)]
    pub db_etag: Option<String>,
    /// This database's user data fingerprint when it last matched the NAS's.
    #[serde(default)]
    pub db_digest: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, InputState>,
    #[serde(default)]
    pub last_sync: Option<String>,
    /// Set when a sync failed (the NAS was down): local changes wait for the next one.
    #[serde(default)]
    pub last_error: Option<String>,
}

/// The NAS's lock file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockInfo {
    pub device: String,
    pub pid: u32,
    pub at: String,
    pub expires: String,
    #[serde(default)]
    pub expires_ms: u64,
    #[serde(default)]
    pub id: String,
}

impl LockInfo {
    pub fn expired(&self) -> bool {
        let exp = if self.expires_ms > 0 { Some(self.expires_ms) } else { parse_iso_ms(&self.expires) };
        exp.is_none_or(|e| e <= now_ms())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DbPull {
    /// No database on the NAS yet.
    NoRemote,
    Unchanged,
    Merged(MergeStats),
}

#[derive(Debug, Clone, PartialEq)]
pub enum DbPush {
    UpToDate,
    /// Uploaded; with what was merged in first when the NAS's copy had changed.
    Pushed(Option<MergeStats>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputChange {
    Downloaded(String),
    Uploaded(String),
    /// Both sides changed it: the NAS's copy is kept, ours saved as this file.
    Conflict { name: String, saved_as: PathBuf },
}

/// One map folder synced with one project on the NAS.
pub struct Sync {
    pub nas: Nas,
    pub project: String,
    pub device: String,
    pub map_dir: PathBuf,
    /// How long a lock is good for before another device may take it over.
    pub lock_ttl: Duration,
    /// How long to wait for another device's lock.
    pub lock_wait: Duration,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// `2026-12-26T16:47:08.412Z` for milliseconds since the epoch.
pub fn iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", rem / 3600, (rem % 3600) / 60, rem % 60, ms % 1000)
}

/// Milliseconds since the epoch of `YYYY-MM-DDTHH:MM:SS[.mmm]Z`.
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, dd) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':').map(|x| x.parse::<i64>());
    let (hh, mm, ss) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    let ms: i64 = format!("{frac:0<3}")[..3].parse().ok()?;
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + dd - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 86_400 + hh * 3600 + mm * 60 + ss) * 1000) + ms).ok()
}

pub fn random_id() -> String {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).expect("the system's random number source");
    hex::encode(b)
}

fn sha_file(p: &Path) -> Option<String> {
    let bytes = std::fs::read(p).ok()?;
    Some(hex::encode(Sha256::digest(&bytes)))
}

fn remove_db(p: &Path) {
    for s in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{s}", p.display()));
    }
}

fn gzip(src: &Path, dest: &Path) -> Result<()> {
    let mut r = std::fs::File::open(src)?;
    let mut w = flate2::write::GzEncoder::new(std::fs::File::create(dest)?, flate2::Compression::fast());
    std::io::copy(&mut r, &mut w)?;
    w.finish()?;
    Ok(())
}

fn gunzip(src: &Path, dest: &Path) -> Result<()> {
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = dest.with_extension("nas-tmp");
    {
        let mut r = flate2::read::GzDecoder::new(std::fs::File::open(src)?);
        let mut w = std::fs::File::create(&tmp)?;
        std::io::copy(&mut r, &mut w)?;
    }
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

/// The lock, held until released (or dropped).
pub struct Lock<'a> {
    sync: &'a Sync,
    pub info: LockInfo,
    released: bool,
}

impl Lock<'_> {
    pub fn release(mut self) -> Result<()> {
        self.released = true;
        self.sync.release(&self.info)
    }
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        if !self.released {
            let _ = self.sync.release(&self.info);
        }
    }
}

impl Sync {
    pub fn new(nas: Nas, project: &str, device: &str, map_dir: &Path) -> Sync {
        Sync {
            nas,
            project: project.to_string(),
            device: device.to_string(),
            map_dir: map_dir.to_path_buf(),
            lock_ttl: Duration::from_secs(60),
            lock_wait: Duration::from_secs(20),
        }
    }

    /// A path inside the project's folder on the NAS.
    pub fn path(&self, rel: &str) -> String {
        if rel.is_empty() {
            self.project.clone()
        } else {
            format!("{}/{rel}", self.project)
        }
    }

    fn work(&self) -> Result<PathBuf> {
        let d = self.map_dir.join(".cache").join("nas");
        std::fs::create_dir_all(&d)?;
        Ok(d)
    }

    fn db_file(&self) -> PathBuf {
        self.map_dir.join("wallplan.db")
    }

    pub fn state_file(&self) -> PathBuf {
        self.map_dir.join(".cache").join("nas.json")
    }

    pub fn load_state(&self) -> State {
        let s: State = std::fs::read_to_string(self.state_file())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if s.project == self.project {
            s
        } else {
            State { project: self.project.clone(), ..Default::default() }
        }
    }

    pub fn save_state(&self, s: &State) -> Result<()> {
        let f = self.state_file();
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = f.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
        std::fs::rename(tmp, f)?;
        Ok(())
    }

    /// Record a failed sync (shown by `wallplan nas status`), or clear it after a good one.
    pub fn note_result(&self, err: Option<&anyhow::Error>) {
        let mut s = self.load_state();
        match err {
            Some(e) => s.last_error = Some(format!("{} at {}", e, iso(now_ms()))),
            None => {
                s.last_error = None;
                s.last_sync = Some(iso(now_ms()));
            }
        }
        let _ = self.save_state(&s);
    }

    /// Upload `local` (a file) to `rel` atomically: to a temporary name, then moved over it.
    fn put_atomic(&self, rel: &str, local: &Path) -> Result<()> {
        let tmp = self.path(&format!("{rel}.tmp-{}", random_id()));
        self.nas.put_file(&tmp, local, true)?;
        if let Err(e) = self.nas.mv(&tmp, &self.path(rel), true) {
            let _ = self.nas.delete(&tmp, false);
            return Err(e);
        }
        Ok(())
    }

    fn put_bytes_atomic(&self, rel: &str, bytes: Vec<u8>) -> Result<()> {
        let tmp = self.path(&format!("{rel}.tmp-{}", random_id()));
        self.nas.put(&tmp, bytes, true)?;
        if let Err(e) = self.nas.mv(&tmp, &self.path(rel), true) {
            let _ = self.nas.delete(&tmp, false);
            return Err(e);
        }
        Ok(())
    }

    // ------------------------------------------------------------------ lock

    pub fn lock_path(&self) -> String {
        self.path("wallplan.db.lock")
    }

    /// Who holds the lock now, if anyone.
    pub fn lock_holder(&self) -> Result<Option<LockInfo>> {
        Ok(self.nas.get(&self.lock_path())?.and_then(|(b, _)| serde_json::from_slice(&b).ok()))
    }

    /// Take the lock: create the lock file only if there is none; take over an expired one; else wait (up to
    /// `lock_wait`) for its holder to finish.
    pub fn lock(&self) -> Result<Lock<'_>> {
        let deadline = std::time::Instant::now() + self.lock_wait;
        loop {
            let now = now_ms();
            let exp = now + self.lock_ttl.as_millis() as u64;
            let info = LockInfo {
                device: self.device.clone(),
                pid: std::process::id(),
                at: iso(now),
                expires: iso(exp),
                expires_ms: exp,
                id: random_id(),
            };
            if self.nas.put(&self.lock_path(), serde_json::to_vec(&info)?, false)? {
                return Ok(Lock { sync: self, info, released: false });
            }
            match self.nas.get(&self.lock_path())? {
                None => continue, // released meanwhile
                Some((bytes, _)) => {
                    let held: Option<LockInfo> = serde_json::from_slice(&bytes).ok();
                    if held.as_ref().is_none_or(|h| h.expired()) {
                        // a stale lock (its holder died): take it over, if it's still the same one
                        if self.nas.get(&self.lock_path())?.is_some_and(|(b, _)| b == bytes) {
                            self.nas.delete(&self.lock_path(), false)?;
                        }
                        continue;
                    }
                    if std::time::Instant::now() >= deadline {
                        let h = held.unwrap();
                        bail!("the NAS's copy is being written by {} (pid {}, since {})", h.device, h.pid, h.at);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    fn release(&self, info: &LockInfo) -> Result<()> {
        if let Some((b, _)) = self.nas.get(&self.lock_path())? {
            let held: Option<LockInfo> = serde_json::from_slice(&b).ok();
            if held.is_some_and(|h| h.id == info.id) {
                self.nas.delete(&self.lock_path(), false)?;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ database

    /// Merge the NAS's database into ours when it changed since our last sync.
    pub fn pull_db(&self) -> Result<DbPull> {
        let remote = self.path("wallplan.db");
        let Some(tag) = self.nas.etag(&remote)? else { return Ok(DbPull::NoRemote) };
        let mut st = self.load_state();
        if st.db_etag.as_deref() == Some(tag.as_str()) {
            return Ok(DbPull::Unchanged);
        }
        let (stats, tag, in_sync) = self.download_and_merge(&remote)?;
        st.db_etag = Some(tag);
        if let Some(d) = in_sync {
            st.db_digest = Some(d);
        }
        self.save_state(&st)?;
        Ok(DbPull::Merged(stats))
    }

    /// Download the NAS's database and merge it in. Returns the stats, its ETag, and our digest when ours now
    /// holds exactly what the NAS holds (nothing of ours left to push).
    fn download_and_merge(&self, remote: &str) -> Result<(MergeStats, String, Option<String>)> {
        let dl = self.work()?.join(format!("pull-{}.db", random_id()));
        let tag = self.nas.download(remote, &dl)?.context("the NAS's database vanished")?;
        let res = (|| -> Result<(MergeStats, Option<String>)> {
            let mut store = Store::open(&self.db_file())?;
            let stats = store.merge_user_data_from(&dl)?;
            let theirs = Store::open(&dl)?.user_data_digest()?;
            let ours = store.user_data_digest()?;
            Ok((stats, (ours == theirs).then_some(ours)))
        })();
        remove_db(&dl);
        let (stats, in_sync) = res?;
        Ok((stats, tag, in_sync))
    }

    /// Whether our user data changed since it last matched the NAS's.
    pub fn db_dirty(&self) -> Result<bool> {
        let st = self.load_state();
        let d = Store::open(&self.db_file())?.user_data_digest()?;
        Ok(st.db_digest.as_deref() != Some(d.as_str()))
    }

    /// With the lock held: merge the NAS's copy in when it changed, then upload ours.
    pub fn push_db_locked(&self) -> Result<DbPush> {
        let remote = self.path("wallplan.db");
        let mut st = self.load_state();
        let tag = self.nas.etag(&remote)?;
        let digest = Store::open(&self.db_file())?.user_data_digest()?;
        if tag.is_some() && st.db_etag == tag && st.db_digest.as_deref() == Some(digest.as_str()) {
            return Ok(DbPush::UpToDate);
        }
        let mut merged = None;
        if tag.is_some() && st.db_etag != tag {
            let (stats, t, in_sync) = self.download_and_merge(&remote)?;
            st.db_etag = Some(t);
            if let Some(d) = in_sync {
                // ours is now exactly theirs: nothing to upload
                st.db_digest = Some(d);
                self.save_state(&st)?;
                return Ok(DbPush::UpToDate);
            }
            merged = Some(stats);
        }
        let out = self.work()?.join(format!("push-{}.db", random_id()));
        let store = Store::open(&self.db_file())?;
        let digest = store.user_data_digest()?;
        store.export_user_data(&out)?;
        drop(store);
        let res = self.put_atomic("wallplan.db", &out);
        remove_db(&out);
        res?;
        st.db_etag = self.nas.etag(&remote)?;
        st.db_digest = Some(digest);
        self.save_state(&st)?;
        Ok(DbPush::Pushed(merged))
    }

    // ------------------------------------------------------------------ inputs

    /// The NAS's inputs, by name relative to the map folder, with their `size@modified`.
    fn remote_inputs(&self) -> Result<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        for e in self.nas.ls(&self.path("shared"))?.unwrap_or_default() {
            if !e.dir && e.name == "architecture.json" {
                out.insert(e.name.clone(), e.signature());
            }
        }
        for e in self.nas.ls(&self.path("shared/descriptions"))?.unwrap_or_default() {
            if !e.dir && e.name.ends_with(".json") && !e.name.contains(".tmp-") {
                out.insert(format!("descriptions/{}", e.name), e.signature());
            }
        }
        Ok(out)
    }

    fn conflict_copy(&self, name: &str) -> PathBuf {
        let flat = name.replace('/', "_");
        let stem = flat.strip_suffix(".json").unwrap_or(&flat);
        self.map_dir.join("conflicts").join(format!("{stem}.conflict-{}.json", self.device))
    }

    /// Download inputs that changed on the NAS. When ours changed too, the NAS's copy is kept and ours is saved
    /// in `<map>/conflicts/<name>.conflict-<device>.json`.
    pub fn pull_inputs(&self) -> Result<Vec<InputChange>> {
        let mut st = self.load_state();
        let mut changes = Vec::new();
        for (name, sig) in self.remote_inputs()? {
            let known = st.inputs.get(&name).cloned();
            if known.as_ref().is_some_and(|k| k.remote == sig) {
                continue;
            }
            let local = self.map_dir.join(&name);
            let local_sha = sha_file(&local);
            let dl = self.work()?.join(format!("input-{}", random_id()));
            if self.nas.download(&self.path(&format!("shared/{name}")), &dl)?.is_none() {
                continue;
            }
            let remote_sha = sha_file(&dl).unwrap_or_default();
            let same = local_sha.as_deref() == Some(remote_sha.as_str());
            let ours_unchanged = local_sha.is_none() || known.as_ref().is_some_and(|k| Some(&k.sha) == local_sha.as_ref());
            if !same && !ours_unchanged {
                let saved = self.conflict_copy(&name);
                std::fs::create_dir_all(saved.parent().unwrap())?;
                std::fs::copy(&local, &saved)?;
                changes.push(InputChange::Conflict { name: name.clone(), saved_as: saved });
            } else if !same {
                changes.push(InputChange::Downloaded(name.clone()));
            }
            if !same {
                std::fs::create_dir_all(local.parent().unwrap())?;
                std::fs::rename(&dl, &local).or_else(|_| std::fs::copy(&dl, &local).map(|_| ()))?;
            }
            let _ = std::fs::remove_file(&dl);
            st.inputs.insert(name, InputState { remote: sig, sha: remote_sha });
        }
        self.save_state(&st)?;
        Ok(changes)
    }

    /// With the lock held: pull, then upload inputs that changed here since the last sync.
    pub fn push_inputs_locked(&self) -> Result<Vec<InputChange>> {
        let mut changes = self.pull_inputs()?;
        let mut st = self.load_state();
        for name in input_files(&self.map_dir) {
            let Some(sha) = sha_file(&self.map_dir.join(&name)) else { continue };
            if st.inputs.get(&name).is_some_and(|k| k.sha == sha) {
                continue;
            }
            let rel = format!("shared/{name}");
            self.put_atomic(&rel, &self.map_dir.join(&name))?;
            let sig = self.nas.stat(&self.path(&rel))?.map(|s| format!("{}@{}", s.size, s.modified)).unwrap_or_default();
            st.inputs.insert(name.clone(), InputState { remote: sig, sha });
            changes.push(InputChange::Uploaded(name));
        }
        self.save_state(&st)?;
        Ok(changes)
    }

    /// Pull inputs and the database (no lock needed).
    pub fn pull(&self) -> Result<(Vec<InputChange>, DbPull)> {
        let inputs = self.pull_inputs()?;
        let db = self.pull_db()?;
        Ok((inputs, db))
    }

    /// Push inputs and the database under one lock.
    pub fn push(&self) -> Result<(Vec<InputChange>, DbPush)> {
        let lock = self.lock()?;
        let inputs = self.push_inputs_locked();
        let db = inputs.as_ref().ok().map(|_| self.push_db_locked());
        lock.release()?;
        let inputs = inputs?;
        Ok((inputs, db.unwrap()?))
    }

    // ------------------------------------------------------------------ maps

    /// The NAS's record of the map for `key` (its map.json), if one was uploaded.
    pub fn map_info(&self, key: &MapKey) -> Result<Option<Value>> {
        Ok(self
            .nas
            .get(&self.path(&format!("{}/map.json", key.dir())))?
            .and_then(|(b, _)| serde_json::from_slice(&b).ok()))
    }

    /// Download the map for `key` into the map folder (graph.json, graph.ndjson, the scan, index.html), when the
    /// NAS has it. Returns its map.json. Doesn't import it into the database.
    pub fn fetch_map(&self, key: &MapKey) -> Result<Option<Value>> {
        let Some(info) = self.map_info(key)? else { return Ok(None) };
        let work = self.work()?;
        for (local, name) in MAP_FILES {
            let listed = info["files"].as_array().is_some_and(|a| a.iter().any(|f| f.as_str() == Some(name)));
            if !listed {
                continue;
            }
            let dl = work.join(format!("{name}.{}", random_id()));
            if self.nas.download(&self.path(&format!("{}/{name}", key.dir())), &dl)?.is_none() {
                bail!("the NAS's map {} is missing {name}", key.dir());
            }
            let res = gunzip(&dl, &self.map_dir.join(local));
            let _ = std::fs::remove_file(&dl);
            res?;
        }
        Ok(Some(info))
    }

    /// Upload the map folder's map under `key`. Returns false when the NAS already had one (another device got
    /// there first), which is fine: it's the same map.
    pub fn upload_map(&self, key: &MapKey, report: &str) -> Result<bool> {
        if self.map_info(key)?.is_some() {
            return Ok(false);
        }
        let work = self.work()?;
        let tmp_dir = format!("{}.tmp-{}", key.dir(), random_id());
        let mut files = Vec::new();
        let res = (|| -> Result<bool> {
            for (local, name) in MAP_FILES {
                let src = self.map_dir.join(local);
                if !src.is_file() {
                    continue;
                }
                let gz = work.join(format!("{name}.{}", random_id()));
                gzip(&src, &gz)?;
                let r = self.nas.put_file(&self.path(&format!("{tmp_dir}/{name}")), &gz, true);
                let _ = std::fs::remove_file(&gz);
                r?;
                files.push(name.to_string());
            }
            let info = json!({
                "schema": "wallplan/nas-map@1",
                "version": key.code.version,
                "commit": key.code.commit,
                "branch": key.code.branch,
                "dirty": key.code.dirty,
                "inputs": key.inputs,
                "device": self.device,
                "at": iso(now_ms()),
                "wallplan": env!("CARGO_PKG_VERSION"),
                "files": files,
                "report": report,
            });
            self.nas.put(&self.path(&format!("{tmp_dir}/map.json")), serde_json::to_vec_pretty(&info)?, true)?;
            self.nas.mv(&self.path(&tmp_dir), &self.path(&key.dir()), false)
        })();
        match res {
            Ok(true) => Ok(true),
            other => {
                let _ = self.nas.delete(&self.path(&tmp_dir), true);
                other
            }
        }
    }

    /// Point `branches/<branch>.json` at the map for `key`.
    pub fn set_branch(&self, key: &MapKey) -> Result<()> {
        let Some(branch) = &key.code.branch else { return Ok(()) };
        let body = json!({
            "version": key.code.version, "commit": key.code.commit, "inputs": key.inputs, "map": key.dir(),
            "at": iso(now_ms()), "device": self.device,
        });
        self.put_bytes_atomic(&format!("branches/{branch}.json"), serde_json::to_vec_pretty(&body)?)
    }

    /// Every map on the NAS: (code version, inputs, its map.json).
    pub fn list_maps(&self) -> Result<Vec<(String, String, Value)>> {
        let mut out = Vec::new();
        for v in self.nas.ls(&self.path("maps"))?.unwrap_or_default().into_iter().filter(|e| e.dir) {
            for i in self.nas.ls(&self.path(&format!("maps/{}", v.name)))?.unwrap_or_default() {
                if !i.dir || i.name.contains(".tmp-") {
                    continue;
                }
                let info = self
                    .nas
                    .get(&self.path(&format!("maps/{}/{}/map.json", v.name, i.name)))?
                    .and_then(|(b, _)| serde_json::from_slice(&b).ok())
                    .unwrap_or(Value::Null);
                out.push((v.name.clone(), i.name.clone(), info));
            }
        }
        Ok(out)
    }

    /// Every branch file: (branch, its content).
    pub fn list_branches(&self) -> Result<Vec<(String, Value)>> {
        let mut out = Vec::new();
        let mut stack = vec![String::new()];
        while let Some(sub) = stack.pop() {
            let dir = if sub.is_empty() { "branches".to_string() } else { format!("branches/{sub}") };
            for e in self.nas.ls(&self.path(&dir))?.unwrap_or_default() {
                let name = if sub.is_empty() { e.name.clone() } else { format!("{sub}/{}", e.name) };
                if e.dir {
                    stack.push(name);
                } else if let Some(b) = name.strip_suffix(".json") {
                    let v = self
                        .nas
                        .get(&self.path(&format!("branches/{name}")))?
                        .and_then(|(b, _)| serde_json::from_slice(&b).ok())
                        .unwrap_or(Value::Null);
                    out.push((b.to_string(), v));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips() {
        for ms in [0u64, 1_798_000_000_123, 951_782_400_000 /* 2000-02-29 */, 4_102_444_799_999] {
            assert_eq!(parse_iso_ms(&iso(ms)), Some(ms), "{}", iso(ms));
        }
        assert_eq!(iso(1_798_303_628_412), "2026-12-26T16:47:08.412Z");
        assert_eq!(parse_iso_ms("2026-12-26T16:47:08Z"), Some(1_798_303_628_000));
        assert_eq!(parse_iso_ms("nonsense"), None);
    }

    #[test]
    fn lock_expiry() {
        let mut l = LockInfo { device: "d".into(), pid: 1, at: iso(0), expires: iso(now_ms() + 60_000), expires_ms: 0, id: "x".into() };
        assert!(!l.expired());
        l.expires = iso(now_ms() - 1);
        assert!(l.expired());
        l.expires = "garbage".into();
        assert!(l.expired(), "an unreadable lock counts as stale");
    }
}
