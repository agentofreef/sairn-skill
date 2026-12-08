#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod bridge;
mod client;

use std::sync::Mutex;
use std::time::Duration;

use bridge::{Desktop, Request};
use client::ClientError;
use serde_json::Value;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, WebviewWindow, WindowEvent};
use url::Url;

const BRAND_MARK: &[u8] = include_bytes!("../icons/symbol-32.png");
const DOCUMENT_QUERY: &str = "sairn_document";

type SessionRead = Result<Option<String>, ClientError>;

#[derive(Default)]
struct ReopenGate {
    document: u64,
    ready: Option<Option<String>>,
    offered: Option<Option<String>>,
    invalidated: bool,
    reopening: bool,
    checking_hidden: bool,
}

impl ReopenGate {
    fn offer(&mut self, document: u64, revision: Option<String>) {
        if self.document != document || self.reopening {
            return;
        }
        if self.offered.as_ref() == Some(&revision)
            || (self.offered.is_none() && self.ready.as_ref() == Some(&revision))
        {
            return;
        }
        self.invalidated |= self.offered.is_some();
        self.offered = Some(revision);
    }

    fn begin_hidden_check(&mut self) -> Option<u64> {
        if self.reopening {
            return None;
        }
        self.checking_hidden = true;
        Some(self.document)
    }

    fn finish_hidden_check(&mut self, document: u64, invalidated: bool) -> bool {
        if self.document != document || self.reopening {
            return false;
        }
        self.checking_hidden = false;
        self.invalidated |= invalidated;
        invalidated
    }

    fn can_reuse(&self, disk: &SessionRead) -> bool {
        !self.reopening
            && !self.checking_hidden
            && self.offered.is_none()
            && !self.invalidated
            && disk
                .as_ref()
                .ok()
                .is_some_and(|revision| self.ready.as_ref() == Some(revision))
    }

    fn reset(&mut self) -> u64 {
        *self = Self {
            document: self.document + 1,
            reopening: true,
            ..Self::default()
        };
        self.document
    }

    fn accepts_ready(&self, document: u64, revision: &Option<String>) -> bool {
        self.document == document
            && !self.invalidated
            && if let Some(offered) = &self.offered {
                offered == revision
            } else {
                revision.is_none() || self.ready.as_ref() == Some(revision)
            }
    }

    fn mark_ready(&mut self, document: u64, revision: Option<String>) -> bool {
        if !self.accepts_ready(document, &revision) {
            return false;
        }
        self.offered = None;
        self.ready = Some(revision);
        if self.reopening {
            self.reopening = false;
            return true;
        }
        false
    }
}

#[tauri::command]
async fn desktop(
    app: AppHandle,
    state: tauri::State<'_, Desktop>,
    request: Request,
) -> Result<Value, ClientError> {
    if let Some((document, revision)) = request.shell_ready() {
        let document = document
            .parse::<u64>()
            .map_err(|_| ClientError::new(400, "invalid_request"))?;
        let revision = revision.map(str::to_owned);
        let handle = app.clone();
        app.run_on_main_thread(move || shell_ready(&handle, document, revision))
            .map_err(|_| ClientError::new(503, "window_unavailable"))?;
        return Ok(Value::Null);
    }
    let gate = app.state::<Mutex<ReopenGate>>();
    let document = {
        let gate = gate.lock().expect("reopen gate");
        if gate.reopening && !request.is_logout() {
            return Err(ClientError::new(409, "session_changed"));
        }
        gate.document
    };
    let reads_session = request.reads_session();
    let update_tray = request.updates_tray();
    let response = state.handle(request).await;
    if reads_session && let Ok(session) = &response {
        gate.lock()
            .expect("reopen gate")
            .offer(document, session["revision"].as_str().map(str::to_owned));
    }
    if update_tray {
        refresh_tray(&app, &state);
    }
    response
}

fn refresh_tray(app: &AppHandle, state: &Desktop) {
    let Some(tray) = app.tray_by_id("sairn") else {
        return;
    };
    let title = match state.unread() {
        0 => None,
        count @ 1..=99 => Some(format!(" {count}")),
        _ => Some(" 99+".to_owned()),
    };
    let _ = tray.set_title(title);
}

