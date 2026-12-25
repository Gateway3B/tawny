//! Hosted mode: the web build runs in the WebView and this process is its host (the Dioxus
//! fork's `G3-WASM-WEBVIEW.md`). Every app build is hosted (`dx build --hosted` for Android, iOS
//! or Windows); a build without `--hosted` runs the native UI, for development only.
//!
//! The host serves the page, proxies the backend, and runs the page's plugin calls and
//! Tawny's own routes. On iOS, as in its native build, there is no on-phone resolving or export.

pub fn launch() -> ! {
    // The app id (which fixes the page's port and storage) is the bundle id dx builds in, and
    // the native plugins' bridge registers itself; Tawny adds its backend and routes.
    let backend = crate::server_url::backend_url();
    let config = dioxus::hosted::HostConfig::default()
        .with_backend(backend.clone())
        .with_startup_value("backend", serde_json::Value::String(backend))
        .with_routes(routes::router())
        .with_startup_fn("tawny", crate::server_url::snapshot_for_page);
    // The window, as the native desktop build has it: Tawny's icon, and no menu bar on Windows.
    #[cfg(feature = "desktop")]
    let config = {
        let window = dioxus::desktop::Config::new()
            .with_window(dioxus::desktop::WindowBuilder::new().with_title("Tawny"))
            .with_icon(
                dioxus::desktop::icon_from_memory(include_bytes!("../assets/icon/icon.ico"))
                    .expect("the bundled Tawny icon is valid"),
            );
        #[cfg(target_os = "windows")]
        let window = window.with_menu(None);
        // Kept for `/__tawny/fullscreen`, which runs off the UI thread.
        let window = window.with_on_window(|window, _| {
            let _ = WINDOW.set(window);
        });
        config.with_desktop_config(window)
    };
    dioxus::hosted::launch(config)
}

/// The app's window. The WebView's own fullscreen stops at the window's
/// client area, so the video sat under the title bar and above the taskbar;
/// the page asks the host for the window as well (`/__tawny/fullscreen`).
#[cfg(feature = "desktop")]
static WINDOW: std::sync::OnceLock<std::sync::Arc<dioxus::desktop::tao::window::Window>> =
    std::sync::OnceLock::new();

#[cfg(feature = "desktop")]
fn set_window_fullscreen(fullscreen: bool) -> Result<(), String> {
    use dioxus::desktop::tao::window::Fullscreen;

    // WebKit opens a full-screen window of its own on a Mac. Taking this one
    // along as well ended both: the video fell back into the page after a
    // second or two.
    if cfg!(target_os = "macos") {
        return Ok(());
    }

    let window = WINDOW
        .get()
        .ok_or_else(|| "The app window is not open yet".to_string())?;
    // On the monitor the window is on, as the native desktop build does it.
    window.set_fullscreen(fullscreen.then(|| Fullscreen::Borderless(window.current_monitor())));
    Ok(())
}

/// Tawny's host routes, under `/__tawny/`: what the hosted page cannot do
/// itself. Each takes JSON and answers `{"ok": ..}` or `{"error": ".."}`
/// (`hosted_page::call`). On-phone resolving and export are Android's alone.
mod routes {
    #[cfg(target_os = "android")]
    use std::{
        collections::HashMap,
        sync::{
            Mutex, OnceLock,
            atomic::{AtomicU64, Ordering},
        },
    };

    use dioxus::hosted::axum::{
        Json, Router,
        routing::{get, post},
    };
    use serde::Deserialize;
    use serde_json::{Value, json};

    pub fn router() -> Router {
        let router = Router::new();
        #[cfg(target_os = "android")]
        let router = router
            .route("/__tawny/resolve", post(resolve))
            .route("/__tawny/egress", post(egress))
            .route("/__tawny/export/begin", post(export_begin))
            .route("/__tawny/export/finish", post(export_finish));
        #[cfg(feature = "desktop")]
        let router = router.route("/__tawny/fullscreen", post(fullscreen));
        router
            .route("/__tawny/store", post(store))
            .route("/__tawny/updater", get(updater).post(updater))
            .route("/__tawny/updater/act", post(updater_act))
    }

    #[cfg(feature = "desktop")]
    #[derive(Deserialize)]
    struct Fullscreen {
        fullscreen: bool,
    }

