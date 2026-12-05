// Evolve Messenger: the Evolve team chat as its own desktop app.
//
// One window that shows the desktop Team Chat page on the main host (src/start.rs), a tray icon, a native notification when unread chats rise,
// an updater that reads /api/v1/desktop/apps/messenger/updates/... (never EvolveApp's feed), optional launch at login (off by default) and a single running copy.
// Everything testable without the Tauri toolchain lives in guard.rs, unread.rs and update_error.rs (std-only; unit tests inside, drift tests in src-tauri/tests).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Mutex;
use std::time::Duration;

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::PageLoadEvent,
    Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;

mod attach;
mod badge;
mod diag;
mod guard;
mod notify;
mod offline;
mod quiet;
mod start;
mod unread;
mod update_error;
mod update_gate;
mod update_status;

static SIGNED_OUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const WINDOW: &str = "main";

static UNREAD: unread::Tracker = unread::Tracker::new();
/// 1.0.12: the cap on per-message pop-ups (5 in 10 s, the rest announced as one line).
static NOTIFY_BURST: notify::Burst = notify::Burst::new();
/// When the window last left the front (seconds since the epoch); 0 = it is in front now. Drives the automatic-install quiet moment.
/// Seconds between unread polls while the app runs (hidden or not: a hidden window is when the number and the notification matter most).
const UNREAD_POLL_SECS: u64 = 15;
static AWAY_SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Files being saved right now (an automatic install never starts while one is).
static DOWNLOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Offline page (1.0.10): which page load is the latest to start, and which the latest to finish; the 25 s stall timer only looks at the FIRST load of the run.
static LOAD_STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LOAD_FINISHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// When the offline page was last shown (seconds), for the 3-in-60-s cap.
static OFFLINE_SWAPS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Footer update commands (1.0.11, Auditor minor 1): when the last footer check started and when one last returned ready (0 = none / used).
static FOOTER_CHECK_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FOOTER_READY_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STARTED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn config_file(app: &tauri::AppHandle, name: &str) -> Option<std::path::PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join(name))
}

fn auto_install_on(app: &tauri::AppHandle) -> bool {
    quiet::auto_install_enabled(config_file(app, "auto_install").and_then(|p| std::fs::read_to_string(p).ok()).as_deref())
}

fn set_auto_install(app: &tauri::AppHandle, on: bool) {
    if let Some(p) = config_file(app, "auto_install") {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, quiet::setting_text(on));
    }
}

/// The unread badge on every platform: Windows gets a drawn overlay icon on the taskbar button, macOS and Linux the platform's own count (one call each; unsupported ones are ignored).
fn show_badge(app: &tauri::AppHandle, count: i64) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.set_badge_count(badge::badge_value(count));
        #[cfg(target_os = "windows")]
        {
            let icon = badge::overlay_rgba(count).map(|px| tauri::image::Image::new_owned(px, badge::SIZE, badge::SIZE));
            let _ = w.set_overlay_icon(icon);
        }
    }
}

struct PendingUpdate(Mutex<Option<tauri_plugin_updater::Update>>);
struct InstallItem(MenuItem<tauri::Wry>);

/// Is the caller a page of the messenger host? Every command refuses anything else.
fn from_app(webview: &tauri::Webview) -> bool {
    match webview.url() {
        Ok(u) => guard::is_app_url(u.scheme(), u.host_str()),
        Err(_) => false,
    }
}

/// The page tells us how many chats are unread (it polls its own endpoint with its own login, so no credentials ever reach this process).
#[tauri::command]
async fn report_unread(app: tauri::AppHandle, webview: tauri::Webview, count: i64, silent: Option<bool>) -> Result<(), String> {
    if !from_app(&webview) {
        return Err("report_unread: not allowed from this page".to_string());
    }
    SIGNED_OUT.store(false, std::sync::atomic::Ordering::SeqCst); // a count came back: the person is signed in
    let new = UNREAD.record(count);
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(unread::tooltip(count.max(0))));
    }
    show_badge(&app, count.max(0));
    // 1.0.12: a silent report (the page announces each message itself through notify_message) moves the badge and the baseline but shows nothing, so a later poll never announces the same rise twice
    if new > 0 && silent != Some(true) {
        diag::log(&format!("unread rose by {}", new));
        let _ = app.notification().builder().title("Evolve Messenger").body(unread::body(new)).show();
    }
    Ok(())
}

