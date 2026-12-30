//! JZ Charts (Quant Rust remix), formerly Quant Terminal RS: the Mac app. Runs the qt-engine in this process (on Tauri's tokio runtime)
//! and shows the engine's own screens, served at `http://127.0.0.1:<port>/`, in a window.
//!
//! - Closing the window hides it; the engine (and its alerts) keeps running. The menu-bar item,
//!   the Dock icon and a second launch bring it back. Quit (⌘Q or the menu-bar item) stops the
//!   engine through its shutdown handle, then the app exits.
//! - Alerts become macOS notifications (the web `Notification` API doesn't exist in WKWebView).
//! - The page gets no Tauri IPC: no commands, no capabilities, no global Tauri object.
//!
//! Environment (all optional):
//!
//! | variable          | meaning                                                             |
//! |-------------------|---------------------------------------------------------------------|
//! | `QT_OFFLINE=1`    | serve the bundled test fixtures instead of live data (or `--offline`) |
//! | `PORT`            | first port tried (default 3877; the next 20 are tried if taken)     |
//! | `QT_DATA_DIR`     | data folder (default `~/Library/Application Support/<id>/data`)     |
//! | `QT_CUSTOM_DIR`   | custom indicators (default `~/Library/Application Support/<id>/custom`) |
//! | `QT_APP_SELFTEST=1` | after start: publish a fake alert, export a CSV from the page, close the window (for checking the build) |
//! | `QT_APP_SELFTEST_QUIT=1` | with the self-test: then Quit, as the menu-bar item does    |

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::image::Image;
use tauri::menu::{AboutMetadataBuilder, Menu, MenuBuilder, MenuEvent, MenuItem, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};
use tauri_plugin_notification::NotificationExt;

const MAIN: &str = "main";
/// The app's short name (menus, Dock, notifications) and the full name (window title, About).
const NAME: &str = "JZ Charts";
const FULL_NAME: &str = "JZ Charts (Quant Rust remix)";
/// The bundle id this app had when it was called Quant Terminal RS: its data is copied over once.
const OLD_ID: &str = "me.jeszie.quant-terminal-rs";
// The About text is app/src-tauri/Credits.rtf (centred); macOS reads it from the bundle.

/// App-wide state (managed by Tauri).
#[derive(Default)]
struct Shared {
    /// The engine's port once it listens (0 before). Read by the navigation filter.
    port: Arc<AtomicU16>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    shutdown: Option<qt_engine::ShutdownHandle>,
    /// Set once Quit was chosen: windows may close and the app may exit.
    quitting: bool,
    zoom: Option<f64>,
    address_item: Option<MenuItem<Wry>>,
}

fn selftest() -> bool {
    std::env::var("QT_APP_SELFTEST").as_deref() == Ok("1")
}

fn log(msg: impl AsRef<str>) {
    eprintln!("[quant-terminal-rs] {}", msg.as_ref());
}

fn engine_url(port: u16) -> String {
    // The engine binds 127.0.0.1 only, and its write checks compare Origin with Host: always use
    // this exact host (not `localhost`).
    format!("http://127.0.0.1:{port}/")
}

/// Opens an http(s) URL in the default browser. Anything else is ignored.
fn open_external(url: &Url) {
    if matches!(url.scheme(), "http" | "https") {
        log(format!("opening in the browser: {url}"));
        if selftest() {
            return; // the self-test checks the routing without opening a browser
        }
        let _ = std::process::Command::new("/usr/bin/open")
            .arg(url.as_str())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// Where the main window may go: the placeholder page (bundled, `tauri://`) and the engine's own
/// origin. Other http(s) pages open in the browser; everything else is refused.
fn navigation_allowed(url: &Url, port: u16) -> bool {
    match url.scheme() {
        "tauri" => true,
        "about" => true,
        "http" if port != 0 && url.host_str() == Some("127.0.0.1") && url.port_or_known_default() == Some(port) => true,
        "http" | "https" => {
            open_external(url);
            false
        }
        _ => false,
    }
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        log(format!("notification failed: {e}"));
    }
}

/// Asks the engine to stop; the watcher started with it exits the app once it has stopped.
fn quit(app: &AppHandle) {
    let shared = app.state::<Shared>();
    let handle = {
        let mut g = shared.inner.lock().unwrap();
        g.quitting = true;
        g.shutdown.clone()
    };
    match handle {
        Some(h) => {
            log("quit: stopping the engine");
            h.trigger();
            // In case the engine doesn't stop in time.
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(6)).await;
                log("quit: engine didn't stop in 6 s; exiting anyway");
                app.exit(0);
            });
        }
        None => app.exit(0),
    }
}