    #[cfg(feature = "desktop")]
    /// The window follows the player into and out of fullscreen.
    async fn fullscreen(Json(request): Json<Fullscreen>) -> Json<Value> {
        answer(super::set_window_fullscreen(request.fullscreen))
    }

    fn answer<T: serde::Serialize>(result: Result<T, String>) -> Json<Value> {
        Json(match result {
            Ok(value) => json!({ "ok": value }),
            Err(error) => json!({ "error": error }),
        })
    }

    #[cfg(target_os = "android")]
    #[derive(Deserialize)]
    struct Resolve {
        video_id: String,
        fresh: bool,
    }

    #[cfg(target_os = "android")]
    /// On-phone resolving: yt-dlp in the app, streams through the local relay.
    async fn resolve(Json(request): Json<Resolve>) -> Json<Value> {
        answer(crate::local_streams::resolve(&request.video_id, request.fresh).await)
    }

    #[cfg(target_os = "android")]
    /// The address YouTube issued the phone's last streams to, while known.
    async fn egress() -> Json<Value> {
        answer(Ok::<_, String>(crate::local_streams::egress()))
    }

    #[cfg(target_os = "android")]
    #[derive(Deserialize)]
    struct ExportBegin {
        file_name: String,
        mime_type: String,
    }

    #[cfg(target_os = "android")]
    #[derive(Deserialize)]
    struct ExportFinish {
        id: u64,
        keep: bool,
    }

    #[cfg(target_os = "android")]
    /// Exports open in Downloads, by the id the page finishes them with.
    fn exports() -> &'static Mutex<HashMap<u64, crate::video_export::PendingExport>> {
        static EXPORTS: OnceLock<Mutex<HashMap<u64, crate::video_export::PendingExport>>> =
            OnceLock::new();
        EXPORTS.get_or_init(Default::default)
    }

    #[cfg(target_os = "android")]
    async fn export_begin(Json(request): Json<ExportBegin>) -> Json<Value> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mime_type = if request.mime_type == "audio/mp4" {
            "audio/mp4"
        } else {
            "video/mp4"
        };
        answer(
            crate::video_export::begin(request.file_name, mime_type)
                .await
                .map(|export| {
                    let id = NEXT.fetch_add(1, Ordering::Relaxed);
                    let upload_url = export.upload_url().to_string();
                    exports()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(id, export);
                    json!({ "id": id, "upload_url": upload_url })
                }),
        )
    }

    #[cfg(target_os = "android")]
    async fn export_finish(Json(request): Json<ExportFinish>) -> Json<Value> {
        let export = exports()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request.id);
        answer(match export {
            Some(export) => crate::video_export::finish(export, request.keep).await,
            None => Err("That export is not open".to_string()),
        })
    }

    #[derive(Deserialize)]
    struct Store {
        key: String,
        value: String,
    }

    /// The backend choice: kept natively, and the proxy pointed at it.
    async fn store(Json(request): Json<Store>) -> Json<Value> {
        let result = tokio::task::spawn_blocking(move || {
            crate::server_url::store_from_page(&request.key, &request.value)
        })
        .await
        .unwrap_or_else(|_| Err("The app could not keep the setting".to_string()));
        if let Ok(url) = &result {
            dioxus::hosted::set_backend(url.clone());
        }
        answer(result)
    }

    /// The updater as Settings shows it: the same words and button as the
    /// native build's card. A first look starts a check, as opening it does
    /// there.
    async fn updater() -> Json<Value> {
        use g3_native_plugins::{Updater, UpdaterState};
        if !crate::updater::SUPPORTED {
            return answer(Ok(Value::Null));
        }
        if Updater::new().state() == UpdaterState::Idle {
            let _ = Updater::new().start_check();
        }
        let (description, action) =
            crate::components::app_updates::native::describe(&Updater::new().state());
        answer(Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "description": description,
            "action": action.map(|action| json!({
                "kind": format!("{action:?}"),
                "label": action.label(),
            })),
        })))
    }

    #[derive(Deserialize)]
    struct UpdaterAct {
        kind: String,
    }

    async fn updater_act(Json(request): Json<UpdaterAct>) -> Json<Value> {
        let updater = g3_native_plugins::Updater::new();
        answer(match request.kind.as_str() {
            "Check" => updater.start_check(),
            "Download" => updater.start_download(),
            "Install" | "OpenStore" => updater.install(),
            other => Err(format!("The updater cannot {other}")),
        })
    }
}
