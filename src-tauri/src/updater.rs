//! yt-dlp is kept outside the Instad exe so it can be replaced while Instad stays installed.
//! Every download is checked against the SHA-256 list published with its release.

use crate::config::bin_dir;
use crate::ytdlp::managed_ytdlp_path;
use crate::util::quiet;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const DEFAULT_API: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
const DEFAULT_DL: &str = "https://github.com/yt-dlp/yt-dlp/releases/download";

fn api_url() -> String {
    std::env::var("INSTAD_API_URL").unwrap_or_else(|_| DEFAULT_API.into())
}
fn dl_base() -> String {
    std::env::var("INSTAD_RELEASE_BASE").unwrap_or_else(|_| DEFAULT_DL.into())
}

pub fn asset_name() -> &'static str {
    if cfg!(target_os = "windows") {
        if cfg!(target_arch = "aarch64") { "yt-dlp_arm64.exe" } else { "yt-dlp.exe" }
    } else if cfg!(target_os = "macos") {
        "yt-dlp_macos"
    } else if cfg!(target_arch = "aarch64") {
        "yt-dlp_linux_aarch64"
    } else {
        "yt-dlp_linux"
    }
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .user_agent("Instad (+https://github.com/deb0x7/instad)")
        .build()
        .into()
}

pub fn latest_tag() -> Result<String, String> {
    let mut resp = agent()
        .get(api_url())
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Could not reach GitHub: {e}"))?;
    let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(str::to_string)
        .ok_or_else(|| "GitHub reply had no tag_name".to_string())
}

pub fn installed_version(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("--version");
    let out = quiet(&mut cmd).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!v.is_empty()).then_some(v)
}

fn parts(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect()
}

/// yt-dlp versions are dates such as 2026.07.04, optionally followed by a build number. They compare
/// as numeric parts, and the shorter version is padded with zeros.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (mut a, mut b) = (parts(candidate), parts(current));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

pub fn download(url: &str, dest: &Path, progress: &dyn Fn(f64)) -> Result<String, String> {
    let mut resp = agent().get(url).call().map_err(|e| format!("Download failed: {e}"))?;
    let total = resp.body().content_length();
    let mut reader = resp.body_mut().with_config().limit(400 * 1024 * 1024).reader();
    let mut file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if let Some(t) = total.filter(|t| *t > 0) {
            progress((done as f64 / t as f64 * 100.0).min(100.0));
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn expected_hash(tag: &str, asset: &str) -> Result<String, String> {
    let url = format!("{}/{tag}/SHA2-256SUMS", dl_base());
    let mut resp = agent().get(&url).call().map_err(|e| format!("Could not fetch checksums: {e}"))?;
    let text = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
    text.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let (h, name) = (it.next()?, it.next()?);
            (name.trim_start_matches('*') == asset).then(|| h.to_lowercase())
        })
        .next()
        .ok_or_else(|| format!("No checksum listed for {asset}"))
}

/// A running exe can be renamed on Windows but not overwritten, so the old file is moved aside first.
pub fn swap_in(staged: &Path, target: &Path) -> Result<(), String> {
    let old = target.with_extension("old");
    if target.exists() {
        let _ = fs::remove_file(&old);
        fs::rename(target, &old).map_err(|e| format!("Cannot replace {}: {e}", target.display()))?;
    }
    if let Err(e) = fs::rename(staged, target) {
        let _ = fs::rename(&old, target);
        return Err(format!("Cannot install {}: {e}", target.display()));
    }
    let _ = fs::remove_file(&old);
    Ok(())
}

pub fn install(tag: &str, progress: &dyn Fn(f64)) -> Result<PathBuf, String> {
    let asset = asset_name();
    let dir = bin_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let target = managed_ytdlp_path();
    let staged = dir.join(format!("{asset}.download"));

    let want = expected_hash(tag, asset)?;
    let url = format!("{}/{tag}/{asset}", dl_base());
    let got = match download(&url, &staged, progress) {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&staged);
            return Err(e);
        }
    };
    if got != want {
        let _ = fs::remove_file(&staged);
        return Err("Checksum mismatch. The download was discarded.".into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
    }
    if installed_version(&staged).is_none() {
        let _ = fs::remove_file(&staged);
        return Err("The downloaded yt-dlp did not start. The download was discarded.".into());
    }

    swap_in(&staged, &target)?;
    Ok(target)
}

/// Removes files that an interrupted install or update left behind.
pub fn cleanup() {
    if let Ok(rd) = fs::read_dir(bin_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if matches!(p.extension().and_then(|x| x.to_str()), Some("old" | "download")) {
                let _ = fs::remove_file(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_order() {
        assert!(is_newer("2026.07.05", "2026.07.04"));
        assert!(!is_newer("2026.07.04", "2026.07.04"));
        assert!(!is_newer("2026.07.04", "2026.12.06"));
        assert!(is_newer("2026.07.04.123456", "2026.07.04"));
    }

    /// Run with --ignored against a local server that serves api/latest.json and dl/<tag>/...
    /// Set INSTAD_API_URL and INSTAD_RELEASE_BASE to point at it.
    #[test]
    #[ignore]
    fn live_install() {
        let tag = latest_tag().unwrap();
        assert_eq!(tag, "2099.01.01");
        let seen = std::sync::Mutex::new(Vec::new());
        let p = install(&tag, &|x| seen.lock().unwrap().push(x)).unwrap();
        assert_eq!(installed_version(&p).as_deref(), Some("2099.01.01"));
        assert!(is_newer(&tag, "2026.12.06"));
        let p2 = install(&tag, &|_| {}).unwrap();
        assert_eq!(p, p2);
        assert!(!p.with_extension("old").exists());
    }
}
