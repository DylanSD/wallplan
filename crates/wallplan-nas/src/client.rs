//! A blocking client for nasd: every call has a timeout, paths are checked (no `..`), and errors never carry the
//! key or the NAS's address.

use anyhow::{bail, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the NAS is and the key for it.
#[derive(Clone)]
pub struct Config {
    pub url: String,
    pub key: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Config { url: <hidden>, key: <hidden> }")
    }
}

/// Why there is no NAS to sync with this run.
#[derive(Debug, Clone, PartialEq)]
pub enum Off {
    /// `--no-nas` or `WALLPLAN_NAS=0`
    Disabled,
    NoKey,
    NoUrl,
}

impl std::fmt::Display for Off {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Off::Disabled => "turned off (--no-nas or WALLPLAN_NAS=0)",
            Off::NoKey => "no nasd key configured (NASD_KEY or ~/.config/wallplan/nasd-key)",
            Off::NoUrl => "no NAS address configured (WALLPLAN_NAS_URL or ~/.config/wallplan/nasd-url)",
        })
    }
}

fn config_dir() -> Option<PathBuf> {
    if let Some(x) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(x).join("wallplan"));
    }
    std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config").join("wallplan"))
}

fn first_line(p: &Path) -> Option<String> {
    let t = std::fs::read_to_string(p).ok()?;
    t.lines().map(str::trim).find(|l| !l.is_empty()).map(String::from)
}

/// Whether `WALLPLAN_NAS` turns sync off (`0`, `false`, `off`, `no`).
pub fn disabled_by_env() -> bool {
    std::env::var("WALLPLAN_NAS").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"))
}

impl Config {
    /// `WALLPLAN_NAS_URL` / `NASD_KEY`, else `~/.config/wallplan/nasd-url` / `nasd-key`. Ignores `WALLPLAN_NAS`.
    pub fn from_files_or_env() -> std::result::Result<Config, Off> {
        let dir = config_dir();
        let env = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let key = env("NASD_KEY").or_else(|| dir.as_ref().and_then(|d| first_line(&d.join("nasd-key")))).ok_or(Off::NoKey)?;
        let url = env("WALLPLAN_NAS_URL").or_else(|| dir.as_ref().and_then(|d| first_line(&d.join("nasd-url")))).ok_or(Off::NoUrl)?;
        Ok(Config { url: url.trim_end_matches('/').to_string(), key })
    }

    /// As [`Config::from_files_or_env`], unless sync is turned off by `WALLPLAN_NAS=0`.
    pub fn from_env() -> std::result::Result<Config, Off> {
        if disabled_by_env() {
            return Err(Off::Disabled);
        }
        Self::from_files_or_env()
    }
}

/// An error from nasd, or from reaching it (`status` 0).
#[derive(Debug, Clone)]
pub struct NasError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for NasError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self.status {
            0 => "the NAS didn't answer",
            400 => "bad path",
            401 => "the NAS refused the key",
            403 => "not allowed (read-only key, protected folder, or not on the home network)",
            404 => "not found",
            409 => "already exists",
            502 => "the NAS had a problem",
            507 => "the NAS is full",
            _ => "NAS error",
        };
        if self.message.is_empty() {
            write!(f, "{what}")
        } else {
            write!(f, "{what}: {}", self.message)
        }
    }
}
impl std::error::Error for NasError {}

/// nasd sends `"size": null` for folders.
fn null_as_zero<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
    Ok(Option::<u64>::deserialize(d)?.unwrap_or(0))
}

/// One entry of a folder listing.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub size: u64,
    #[serde(default)]
    pub modified: String,
}