async fn refresh_hidden_tray(app: AppHandle) {
    let mut interval = tokio::time::interval(Duration::from_secs(8));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let Some(window) = app.get_webview_window("main") else {
            break;
        };
        if matches!(window.is_visible(), Ok(false)) || matches!(window.is_minimized(), Ok(true)) {
            let gate = app.state::<Mutex<ReopenGate>>();
            let Some(document) = gate.lock().expect("reopen gate").begin_hidden_check() else {
                continue;
            };
            let state = app.state::<Desktop>();
            let invalidated = state.refresh_unread().await;
            if gate
                .lock()
                .expect("reopen gate")
                .finish_hidden_check(document, invalidated)
            {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    let gate = handle.state::<Mutex<ReopenGate>>();
                    let still_invalid = {
                        let gate = gate.lock().expect("reopen gate");
                        gate.document == document && gate.invalidated
                    };
                    if still_invalid
                        && matches!(
                            (window.is_visible(), window.is_minimized()),
                            (Ok(true), Ok(false))
                        )
                    {
                        show_window(&handle);
                    }
                });
            }
            refresh_tray(&app, &state);
        }
    }
}

fn reveal(window: &WebviewWindow) {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

fn show_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let state = app.state::<Desktop>();
    let gate = app.state::<Mutex<ReopenGate>>();
    let document = {
        let mut gate = gate.lock().expect("reopen gate");
        if gate.reopening {
            return;
        }
        if !gate.invalidated
            && matches!(
                (window.is_visible(), window.is_minimized()),
                (Ok(true), Ok(false))
            )
        {
            drop(gate);
            let _ = window.set_focus();
            return;
        }
        if gate.can_reuse(&state.session_revision()) {
            reveal(&window);
            return;
        }
        gate.reset()
    };
    state.cancel_login();
    refresh_tray(app, &state);
    if window
        .hide()
        .and_then(|_| window.navigate(document_url(app.config().build.dev_url.as_ref(), document)))
        .is_err()
    {
        gate.lock().expect("reopen gate").reopening = false;
    }
}

fn shell_ready(app: &AppHandle, document: u64, revision: Option<String>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let origin = app_url(app.config().build.dev_url.as_ref());
    if !window
        .url()
        .is_ok_and(|url| allowed_navigation(&url, &origin) && document_at(&url) == Some(document))
    {
        return;
    }
    let state = app.state::<Desktop>();
    let gate = app.state::<Mutex<ReopenGate>>();
    let reveal_fresh = gate
        .lock()
        .expect("reopen gate")
        .mark_ready(document, revision);
    if reveal_fresh {
        refresh_tray(app, &state);
        reveal(&window);
    }
}

fn app_url(dev_url: Option<&Url>) -> Url {
    if tauri::is_dev()
        && let Some(url) = dev_url
    {
        return url.clone();
    }
    Url::parse(if cfg!(windows) {
        "http://tauri.localhost/"
    } else {
        "tauri://localhost/"
    })
    .expect("local app URL")
}

fn document_url(dev_url: Option<&Url>, document: u64) -> Url {
    let mut url = app_url(dev_url);
    url.set_fragment(None);
    url.set_query(None);
    url.query_pairs_mut()
        .append_pair(DOCUMENT_QUERY, &document.to_string());
    url
}

fn document_at(url: &Url) -> Option<u64> {
    let mut documents = url.query_pairs().filter(|(key, _)| key == DOCUMENT_QUERY);
    let id = documents
        .next()
        .map_or(Some(0), |(_, value)| value.parse().ok())?;
    documents.next().is_none().then_some(id)
}

fn allowed_navigation(url: &Url, origin: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.scheme() == origin.scheme()
        && url.host_str() == origin.host_str()
        && url.port() == origin.port()
}

