use crate::config::{bin_dir, home_dir};
use crate::updater::{agent, download, swap_in};
use crate::util::{binary_name, now_secs, quiet, which};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Helper {
    Ffmpeg,
    Deno,
}

impl Helper {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "ffmpeg" => Some(Self::Ffmpeg),
            "deno" => Some(Self::Deno),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::Deno => "deno",
        }
    }
    fn wanted(self) -> Vec<String> {
        match self {
            Self::Ffmpeg => vec![binary_name("ffmpeg"), binary_name("ffprobe")],
            Self::Deno => vec![binary_name("deno")],
        }
    }
    /// Presence of this file means the helper is installed. ffprobe is not checked because it ships in the same archive as ffmpeg.
    fn main_bin(self) -> String {
        binary_name(self.name())
    }
}

fn gh_base() -> String {
    std::env::var("INSTAD_GH_BASE").unwrap_or_else(|_| "https://github.com".into())
}

#[derive(Debug, PartialEq)]
enum Archive {
    Zip,
    TarXz,
}

struct Spec {
    url: String,
    sums: Option<(String, Sums)>,
    asset: String,
    archive: Archive,
}

#[derive(Debug, PartialEq)]
enum Sums {
    /// One file lists the hash of every asset, one "<hash>  <name>" line each.
    List,
    /// The file belongs to one asset and holds only its hash, optionally followed by the name.
    Single,
}

fn spec(h: Helper) -> Option<Spec> {
    let base = gh_base();
    match h {
        Helper::Deno => {
            let target = match (std::env::consts::OS, std::env::consts::ARCH) {
                ("windows", "x86_64") => "x86_64-pc-windows-msvc",
                ("windows", "aarch64") => "aarch64-pc-windows-msvc",
                ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
                ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
                ("macos", "x86_64") => "x86_64-apple-darwin",
                ("macos", "aarch64") => "aarch64-apple-darwin",
                _ => return None,
            };
            let asset = format!("deno-{target}.zip");
            let url = format!("{base}/denoland/deno/releases/latest/download/{asset}");
            Some(Spec { sums: Some((format!("{url}.sha256sum"), Sums::Single)), url, asset, archive: Archive::Zip })
        }
        Helper::Ffmpeg => {
            let (asset, archive) = match (std::env::consts::OS, std::env::consts::ARCH) {
                ("windows", "x86_64") => ("ffmpeg-master-latest-win64-gpl.zip", Archive::Zip),
                ("linux", "x86_64") => ("ffmpeg-master-latest-linux64-gpl.tar.xz", Archive::TarXz),
                ("linux", "aarch64") => ("ffmpeg-master-latest-linuxarm64-gpl.tar.xz", Archive::TarXz),
                // No official static macOS build exists, so macOS relies on a system ffmpeg.
                _ => return None,
            };
            let dir = format!("{base}/yt-dlp/FFmpeg-Builds/releases/latest/download");
            Some(Spec {
                url: format!("{dir}/{asset}"),
                sums: Some((format!("{dir}/checksums.sha256"), Sums::List)),
                asset: asset.into(),
                archive,
            })
        }
    }
}

pub fn supported(h: Helper) -> bool {
    spec(h).is_some()
}

/// Returns the path and whether the copy is "managed" (downloaded by Instad) or "system" (found on PATH).
pub fn locate(h: Helper) -> Option<(PathBuf, &'static str)> {
    let managed = bin_dir().join(h.main_bin());
    if managed.is_file() {
        return Some((managed, "managed"));
    }
    if let Some(p) = which(h.name()) {
        return Some((p, "system"));
    }
    if h == Helper::Deno {
        let p = home_dir().join(".deno").join("bin").join(binary_name("deno"));
        if p.is_file() {
            return Some((p, "system"));
        }
    }
    None
}

/// Saved beside the binaries so a later check can tell whether the published build differs from the installed one.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Meta {
    /// SHA-256 of the installed archive. Empty when unknown.
    pub sum: String,
    pub installed_at: u64,
    pub checked_at: u64,
}

fn meta_path() -> PathBuf {
    bin_dir().join("tools.json")
}

