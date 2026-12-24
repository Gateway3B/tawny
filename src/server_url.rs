//! Client configuration that has to exist *before* the app does.
//!
//! The backend address lives here because it must be known before
//! `dioxus::launch`: the first render already calls server functions. This
//! does not use [`crate::cache::use_persistent_signal`] - that reads
//! localStorage through `document::eval`, and there is no document yet.
//!
//! Each platform reads its own store directly - `localStorage` on web, the
//! g3-native-plugins key-value store on Android, a small JSON file under the
//! user's config directory on desktop and iOS - because that is the only thing
//! available this early.

#![cfg_attr(
    feature = "server",
    allow(
        dead_code,
        reason = "Shared definitions are used by selected platform, server or test builds."
    )
)]

/// Baked in at build time: the answer for a packaged client whose viewer never
/// opens settings. The web does not use it; see [`default_backend_url`].
const COMPILED_DEFAULT: Option<&str> = option_env!("SERVER_URL");

/// The local development server, for a build with no `SERVER_URL`.
///
/// A release phone or desktop build offers nothing instead. Tawny is
/// sideloaded against each viewer's own server, so a release build without
/// `SERVER_URL` is normal, and pre-filling `localhost` on the setup screen
/// pointed the app at the phone itself. An empty field with its placeholder
/// asks for the real address.
#[cfg(target_os = "android")]
const DEVELOPMENT_DEFAULT: &str = "http://127.0.0.1:8080";

#[cfg(not(target_os = "android"))]
const DEVELOPMENT_DEFAULT: &str = "http://localhost:8080";

const FALLBACK_DEFAULT: &str = fallback_default(
    cfg!(debug_assertions),
    cfg!(any(feature = "desktop", feature = "mobile")),
);

const fn fallback_default(debug: bool, native: bool) -> &'static str {
    if native && !debug {
        ""
    } else {
        DEVELOPMENT_DEFAULT
    }
}

const BACKEND_URL_KEY: &str = "tawny.backend-url";

/// `device` when the viewer chose to keep everything on this device, rather
/// than a server. The server's address stays saved beside it, so moving back
/// to that server later offers it again.
const BACKEND_MODE_KEY: &str = "tawny.backend-mode";

/// Whether this build can run its backend on the device (see
/// `crate::device_backend`). The web cannot: a browser page cannot run a
/// server, and YouTube does not answer a page's requests. Nor can iOS yet:
/// nothing packages the backend into that app.
pub fn device_backend_available() -> bool {
    let build = cfg!(any(
        all(
            not(feature = "server"),
            any(feature = "desktop", feature = "mobile"),
            not(target_os = "ios")
        ),
        feature = "hosted-page"
    ));
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    let build = build && !crate::hosted_page::host_is_ios();
    build
}

/// Trim a URL into the form the server functions want: an origin with no
/// trailing slash.
///
/// A trailing slash is the single most likely thing for someone to paste, and
/// it turns every request path into a double slash - which some reverse proxies
/// answer and others 404, making it look like the server is wrong rather than
/// the input.
pub fn normalize_backend_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    // Without a scheme a relative URL is resolved against the page, which on a
    // packaged client means a `dioxus://` or `file://` origin and a request
    // that never leaves the device.
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return None;
    }
    let parsed = dioxus_fullstack::reqwest::Url::parse(trimmed).ok()?;
    if parsed.host_str().is_none() || parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }
    Some(trimmed.to_string())
}

/// The backend this client should talk to, stored value first.
pub fn backend_url() -> String {
    // A hosted page talks to its host, which proxies to the chosen backend;
    // the address in use is the page's own.
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    return page_origin().unwrap_or_default();
    #[allow(unreachable_code, reason = "A hosted page has already returned.")]
    if uses_device_backend() {
        return device_backend_url().unwrap_or_default();
    }
    server_backend_url().unwrap_or_else(default_backend_url)
}

/// The server's address, when one was saved, whether or not it is in use.
pub fn server_backend_url() -> Option<String> {
    stored(BACKEND_URL_KEY)
        .as_deref()
        .and_then(normalize_backend_url)
}