fn set_zoom(app: &AppHandle, f: impl FnOnce(f64) -> f64) {
    let shared = app.state::<Shared>();
    let z = {
        let mut g = shared.inner.lock().unwrap();
        let z = f(g.zoom.unwrap_or(1.0)).clamp(0.5, 3.0);
        let z = (z * 10.0).round() / 10.0;
        g.zoom = Some(z);
        z
    };
    if let Some(w) = app.get_webview_window(MAIN) {
        let _ = w.set_zoom(z);
    }
}

fn on_menu(app: &AppHandle, ev: MenuEvent) {
    match ev.id().as_ref() {
        "open" => show_main(app),
        "address" => {
            let port = app.state::<Shared>().port.load(Ordering::SeqCst);
            if port != 0 {
                if let Ok(u) = Url::parse(&engine_url(port)) {
                    open_external(&u);
                }
            }
        }
        "quit" => quit(app),
        "reload" => {
            if let Some(w) = app.get_webview_window(MAIN) {
                let _ = w.reload();
            }
        }
        "zoom_in" => set_zoom(app, |z| z + 0.1),
        "zoom_out" => set_zoom(app, |z| z - 0.1),
        "zoom_reset" => set_zoom(app, |_| 1.0),
        _ => {}
    }
}

fn app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let about = AboutMetadataBuilder::new()
        .name(Some(FULL_NAME))
        .version(Some(app.package_info().version.to_string()))
        .icon(Image::from_bytes(include_bytes!("../icons/about.png")).ok())
        .build();
    let quit = MenuItemBuilder::with_id("quit", format!("Quit {NAME}")).accelerator("CmdOrCtrl+Q").build(app)?;
    let app_sub = SubmenuBuilder::new(app, NAME)
        .about(Some(about))
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit").undo().redo().separator().cut().copy().paste().select_all().build()?;
    let view = SubmenuBuilder::new(app, "View")
        .item(&MenuItemBuilder::with_id("reload", "Reload").accelerator("CmdOrCtrl+R").build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id("zoom_reset", "Actual Size").accelerator("CmdOrCtrl+0").build(app)?)
        .item(&MenuItemBuilder::with_id("zoom_in", "Zoom In").accelerator("CmdOrCtrl+=").build(app)?)
        .item(&MenuItemBuilder::with_id("zoom_out", "Zoom Out").accelerator("CmdOrCtrl+-").build(app)?)
        .separator()
        .fullscreen()
        .build()?;
    let window = SubmenuBuilder::new(app, "Window")
        .minimize()
        .maximize()
        .separator()
        .item(&MenuItemBuilder::with_id("open", NAME).build(app)?)
        .separator()
        .close_window()
        .build()?;
    MenuBuilder::new(app).items(&[&app_sub, &edit, &view, &window]).build()
}

fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", format!("Open {NAME}"), true, None::<&str>)?;
    let address = MenuItem::with_id(app, "address", "Starting…", false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", format!("Quit {NAME}"), true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &address, &PredefinedMenuItem::separator(app)?, &quit])?;
    TrayIconBuilder::with_id("tray")
        .icon_templated(Image::from_bytes(include_bytes!("../icons/tray.png"))?)
        .tooltip(NAME)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .build(app)?;
    app.state::<Shared>().inner.lock().unwrap().address_item = Some(address);
    log("menu-bar item ready");
    Ok(())
}