/// Mail Attach (EVO-BUG-21153): open the OS file picker here and return only the files the person picks (name + base64). No path comes from the page and
/// no dialog or file-system permission is granted to the remote window (src/attach.rs, ported from EvolveApp 2.4.32). Only the app's own page may ask.
#[tauri::command]
async fn pick_attachment_files(app: tauri::AppHandle, webview: tauri::Webview, multiple: bool, extensions: Vec<String>) -> Result<Vec<attach::Picked>, String> {
    use tauri_plugin_dialog::DialogExt;
    if !from_app(&webview) {
        return Err("pick_attachment_files: not allowed from this page".to_string());
    }
    let exts = attach::clean_extensions(&extensions);
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut b = app.dialog().file();
        if !exts.is_empty() {
            let refs: Vec<&str> = exts.iter().map(|s| s.as_str()).collect();
            b = b.add_filter("Allowed files", &refs);
        }
        if multiple {
            b.blocking_pick_files().unwrap_or_default().into_iter().filter_map(|p| p.into_path().ok()).collect::<Vec<_>>()
        } else {
            b.blocking_pick_file().and_then(|p| p.into_path().ok()).into_iter().collect::<Vec<_>>()
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    if picked.is_empty() {
        return Ok(Vec::new()); // cancelled
    }
    tauri::async_runtime::spawn_blocking(move || attach::read_picked(&picked)).await.map_err(|e| e.to_string())?
}

/// One pop-up for one new message (1.0.12). FIXED words only (notify::words): the page chooses a kind, never any text; only the app's own page may ask; at most 5 in 10 seconds (notify::Burst).
#[tauri::command]
async fn notify_message(app: tauri::AppHandle, webview: tauri::Webview, kind: String, mention: bool) -> Result<(), String> {
    if !from_app(&webview) {
        return Err("notify_message: not allowed from this page".to_string());
    }
    match NOTIFY_BURST.record(now_secs().saturating_mul(1000).max(1)) {
        notify::Decision::Hold => {}
        notify::Decision::Show { summary } => {
            if let Some(n) = summary {
                let _ = app.notification().builder().title("Evolve Messenger").body(notify::summary(n)).show();
            }
            let _ = app.notification().builder().title("Evolve Messenger").body(notify::words(&kind, mention)).show();
        }
    }
    Ok(())
}

/// The page's poll got a 401: the person is signed out. The timer stops asking until a count comes back (the same fix as EvolveApp's EVO-BUG-20077).
#[tauri::command]
async fn report_signed_out(webview: tauri::Webview) -> Result<(), String> {
    if !from_app(&webview) {
        return Err("report_signed_out: not allowed from this page".to_string());
    }
    if !SIGNED_OUT.swap(true, std::sync::atomic::Ordering::SeqCst) {
        diag::log("poll unauthorized: polling paused until sign-in");
    }
    Ok(())
}

/// Links the page opens in a new window or to another site go to the system browser, never into this window.
#[tauri::command]
async fn open_external_url(app: tauri::AppHandle, webview: tauri::Webview, url: String) -> Result<(), String> {
    use tauri_plugin_shell::ShellExt;
    if !from_app(&webview) {
        return Err("open_external_url: not allowed from this page".to_string());
    }
    if !guard::is_openable_external(&url) {
        return Err("Only http/https/mailto links are supported".to_string());
    }
    app.shell().open(&url, None).map_err(|e| e.to_string())
}

/// Back to the window's start page (tray Home; a refused address on our own host). Navigates the webview itself, not a page script (Auditor minor 4).
fn go_home(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        if let Ok(u) = tauri::Url::parse(&start::start_url()) {
            let _ = w.navigate(u);
        }
    }
}

