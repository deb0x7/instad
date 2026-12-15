#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod tools;
mod updater;
mod util;
mod ytdlp;

use config::{Settings, APP_NAME};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;
use util::now_secs;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
use tools::Helper;
use ytdlp::{DownloadConfig, JobCtl, JobUpdate, RunOpts};

const UPDATE_EVERY_SECS: u64 = 24 * 3600;

#[derive(Serialize, Clone, Default)]
struct ToolInfo {
    /// One of "missing", "installing", "ready", "updating" or "error".
    state: String,
    version: Option<String>,
    /// "managed", "system" or "custom".
    source: Option<String>,
    message: String,
    progress: Option<f64>,
}

#[derive(Serialize, Clone, Default)]
struct HelperInfo {
    /// One of "missing", "installing", "checking", "ready" or "error".
    state: String,
    message: String,
    progress: Option<f64>,
    /// "managed" or "system".
    source: Option<String>,
    /// False when no official build exists for this system, for example ffmpeg on macOS.
    can_install: bool,
    version: Option<String>,
}

#[derive(Serialize, Clone)]
struct HelperEvent {
    name: &'static str,
    #[serde(flatten)]
    info: HelperInfo,
}

/// Reading the version starts the tool, which costs a process launch. Startup passes
/// `with_version = false`, and the first setup pass fills the version in.
fn helper_snapshot(h: Helper, with_version: bool, note: &str) -> HelperInfo {
    match tools::locate(h) {
        Some((_, src)) => {
            let base = if src == "managed" {
                "Downloaded by Instad"
            } else {
                "Using the copy on your PATH. Update it with your package manager."
            };
            HelperInfo {
                state: "ready".into(),
                message: if note.is_empty() { base.into() } else { format!("{base} · {note}") },
                source: Some(src.into()),
                can_install: tools::supported(h),
                progress: None,
                version: if with_version { tools::version(h) } else { None },
            }
        }
        None => HelperInfo {
            state: "missing".into(),
            message: if tools::supported(h) { "Not installed".into() } else { format!("Install {} yourself and restart Instad", h.name()) },
            source: None,
            can_install: tools::supported(h),
            progress: None,
            version: None,
        },
    }
}

struct AppState {
    helpers: Mutex<HashMap<&'static str, HelperInfo>>,
    settings: Mutex<Settings>,
    jobs: Mutex<HashMap<u64, Arc<JobCtl>>>,
    next_id: AtomicU64,
    tool: Mutex<ToolInfo>,
    /// A download holds the read side for its whole run. An install or update takes the write
    /// side, so it waits for running downloads and new downloads wait while a tool is replaced.
    setup: RwLock<()>,
    running: (Mutex<u32>, Condvar),
}

fn set_tool(app: &AppHandle, f: impl FnOnce(&mut ToolInfo)) {
    let st = app.state::<AppState>();
    let snapshot = {
        let mut t = st.tool.lock().unwrap();
        f(&mut t);
        t.clone()
    };
    let _ = app.emit("tool", snapshot);
}

fn set_helper(app: &AppHandle, h: Helper, f: impl FnOnce(&mut HelperInfo)) {
    let st = app.state::<AppState>();
    let info = {
        let mut map = st.helpers.lock().unwrap();
        let entry = map.entry(h.name()).or_insert_with(|| helper_snapshot(h, false, ""));
        f(entry);
        entry.clone()
    };
    let _ = app.emit("helper", HelperEvent { name: h.name(), info });
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Runs at app start. Installs a missing tool and, when auto-update is on, checks for a newer one once a day.
    Startup,
    /// Runs when the user presses a Check for updates button.
    Manual,
}

const HELPER_CHECK_EVERY: u64 = 24 * 3600;
/// The latest ffmpeg build changes often and is a large download, so auto-update leaves a
/// recent copy alone for this long.
const FFMPEG_MIN_AGE: u64 = 14 * 24 * 3600;

