//! Hosted mode (experimental): the web build runs in the WebView and this process is its
//! host (the Dioxus fork's `G3-WASM-WEBVIEW.md`). Built only with `dx build --android
//! --hosted`; the plain mobile build is unchanged.
//!
//! The prototype hosts the page and proxies the backend. Phone-side resolving, export, the
//! library move and the native plugins still need their host routes, so those features do not
//! work in this mode yet.

/// Whether this launch runs hosted. On unless the device turned it off, so one APK can be
/// compared both ways: `tawny.hosted` = `off` in the key-value store runs the native UI.
pub fn enabled() -> bool {
    match g3_native_plugins::KeyValueStore::new().get(HOSTED_KEY) {
        Ok(value) => value.as_deref() != Some("off"),
        Err(error) => {
            eprintln!("tawny: could not read {HOSTED_KEY}: {error}");
            true
        }
    }
}

const HOSTED_KEY: &str = "tawny.hosted";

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
    dioxus::hosted::launch(config)
}
