use crate::config::{bin_dir, Settings};
use crate::util::{binary_name, dir_of, fmt_bytes_per_sec, fmt_eta, kill_tree, quiet, which};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PRESETS: &[&str] = &[
    "Best Quality Video",
    "Video 2160p",
    "Video 1440p",
    "Video 1080p",
    "Video 720p",
    "Video 480p",
    "Video 360p",
    "Video 240p",
    "Video 144p",
    "Audio only (mp3)",
    "Audio only (original)",
];

/// A resolution preset means "up to N p". Video is always paired with audio (`+ba`) because `bv*` alone
/// can pick a video-only stream, and the final `/b` falls back to a combined stream.
pub fn preset_args(preset: &str) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    if let Some(h) = preset.strip_prefix("Video ").and_then(|r| r.strip_suffix('p')) {
        if h.chars().all(|c| c.is_ascii_digit()) && !h.is_empty() {
            let f = format!("bv*[height<={h}]+ba/b[height<={h}]/b");
            return vec!["-f".into(), f, "--merge-output-format".into(), "mp4".into()];
        }
    }
    match preset {
        "Audio only (mp3)" => s(&["-f", "ba/b", "-x", "--audio-format", "mp3", "--audio-quality", "320K"]),
        "Audio only (original)" => s(&["-f", "ba/b"]),
        _ => s(&["-f", "bv*+ba/b", "--merge-output-format", "mp4"]),
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct DownloadConfig {
    pub urls: Vec<String>,
    pub save_dir: String,
    pub format_preset: String,
    pub filename_pattern: String,
    pub download_playlist: bool,
    pub write_thumbnail: bool,
}

#[derive(Default, Clone, Debug)]
pub struct RunOpts {
    pub cookie_file: Option<PathBuf>,
    pub cookie_header: Option<String>,
    pub speed_limit_mbps: String,
    pub skip_existing: bool,
    pub ffmpeg_dir: Option<PathBuf>,
    pub deno: Option<PathBuf>,
}

const PROGRESS_TEMPLATE: &str = "download:INSTADP|%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s|%(info.playlist_index)s|%(info.n_entries)s|%(info.title)s";
const POST_TEMPLATE: &str = "postprocess:INSTADQ|%(progress.postprocessor)s|%(progress.status)s";

pub fn build_args(cfg: &DownloadConfig, o: &RunOpts) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut push = |items: &[&str]| a.extend(items.iter().map(|s| s.to_string()));

    push(&["--ignore-config", "--newline", "--progress", "--quiet", "--color", "never", "--encoding", "utf-8"]);
    push(&["--progress-template", PROGRESS_TEMPLATE]);
    push(&["--progress-template", POST_TEMPLATE]);
    push(&["--print", "after_move:INSTADF|%(filepath)s", "--no-simulate"]);
    push(&["--concurrent-fragments", "4"]);
    push(&["--extractor-args", "youtube:player_client=default"]);
    push(&["--remote-components", "ejs:npm", "--remote-components", "ejs:github"]);
    push(&["-P", &cfg.save_dir, "-o", &cfg.filename_pattern]);
    push(if cfg.download_playlist { &["--yes-playlist"] } else { &["--no-playlist"] });
    if cfg.write_thumbnail {
        push(&["--write-thumbnail"]);
    }
    if o.skip_existing {
        push(&["--no-overwrites"]);
    }
    if let Ok(mbps) = o.speed_limit_mbps.trim().parse::<f64>() {
        if mbps > 0.0 {
            push(&["--limit-rate", &format!("{}", (mbps * 125_000.0) as u64)]);
        }
    }
    if let Some(d) = &o.deno {
        push(&["--js-runtimes", &format!("deno:{}", d.display())]);
    }
    if let Some(d) = &o.ffmpeg_dir {
        push(&["--ffmpeg-location", &d.to_string_lossy()]);
    }
    if let Some(f) = &o.cookie_file {
        push(&["--cookies", &f.to_string_lossy()]);
    } else if let Some(h) = &o.cookie_header {
        push(&["--add-headers", &format!("Cookie:{h}")]);
    }
    a.extend(preset_args(&cfg.format_preset));
    a.push("--".into());
    a.extend(cfg.urls.iter().map(|u| u.trim().to_string()).filter(|u| !u.is_empty()));
    a
}

pub fn looks_like_netscape(text: &str) -> bool {
    let t = text.trim();
    if t.contains("Netscape HTTP Cookie File") {
        return true;
    }
    t.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .any(|l| l.split('\t').count() >= 7)
}