fn main_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let port = app.state::<Shared>().port.clone();
    WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title(FULL_NAME)
        .inner_size(1440.0, 900.0)
        .min_inner_size(800.0, 560.0)
        .on_navigation(move |url| navigation_allowed(url, port.load(Ordering::SeqCst)))
        // Every external link in the screens is target="_blank": open those in the browser.
        .on_new_window(|url, _features| {
            open_external(&url);
            NewWindowResponse::Deny
        })
        // CSV exports (blob + <a download>): saved to ~/Downloads (a free name is picked by wry).
        .on_download(|webview, ev| {
            match ev {
                DownloadEvent::Requested { url, destination } => {
                    log(format!("download {url} -> {}", destination.display()));
                }
                DownloadEvent::Finished { url, success, .. } => {
                    log(format!("download finished ({}) {url}", if success { "ok" } else { "failed" }));
                    let app = webview.app_handle();
                    if success {
                        notify(app, NAME, "Saved to your Downloads folder.");
                    } else {
                        notify(app, NAME, "The download failed.");
                    }
                }
                _ => {}
            }
            true
        })
        .on_page_load(|_w, p| {
            if matches!(p.event(), PageLoadEvent::Finished) {
                log(format!("page loaded: {}", p.url()));
            }
        })
        .build()
}

// ---------------------------------------------------------------- engine

fn env_path(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// First run only (the folder doesn't exist yet): copy the bundled example indicators. An example
/// the user deleted later doesn't come back, and no existing file is ever overwritten.
fn seed_custom(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) == Some("js") {
            let to = dst.join(p.file_name().unwrap());
            if !to.exists() {
                std::fs::copy(&p, &to)?;
            }
        }
    }
    log(format!("seeded {} with the example indicators", dst.display()));
    Ok(())
}

/// First run under the new name only: copy the data folder the app had as Quant Terminal RS.
/// The old folder is left as it is.
fn migrate_old_data(base: &Path) {
    let Some(old) = base.parent().map(|p| p.join(OLD_ID)) else { return };
    if base.exists() || !old.is_dir() {
        return;
    }
    fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let (src, dst) = (e.path(), to.join(e.file_name()));
            if e.file_type()?.is_dir() {
                copy_dir(&src, &dst)?;
            } else {
                std::fs::copy(&src, &dst)?;
            }
        }
        Ok(())
    }
    match copy_dir(&old, base) {
        Ok(()) => log(format!("copied the old data folder {} to {}", old.display(), base.display())),
        Err(e) => log(format!("could not copy the old data folder {}: {e}", old.display())),
    }
}

fn engine_config(app: &AppHandle, offline: bool) -> Result<qt_engine::Config, String> {
    let res = app.path().resource_dir().map_err(|e| e.to_string())?.join("engine");
    if !res.join("public").join("index.html").is_file() {
        return Err(format!("the screens are missing from {}", res.display()));
    }
    let base = app.path().app_data_dir().map_err(|e| e.to_string())?;
    migrate_old_data(&base);
    let mut cfg = qt_engine::Config::for_root(&res);
    cfg.data_dir = env_path("QT_DATA_DIR").unwrap_or_else(|| base.join("data"));
    cfg.custom_dir = env_path("QT_CUSTOM_DIR").unwrap_or_else(|| base.join("custom"));
    cfg.offline = offline;
    if let Some(p) = std::env::var("PORT").ok().and_then(|p| p.trim().parse::<u16>().ok()).filter(|p| *p != 0) {
        cfg.port = p;
    }
    std::fs::create_dir_all(&cfg.data_dir).map_err(|e| format!("{}: {e}", cfg.data_dir.display()))?;
    seed_custom(&res.join("custom"), &cfg.custom_dir).map_err(|e| format!("{}: {e}", cfg.custom_dir.display()))?;
    Ok(cfg)
}