/// Installs, checks or updates ffmpeg or Deno. Callers must hold the write side of the `setup` lock.
fn setup_helper(app: &AppHandle, h: Helper, mode: Mode) {
    let name = h.name();
    let snap = |note: &str| set_helper(app, h, |i| *i = helper_snapshot(h, true, note));

    if !tools::supported(h) && tools::locate(h).is_none() {
        return snap("");
    }
    match tools::locate(h) {
        // A copy from PATH belongs to the user or a package manager, so Instad never replaces it.
        Some((_, "system")) => return snap(""),
        Some(_) => {
            tools::stamp_if_missing(h);
            let meta = tools::meta(h).unwrap_or_default();
            let auto = app.state::<AppState>().settings.lock().unwrap().auto_update;
            if mode == Mode::Startup && (!auto || now_secs().saturating_sub(meta.checked_at) < HELPER_CHECK_EVERY) {
                return snap("");
            }
            set_helper(app, h, |i| {
                i.state = "checking".into();
                i.message = "Checking for updates...".into();
                i.progress = None;
            });
            match tools::check(h) {
                Ok(tools::Latest::Same) => {
                    tools::touch_checked(h);
                    return snap("Up to date");
                }
                Ok(tools::Latest::Unknown) => return snap("Could not check for updates"),
                Err(e) => {
                    log(app, format!("Warning: {name} update check failed: {e}"));
                    return snap("Update check failed");
                }
                Ok(tools::Latest::Newer) => {
                    let young = now_secs().saturating_sub(meta.installed_at) < FFMPEG_MIN_AGE;
                    if mode == Mode::Startup && h == Helper::Ffmpeg && young {
                        tools::touch_checked(h);
                        return snap("");
                    }
                }
            }
        }
        None => {}
    }

    log(app, format!("Downloading {name}..."));
    set_helper(app, h, |i| {
        *i = HelperInfo { state: "installing".into(), message: format!("Downloading {name}..."), can_install: true, ..Default::default() }
    });
    let handle = app.clone();
    let last = Mutex::new(-5.0f64);
    let res = tools::install(
        h,
        &move |pct| {
            let mut l = last.lock().unwrap();
            if pct - *l >= 1.0 || pct >= 100.0 {
                *l = pct;
                set_helper(&handle, h, |i| i.progress = Some(pct));
            }
        },
        &|m| log(app, m),
    );
    match res {
        Ok(_) => {
            log(app, format!("{name} is up to date."));
            snap("Up to date");
        }
        Err(e) => {
            log(app, format!("Error: could not set up {name}: {e}"));
            set_helper(app, h, |i| {
                *i = HelperInfo { state: "error".into(), message: e, can_install: true, ..Default::default() }
            });
        }
    }
}

fn log(app: &AppHandle, line: impl Into<String>) {
    let _ = app.emit("log", line.into());
}

/// Installs yt-dlp when it is missing and updates it when due. Callers must hold the write side of the `setup` lock.
fn setup_ytdlp(app: &AppHandle, manual: bool) {
    let st = app.state::<AppState>();
    let settings = st.settings.lock().unwrap().clone();
    let resolved = ytdlp::resolve_ytdlp(&settings);

    let ready = |app: &AppHandle, path: &Path, src: &str, msg: String| {
        let v = updater::installed_version(path);
        set_tool(app, |t| {
            *t = ToolInfo {
                state: if v.is_some() { "ready" } else { "error" }.into(),
                message: if v.is_some() { msg } else { "yt-dlp did not start".into() },
                version: v,
                source: Some(src.into()),
                progress: None,
            }
        });
    };

    let managed_current = matches!(&resolved, Some((_, "managed")));
    if let Some((p, src)) = &resolved {
        if !managed_current {
            // A system copy works right away, so show it as ready while the download of a managed copy continues below.
            ready(app, p, src, format!("Using {src} yt-dlp"));
        } else {
            ready(app, p, src, "Ready".into());
        }
    }
    if matches!(&resolved, Some((_, "custom"))) {
        if manual {
            set_tool(app, |t| t.message = "Custom yt-dlp path in use. Update that file yourself.".into());
        }
        return;
    }

    let due = now_secs().saturating_sub(settings.last_update_check) >= UPDATE_EVERY_SECS;
    if resolved.is_some() && managed_current && !manual && !(settings.auto_update && due) {
        return;
    }

    let missing = !managed_current;
    set_tool(app, |t| {
        t.state = if missing { "installing" } else { "updating" }.into();
        t.message = if missing { "Downloading yt-dlp..." } else { "Checking for updates..." }.into();
        t.progress = None;
    });

    let result: Result<Option<PathBuf>, String> = (|| {
        let tag = updater::latest_tag()?;
        {
            let state = app.state::<AppState>();
            let mut s = state.settings.lock().unwrap();
            s.last_update_check = now_secs();
            let _ = s.save();
        }
        let current = match &resolved {
            Some((p, _)) if managed_current => updater::installed_version(p),
            _ => None,
        };
        if let Some(cur) = &current {
            if !updater::is_newer(&tag, cur) {
                return Ok(None);
            }
        }
        log(app, format!("Downloading yt-dlp {tag}..."));
        set_tool(app, |t| {
            t.state = if missing { "installing" } else { "updating" }.into();
            t.message = format!("Downloading yt-dlp {tag}...");
        });
        let handle = app.clone();
        let last = Mutex::new(0.0f64);
        let path = updater::install(&tag, &move |pct| {
            let mut l = last.lock().unwrap();
            if pct - *l >= 1.0 || pct >= 100.0 {
                *l = pct;
                set_tool(&handle, |t| t.progress = Some(pct));
            }
        })?;
        Ok(Some(path))
    })();

    match result {
        Ok(Some(path)) => {
            let v = updater::installed_version(&path);
            log(app, format!("yt-dlp updated to {}", v.clone().unwrap_or_default()));
            ready(app, &path, "managed", "Updated".into());
        }
        Ok(None) => {
            let (p, src) = resolved.clone().expect("managed present");
            ready(app, &p, src, "Up to date".into());
        }
        Err(e) => {
            log(app, format!("yt-dlp setup failed: {e}"));
            match &resolved {
                Some((p, src)) => ready(app, p, src, format!("Update failed: {e}")),
                None => set_tool(app, |t| {
                    *t = ToolInfo {
                        state: "error".into(),
                        message: format!("Could not download yt-dlp: {e}"),
                        ..Default::default()
                    }
                }),
            }
        }
    }
}