/// Returns the text as a `Cookie:` header value, or None when it is empty or a cookies.txt file.
pub fn cookie_header(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || looks_like_netscape(t) {
        return None;
    }
    let t = match t.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("cookie:") => t[7..].trim(),
        _ => t,
    };
    let joined = t.split_whitespace().collect::<Vec<_>>().join(" ");
    (!joined.is_empty()).then_some(joined)
}

#[derive(Debug, PartialEq, Clone, Default)]
pub struct Progress {
    pub status: String,
    pub percent: Option<f64>,
    pub speed: Option<f64>,
    pub eta: Option<f64>,
    pub index: Option<u32>,
    pub count: Option<u32>,
    pub title: String,
}

#[derive(Debug, PartialEq)]
pub enum Line {
    Progress(Progress),
    Post { name: String, status: String },
    File(String),
    Other(String),
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

pub fn parse_line(line: &str) -> Line {
    let line = line.trim_end_matches(['\r', '\n']);
    if let Some(rest) = line.strip_prefix("INSTADP|") {
        let f: Vec<&str> = rest.splitn(9, '|').collect();
        if f.len() == 9 {
            let downloaded = num(f[1]);
            let total = num(f[2]).or_else(|| num(f[3])).filter(|t| *t > 0.0);
            let percent = match (downloaded, total) {
                (Some(d), Some(t)) => Some((d / t * 100.0).clamp(0.0, 100.0)),
                _ => None,
            };
            let title = if f[8] == "NA" { String::new() } else { f[8].to_string() };
            return Line::Progress(Progress {
                status: f[0].to_string(),
                percent,
                speed: num(f[4]),
                eta: num(f[5]),
                index: f[6].parse().ok(),
                count: f[7].parse().ok(),
                title,
            });
        }
    }
    if let Some(rest) = line.strip_prefix("INSTADQ|") {
        let mut it = rest.splitn(2, '|');
        return Line::Post {
            name: it.next().unwrap_or("").to_string(),
            status: it.next().unwrap_or("").to_string(),
        };
    }
    if let Some(rest) = line.strip_prefix("INSTADF|") {
        return Line::File(rest.to_string());
    }
    Line::Other(line.to_string())
}

pub fn managed_ytdlp_path() -> PathBuf {
    bin_dir().join(binary_name("yt-dlp"))
}

/// Order: INSTAD_YTDLP, the path from Settings, the copy Instad manages, then PATH.
/// The second value is the source: "custom", "managed" or "system".
pub fn resolve_ytdlp(s: &Settings) -> Option<(PathBuf, &'static str)> {
    if let Some(p) = std::env::var_os("INSTAD_YTDLP").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some((p, "custom"));
    }
    let custom = PathBuf::from(s.ytdlp_path.trim());
    if !s.ytdlp_path.trim().is_empty() && custom.is_file() {
        return Some((custom, "custom"));
    }
    let managed = managed_ytdlp_path();
    if managed.is_file() {
        return Some((managed, "managed"));
    }
    which("yt-dlp").map(|p| (p, "system"))
}

pub fn find_deno() -> Option<PathBuf> {
    crate::tools::locate(crate::tools::Helper::Deno).map(|(p, _)| p)
}

/// Returns whether ffmpeg was found and the folder that holds it (ffprobe is expected in the same folder).
pub fn find_ffmpeg() -> (bool, Option<PathBuf>) {
    match crate::tools::locate(crate::tools::Helper::Ffmpeg) {
        Some((p, _)) => (true, Some(dir_of(&p))),
        None => (false, None),
    }
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct JobUpdate {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct JobCtl {
    pub cancel: AtomicBool,
    pub pid: AtomicU32,
}

impl JobCtl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { cancel: AtomicBool::new(false), pid: AtomicU32::new(0) })
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        kill_tree(self.pid.load(Ordering::SeqCst));
    }
}