fn main() {
    tauri::Builder::default()
        .manage(Desktop::new())
        .manage(Mutex::new(ReopenGate::default()))
        .invoke_handler(tauri::generate_handler![desktop])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            let config = app.config();
            let origin = app_url(config.build.dev_url.as_ref());
            let handle = app.handle().clone();
            tauri::WebviewWindowBuilder::from_config(app, &config.app.windows[0])?
                .use_https_scheme(false)
                .background_throttling(BackgroundThrottlingPolicy::Disabled)
                .on_navigation(move |url| {
                    allowed_navigation(url, &origin)
                        && document_at(url)
                            == Some(
                                handle
                                    .state::<Mutex<ReopenGate>>()
                                    .lock()
                                    .expect("reopen gate")
                                    .document,
                            )
                })
                .on_new_window(|_, _| NewWindowResponse::Deny)
                .build()?;

            let show = MenuItem::with_id(app, "show", "Open SAIRN", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit SAIRN", true, Some("CmdOrCtrl+Q"))?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            TrayIconBuilder::with_id("sairn")
                .icon_templated(Image::from_bytes(BRAND_MARK)?)
                .tooltip("SAIRN")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_window(tray.app_handle());
                    }
                })
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => show_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            tauri::async_runtime::spawn(refresh_hidden_tray(app.handle().clone()));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build SAIRN desktop")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                show_window(_app);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_configured_webview_origin_can_navigate() {
        let (local, other_platform) = if cfg!(windows) {
            ("http://tauri.localhost/", "tauri://localhost/")
        } else {
            ("tauri://localhost/", "http://tauri.localhost/")
        };
        let local = Url::parse(local).unwrap();
        let dev = Url::parse("http://127.0.0.1:1420/").unwrap();
        assert_eq!(app_url(None), local);
        let origin = app_url(Some(&dev));
        assert_eq!(allowed_navigation(&dev, &origin), tauri::is_dev());
        assert_eq!(allowed_navigation(&local, &origin), !tauri::is_dev());
        let reload = document_url(Some(&dev), 42);
        assert!(allowed_navigation(&reload, &origin));
        assert_eq!(document_at(&reload), Some(42));
        for remote in [
            other_platform,
            "https://localhost/",
            "https://tauri.localhost/",
            "http://ipc.localhost/",
            "http://tauri.localhost.example.org/",
            "http://password@tauri.localhost/",
            "http://tauri.localhost:9090/",
            "tauri://password@localhost/",
            "tauri://localhost:9090/",
            "https://example.org/",
            "file:///tmp/index.html",
            "javascript:alert(1)",
            "http://password@127.0.0.1:1420/",
            "http://127.0.0.1:9292/",
        ] {
            let url = Url::parse(remote).unwrap();
            assert!(!allowed_navigation(&url, &local), "{remote}");
            assert!(!allowed_navigation(&url, &origin), "{remote}");
        }
    }

    #[test]
    fn windows_bundle_overrides_only_packaging() {
        use std::path::Path;
        use tauri::utils::{config::parse, platform::Target};

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (windows, _) = parse::read_from(Target::Windows, root).unwrap();
        serde_json::from_value::<tauri::utils::config::Config>(windows.clone()).unwrap();
        let base: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(windows["app"], base["app"]);
        assert_eq!(windows["build"], base["build"]);
        assert_eq!(windows["bundle"]["resources"], base["bundle"]["resources"]);
        assert_eq!(windows["bundle"]["targets"], serde_json::json!(["nsis"]));
        let nsis = &windows["bundle"]["windows"]["nsis"];
        assert_eq!(nsis["installMode"], "currentUser");
        let icon = nsis["installerIcon"].as_str().unwrap();
        assert_eq!(windows["bundle"]["icon"], serde_json::json!([icon]));
        assert!(root.join(icon).is_file());
        let hooks = nsis["installerHooks"].as_str().unwrap();
        assert!(root.join(hooks).is_file());
    }

    #[test]
    fn configured_package_version_matches_the_running_binary() {
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn hidden_revocation_fences_the_old_document_even_with_the_same_session() {
        let revision = Some("fixture-session".to_owned());
        let mut gate = ReopenGate::default();
        gate.offer(0, revision.clone());
        assert!(!gate.mark_ready(0, revision.clone()));
        assert!(gate.can_reuse(&Ok(revision.clone())));
        assert_eq!(gate.begin_hidden_check(), Some(0));
        assert!(!gate.can_reuse(&Ok(revision.clone())));
        assert!(!gate.finish_hidden_check(0, false));
        assert!(gate.can_reuse(&Ok(revision.clone())));
        assert_eq!(gate.begin_hidden_check(), Some(0));
        assert!(gate.finish_hidden_check(0, true));
        assert!(!gate.can_reuse(&Ok(revision.clone())));
        assert!(!gate.mark_ready(0, revision.clone()));

        let reopened = gate.reset();
        assert_eq!(gate.begin_hidden_check(), None);
        assert!(!gate.finish_hidden_check(0, true));
        assert!(!gate.mark_ready(0, None));
        assert!(gate.mark_ready(reopened, None));
        assert!(!gate.can_reuse(&Ok(revision.clone())));
        gate.offer(reopened, revision.clone());
        assert!(!gate.mark_ready(reopened, revision.clone()));
        assert!(gate.can_reuse(&Ok(revision)));
    }
}