/// Whether the viewer chose to keep their library on this device.
pub fn uses_device_backend() -> bool {
    device_backend_available() && stored(BACKEND_MODE_KEY).as_deref() == Some("device")
}

/// The device backend's address, starting it on first use.
pub fn device_backend_url() -> Result<String, String> {
    // The host runs the device backend; the page reaches it through the host.
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    return page_origin().ok_or_else(|| "The app's address is unknown.".to_string());
    #[cfg(all(not(feature = "server"), any(feature = "desktop", feature = "mobile")))]
    return crate::device_backend::start();

    #[cfg(not(any(
        all(not(feature = "server"), any(feature = "desktop", feature = "mobile")),
        all(feature = "hosted-page", target_arch = "wasm32")
    )))]
    Err("This version of Tawny cannot keep a library on the device.".into())
}

/// Keep the library on this device from now on.
///
/// Starts the backend first, so a device that cannot run it keeps whatever
/// it had chosen before.
pub fn use_device_backend() -> Result<String, String> {
    let url = device_backend_url()?;
    store(BACKEND_MODE_KEY, "device");
    install();
    Ok(url)
}

/// The backend to offer before one was chosen.
///
/// On the web, the origin that served the page: a Tawny server serves its own
/// client, so that is the server, whatever was baked in at build time. The
/// compiled default used to win here, and a build without `SERVER_URL` then
/// offered `localhost` to someone who had opened `https://tawny.example`.
pub fn default_backend_url() -> String {
    #[cfg(all(not(feature = "server"), target_arch = "wasm32"))]
    if let Some(origin) = page_origin() {
        return origin;
    }
    COMPILED_DEFAULT.unwrap_or(FALLBACK_DEFAULT).to_string()
}

/// Whether the page runs inside the app's WebView, served by its host (`window.__g3host`).
#[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
pub fn is_hosted_page() -> bool {
    web_sys::window()
        .and_then(|window| web_sys::js_sys::Reflect::get(&window, &"__g3host".into()).ok())
        .is_some_and(|host| host.is_object())
}

#[cfg(all(not(feature = "server"), target_arch = "wasm32"))]
fn page_origin() -> Option<String> {
    let origin = web_sys::window()?.location().origin().ok()?;
    normalize_backend_url(&origin)
}

/// Whether a backend was ever chosen deliberately.
///
/// A first launch has not chosen one, which is what puts the setup screen in
/// front of the app rather than letting it fail against a default nobody picked.
pub fn has_chosen_backend() -> bool {
    // Hosted mode: the host chose the backend and proxies the page's requests to it.
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    if is_hosted_page() {
        return true;
    }
    // A device backend that will not start counts as no choice: the setup
    // screen then says why and offers a server instead.
    if uses_device_backend() {
        return device_backend_url().is_ok();
    }
    server_backend_url().is_some()
}

/// Save the backend and point the server functions at it.
///
/// The running app still holds the previous backend's session and library,
/// so callers send the viewer through a reload as well.
pub fn set_backend_url(url: &str) -> Option<String> {
    let normalized = normalize_backend_url(url)?;
    store(BACKEND_URL_KEY, &normalized);
    store(BACKEND_MODE_KEY, "server");
    install();
    Some(normalized)
}

/// Point this process's server-function client at the configured backend.
///
/// Called from `main` before `dioxus::launch`, and again whenever the backend
/// changes.
/// The hosted page's write to the backend choice (`hosted_page::store`): kept
/// here, the same as the native build keeps it, and answered with the backend
/// the host's proxy should use now. Starts the device backend if that is the
/// choice.
#[cfg(feature = "hosted-host")]
pub fn store_from_page(key: &str, value: &str) -> Result<String, String> {
    if key != BACKEND_URL_KEY && key != BACKEND_MODE_KEY {
        return Err(format!("The app does not keep {key}"));
    }
    store(key, value);
    let url = backend_url();
    if url.is_empty() {
        return Err(match device_backend_url() {
            Err(error) if uses_device_backend() => error,
            _ => "No server is chosen.".to_string(),
        });
    }
    install();
    Ok(url)
}