pub fn run_job(
    exe: &PathBuf,
    args: &[String],
    id: u64,
    ctl: &JobCtl,
    emit: &(dyn Fn(JobUpdate) + Sync),
    log: &(dyn Fn(String) + Sync),
) -> Result<Option<String>, String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    quiet(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start yt-dlp: {e}"))?;
    ctl.pid.store(child.id(), Ordering::SeqCst);
    if ctl.cancel.load(Ordering::SeqCst) {
        kill_tree(child.id());
    }

    let errors: Mutex<Vec<String>> = Mutex::default();
    let warnings: Mutex<Vec<String>> = Mutex::default();

    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");

    struct Track {
        last_file: Option<String>,
        last_emit: Instant,
        last_status: String,
    }
    let track = Mutex::new(Track {
        last_file: None,
        last_emit: Instant::now() - Duration::from_secs(1),
        last_status: String::new(),
    });

    // yt-dlp writes progress to stdout or stderr depending on its flags, so both streams use the same handler.
    let handle = |line: &str| match parse_line(line) {
        Line::Progress(p) => {
            let status = if p.status == "finished" { "Processing" } else { "Downloading" };
            let mut t = track.lock().unwrap();
            let changed = status != t.last_status;
            if changed || t.last_emit.elapsed() >= Duration::from_millis(120) {
                t.last_emit = Instant::now();
                t.last_status = status.to_string();
                drop(t);
                emit(JobUpdate {
                    id,
                    status: changed.then(|| status.to_string()),
                    progress: p.percent,
                    speed: p.speed.map(fmt_bytes_per_sec),
                    eta: p.eta.map(fmt_eta),
                    title: (!p.title.is_empty()).then(|| p.title.clone()),
                    item: match (p.index, p.count) {
                        (Some(i), Some(n)) if n > 1 => Some(format!("{i}/{n}")),
                        _ => None,
                    },
                    ..Default::default()
                });
            }
        }
        Line::Post { name, status } => {
            if status == "started" && name != "MoveFiles" {
                track.lock().unwrap().last_status = "Post-processing".into();
                log(format!("Post-processing: {name}"));
                emit(JobUpdate {
                    id,
                    status: Some("Post-processing".into()),
                    progress: Some(100.0),
                    speed: Some(String::new()),
                    eta: Some(String::new()),
                    ..Default::default()
                });
            }
        }
        Line::File(path) => {
            log(format!("Saved: {path}"));
            emit(JobUpdate { id, file: Some(path.clone()), ..Default::default() });
            track.lock().unwrap().last_file = Some(path);
        }
        Line::Other(text) => {
            let text = text.trim();
            if text.is_empty() {
                return;
            }
            if let Some(m) = text.strip_prefix("ERROR:") {
                errors.lock().unwrap().push(m.trim().to_string());
                log(format!("Error: {}", m.trim()));
            } else if let Some(m) = text.strip_prefix("WARNING:") {
                warnings.lock().unwrap().push(m.trim().to_string());
                log(format!("Warning: {}", m.trim()));
            } else {
                log(text.to_string());
            }
        }
    };

    std::thread::scope(|scope| {
        scope.spawn(|| {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                handle(&line);
            }
        });
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            handle(&line);
        }
    });
    let last_file = track.lock().unwrap().last_file.clone();

    let status = child.wait().map_err(|e| e.to_string())?;
    ctl.pid.store(0, Ordering::SeqCst);

    if ctl.cancel.load(Ordering::SeqCst) {
        return Err("Cancelled".into());
    }
    if status.success() {
        return Ok(last_file);
    }
    let warns = warnings.lock().unwrap();
    let errs = errors.lock().unwrap();
    let ejs = warns.iter().chain(errs.iter()).any(|m| {
        let m = m.to_lowercase();
        ["signature solving failed", "challenge solving failed", "supported javascript runtime", "ejs"]
            .iter()
            .any(|k| m.contains(k))
    });
    if ejs {
        return Err("YouTube challenge solving failed. Install Deno, restart Instad, update yt-dlp, then retry.".into());
    }
    Err(errs
        .last()
        .cloned()
        .unwrap_or_else(|| format!("yt-dlp exited with code {}", status.code().unwrap_or(-1))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> DownloadConfig {
        DownloadConfig {
            urls: vec![" https://a.test/x ".into(), "".into()],
            save_dir: "/tmp/dl".into(),
            format_preset: "Video 720p".into(),
            filename_pattern: "%(title)s.%(ext)s".into(),
            download_playlist: false,
            write_thumbnail: true,
        }
    }

    #[test]
    fn args_shape() {
        let a = build_args(&cfg(), &RunOpts { speed_limit_mbps: "8".into(), skip_existing: true, ..Default::default() });
        let j = a.join(" ");
        assert!(j.contains("--no-playlist"));
        assert!(j.contains("--write-thumbnail"));
        assert!(j.contains("--no-overwrites"));
        assert!(j.contains("--limit-rate 1000000"));
        assert!(j.contains("bv*[height<=720]+ba/b[height<=720]/b"));
        assert_eq!(a[a.len() - 2], "--");
        assert_eq!(a.last().unwrap(), "https://a.test/x");
    }

    #[test]
    fn audio_and_best_presets() {
        assert!(preset_args("Audio only (mp3)").contains(&"mp3".to_string()));
        assert_eq!(preset_args("Best Quality Video")[1], "bv*+ba/b");
        assert_eq!(preset_args("nonsense")[1], "bv*+ba/b");
        for p in PRESETS {
            assert!(!preset_args(p).is_empty());
        }
    }

    #[test]
    fn cookies() {
        assert!(looks_like_netscape("# Netscape HTTP Cookie File\n"));
        assert!(looks_like_netscape(".a.com\tTRUE\t/\tTRUE\t0\tk\tv"));
        assert!(!looks_like_netscape("a=1; b=2"));
        assert_eq!(cookie_header("Cookie: a=1;\n b=2").unwrap(), "a=1; b=2");
        assert_eq!(cookie_header("cookie:a=1").unwrap(), "a=1");
        assert!(cookie_header("# Netscape HTTP Cookie File").is_none());
        assert!(cookie_header("  ").is_none());
    }

    #[test]
    fn parses_progress() {
        let l = parse_line("INSTADP|downloading|500|1000|NA|2048.5|12|3|20|A | B title");
        match l {
            Line::Progress(p) => {
                assert_eq!(p.percent, Some(50.0));
                assert_eq!(p.speed, Some(2048.5));
                assert_eq!(p.eta, Some(12.0));
                assert_eq!((p.index, p.count), (Some(3), Some(20)));
                assert_eq!(p.title, "A | B title");
            }
            other => panic!("{other:?}"),
        }
        match parse_line("INSTADP|downloading|50|NA|200|NA|NA|NA|NA|t") {
            Line::Progress(p) => {
                assert_eq!(p.percent, Some(25.0));
                assert_eq!(p.speed, None);
                assert_eq!(p.index, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parses_other_lines() {
        assert_eq!(parse_line("INSTADF|/a/b.mp4"), Line::File("/a/b.mp4".into()));
        assert_eq!(
            parse_line("INSTADQ|Merger|started"),
            Line::Post { name: "Merger".into(), status: "started".into() }
        );
        assert_eq!(parse_line("hello"), Line::Other("hello".into()));
    }

    /// Run with a real yt-dlp: INSTAD_YTDLP=<path> INSTAD_TEST_URL=<direct video URL> cargo test -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_download() {
        let exe = PathBuf::from(std::env::var("INSTAD_YTDLP").unwrap());
        let url = std::env::var("INSTAD_TEST_URL").unwrap();
        let dir = std::env::temp_dir().join("instad-live-test");
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = DownloadConfig {
            urls: vec![url],
            save_dir: dir.to_string_lossy().into(),
            format_preset: std::env::var("INSTAD_TEST_PRESET").unwrap_or("Best Quality Video".into()),
            filename_pattern: "%(title)s [%(id)s].%(ext)s".into(),
            download_playlist: true,
            write_thumbnail: false,
        };
        let opts = RunOpts { skip_existing: true, ..Default::default() };
        let args = build_args(&cfg, &opts);
        let ctl = JobCtl::new();
        let updates = Mutex::new(Vec::<JobUpdate>::new());
        let logs = Mutex::new(Vec::<String>::new());
        let r = run_job(&exe, &args, 7, &ctl, &|u| updates.lock().unwrap().push(u), &|l| logs.lock().unwrap().push(l));
        println!("RESULT {r:?}");
        for u in updates.lock().unwrap().iter() { println!("UPDATE {u:?}"); }
        for l in logs.lock().unwrap().iter() { println!("LOG {l}"); }
        let file = r.unwrap().expect("file path");
        assert!(std::path::Path::new(&file).is_file());
        assert!(updates.lock().unwrap().iter().any(|u| u.progress.is_some()));
    }

    #[test]
    #[ignore]
    fn live_cancel() {
        let exe = PathBuf::from(std::env::var("INSTAD_YTDLP").unwrap());
        let url = std::env::var("INSTAD_TEST_URL").unwrap();
        let dir = std::env::temp_dir().join("instad-live-cancel");
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = DownloadConfig {
            urls: vec![url],
            save_dir: dir.to_string_lossy().into(),
            format_preset: "Best Quality Video".into(),
            filename_pattern: "%(title)s.%(ext)s".into(),
            download_playlist: true,
            write_thumbnail: false,
        };
        let opts = RunOpts { speed_limit_mbps: "0.05".into(), ..Default::default() };
        let args = build_args(&cfg, &opts);
        let ctl = JobCtl::new();
        let t0 = Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(2500));
                ctl.cancel();
            });
            run_job(&exe, &args, 8, &ctl, &|_| {}, &|_| {})
        });
        println!("RESULT {r:?} after {:?}", t0.elapsed());
        assert_eq!(r, Err("Cancelled".to_string()));
        assert!(t0.elapsed() < Duration::from_secs(8));
    }
}