/// The bundled offline page (1.0.10): shown when a load of the app host failed or never finished. The page asks the site itself and goes to the chat when it answers. The only other navigation in the shell besides go_home.
fn show_offline(app: &tauri::AppHandle) {
    // at most three swaps in 60 seconds: a platform that reports the offline page in an odd form can never make the window loop
    {
        let now = now_secs();
        let mut swaps = OFFLINE_SWAPS.lock().unwrap_or_else(|e| e.into_inner());
        if !offline::swap_allowed(&swaps, now) {
            return;
        }
        swaps.retain(|t| now.saturating_sub(*t) < 60);
        swaps.push(now);
    }
    if let Some(w) = app.get_webview_window(WINDOW) {
        if let Ok(u) = tauri::Url::parse(&offline::offline_url()) {
            let _ = w.navigate(u);
        }
    }
}

fn show_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Open the folder holding evolvemessenger.log in the system file manager (tray: "Open log folder").
fn open_log_folder() {
    let Some(dir) = diag::log_dir() else { return };
    #[cfg(target_os = "windows")]
    let opener = "explorer";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let opener = "xdg-open";
    if let Err(e) = std::process::Command::new(opener).arg(&dir).spawn() {
        diag::log(&format!("could not open the log folder: {}", e));
    }
}

fn say(app: &tauri::AppHandle, text: &str) {
    let _ = app.notification().builder().title("Evolve Messenger").body(text).show();
}

async fn check_updates(app: tauri::AppHandle, manual: bool) {
    let updater = match app.updater() {
        Ok(u) => u,
        Err(e) => {
            diag::log(&format!("update: updater unavailable: {}", e));
            return;
        }
    };
    match updater.check().await {
        Ok(Some(update)) => {
            let version = update.version.clone();
            diag::log(&format!("update: {} is available (current {})", version, env!("CARGO_PKG_VERSION")));
            if let Some(item) = app.try_state::<InstallItem>() {
                let _ = item.0.set_text(format!("Install update {} and restart", version));
                let _ = item.0.set_enabled(true);
            }
            *app.state::<PendingUpdate>().0.lock().unwrap() = Some(update);
            say(&app, &format!("Version {} is ready. Use the tray menu: Install update and restart.", version));
        }
        Ok(None) => {
            if manual {
                say(&app, "You are on the latest version.");
            }
        }
        Err(e) => {
            diag::log(&format!("update: check failed: {}", e));
            if manual {
                say(&app, update_error::user_text(update_error::Kind::Network));
            }
        }
    }
}

/// The window footer's "Updates" button (1.0.11): the same signed-feed check the tray makes, answered to the page as one short string (update_status). No argument; only the app's own page may ask.
#[tauri::command]
async fn check_for_updates(app: tauri::AppHandle, webview: tauri::Webview) -> Result<String, String> {
    if !from_app(&webview) {
        return Err("check_for_updates: not allowed from this page".to_string());
    }
    let now = now_secs().max(1);
    if !update_gate::may_check(FOOTER_CHECK_AT.load(std::sync::atomic::Ordering::SeqCst), now) {
        return Ok(update_status::error("wait"));
    }
    FOOTER_CHECK_AT.store(now, std::sync::atomic::Ordering::SeqCst);
    FOOTER_READY_AT.store(0, std::sync::atomic::Ordering::SeqCst);
    let updater = match app.updater() {
        Ok(u) => u,
        Err(_) => return Ok(update_status::error("unavailable")),
    };
    match updater.check().await {
        Ok(Some(update)) => {
            let version = update.version.clone();
            if let Some(item) = app.try_state::<InstallItem>() {
                let _ = item.0.set_text(format!("Install update {} and restart", version));
                let _ = item.0.set_enabled(true);
            }
            *app.state::<PendingUpdate>().0.lock().unwrap() = Some(update);
            FOOTER_READY_AT.store(now_secs().max(1), std::sync::atomic::Ordering::SeqCst);
            Ok(update_status::ready(&version))
        }
        Ok(None) => Ok(update_status::LATEST.to_string()),
        Err(e) => {
            // a failed signature / verification is NOT a bad connection (Auditor minor 2): it is reported as "failed" and logged on its own line, so an attack on the feed never looks like Wi-Fi
            let msg = e.to_string();
            if update_error::classify(update_error::Stage::Download, &msg) == update_error::Kind::Signature {
                diag::log(&format!("update: footer check SIGNATURE failure: {}", update_error::encode(update_error::Kind::Signature, &msg)));
                return Ok(update_status::error("failed"));
            }
            diag::log(&format!("update: footer check failed: {}", e));
            Ok(update_status::error("network"))
        }
    }
}

