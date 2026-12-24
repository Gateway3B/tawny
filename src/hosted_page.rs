//! The hosted page's side of Tawny's host routes (`host.rs`): the web build,
//! running in the app's WebView, asking the native host for what a page
//! cannot do.
//!
//! Calls are `fetch`es the page awaits, never synchronous: the page keeps
//! drawing while the host works. What the page must read synchronously (the
//! chosen backend) comes from the snapshot the host put in the page
//! (`window.__g3host.app.tawny`), which writes update at once.

use serde::{Serialize, de::DeserializeOwned};
use web_sys::{js_sys::Reflect, wasm_bindgen::JsValue};

/// Calls the host route `path` with `body` and reads its JSON answer: either
/// `{"ok": T}` or `{"error": "..."}`.
pub async fn call<T: DeserializeOwned>(path: &str, body: &impl Serialize) -> Result<T, String> {
    let body = serde_json::to_string(body).map_err(|error| error.to_string())?;
    let script = format!(
        "try {{
            const answer = await fetch({path:?}, {{
                method: 'POST',
                headers: {{ 'content-type': 'application/json' }},
                body: {body:?},
            }});
            dioxus.send(await answer.text());
        }} catch (error) {{
            dioxus.send(JSON.stringify({{ error: 'The app did not answer: ' + error }}));
        }}"
    );
    let mut eval = dioxus::document::eval(&script);
    let text = eval
        .recv::<String>()
        .await
        .map_err(|error| error.to_string())?;
    let answer: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("The app answered {text:?}: {error}"))?;
    if let Some(error) = answer.get("error").and_then(|error| error.as_str()) {
        return Err(error.to_string());
    }
    serde_json::from_value(answer.get("ok").cloned().unwrap_or_default())
        .map_err(|error| format!("The app answered something unreadable: {error}"))
}

/// Whether the host is Android's, from `window.__g3host.platform`. On-phone
/// resolving and export into Downloads are Android's alone; an iPhone's host
/// has the native iOS build's features.
pub fn host_is_android() -> bool {
    host_platform().is_some_and(|platform| platform == "android")
}

/// Whether the host is an iPhone's, which has no backend of its own.
pub fn host_is_ios() -> bool {
    host_platform().is_some_and(|platform| platform == "ios")
}

/// Whether the host is a desktop app (Windows today), whose window the page
/// has to ask for when the player goes fullscreen (`/__tawny/fullscreen`).
pub fn host_is_desktop() -> bool {
    host_platform()
        .is_some_and(|platform| matches!(platform.as_str(), "windows" | "macos" | "linux"))
}

/// The host's `std::env::consts::OS`, from `window.__g3host.platform`.
fn host_platform() -> Option<String> {
    let window = web_sys::window()?;
    Reflect::get(&window, &"__g3host".into())
        .and_then(|host| Reflect::get(&host, &"platform".into()))
        .ok()
        .and_then(|platform| platform.as_string())
}

/// Ask a desktop host to take its window into or out of fullscreen. The
/// WebView's own fullscreen stops at the window's client area. Fire and
/// forget: a failure leaves the video fullscreen inside the window, as before.
pub fn set_window_fullscreen(fullscreen: bool) {
    if !host_is_desktop() {
        return;
    }
    dioxus::core::spawn_forever(async move {
        let _ = call::<serde_json::Value>(
            "/__tawny/fullscreen",
            &serde_json::json!({ "fullscreen": fullscreen }),
        )
        .await;
    });
}

/// The host's snapshot of Tawny's stored values, created if missing.
fn snapshot() -> Option<JsValue> {
    let window: JsValue = web_sys::window()?.into();
    let host = Reflect::get(&window, &"__g3host".into()).ok()?;
    let app = Reflect::get(&host, &"app".into())
        .ok()
        .filter(JsValue::is_object)?;
    let tawny = Reflect::get(&app, &"tawny".into()).ok()?;
    if tawny.is_object() {
        return Some(tawny);
    }
    let created: JsValue = web_sys::js_sys::Object::new().into();
    Reflect::set(&app, &"tawny".into(), &created).ok()?;
    Some(created)
}

/// A value the host keeps for Tawny (`server_url`'s keys), as of the page's
/// load and its own writes since.
pub fn stored(key: &str) -> Option<String> {
    Reflect::get(&snapshot()?, &key.into()).ok()?.as_string()
}

/// Keeps `value` under `key`: in the page at once, so the next read sees it,
/// and in the host, which saves it and points its proxy at the chosen backend.
/// The host's answer is kept as a promise that [`settled`] waits for, so a
/// reconnect after switching backend reaches the new one.
pub fn store(key: &str, value: &str) {
    if let Some(tawny) = snapshot() {
        let _ = Reflect::set(&tawny, &key.into(), &value.into());
    }
    let body = serde_json::json!({ "key": key, "value": value }).to_string();
    let _ = dioxus::document::eval(&format!(
        "window.__tawnyStoring = Promise.resolve(window.__tawnyStoring)
            .then(() => fetch('/__tawny/store', {{
                method: 'POST',
                headers: {{ 'content-type': 'application/json' }},
                body: {body:?},
            }}))
            .catch(() => {{}});"
    ));
}

/// Waits until the host has the settings the page stored.
pub async fn settled() {
    let mut eval = dioxus::document::eval("await window.__tawnyStoring; dioxus.send(true);");
    let _ = eval.recv::<bool>().await;
}