fn load_meta() -> HashMap<String, Meta> {
    fs::read_to_string(meta_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_meta(m: &HashMap<String, Meta>) {
    if let Ok(t) = serde_json::to_string_pretty(m) {
        let _ = fs::create_dir_all(bin_dir());
        let _ = fs::write(meta_path(), t);
    }
}

pub fn meta(h: Helper) -> Option<Meta> {
    load_meta().get(h.name()).cloned()
}

fn update_meta(h: Helper, f: impl FnOnce(&mut Meta)) {
    let mut all = load_meta();
    f(all.entry(h.name().to_string()).or_default());
    save_meta(&all);
}

pub fn touch_checked(h: Helper) {
    update_meta(h, |m| m.checked_at = now_secs());
}

/// A copy installed before these records existed has none. Starting its clock now avoids an
/// immediate large re-download.
pub fn stamp_if_missing(h: Helper) {
    if meta(h).is_none() {
        update_meta(h, |m| {
            m.installed_at = now_secs();
            m.checked_at = now_secs();
        });
    }
}

/// Deno reports a version number. ffmpeg reports a build id, which is cut to 28 characters for display.
pub fn version(h: Helper) -> Option<String> {
    let path = locate(h)?.0;
    let mut cmd = Command::new(path);
    cmd.arg(if h == Helper::Ffmpeg { "-version" } else { "--version" });
    let out = quiet(&mut cmd).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?;
    let mut words = first.split_whitespace();
    match h {
        Helper::Deno => words.nth(1).map(str::to_string),
        Helper::Ffmpeg => words.nth(2).map(|w| w.chars().take(28).collect()),
    }
}

#[derive(Debug, PartialEq)]
pub enum Latest {
    Same,
    Newer,
    /// The publisher has no checksum for this asset, so the builds cannot be compared.
    Unknown,
}

/// Compares the published checksum of the latest asset with the one stored at install time.
/// A copy with no stored checksum counts as outdated.
pub fn check(h: Helper) -> Result<Latest, String> {
    let sp = spec(h).ok_or("No automatic download for this system")?;
    let Some((url, how)) = &sp.sums else { return Ok(Latest::Unknown) };
    let text = fetch_text(url).map_err(|e| format!("Could not reach GitHub: {e}"))?;
    let Some(latest) = parse_hash(&text, &sp.asset, how) else { return Ok(Latest::Unknown) };
    Ok(match meta(h) {
        Some(m) if m.sum == latest => Latest::Same,
        _ => Latest::Newer,
    })
}

/// Checksum files use several layouts, for example "hash  name", "name: hash" and
/// "SHA256 (name) = hash". This takes the first 64-digit hex word in the text.
fn find_hex64(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_hexdigit())
        .find(|w| w.len() == 64)
        .map(str::to_lowercase)
}

fn parse_hash(text: &str, asset: &str, how: &Sums) -> Option<String> {
    match how {
        Sums::Single => find_hex64(text),
        Sums::List => text.lines().filter(|l| l.contains(asset)).find_map(find_hex64),
    }
}

fn fetch_text(url: &str) -> Result<String, String> {
    let mut r = agent().get(url).call().map_err(|e| e.to_string())?;
    r.body_mut().read_to_string().map_err(|e| e.to_string())
}

/// Entries are matched by file name only and always written under `out`, so an archive cannot write outside it.
fn extract(archive: &Path, kind: &Archive, wanted: &[String], out: &Path) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    let want = |name: &str| wanted.iter().any(|w| w.eq_ignore_ascii_case(name));
    let mut save = |name: &str, r: &mut dyn Read| -> Result<(), String> {
        let dest = out.join(format!("{name}.download"));
        let mut f = fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(r, &mut f).map_err(|e| format!("Unpacking failed: {e}"))?;
        found.push(name.to_string());
        Ok(())
    };
    match kind {
        Archive::Zip => {
            let file = fs::File::open(archive).map_err(|e| e.to_string())?;
            let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("Bad archive: {e}"))?;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
                if entry.is_dir() {
                    continue;
                }
                let name = entry.name().rsplit('/').next().unwrap_or("").to_string();
                if want(&name) {
                    save(&name, &mut entry)?;
                }
            }
        }
        Archive::TarXz => {
            #[cfg(target_os = "linux")]
            {
                let file = fs::File::open(archive).map_err(|e| e.to_string())?;
                let mut tar = tar::Archive::new(xz2::read::XzDecoder::new(file));
                for entry in tar.entries().map_err(|e| format!("Bad archive: {e}"))? {
                    let mut entry = entry.map_err(|e| e.to_string())?;
                    if !entry.header().entry_type().is_file() {
                        continue;
                    }
                    let name = entry
                        .path()
                        .ok()
                        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .unwrap_or_default();
                    if want(&name) {
                        save(&name, &mut entry)?;
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            return Err("tar.xz archives are not supported here".into());
        }
    }
    Ok(found)
}

fn runs(path: &Path, arg: &str) -> bool {
    let mut cmd = Command::new(path);
    cmd.arg(arg);
    quiet(&mut cmd).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Returns the folder that holds the binaries. `log` receives notes for the Activity tab.
pub fn install(h: Helper, progress: &dyn Fn(f64), log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let sp = spec(h).ok_or_else(|| format!("No automatic {} download for this system. Install it yourself.", h.name()))?;
    let dir = bin_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    let archive_path = dir.join(format!("{}.archive.download", h.name()));

    let want_hash = match &sp.sums {
        Some((url, how)) => match fetch_text(url) {
            Ok(t) => {
                let hash = parse_hash(&t, &sp.asset, how);
                if hash.is_none() {
                    log(format!("Warning: no checksum listed for {}; continuing without one.", sp.asset));
                }
                hash
            }
            Err(e) => {
                log(format!("Warning: could not fetch checksum for {} ({e}); continuing without one.", sp.asset));
                None
            }
        },
        None => None,
    };

    let result = (|| {
        let got = download(&sp.url, &archive_path, progress)?;
        if let Some(want) = &want_hash {
            if &got != want {
                return Err(format!(
                    "Checksum mismatch (expected {}..., got {}...). The download was discarded.",
                    &want[..12.min(want.len())],
                    &got[..12.min(got.len())]
                ));
            }
        }
        let wanted = h.wanted();
        let found = extract(&archive_path, &sp.archive, &wanted, &dir)?;
        if !found.iter().any(|f| f.eq_ignore_ascii_case(&h.main_bin())) {
            return Err(format!("{} was not inside the download.", h.main_bin()));
        }
        // Run each new binary before replacing anything, so a broken download never replaces a working install.
        for name in &found {
            let staged = dir.join(format!("{name}.download"));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
            }
            let flag = if h == Helper::Ffmpeg { "-version" } else { "--version" };
            if !runs(&staged, flag) {
                return Err(format!("{name} did not start. The download was discarded."));
            }
        }
        for name in &found {
            swap_in(&dir.join(format!("{name}.download")), &dir.join(name))?;
        }
        update_meta(h, |m| {
            m.sum = got.clone();
            m.installed_at = now_secs();
            m.checked_at = now_secs();
        });
        Ok(dir.clone())
    })();

    let _ = fs::remove_file(&archive_path);
    if result.is_err() {
        for name in h.wanted() {
            let _ = fs::remove_file(dir.join(format!("{name}.download")));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_parsing() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let list = format!("{a}  other.zip\n{b} *ffmpeg.zip\n");
        assert_eq!(parse_hash(&list, "ffmpeg.zip", &Sums::List), Some("b".repeat(64)));
        assert_eq!(parse_hash(&list, "nope.zip", &Sums::List), None);
        // Layouts a checksum file might use.
        for t in [
            format!("{b}  deno.zip\n"),
            format!("{b}\n"),
            format!("deno.zip: {b}\n"),
            format!("SHA256 (deno.zip) = {b}\n"),
            format!("\u{feff}{b} *deno.zip\r\n"),
        ] {
            assert_eq!(parse_hash(&t, "deno.zip", &Sums::Single), Some("b".repeat(64)), "{t:?}");
        }
        assert_eq!(parse_hash("not a hash", "deno.zip", &Sums::Single), None);
    }

    #[test]
    fn specs_exist_on_this_platform() {
        if cfg!(any(windows, target_os = "linux")) {
            assert!(supported(Helper::Ffmpeg));
        }
        assert!(supported(Helper::Deno));
        assert_eq!(Helper::parse("deno"), Some(Helper::Deno));
        assert_eq!(Helper::parse("x"), None);
    }

    /// Fake GitHub: see dev notes. INSTAD_GH_BASE=http://127.0.0.1:8767 HOME=... cargo test live_tools -- --ignored
    #[test]
    #[ignore]
    fn live_tools() {
        let seen = std::sync::Mutex::new(Vec::new());
        for h in [Helper::Deno, Helper::Ffmpeg] {
            let dir = install(h, &|p| seen.lock().unwrap().push(p), &|l| println!("{l}")).unwrap();
            assert!(dir.join(h.main_bin()).is_file());
            let (p, src) = locate(h).unwrap();
            assert_eq!(src, "managed");
            assert!(runs(&p, if h == Helper::Ffmpeg { "-version" } else { "--version" }));
        }
        assert!(bin_dir().join(binary_name("ffprobe")).is_file());
        install(Helper::Deno, &|_| {}, &|_| {}).unwrap();
    }

    /// Run twice, once with STEP=1 and once with STEP=2, against a local server that mimics GitHub's
    /// release URLs (set INSTAD_GH_BASE). Replace the served archive and checksum between the runs.
    #[test]
    #[ignore]
    fn live_update_check() {
        let step = std::env::var("STEP").unwrap_or_default();
        let h = Helper::Deno;
        match step.as_str() {
            "1" => {
                assert_eq!(check(h).unwrap(), Latest::Newer);
                install(h, &|_| {}, &|_| {}).unwrap();
                assert_eq!(check(h).unwrap(), Latest::Same);
                assert_eq!(version(h).as_deref(), Some("9.9.9"));
            }
            "2" => {
                assert_eq!(check(h).unwrap(), Latest::Newer);
                install(h, &|_| {}, &|_| {}).unwrap();
                assert_eq!(check(h).unwrap(), Latest::Same);
                assert_eq!(version(h).as_deref(), Some("10.0.0"));
            }
            _ => panic!("set STEP"),
        }
    }
}