fn spawn_setup(app: &AppHandle, manual: bool) {
    let app = app.clone();
    std::thread::spawn(move || {
        let st = app.state::<AppState>();
        let guard = match st.setup.try_write() {
            Ok(g) => g,
            Err(_) => {
                if manual {
                    log(&app, "Finish running downloads, then check for updates again.");
                    set_tool(&app, |t| t.message = "Downloads are running. Try again when they finish.".into());
                }
                return;
            }
        };
        updater::cleanup();
        setup_ytdlp(&app, manual);
        if !manual {
            setup_helper(&app, Helper::Deno, Mode::Startup);
            setup_helper(&app, Helper::Ffmpeg, Mode::Startup);
        }
        drop(guard);
    });
}

fn spawn_job(app: &AppHandle, id: u64, cfg: DownloadConfig, ctl: Arc<JobCtl>) {
    let app = app.clone();
    std::thread::spawn(move || {
        let st = app.state::<AppState>();
        let emit = |u: JobUpdate| {
            let _ = app.emit("job", u);
        };
        let say = |m: String| log(&app, m);
        let status = |s: &str| emit(JobUpdate { id, status: Some(s.into()), ..Default::default() });

        // Jobs beyond `max_parallel` wait here. The limit is read again on every wake-up, so changing it also applies to queued jobs.
        {
            let (lock, cv) = &st.running;
            let mut n = lock.lock().unwrap();
            loop {
                if ctl.cancel.load(Ordering::SeqCst) {
                    drop(n);
                    status("Cancelled");
                    st.jobs.lock().unwrap().remove(&id);
                    return;
                }
                let max = st.settings.lock().unwrap().max_parallel;
                if *n < max {
                    *n += 1;
                    break;
                }
                n = cv.wait_timeout(n, Duration::from_millis(300)).unwrap().0;
            }
        }

        status("Preparing");
        let outcome = (|| -> Result<Option<String>, String> {
            // Taking the read lock waits for any running yt-dlp install or update to finish.
            let _read = st.setup.read().unwrap();
            if ctl.cancel.load(Ordering::SeqCst) {
                return Err("Cancelled".into());
            }
            let settings = st.settings.lock().unwrap().clone();
            let (exe, _) = ytdlp::resolve_ytdlp(&settings)
                .ok_or("yt-dlp is not installed yet. Check Settings > yt-dlp.")?;

            let cookies = config::load_cookies();
            let mut opts = RunOpts {
                speed_limit_mbps: settings.speed_limit_mbps.clone(),
                skip_existing: settings.skip_existing,
                deno: ytdlp::find_deno(),
                ffmpeg_dir: ytdlp::find_ffmpeg().1,
                ..Default::default()
            };
            let mut temp_cookie: Option<PathBuf> = None;
            if ytdlp::looks_like_netscape(&cookies) {
                // yt-dlp writes refreshed cookies back to the file it reads, so it gets a temporary copy and the saved text stays unchanged.
                let p = std::env::temp_dir().join(format!("instad-{}-{id}.cookies.txt", std::process::id()));
                std::fs::write(&p, format!("{}\n", cookies.trim())).map_err(|e| e.to_string())?;
                say("Using saved cookies.txt data.".into());
                opts.cookie_file = Some(p.clone());
                temp_cookie = Some(p);
            } else if let Some(h) = ytdlp::cookie_header(&cookies) {
                say("Using saved Cookie header.".into());
                opts.cookie_header = Some(h);
            }
            if opts.deno.is_none() {
                say("Warning: Deno is not installed. YouTube may fail signature/challenge solving.".into());
            }

            let args = ytdlp::build_args(&cfg, &opts);
            say(format!("Saving to: {}", cfg.save_dir));
            say(format!("Format: {}", cfg.format_preset));
            let r = ytdlp::run_job(&exe, &args, id, &ctl, &emit, &say);
            if let Some(p) = temp_cookie {
                let _ = std::fs::remove_file(p);
            }
            r
        })();

        match outcome {
            Ok(file) => {
                emit(JobUpdate {
                    id,
                    status: Some("Complete".into()),
                    progress: Some(100.0),
                    speed: Some(String::new()),
                    eta: Some(String::new()),
                    file,
                    ..Default::default()
                });
            }
            Err(e) if e == "Cancelled" => {
                say("Download cancelled.".into());
                status("Cancelled");
            }
            Err(e) => {
                say(format!("Error: {e}"));
                emit(JobUpdate { id, status: Some("Failed".into()), error: Some(e), ..Default::default() });
            }
        }
        st.jobs.lock().unwrap().remove(&id);
        let (lock, cv) = &st.running;
        *lock.lock().unwrap() -= 1;
        cv.notify_all();
    });
}