/// The values the hosted page reads synchronously, as kept here.
#[cfg(feature = "hosted-host")]
pub fn snapshot_for_page() -> serde_json::Value {
    let mut values = serde_json::Map::new();
    for key in [BACKEND_URL_KEY, BACKEND_MODE_KEY] {
        if let Some(value) = stored(key) {
            values.insert(key.to_string(), serde_json::Value::String(value));
        }
    }
    // Nothing saved: the server in use is the compiled-in default, which is
    // what the native build's address field shows too.
    let default = default_backend_url();
    if !values.contains_key(BACKEND_URL_KEY) && !default.is_empty() {
        values.insert(
            BACKEND_URL_KEY.to_string(),
            serde_json::Value::String(default),
        );
    }
    serde_json::Value::Object(values)
}

pub fn install() {
    // Leaked deliberately: `set_server_url` takes `&'static str`. One small
    // leak per launch or change of backend.
    let url: &'static str = Box::leak(backend_url().into_boxed_str());
    dioxus::fullstack::set_server_url(url);
}

// ---------------------------------------------------------------------------
// Per-platform stores
// ---------------------------------------------------------------------------

#[cfg(all(
    not(feature = "server"),
    not(feature = "hosted-page"),
    target_arch = "wasm32"
))]
fn local_storage() -> Option<web_sys::Storage> {
    // Every one of these is `None` in a private window with site data blocked,
    // which is a normal state and not an error: the app then behaves like a
    // first launch.
    web_sys::window()?.local_storage().ok()?
}

#[cfg(all(
    not(feature = "server"),
    not(feature = "hosted-page"),
    target_arch = "wasm32"
))]
fn stored(key: &str) -> Option<String> {
    local_storage()?.get_item(key).ok()?
}

#[cfg(all(
    not(feature = "server"),
    not(feature = "hosted-page"),
    target_arch = "wasm32"
))]
fn store(key: &str, value: &str) {
    if let Some(storage) = local_storage() {
        let _ = storage.set_item(key, value);
    }
}

/// The hosted page's choice lives in the host, which proxies to it.
#[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
fn stored(key: &str) -> Option<String> {
    crate::hosted_page::stored(key)
}

#[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
fn store(key: &str, value: &str) {
    crate::hosted_page::store(key, value);
}

/// Android keeps them in the platform key-value store.
///
/// Not the JSON file below: `dirs` finds the config directory through `$HOME`,
/// which an Android app process does not have, so that file was never written
/// and every launch looked like a first launch. The store is usable this early
/// because tao sets up the Android context before it calls `main`.
#[cfg(all(not(feature = "server"), target_os = "android"))]
fn stored(key: &str) -> Option<String> {
    match g3_native_plugins::KeyValueStore::new().get(key) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("tawny: could not read {key}: {error}");
            None
        }
    }
}

#[cfg(all(not(feature = "server"), target_os = "android"))]
fn store(key: &str, value: &str) {
    if let Err(error) = g3_native_plugins::KeyValueStore::new().set(key, value) {
        eprintln!("tawny: could not save {key}: {error}");
    }
}

/// Desktop and iOS keep the same two values in a small JSON file.
///
/// Not the WebView's own localStorage: that is reachable only once the app is
/// running, which is too late for the URL these values configure.
#[cfg(all(
    not(feature = "server"),
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    any(feature = "desktop", feature = "mobile")
))]
fn config_path() -> Option<std::path::PathBuf> {
    let directory = dirs::config_dir()?.join("tawny");
    std::fs::create_dir_all(&directory).ok()?;
    Some(directory.join("client.json"))
}

