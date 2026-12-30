//! Self-update from the newest GitHub release.
//!
//! The app asks GitHub for the latest release of its repository, and if that is newer than the
//! running version it downloads `Tidy.exe`, checks it (size, SHA-256 when GitHub gives one, and
//! the "MZ" header of a Windows program), then swaps it in for the running file. The old file is
//! kept as `Tidy.exe.old` until the next start. Nothing else is sent: no ID, no folder names, no
//! file names. The request carries only a generic user agent ("Tidy/<version>").

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The repository that publishes Tidy.
pub const REPO: &str = "clovr1/tidy";
/// Name of the program file inside each release.
pub const ASSET: &str = "Tidy.exe";
const MAX_DOWNLOAD: u64 = 100 * 1024 * 1024;

pub fn latest_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

fn numbers(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0))
        .collect()
}

/// `is_newer("v0.10.0", "0.9.3")` is true. Missing parts count as 0.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let (mut a, mut b) = (numbers(latest), numbers(current));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

/// Reads GitHub's "latest release" answer.
pub fn parse_release(json: &str) -> Result<Release, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("unreadable answer: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("no version in the answer")?;
    let assets = v["assets"].as_array().ok_or("no files in the release")?;
    let a = assets
        .iter()
        .find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(ASSET)))
        .ok_or_else(|| format!("the release has no {ASSET}"))?;
    let url = a["browser_download_url"].as_str().ok_or("no download link")?.to_string();
    if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
        return Err("the download link is not https".into());
    }
    let sha256 = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|s| s.to_ascii_lowercase());
    Ok(Release { version: tag.trim_start_matches(['v', 'V']).to_string(), url, sha256, size: a["size"].as_u64() })
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .user_agent(concat!("Tidy/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Ok(Some(release)) when a newer one exists, Ok(None) when this is the newest.
pub fn check(api_url: &str, current: &str) -> Result<Option<Release>, String> {
    let body = agent()
        .get(api_url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let r = parse_release(&body)?;
    Ok(is_newer(&r.version, current).then_some(r))
}

/// Downloads the program file to `dest` and checks it. On any doubt the file is removed.
pub fn download(rel: &Release, dest: &Path) -> Result<(), String> {
    let result = download_inner(rel, dest);
    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

fn download_inner(rel: &Release, dest: &Path) -> Result<(), String> {
    let resp = agent().get(&rel.url).call().map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader().take(MAX_DOWNLOAD + 1);
    let mut file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    let mut head = [0u8; 2];
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if total == 0 && n >= 2 {
            head = [buf[0], buf[1]];
        }
        total += n as u64;
        if total > MAX_DOWNLOAD {
            return Err("the download is too large".into());
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if total < 4 {
        return Err("the download is empty".into());
    }
    if let Some(size) = rel.size {
        if size != total {
            return Err(format!("wrong size: expected {size} bytes, got {total}"));
        }
    }
    if let Some(want) = &rel.sha256 {
        let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if &got != want {
            return Err("the checksum does not match".into());
        }
    }
    if cfg!(windows) && &head != b"MZ" {
        return Err("the file is not a Windows program".into());
    }
    Ok(())
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Where the download goes: next to the running file, so the swap is one rename.
pub fn staging_path(current: &Path) -> PathBuf {
    with_suffix(current, ".new")
}

/// Puts `new` in place of `current`. The running file is renamed (Windows allows that),
/// kept as `.old`, and rolled back if the second step fails.
pub fn swap_in(current: &Path, new: &Path) -> Result<(), String> {
    let old = with_suffix(current, ".old");
    let _ = fs::remove_file(&old);
    fs::rename(current, &old).map_err(|e| format!("cannot replace the program file: {e}"))?;
    if let Err(e) = fs::rename(new, current) {
        let _ = fs::rename(&old, current);
        return Err(format!("cannot put the new version in place: {e}"));
    }
    Ok(())
}

/// Removes the leftovers of an earlier update.
pub fn cleanup(current: &Path) {
    let _ = fs::remove_file(with_suffix(current, ".old"));
    let _ = fs::remove_file(staging_path(current));
}

/// Marker file: when it exists, the app never checks for updates.
pub fn opt_out_file() -> PathBuf {
    crate::default_log().with_file_name("no-auto-update")
}

pub fn auto_update_enabled() -> bool {
    !opt_out_file().exists()
}

pub fn set_auto_update(on: bool) {
    let f = opt_out_file();
    if on {
        let _ = fs::remove_file(f);
    } else {
        if let Some(p) = f.parent() {
            let _ = fs::create_dir_all(p);
        }
        let _ = fs::write(f, b"");
    }
}

/// Everything in one go: check, download next to `current`, verify, swap.
/// Ok(Some(version)) when a new version is now installed.
pub fn update_now(api_url: &str, current_version: &str, current_exe: &Path) -> Result<Option<String>, String> {
    cleanup(current_exe);
    let Some(rel) = check(api_url, current_version)? else { return Ok(None) };
    let staged = staging_path(current_exe);
    download(&rel, &staged)?;
    swap_in(current_exe, &staged).inspect_err(|_| {
        let _ = fs::remove_file(&staged);
    })?;
    Ok(Some(rel.version))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp(tag: &str) -> PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("tidy-up-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn hex(data: &[u8]) -> String {
        Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Serves `/api` (the release JSON) and `/Tidy.exe` (the bytes) on localhost; returns the base address.
    fn serve(file: Vec<u8>, digest: Option<String>, size_lie: Option<u64>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let b = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut line = String::new();
                {
                    let mut r = BufReader::new(&stream);
                    r.read_line(&mut line).unwrap();
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        if h.trim().is_empty() {
                            break;
                        }
                    }
                }
                let (ctype, body): (&str, Vec<u8>) = if line.contains("/api") {
                    let digest = digest.as_ref().map(|d| format!(r#","digest":"sha256:{d}""#)).unwrap_or_default();
                    let json = format!(
                        r#"{{"tag_name":"v9.9.9","assets":[{{"name":"other.txt","browser_download_url":"{b}/x"}},{{"name":"Tidy.exe","browser_download_url":"{b}/Tidy.exe","size":{}{digest}}}]}}"#,
                        size_lie.unwrap_or(file.len() as u64)
                    );
                    ("application/json", json.into_bytes())
                } else {
                    ("application/octet-stream", file.clone())
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        base
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("v0.10.0", "0.9.3"));
        assert!(is_newer("1.0", "0.99.99"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("v0.2", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("garbage", "0.2.0"));
    }

    #[test]
    fn release_json_is_read_strictly() {
        let ok = r#"{"tag_name":"v0.3.0","assets":[{"name":"Tidy.exe","browser_download_url":"https://github.com/x/y/releases/download/v0.3.0/Tidy.exe","size":10,"digest":"sha256:ABCD"}]}"#;
        let r = parse_release(ok).unwrap();
        assert_eq!((r.version.as_str(), r.size, r.sha256.as_deref()), ("0.3.0", Some(10), Some("abcd")));
        assert!(parse_release(r#"{"tag_name":"v1","assets":[]}"#).is_err());
        assert!(parse_release("nonsense").is_err());
        let plain = ok.replace("https://github.com", "http://github.com");
        assert!(parse_release(&plain).is_err(), "plain http must be refused");
    }

    #[test]
    fn full_update_swaps_the_file_and_keeps_the_old_one() {
        let d = tmp("full");
        let exe = d.join("Tidy.exe");
        fs::write(&exe, b"MZ old version").unwrap();
        let new_bytes = b"MZ brand new version".to_vec();
        let base = serve(new_bytes.clone(), Some(hex(&new_bytes)), None);
        let got = update_now(&format!("{base}/api"), "0.2.0", &exe).unwrap();
        assert_eq!(got.as_deref(), Some("9.9.9"));
        assert_eq!(fs::read(&exe).unwrap(), new_bytes);
        assert_eq!(fs::read(with_suffix(&exe, ".old")).unwrap(), b"MZ old version");
        assert!(!staging_path(&exe).exists());
        cleanup(&exe);
        assert!(!with_suffix(&exe, ".old").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn nothing_happens_when_already_newest() {
        let d = tmp("same");
        let exe = d.join("Tidy.exe");
        fs::write(&exe, b"MZ current").unwrap();
        let base = serve(b"MZ x".to_vec(), None, None);
        assert_eq!(update_now(&format!("{base}/api"), "9.9.9", &exe).unwrap(), None);
        assert_eq!(fs::read(&exe).unwrap(), b"MZ current");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_bad_download_never_replaces_the_program() {
        let d = tmp("bad");
        let exe = d.join("Tidy.exe");
        fs::write(&exe, b"MZ keep me").unwrap();
        let data = b"MZ tampered".to_vec();
        // wrong checksum
        let base = serve(data.clone(), Some(hex(b"something else")), None);
        assert!(update_now(&format!("{base}/api"), "0.2.0", &exe).unwrap_err().contains("checksum"));
        // wrong size
        let base = serve(data.clone(), None, Some(999));
        assert!(update_now(&format!("{base}/api"), "0.2.0", &exe).unwrap_err().contains("size"));
        assert_eq!(fs::read(&exe).unwrap(), b"MZ keep me");
        assert!(!staging_path(&exe).exists());
        assert!(!with_suffix(&exe, ".old").exists());
        // a server that is not there
        assert!(update_now("http://127.0.0.1:1/api", "0.2.0", &exe).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"MZ keep me");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn swap_rolls_back_when_the_new_file_is_missing() {
        let d = tmp("roll");
        let exe = d.join("Tidy.exe");
        fs::write(&exe, b"MZ keep me").unwrap();
        assert!(swap_in(&exe, &d.join("does-not-exist")).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"MZ keep me");
        fs::remove_dir_all(&d).unwrap();
    }
}