/// Alerts from the engine's event hub become macOS notifications (also while the window is closed).
fn alert_text(frame: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(frame).ok()?;
    let mut kind = None;
    let mut data = String::new();
    for line in s.lines() {
        if let Some(k) = line.strip_prefix("event: ") {
            kind = Some(k.trim());
        } else if let Some(d) = line.strip_prefix("data: ") {
            data.push_str(d);
        }
    }
    if kind != Some("alert") {
        return None;
    }
    let text = serde_json::from_str::<serde_json::Value>(&data)
        .ok()
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(String::from))
        .filter(|t| !t.is_empty());
    Some(text.unwrap_or_else(|| "An alert fired.".into()))
}

fn spawn_alert_notifications(app: AppHandle, st: qt_engine::AppState) {
    tauri::async_runtime::spawn(async move {
        use futures_util::StreamExt;
        let mut events = Box::pin(st.events.stream(st.shutdown.subscribe()));
        while let Some(frame) = events.next().await {
            if let Some(text) = alert_text(&frame) {
                log(format!("alert: {text}"));
                notify(&app, "JZ Charts alert", &text);
            }
        }
    });
}

fn spawn_selftest(app: AppHandle, st: qt_engine::AppState) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        log("selftest: publishing a fake alert");
        st.events.publish("alert", &serde_json::json!({ "id": "selftest", "text": "Self-test: alert notifications work." }));
        if let Some(w) = app.get_webview_window(MAIN) {
            log("selftest: exporting a CSV from the page");
            let _ = w.eval("import('/js/api.js').then(m => m.download('quant-terminal-rs-selftest.csv', 'a,b\\n1,2\\n'))");
            tokio::time::sleep(Duration::from_secs(2)).await;
            log("selftest: saving what the page sees");
            let _ = w.eval(
                "import('/js/api.js').then(m => m.download('quant-terminal-rs-selftest.json', JSON.stringify({ \
                   title: document.title, canvases: document.querySelectorAll('canvas').length, \
                   tauriGlobal: '__TAURI__' in window, tauriInternals: '__TAURI_INTERNALS__' in window, \
                   notificationApi: 'Notification' in window, origin: location.origin }), 'application/json'))",
            );
            tokio::time::sleep(Duration::from_secs(2)).await;
            log("selftest: following an external link (target=_blank and same-window)");
            let _ = w.eval("window.open('https://example.com/blank-target', '_blank'); setTimeout(() => { location.href = 'https://example.com/same-window'; }, 300)");
            tokio::time::sleep(Duration::from_secs(2)).await;
            log(format!("selftest: url after the external link: {}", w.url().map(|u| u.to_string()).unwrap_or_default()));
            log(format!("selftest: set_zoom(1.2): {:?}", w.set_zoom(1.2)));
            log(format!("selftest: set_zoom(1.0): {:?}", w.set_zoom(1.0)));
            log(format!("selftest: reload: {:?}", w.reload()));
        }
        tokio::time::sleep(Duration::from_secs(4)).await;
        if let Some(w) = app.get_webview_window(MAIN) {
            log("selftest: closing the window");
            let _ = w.close();
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let visible = app.get_webview_window(MAIN).map(|w| w.is_visible().unwrap_or(false));
        log(format!("selftest: window after close: {}", match visible {
            Some(true) => "visible",
            Some(false) => "hidden (engine still running)",
            None => "gone",
        }));
        if std::env::var("QT_APP_SELFTEST_QUIT").as_deref() == Ok("1") {
            tokio::time::sleep(Duration::from_secs(4)).await;
            log("selftest: quitting (same path as the menu-bar Quit and ⌘Q)");
            quit(&app);
        }
    });
}

