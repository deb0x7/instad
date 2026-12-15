use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const APP_NAME: &str = "Instad";
pub const DEFAULT_PATTERN: &str = "%(extractor)s/%(title).180s [%(id)s].%(ext)s";

/// Changing this path orphans the settings and cookies that earlier versions saved.
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(home_dir);
    #[cfg(target_os = "macos")]
    let base = home_dir().join("Library").join("Application Support");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = home_dir().join(".config");
    base.join(APP_NAME)
}

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_dir() -> PathBuf {
    data_dir().join("config")
}
pub fn bin_dir() -> PathBuf {
    data_dir().join("bin")
}
pub fn cookies_path() -> PathBuf {
    config_dir().join("cookies.txt")
}
fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    /// 0.0 is clear glass, 1.0 is fully frosted.
    pub glass: f32,
    /// Size of the highlight that follows the pointer, 0 to 100. 0 turns the highlight off.
    pub glow: u32,
    pub save_dir: String,
    pub filename_pattern: String,
    pub format_preset: String,
    pub download_playlist: bool,
    pub write_thumbnail: bool,
    pub skip_existing: bool,
    pub speed_limit_mbps: String,
    pub max_parallel: u32,
    pub auto_update: bool,
    /// An empty string means: use the yt-dlp copy that Instad manages.
    pub ytdlp_path: String,
    /// Unix time in seconds.
    pub last_update_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            glass: 0.55,
            glow: 40,
            save_dir: home_dir().join("Downloads").to_string_lossy().into_owned(),
            filename_pattern: DEFAULT_PATTERN.into(),
            format_preset: "Best Quality Video".into(),
            download_playlist: true,
            write_thumbnail: false,
            skip_existing: true,
            speed_limit_mbps: String::new(),
            max_parallel: 3,
            auto_update: true,
            ytdlp_path: String::new(),
            last_update_check: 0,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        fs::read_to_string(settings_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .map(Settings::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        fs::create_dir_all(config_dir())?;
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = settings_path().with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(tmp, settings_path())
    }

    pub fn sanitized(mut self) -> Self {
        self.glass = self.glass.clamp(0.0, 1.0);
        self.glow = self.glow.min(100);
        self.max_parallel = self.max_parallel.clamp(1, 8);
        if self.filename_pattern.trim().is_empty() {
            self.filename_pattern = DEFAULT_PATTERN.into();
        }
        if self.save_dir.trim().is_empty() {
            self.save_dir = Settings::default().save_dir;
        }
        self
    }
}

pub fn load_cookies() -> String {
    fs::read_to_string(cookies_path()).unwrap_or_default()
}

pub fn save_cookies(text: &str) -> std::io::Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return match fs::remove_file(cookies_path()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    fs::create_dir_all(config_dir())?;
    fs::write(cookies_path(), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_clamps() {
        let s = Settings { glass: 9.0, max_parallel: 0, ..Default::default() }.sanitized();
        assert_eq!(s.glass, 1.0);
        assert_eq!(s.max_parallel, 1);
    }

    #[test]
    fn partial_json_uses_defaults() {
        let s: Settings = serde_json::from_str(r#"{"theme":"light","glass":0.2}"#).unwrap();
        assert_eq!(s.glass, 0.2);
        assert_eq!(s.max_parallel, 3);
    }
}