#[derive(Serialize)]
struct StateDto {
    settings: Settings,
    cookies: String,
    presets: Vec<&'static str>,
    tool: ToolInfo,
    helpers: HashMap<&'static str, HelperInfo>,
    platform: &'static str,
    version: &'static str,
    native_glass: bool,
}

#[tauri::command]
fn get_state(st: State<'_, AppState>) -> StateDto {
    StateDto {
        settings: st.settings.lock().unwrap().clone(),
        cookies: config::load_cookies(),
        presets: ytdlp::PRESETS.to_vec(),
        tool: st.tool.lock().unwrap().clone(),
        helpers: st.helpers.lock().unwrap().clone(),
        platform: std::env::consts::OS,
        version: env!("CARGO_PKG_VERSION"),
        native_glass: cfg!(any(windows, target_os = "macos")),
    }
}

#[tauri::command]
fn save_settings(st: State<'_, AppState>, settings: Settings) -> Result<(), String> {
    let mut s = settings.sanitized();
    let mut cur = st.settings.lock().unwrap();
    s.last_update_check = cur.last_update_check;
    *cur = s;
    cur.save().map_err(|e| e.to_string())
}

#[tauri::command]
fn save_cookies(text: String) -> Result<(), String> {
    config::save_cookies(&text).map_err(|e| e.to_string())
}

#[tauri::command]
fn add_download(app: AppHandle, st: State<'_, AppState>, config: DownloadConfig) -> Result<u64, String> {
    if config.urls.iter().all(|u| u.trim().is_empty()) {
        return Err("Enter at least one URL.".into());
    }
    let id = st.next_id.fetch_add(1, Ordering::SeqCst);
    let ctl = JobCtl::new();
    st.jobs.lock().unwrap().insert(id, ctl.clone());
    log(&app, format!("Queued: {}", config.urls.iter().find(|u| !u.trim().is_empty()).unwrap().trim()));
    let _ = app.emit("job", JobUpdate { id, status: Some("Queued".into()), ..Default::default() });
    spawn_job(&app, id, config, ctl);
    Ok(id)
}