#[cfg(all(
    not(feature = "server"),
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    any(feature = "desktop", feature = "mobile")
))]
fn read_config() -> serde_json::Map<String, serde_json::Value> {
    config_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

#[cfg(all(
    not(feature = "server"),
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    any(feature = "desktop", feature = "mobile")
))]
fn stored(key: &str) -> Option<String> {
    read_config()
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

#[cfg(all(
    not(feature = "server"),
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    any(feature = "desktop", feature = "mobile")
))]
fn write_config(config: &serde_json::Map<String, serde_json::Value>) {
    let Some(path) = config_path() else {
        return;
    };
    if let Ok(serialized) = serde_json::to_string_pretty(config) {
        let _ = std::fs::write(path, serialized);
    }
}

#[cfg(all(
    not(feature = "server"),
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    any(feature = "desktop", feature = "mobile")
))]
fn store(key: &str, value: &str) {
    let mut config = read_config();
    config.insert(
        key.to_string(),
        serde_json::Value::String(value.to_string()),
    );
    write_config(&config);
}

// No client store: the server binary, which links this module for its shared
// constants, and any host build of the web client - `cargo test` compiles for
// the host, where there is neither a `window` nor a packaged config directory.
// Both behave as a permanent first launch, which is what a build with nowhere
// to persist honestly is.
#[cfg(any(
    feature = "server",
    all(
        not(target_arch = "wasm32"),
        not(feature = "desktop"),
        not(feature = "mobile")
    )
))]
fn stored(_key: &str) -> Option<String> {
    None
}

#[cfg(any(
    feature = "server",
    all(
        not(target_arch = "wasm32"),
        not(feature = "desktop"),
        not(feature = "mobile")
    )
))]
fn store(_key: &str, _value: &str) {}

#[cfg(test)]
mod tests {
    use super::{DEVELOPMENT_DEFAULT, fallback_default, normalize_backend_url};

    #[test]
    fn a_native_release_build_offers_no_address_of_its_own() {
        assert_eq!(fallback_default(false, true), "");
        // The setup screen refuses the empty value rather than saving it.
        assert_eq!(normalize_backend_url(fallback_default(false, true)), None);
        assert_eq!(fallback_default(true, true), DEVELOPMENT_DEFAULT);
        assert_eq!(fallback_default(false, false), DEVELOPMENT_DEFAULT);
    }

    #[test]
    fn a_trailing_slash_is_removed_before_it_becomes_a_double_slash() {
        assert_eq!(
            normalize_backend_url("https://tawny.example/"),
            Some("https://tawny.example".into())
        );
        assert_eq!(
            normalize_backend_url("  http://192.168.1.10:8080///  "),
            Some("http://192.168.1.10:8080".into())
        );
    }

    #[test]
    fn a_url_without_a_scheme_is_refused_rather_than_resolved_against_the_page() {
        // On a packaged client the page origin is not http at all, so a
        // schemeless value produces a request that never leaves the device.
        assert_eq!(normalize_backend_url("tawny.example"), None);
        assert_eq!(normalize_backend_url("192.168.1.10:8080"), None);
        assert_eq!(normalize_backend_url("//tawny.example"), None);
        assert_eq!(normalize_backend_url("ftp://tawny.example"), None);
    }

    #[test]
    fn empty_input_is_not_a_backend() {
        assert_eq!(normalize_backend_url(""), None);
        assert_eq!(normalize_backend_url("   "), None);
        assert_eq!(normalize_backend_url("/"), None);
        assert_eq!(normalize_backend_url("https://"), None);
        assert_eq!(normalize_backend_url("http://[broken"), None);
        assert_eq!(normalize_backend_url("http://localhost:bad"), None);
        assert_eq!(normalize_backend_url("https://tawny.example?query"), None);
    }

    #[test]
    fn both_supported_schemes_survive() {
        // Plain http is not a mistake here: a self-hosted instance on a LAN is
        // the common case, and refusing it would refuse the main deployment.
        assert_eq!(
            normalize_backend_url("http://localhost:8080"),
            Some("http://localhost:8080".into())
        );
        assert_eq!(
            normalize_backend_url("https://tawny.example"),
            Some("https://tawny.example".into())
        );
    }
}