/// The footer's "Install and restart": installs ONLY the update the shell found itself (PendingUpdate), exactly as the tray item does; it takes no version and no address from the page.
#[tauri::command]
async fn install_update_now(app: tauri::AppHandle, webview: tauri::Webview) -> Result<(), String> {
    if !from_app(&webview) {
        return Err("install_update_now: not allowed from this page".to_string());
    }
    // only within two minutes of a footer check that returned ready, and once: a script on any page cannot force an install and restart cold (Auditor minor 1)
    let ready_at = FOOTER_READY_AT.swap(0, std::sync::atomic::Ordering::SeqCst);
    if !update_gate::may_install(ready_at, now_secs()) {
        return Err("install_update_now: check for updates first".to_string());
    }
    install_update(app).await;
    Ok(())
}

async fn install_update(app: tauri::AppHandle) {
    use update_error::{classify, encode, user_text, Stage};
    let update = app.state::<PendingUpdate>().0.lock().unwrap().take();
    let Some(update) = update else {
        say(&app, user_text(update_error::Kind::Consumed));
        return;
    };
    diag::log(&format!("update: installing {} (current {}, {} {})", update.version, env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
    let bytes = match update.download(|_, _| {}, || {}).await {
        Ok(b) => b,
        Err(e) => {
            let msg = e.to_string();
            let kind = classify(Stage::Download, &msg);
            diag::log(&format!("update: download failed: {}", encode(kind, &msg)));
            say(&app, user_text(kind));
            return;
        }
    };
    if let Err(e) = update.install(bytes) {
        let msg = e.to_string();
        let kind = classify(Stage::Install, &msg);
        diag::log(&format!("update: install failed: {}", encode(kind, &msg)));
        say(&app, user_text(kind));
        return;
    }
    diag::log("update: installed, restarting");
    if let Some(p) = config_file(&app, "updated_to") {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, quiet::marker_text(&update.version));
    }
    app.restart();
}

/// Run inside the messenger page: tell the app how many chats are unread (the page's own login does the request).
const UNREAD_POLL_JS: &str = r#"
(async function() {
    if (!window.__TAURI_INTERNALS__ || location.hostname !== '__HOST__') return;
    // Never from a sign-in page: a signed-out request makes the site save that URL as "where to go after sign-in", and the window then landed on the raw JSON (Maki, 14 Nov).
    if (/^\/(login|login_check|2fa|forgot|reset|register|logout)([\/?#]|$)/.test(location.pathname)) return;
    // One request at a time: a slow answer never stacks a second call, and a slow site (over 2 s) makes the next calls wait 4x as long.
    // While the live stream is open the poll is only a 60 s backstop.
    if (window.__evolve_live_ok && Date.now() - (window.__evolve_last_poll || 0) < 60000) return;
    if (window.__evolve_poll_busy || Date.now() < (window.__evolve_poll_next || 0)) return;
    window.__evolve_last_poll = Date.now();
    window.__evolve_poll_busy = true;
    var t0 = Date.now();
    var ctl = new AbortController();
    var cut = setTimeout(function() { ctl.abort(); }, 10000);
    try {
        var r = await fetch('/messenger/api/badge', {credentials: 'include', signal: ctl.signal, headers: {'Accept': 'application/json', 'X-Requested-With': 'XMLHttpRequest'}});
        if (r.status === 401 || r.status === 403) { window.__TAURI_INTERNALS__.invoke('report_signed_out'); return; }
        if (r.ok) {
            var d = await r.json();
            window.__TAURI_INTERNALS__.invoke('report_unread', {count: parseInt(d.total, 10) || 0});
        }
    } catch (e) {
    } finally {
        clearTimeout(cut);
        window.__evolve_poll_busy = false;
        var took = Date.now() - t0;
        window.__evolve_poll_next = took > 2000 ? Date.now() + took * 4 : 0;
    }
})();
"#;

/// The live unread number (EVO-BUG-20296): a push stream from the site, the poll stays as the backstop. Its own file so the logic is tested under node.
const LIVE_UNREAD_JS: &str = include_str!("live_unread.js");

/// A "Back to chat" bar on the few site pages (Profile, Notification settings) that open in this window but are not the chat.
const BACK_TO_CHAT_JS: &str = include_str!("back_to_chat.js");

/// Run once per page load inside the messenger page (1.0.8): the same-site rule for links, and the back / forward / Home keys. Its own file so the logic is tested under node.
const EXTERNAL_LINKS_JS: &str = include_str!("links.js");

fn main() {
    tauri::Builder::default()
        // Must be the first plugin: a second launch focuses the running window instead of starting another tray, poll and updater.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_window(app)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![report_unread, report_signed_out, open_external_url, check_for_updates, install_update_now, notify_message, pick_attachment_files])
        .setup(|app| {
            let log_dir = app.path().app_log_dir().unwrap_or_else(|_| std::env::temp_dir().join("evolvemessenger-logs"));
            diag::init(log_dir);
            diag::log(&format!("start v{} {} {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
            {
                let h = app.handle().clone();
                diag::start_watchdog(move |job| {
                    let _ = h.run_on_main_thread(job);
                });
            }
            app.manage(PendingUpdate(Mutex::new(None)));

            // Started by "launch at login" (--hidden): stay in the tray until opened.
            let hidden = std::env::args().any(|a| a == "--hidden");
            let url = tauri::Url::parse(&start::start_url()).expect("the start address is a valid URL");
            let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(url))
                .title("Evolve Messenger")
                .inner_size(1100.0, 760.0)
                .min_inner_size(1024.0, 600.0)
                .on_navigation({
                    let h = app.handle().clone();
                    move |url| {
                        // the shell's own navigation to the offline page (the EXACT data address, nothing else with that scheme)
                        if offline::is_offline_url(url.as_str()) {
                            return true;
                        }
                        if guard::is_navigation_allowed(url.scheme(), url.host_str(), url.username(), url.password(), url.port()) {
                            return true;
                        }
                        // Refused: a refused address on our own host goes home (never a blank window); anything else is dropped. It is NOT opened in the system browser from here: a redirect or a script is not a person's click (Auditor minor 1).
                        // Off the webview thread, so it cannot deadlock.
                        let action = guard::refused_action(url.host_str());
                        let h2 = h.clone();
                        std::thread::spawn(move || match action {
                            guard::Refusal::GoHome => go_home(&h2),
                            guard::Refusal::Nothing => {}
                        });
                        false
                    }
                })
                // window.open, a middle or ctrl click, a form with target=_blank: no new window is ever made and nothing is opened from here, the same rule as on_navigation (Auditor, 1.0.9): only a person's click,
                // which links.js turns into open_external_url, may open the system browser.
                .on_new_window(|_url, _features| tauri::webview::NewWindowResponse::Deny)
                .on_download(|webview, event| match event {
                    // Attachments go straight to the Downloads folder under a safe name (the desktop chat page offers file downloads).
                    tauri::webview::DownloadEvent::Requested { destination, .. } => {
                        DOWNLOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let name = guard::safe_file_name(&destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                        match webview.app_handle().path().download_dir() {
                            Ok(dir) => {
                                *destination = dir.join(name);
                                true
                            }
                            Err(_) => {
                                DOWNLOADS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                                false
                            }
                        }
                    }
                    tauri::webview::DownloadEvent::Finished { success, .. } => {
                        let _ = DOWNLOADS.fetch_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |n| n.checked_sub(1));
                        diag::log(if success { "download finished" } else { "download failed" });
                        true
                    }
                    _ => true,
                })
                .user_agent(&start::user_agent(std::env::consts::OS, env!("CARGO_PKG_VERSION")))
                .visible(!hidden)
                .on_page_load(|webview, payload| {
                    let u = payload.url();
                    if let PageLoadEvent::Started = payload.event() {
                        // a FIRST load that never finishes within 25 s is replaced by the offline page (a later slow load is left alone)
                        let n = LOAD_STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        if n == 1 {
                            let h = webview.app_handle().clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_millis(offline::STALL_MS));
                                if LOAD_FINISHED.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                                    show_offline(&h);
                                }
                            });
                        }
                    }
                    if let PageLoadEvent::Finished = payload.event() {
                        LOAD_FINISHED.store(LOAD_STARTED.load(std::sync::atomic::Ordering::SeqCst).max(1), std::sync::atomic::Ordering::SeqCst);
                        diag::crumb(&format!("page-load finished {}{}", u.host_str().unwrap_or("?"), u.path()));
                        // a finished load that did not end on the app host over https (the webview's own error page) becomes the offline page
                        if offline::should_show_offline(u.as_str(), true, 0, guard::APP_HOST) {
                            show_offline(webview.app_handle());
                            return;
                        }
                        if guard::is_app_url(u.scheme(), u.host_str()) {
                            let _ = webview.eval(&EXTERNAL_LINKS_JS.replace("__HOST__", guard::APP_HOST).replace("__START__", start::START_PATH));
                            let _ = webview.eval(&UNREAD_POLL_JS.replace("__HOST__", guard::APP_HOST));
                            let _ = webview.eval(&LIVE_UNREAD_JS.replace("__HOST__", guard::APP_HOST));
                            let _ = webview.eval(&BACK_TO_CHAT_JS.replace("__HOST__", guard::APP_HOST));
                        }
                    }
                })
                .build()?;

            // The red X hides the window; the tray keeps the app (and its notifications) alive. Quit is in the tray menu.
            let w = window.clone();
            window.on_window_event(move |event| {
                match event {
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = w.hide();
                        let _ = AWAY_SINCE.compare_exchange(0, now_secs().max(1), std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst);
                    }
                    // In front = not quiet. Out of focus starts the clock (the first time only).
                    WindowEvent::Focused(true) => {
                        AWAY_SINCE.store(0, std::sync::atomic::Ordering::SeqCst);
                        // Coming to the front: refresh the number now, not at the next tick.
                        let _ = w.eval(&UNREAD_POLL_JS.replace("__HOST__", guard::APP_HOST));
                    }
                    WindowEvent::Focused(false) => {
                        let _ = AWAY_SINCE.compare_exchange(0, now_secs().max(1), std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst);
                    }
                    _ => {}
                }
            });

            // Tray
            let launch_at_login = app.autolaunch().is_enabled().unwrap_or(false);
            let m_open = MenuItem::with_id(app, "open", "Open Evolve Messenger", true, None::<&str>)?;
            let m_home = MenuItem::with_id(app, "home", "Home (chat)", true, None::<&str>)?;
            let m_login = CheckMenuItem::with_id(app, "launch_at_login", "Launch at login", true, launch_at_login, None::<&str>)?;
            let m_auto = CheckMenuItem::with_id(app, "auto_install", "Install updates automatically", true, auto_install_on(&app.handle().clone()), None::<&str>)?;
            let m_check = MenuItem::with_id(app, "check_updates", "Check for updates", true, None::<&str>)?;
            let m_install = MenuItem::with_id(app, "install_update", "No update to install", false, None::<&str>)?;
            let m_logs = MenuItem::with_id(app, "open_logs", "Open log folder (for support)", true, None::<&str>)?;
            let m_quit = MenuItem::with_id(app, "quit", "Quit Evolve Messenger", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&m_open, &m_home, &m_login, &m_auto, &sep1, &m_check, &m_install, &m_logs, &sep2, &m_quit])?;
            app.manage(InstallItem(m_install.clone()));

            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .menu(&menu)
                .tooltip("Evolve Messenger")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_window(app),
                    "home" => {
                        show_window(app);
                        go_home(app);
                    }
                    "launch_at_login" => {
                        let al = app.autolaunch();
                        let result = if al.is_enabled().unwrap_or(false) { al.disable() } else { al.enable() };
                        if let Err(e) = result {
                            diag::log(&format!("launch at login could not be changed: {}", e));
                        }
                    }
                    "auto_install" => {
                        let on = !auto_install_on(app);
                        set_auto_install(app, on);
                        diag::log(&format!("automatic install {}", quiet::setting_text(on)));
                    }
                    "check_updates" => {
                        let h = app.clone();
                        tauri::async_runtime::spawn(async move { check_updates(h, true).await });
                    }
                    "install_update" => {
                        let h = app.clone();
                        tauri::async_runtime::spawn(async move { install_update(h).await });
                    }
                    "open_logs" => open_log_folder(),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        show_window(tray.app_handle());
                    }
                })
                .build(app)?;

            // Unread poll: every 15 s (was 60) the messenger page is asked for its count (one timer; the page does the request with its own login and never has two in flight).
            {
                let h = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(UNREAD_POLL_SECS));
                    if SIGNED_OUT.load(std::sync::atomic::Ordering::SeqCst) {
                        continue; // signed out: no polling until the page reports a count again
                    }
                    if let Some(w) = h.get_webview_window(WINDOW) {
                        let _ = w.eval(&UNREAD_POLL_JS.replace("__HOST__", guard::APP_HOST));
                    }
                });
            }
            // 1.0.2: an update found earlier installs by itself at a quiet moment (window away 10 min, no download, 5 min uptime) unless the tray switch is off.
            STARTED_AT.store(now_secs().max(1), std::sync::atomic::Ordering::SeqCst);
            {
                let h = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(60));
                    let away = AWAY_SINCE.load(std::sync::atomic::Ordering::SeqCst);
                    let pending = h.state::<PendingUpdate>().0.lock().map(|g| g.is_some()).unwrap_or(false);
                    if pending
                        && auto_install_on(&h)
                        && quiet::is_quiet((away != 0).then_some(away), now_secs(), DOWNLOADS.load(std::sync::atomic::Ordering::SeqCst), STARTED_AT.load(std::sync::atomic::Ordering::SeqCst))
                    {
                        diag::log("update: quiet moment, installing automatically");
                        let h2 = h.clone();
                        tauri::async_runtime::block_on(install_update(h2));
                    }
                });
            }
            // After an automatic or manual update the previous version left a one-line marker: say so once.
            if let Some(p) = config_file(&app.handle().clone(), "updated_to") {
                if let Ok(text) = std::fs::read_to_string(&p) {
                    let _ = std::fs::remove_file(&p);
                    if let Some(v) = quiet::version_from_marker(&text) {
                        say(&app.handle().clone(), &format!("Evolve Messenger was updated to version {}.", v));
                    }
                }
            }
            // Update check: 30 s after start, then every 6 hours.
            {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(30));
                    loop {
                        tauri::async_runtime::block_on(check_updates(h.clone(), false));
                        std::thread::sleep(Duration::from_secs(6 * 60 * 60));
                    }
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Evolve Messenger");
}