async fn start_engine(app: AppHandle, offline: bool) {
    let shown = |app: &AppHandle, url: String| {
        if let (Some(w), Ok(u)) = (app.get_webview_window(MAIN), Url::parse(&url)) {
            let _ = w.navigate(u);
        }
    };
    let cfg = match engine_config(&app, offline) {
        Ok(c) => c,
        Err(e) => {
            log(format!("couldn't start: {e}"));
            shown(&app, format!("tauri://localhost/index.html#error={}", encode(&e)));
            return;
        }
    };
    log(format!(
        "starting the engine{} (data {}, custom {})",
        if offline { " OFFLINE" } else { "" },
        cfg.data_dir.display(),
        cfg.custom_dir.display()
    ));
    let running = match qt_engine::launch(cfg).await {
        Ok(r) => r,
        Err(e) => {
            log(format!("couldn't start: {e}"));
            shown(&app, format!("tauri://localhost/index.html#error={}", encode(&e)));
            return;
        }
    };
    let port = running.port;
    let url = engine_url(port);
    let shared = app.state::<Shared>();
    shared.port.store(port, Ordering::SeqCst);
    let address_item = {
        let mut g = shared.inner.lock().unwrap();
        g.shutdown = Some(running.shutdown.clone());
        if g.quitting {
            running.shutdown.trigger();
        }
        g.address_item.clone()
    };
    if let Some(item) = address_item {
        let _ = item.set_text(format!("{} (open in browser)", url.trim_end_matches('/')));
        let _ = item.set_enabled(true);
    }
    println!("QTRS_PORT={port}");
    log(format!("engine listening on {url}"));
    spawn_alert_notifications(app.clone(), running.state.clone());
    if selftest() {
        spawn_selftest(app.clone(), running.state.clone());
    }
    shown(&app, url);

    // One exit path: whatever stops the engine (Quit, ⌘Q, POST /api/shutdown) ends the app.
    let join = running.join;
    let _ = join.await;
    log("engine stopped; exiting");
    app.state::<Shared>().inner.lock().unwrap().quitting = true;
    app.exit(0);
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn main() {
    let offline = std::env::var("QT_OFFLINE").as_deref() == Ok("1") || std::env::args().any(|a| a == "--offline");

    let app = tauri::Builder::default()
        // Registered first, as the plugin asks: a second launch focuses this copy and exits.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            log("another copy was opened: showing this one");
            show_main(app)
        }))
        .plugin(tauri_plugin_notification::init())
        .manage(Shared::default())
        .menu(app_menu)
        .on_menu_event(on_menu)
        .setup(move |app| {
            let handle = app.handle().clone();
            tray(&handle)?;
            main_window(&handle)?;
            tauri::async_runtime::spawn(start_engine(handle, offline));
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == MAIN && !window.state::<Shared>().inner.lock().unwrap().quitting {
                    // Closing hides: the engine keeps running and alerts keep firing.
                    api.prevent_close();
                    let _ = window.hide();
                    log("window hidden; the engine keeps running");
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building the app");

    app.run(|app, event| match event {
        RunEvent::ExitRequested { code: None, api, .. } => {
            if !app.state::<Shared>().inner.lock().unwrap().quitting {
                api.prevent_exit();
            }
        }
        RunEvent::Reopen { .. } => show_main(app),
        RunEvent::Exit => {
            if let Some(h) = app.state::<Shared>().inner.lock().unwrap().shutdown.clone() {
                h.trigger();
            }
            log("exit");
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_frames() {
        assert_eq!(alert_text(b"event: alert\ndata: {\"id\":\"x\",\"text\":\"BTC above 1\"}\n\n").as_deref(), Some("BTC above 1"));
        assert_eq!(alert_text(b"event: alert\ndata: {}\n\n").as_deref(), Some("An alert fired."));
        assert_eq!(alert_text(b": keep-alive\n\n"), None);
        assert_eq!(alert_text(b"retry: 3000\n\n"), None);
        assert_eq!(alert_text(b"event: other\ndata: {\"text\":\"x\"}\n\n"), None);
    }
}