#[tauri::command]
fn cancel_download(st: State<'_, AppState>, id: u64) {
    if let Some(c) = st.jobs.lock().unwrap().get(&id) {
        c.cancel();
    }
}

#[tauri::command]
fn check_ytdlp_update(app: AppHandle) {
    spawn_setup(&app, true);
}

#[tauri::command]
fn install_helper(app: AppHandle, name: String) {
    let Some(h) = Helper::parse(&name) else { return };
    std::thread::spawn(move || {
        let st = app.state::<AppState>();
        let Ok(_guard) = st.setup.try_write() else {
            log(&app, "Finish running downloads first.");
            set_helper(&app, h, |i| i.message = "Downloads are running. Try again when they finish.".into());
            return;
        };
        setup_helper(&app, h, Mode::Manual);
    });
}

#[tauri::command]
fn pick_folder(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog()
        .file()
        .blocking_pick_folder()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

fn launch(program: &str, args: &[&str]) {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let _ = util::quiet(&mut cmd).spawn();
}

#[tauri::command]
fn reveal(path: String) {
    let p = Path::new(&path);
    if !p.exists() {
        return;
    }
    #[cfg(windows)]
    {
        if p.is_file() {
            launch("explorer", &[&format!("/select,{path}")]);
        } else {
            launch("explorer", &[&path]);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if p.is_file() { launch("open", &["-R", &path]) } else { launch("open", &[&path]) }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if p.is_file() { util::dir_of(p) } else { p.to_path_buf() };
        launch("xdg-open", &[&dir.to_string_lossy()]);
    }
}

#[tauri::command]
fn open_url(url: String) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(windows)]
    launch("explorer", &[&url]);
    #[cfg(target_os = "macos")]
    launch("open", &[&url]);
    #[cfg(all(unix, not(target_os = "macos")))]
    launch("xdg-open", &[&url]);
}

/// Returns true when the OS provides the blurred backdrop. When it returns false, the UI paints its own background.
#[tauri::command]
fn set_glass(window: WebviewWindow, glass: f32) -> bool {
    apply_glass(&window, glass)
}

#[allow(unused_variables)]
fn apply_glass(window: &WebviewWindow, glass: f32) -> bool {
    #[cfg(windows)]
    {
        use window_vibrancy::{apply_acrylic, apply_blur, clear_acrylic};
        let a = (30.0 + glass.clamp(0.0, 1.0) * 150.0) as u8;
        let (r, g, b) = (0, 0, 0);
        let _ = clear_acrylic(window);
        return apply_acrylic(window, Some((r, g, b, a))).is_ok()
            || apply_blur(window, Some((r, g, b, a))).is_ok();
    }
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial};
        return apply_vibrancy(window, NSVisualEffectMaterial::HudWindow, None, Some(18.0)).is_ok();
    }
    #[allow(unreachable_code)]
    false
}

#[tauri::command]
fn app_ready(window: WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

fn main() {
    let settings = Settings::load();
    let helpers: HashMap<&'static str, HelperInfo> =
        [Helper::Ffmpeg, Helper::Deno].into_iter().map(|h| (h.name(), helper_snapshot(h, false, ""))).collect();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            helpers: Mutex::new(helpers),
            settings: Mutex::new(settings),
            jobs: Mutex::default(),
            next_id: AtomicU64::new(1),
            tool: Mutex::new(ToolInfo {
                state: "missing".into(),
                message: "Looking for yt-dlp...".into(),
                ..Default::default()
            }),
            setup: RwLock::new(()),
            running: (Mutex::new(0), Condvar::new()),
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            save_settings,
            save_cookies,
            add_download,
            cancel_download,
            check_ytdlp_update,
            install_helper,
            pick_folder,
            reveal,
            open_url,
            set_glass,
            app_ready,
        ])
        .setup(|app| {
            if let Some(w) = app.get_webview_window("main") {
                let glass = app.state::<AppState>().settings.lock().unwrap().glass;
                apply_glass(&w, glass);
                let _ = w.set_title(APP_NAME);
                // The page calls `app_ready` after its first paint. This timer shows the window anyway if the page never loads.
                let w2 = w.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(2500));
                    let _ = w2.show();
                });
            }
            spawn_setup(app.handle(), false);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                let st = window.app_handle().state::<AppState>();
                for c in st.jobs.lock().unwrap().values() {
                    c.cancel();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Instad");
}
