//! Hosted mode (experimental): the web build runs in the WebView and this process is its
//! host (the Dioxus fork's `G3-WASM-WEBVIEW.md`). Built only with `dx build --android
//! --hosted` or `--ios --hosted`; the plain mobile build is unchanged.
//!
//! The host serves the page, proxies the backend, and runs the page's plugin calls and
//! Tawny's own routes. On iOS, as in its native build, there is no on-phone resolving or export.

/// Whether this launch runs hosted: the "Run in the WebView" setting (`tawny.hosted` in the
/// key-value store), so one APK runs either way.
pub fn enabled() -> bool {
    match g3_native_plugins::KeyValueStore::new().get(HOSTED_KEY) {
        Ok(Some(value)) => value == "on",
        Ok(None) => default_on(),
        Err(error) => {
            eprintln!("tawny: could not read {HOSTED_KEY}: {error}");
            default_on()
        }
    }
}

/// Off unless the device turns it on in Settings; a test build can start on
/// (`TAWNY_HOSTED_DEFAULT=on` at build time).
fn default_on() -> bool {
    option_env!("TAWNY_HOSTED_DEFAULT") == Some("on")
}

const HOSTED_KEY: &str = "tawny.hosted";

/// Turns hosted mode on or off from the next launch, from either build's
/// Settings.
pub fn set_enabled(on: bool) -> Result<(), String> {
    g3_native_plugins::KeyValueStore::new().set(HOSTED_KEY, if on { "on" } else { "off" })
}

/// The bundle id fixes the page's port, and with it the page's storage.
const APP_ID: &str = match option_env!("TAWNY_APP_ID") {
    Some(id) => id,
    None => "net.gateway3.tawny",
};

pub fn launch() -> ! {
    let backend = crate::server_url::backend_url();
    let config = dioxus::hosted::HostConfig::new(APP_ID)
        .with_backend(backend.clone())
        .with_startup_value("backend", serde_json::Value::String(backend));
    // The page's plugin calls (Back, the media session, dark mode, links the
    // app was opened with) run here, on the native plugins.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let config = config
        .with_routes(g3_native_plugins::hosted::router().merge(routes::router()))
        .with_startup_fn("plugins", g3_native_plugins::hosted::startup)
        .with_startup_fn("tawny", crate::server_url::snapshot_for_page);
    dioxus::hosted::launch(config)
}

/// Tawny's host routes, under `/__tawny/`: what the hosted page cannot do
/// itself. Each takes JSON and answers `{"ok": ..}` or `{"error": ".."}`
/// (`hosted_page::call`). On-phone resolving and export are Android's alone.
#[cfg(any(target_os = "android", target_os = "ios"))]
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
            .route("/__tawny/export/begin", post(export_begin))
            .route("/__tawny/export/finish", post(export_finish));
        router
            .route("/__tawny/store", post(store))
            .route("/__tawny/updater", get(updater).post(updater))
            .route("/__tawny/updater/act", post(updater_act))
            .route("/__tawny/hosted", post(set_hosted))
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
        let mut updater = g3_native_plugins::Updater::new();
        answer(match request.kind.as_str() {
            "Check" => updater.start_check(),
            "Download" => updater.start_download(),
            "Install" | "OpenStore" => updater.install(),
            other => Err(format!("The updater cannot {other}")),
        })
    }

    #[derive(Deserialize)]
    struct Hosted {
        on: bool,
    }

    /// Whether the next launch runs hosted.
    async fn set_hosted(Json(request): Json<Hosted>) -> Json<Value> {
        answer(super::set_enabled(request.on))
    }
}