impl Entry {
    /// A version of the entry from the listing alone (changes when the file is replaced).
    pub fn signature(&self) -> String {
        format!("{}@{}", self.size, self.modified)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Me {
    pub name: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub write: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Stat {
    #[serde(default)]
    pub dir: bool,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub size: u64,
    #[serde(default)]
    pub modified: String,
}

/// A nasd connection.
pub struct Nas {
    base: String,
    key: String,
    http: reqwest::blocking::Client,
}

impl std::fmt::Debug for Nas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Nas { .. }")
    }
}

/// Refuse paths that leave the key's folder or aren't plain relative paths.
pub fn check_path(p: &str) -> Result<()> {
    if p.starts_with('/') || p.contains('\\') || p.split('/').any(|s| s == ".." || s == ".") || p.contains('\0') {
        bail!("bad NAS path: {p:?}");
    }
    Ok(())
}

fn net(e: reqwest::Error) -> anyhow::Error {
    let e = e.without_url();
    let msg = if e.is_timeout() {
        "timed out".to_string()
    } else if e.is_connect() {
        "couldn't connect".to_string()
    } else {
        e.to_string()
    };
    NasError { status: 0, message: msg }.into()
}

/// Time for moving `bytes` (at a slow 2 MB/s, plus 20 s).
fn budget(bytes: u64) -> Duration {
    Duration::from_secs(20 + bytes / (2 << 20))
}

impl Nas {
    pub fn new(cfg: &Config) -> Result<Nas> {
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("wallplan/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(net)?;
        Ok(Nas { base: cfg.url.trim_end_matches('/').to_string(), key: cfg.key.clone(), http })
    }

    fn req(&self, m: reqwest::Method, ep: &str, q: &[(&str, &str)]) -> Result<reqwest::blocking::RequestBuilder> {
        for (k, v) in q {
            if matches!(*k, "path" | "from" | "to") {
                check_path(v)?;
            }
        }
        Ok(self.http.request(m, format!("{}{ep}", self.base)).bearer_auth(&self.key).query(q))
    }

    fn fail(resp: reqwest::blocking::Response) -> anyhow::Error {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        let message = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_else(|| body.chars().take(200).collect());
        NasError { status, message }.into()
    }

    fn send(rb: reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response> {
        let resp = rb.send().map_err(net)?;
        if resp.status().is_success() {
            Ok(resp)
        } else {
            Err(Self::fail(resp))
        }
    }

    /// Whether `e` is nasd's answer with this status.
    pub fn is_status(e: &anyhow::Error, status: u16) -> bool {
        e.downcast_ref::<NasError>().is_some_and(|n| n.status == status)
    }

    /// Whether `e` means the NAS couldn't be reached (vs. an answer).
    pub fn is_unreachable(e: &anyhow::Error) -> bool {
        e.downcast_ref::<NasError>().is_some_and(|n| n.status == 0 || n.status == 502)
    }

    pub fn health(&self) -> Result<()> {
        Self::send(self.http.get(format!("{}/health", self.base)).timeout(Duration::from_secs(3)))?;
        Ok(())
    }

    pub fn me(&self) -> Result<Me> {
        Self::send(self.req(reqwest::Method::GET, "/me", &[])?)?.json().map_err(net)
    }

    /// A folder's entries, or None when it doesn't exist.
    pub fn ls(&self, path: &str) -> Result<Option<Vec<Entry>>> {
        match Self::send(self.req(reqwest::Method::GET, "/ls", &[("path", path)])?) {
            Ok(r) => Ok(Some(r.json().map_err(net)?)),
            Err(e) if Self::is_status(&e, 404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn stat(&self, path: &str) -> Result<Option<Stat>> {
        match Self::send(self.req(reqwest::Method::GET, "/stat", &[("path", path)])?) {
            Ok(r) => Ok(Some(r.json().map_err(net)?)),
            Err(e) if Self::is_status(&e, 404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The file's ETag (a HEAD request), or None when it doesn't exist.
    pub fn etag(&self, path: &str) -> Result<Option<String>> {
        let resp = self.req(reqwest::Method::HEAD, "/file", &[("path", path)])?.send().map_err(net)?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(NasError { status: resp.status().as_u16(), message: String::new() }.into());
        }
        Ok(Some(etag_of(&resp).unwrap_or_else(|| last_modified(&resp))))
    }

    /// A small file's bytes and ETag, or None when it doesn't exist.
    pub fn get(&self, path: &str) -> Result<Option<(Vec<u8>, String)>> {
        match Self::send(self.req(reqwest::Method::GET, "/file", &[("path", path)])?) {
            Ok(r) => {
                let tag = etag_of(&r).unwrap_or_else(|| last_modified(&r));
                Ok(Some((r.bytes().map_err(net)?.to_vec(), tag)))
            }
            Err(e) if Self::is_status(&e, 404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Stream a file to `dest` (written to a temp file, then renamed). Returns its ETag, or None when missing.
    pub fn download(&self, path: &str, dest: &Path) -> Result<Option<String>> {
        let rb = self.req(reqwest::Method::GET, "/file", &[("path", path)])?.timeout(Duration::from_secs(600));
        let mut r = match Self::send(rb) {
            Ok(r) => r,
            Err(e) if Self::is_status(&e, 404) => return Ok(None),
            Err(e) => return Err(e),
        };
        let tag = etag_of(&r).unwrap_or_else(|| last_modified(&r));
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = dest.with_extension(format!("part{}", std::process::id()));
        {
            let mut f = std::fs::File::create(&tmp)?;
            r.copy_to(&mut f).map_err(net)?;
        }
        std::fs::rename(&tmp, dest)?;
        Ok(Some(tag))
    }

    /// Upload bytes. With `overwrite` false, returns false when the file already exists (409).
    pub fn put(&self, path: &str, body: Vec<u8>, overwrite: bool) -> Result<bool> {
        let n = body.len() as u64;
        let q: Vec<(&str, &str)> = if overwrite { vec![("path", path)] } else { vec![("path", path), ("overwrite", "false")] };
        match Self::send(self.req(reqwest::Method::PUT, "/file", &q)?.timeout(budget(n)).body(body)) {
            Ok(_) => Ok(true),
            Err(e) if !overwrite && Self::is_status(&e, 409) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Upload a file from disk (streamed).
    pub fn put_file(&self, path: &str, file: &Path, overwrite: bool) -> Result<bool> {
        let f = std::fs::File::open(file)?;
        let n = f.metadata()?.len();
        let q: Vec<(&str, &str)> = if overwrite { vec![("path", path)] } else { vec![("path", path), ("overwrite", "false")] };
        let body = reqwest::blocking::Body::sized(f, n);
        match Self::send(self.req(reqwest::Method::PUT, "/file", &q)?.timeout(budget(n)).body(body)) {
            Ok(_) => Ok(true),
            Err(e) if !overwrite && Self::is_status(&e, 409) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Delete a file or folder. Returns false when it wasn't there.
    pub fn delete(&self, path: &str, recursive: bool) -> Result<bool> {
        let q: Vec<(&str, &str)> = if recursive { vec![("path", path), ("recursive", "true")] } else { vec![("path", path)] };
        match Self::send(self.req(reqwest::Method::DELETE, "/file", &q)?) {
            Ok(_) => Ok(true),
            Err(e) if Self::is_status(&e, 404) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn mkdir(&self, path: &str) -> Result<()> {
        Self::send(self.req(reqwest::Method::POST, "/mkdir", &[("path", path)])?)?;
        Ok(())
    }

    /// Move or rename. Without `overwrite`, returns false when `to` already exists (409).
    pub fn mv(&self, from: &str, to: &str, overwrite: bool) -> Result<bool> {
        let q: Vec<(&str, &str)> =
            if overwrite { vec![("from", from), ("to", to), ("overwrite", "true")] } else { vec![("from", from), ("to", to)] };
        match Self::send(self.req(reqwest::Method::POST, "/move", &q)?.timeout(Duration::from_secs(60))) {
            Ok(_) => Ok(true),
            Err(e) if !overwrite && Self::is_status(&e, 409) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

fn etag_of(r: &reqwest::blocking::Response) -> Option<String> {
    r.headers().get("etag").and_then(|v| v.to_str().ok()).map(|s| s.trim_matches('"').to_string())
}

fn last_modified(r: &reqwest::blocking::Response) -> String {
    let lm = r.headers().get("last-modified").and_then(|v| v.to_str().ok()).unwrap_or("");
    let len = r.headers().get("content-length").and_then(|v| v.to_str().ok()).unwrap_or("");
    format!("{len}@{lm}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_checked() {
        assert!(check_path("p/maps/abc/graph.json.gz").is_ok());
        assert!(check_path("").is_ok());
        for bad in ["../x", "a/../b", "/abs", "a/./b", "a\\b"] {
            assert!(check_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_debug_hides_secrets() {
        let c = Config { url: "http://nas.local:8440/nas/v1".into(), key: "secret".into() };
        let s = format!("{c:?}");
        assert!(!s.contains("secret") && !s.contains("nas.local"));
    }
}
