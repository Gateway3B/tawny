use dioxus::prelude::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

/// Resolves when a cache write can go out without being felt.
///
/// The write itself is one eval carrying the whole serialized value, and for
/// the library that is megabytes: sent over the Rust-to-WebView bridge, parsed
/// and stored on the WebView's main thread. Sent the moment anything changed,
/// it landed in the middle of route transitions - expanding the mini player
/// records history, so it did every time - and every five seconds during
/// playback, when progress ticks. So a write waits out a delay (which also
/// coalesces the changes behind it), any running transition, and then idle
/// time. Backgrounding cuts the wait short: that is the last moment a write
/// is sure to land before the app may be killed.
#[cfg(not(feature = "server"))]
const PERSIST_WHEN_IDLE_JS: &str = r#"
const delay = __PERSIST_DELAY_MS__;
// Awaited to the end: a native renderer closes the channel once the script
// returns, and a send after that never reaches Rust.
await new Promise((resolve) => {
    let sent = false;
    const done = () => {
        if (sent) return;
        sent = true;
        document.removeEventListener('visibilitychange', onVisibility);
        resolve();
    };
    const onVisibility = () => { if (document.visibilityState === 'hidden') done(); };
    document.addEventListener('visibilitychange', onVisibility);
    setTimeout(async () => {
        // Timers rather than frames: frames stop ticking in a background tab.
        for (let waited = 0; !sent && waited < 5000 && document.documentElement.dataset.routeTransition; waited += 50) {
            await new Promise((next) => setTimeout(next, 50));
        }
        if (sent) return;
        if (window.requestIdleCallback) window.requestIdleCallback(done, { timeout: 1000 });
        else setTimeout(done, 0);
    }, delay);
});
dioxus.send(true);
"#;

/// A small cross-platform cache hook backed by the host WebView's persistent
/// local storage. Dioxus uses a WebView on web, desktop, Android, and iOS, so
/// this keeps the first local-first slice portable without embedding a second
/// database engine in every client binary.
///
/// Changes reach storage at most once per `persist_after_ms`, and never during
/// a route transition - see [`PERSIST_WHEN_IDLE_JS`]. Size the delay to the
/// value: a large one that changes often wants a long one.
pub fn use_persistent_signal<T>(
    key: &'static str,
    persist_after_ms: u32,
    init: impl FnOnce() -> T,
) -> Signal<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + Sync + PartialEq + 'static,
{
    use_stored_signal(key, persist_after_ms, init, false)
}

/// [`use_persistent_signal`] for a value every open copy of the app should
/// agree on, such as settings.
///
/// Each tab or window holds its own copy, and used to write the whole of it
/// back on any change. A tab opened before a setting was changed elsewhere
/// still held the old one, and its next unrelated write put the old one back:
/// theater mode turned on in one tab was off again after reopening, because a
/// second tab had since flipped the Shorts autoplay switch.
///
/// So a copy remembers what storage held when it last read or wrote it, and
/// only ever claims the fields it has changed since then: a write lays those
/// over what storage holds now, and another tab's write (the browser's
/// `storage` event) is taken in with this copy's own unwritten changes kept on
/// top. Following the event alone was not enough. A background tab still
/// waiting to write ignored it and then wrote its stale copy anyway.
///
/// The value must serialize to a JSON object; its top-level fields are the
/// unit of a change. Not for values a tab builds up on its own, like watch
/// positions, where a field is a whole map of entries.
pub fn use_synced_persistent_signal<T>(
    key: &'static str,
    persist_after_ms: u32,
    init: impl FnOnce() -> T,
) -> Signal<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + Sync + PartialEq + 'static,
{
    use_stored_signal(key, persist_after_ms, init, true)
}

/// `ours` laid over `stored`, field by field: a field this copy changed since
/// `base` (what storage held when this copy last read or wrote it) keeps this
/// copy's value; every other field takes what storage holds now. Anything that
/// is not an object, or a copy that never read storage, is simply `ours`.
#[cfg_attr(
    all(feature = "server", not(test)),
    expect(
        dead_code,
        reason = "client-only; the server build keeps it for its tests"
    )
)]
fn merge_changes(base: Option<&Value>, ours: &Value, stored: &Value) -> Value {
    let (Some(Value::Object(base)), Value::Object(ours), Value::Object(stored)) =
        (base, ours, stored)
    else {
        return ours.clone();
    };
    let mut merged = stored.clone();
    for (field, mine) in ours {
        if base.get(field) != Some(mine) || !merged.contains_key(field) {
            merged.insert(field.clone(), mine.clone());
        }
    }
    Value::Object(merged)
}

/// What `merged` says, where that differs from `current`.
///
/// Compared as values, not as JSON: storage can hold a field this version does
/// not have, written by a newer one in another tab. That is kept, but it is no
/// change to take in. Taken for one, it set the value again, which wrote it
/// again, without end, and reran everything that reads the settings each time.
#[cfg_attr(
    all(feature = "server", not(test)),
    expect(
        dead_code,
        reason = "client-only; the server build keeps it for its tests"
    )
)]
fn changed_value<T: DeserializeOwned + PartialEq>(current: &T, merged: &Value) -> Option<T> {
    serde_json::from_value::<T>(merged.clone())
        .ok()
        .filter(|updated| updated != current)
}

fn use_stored_signal<T>(
    key: &'static str,
    persist_after_ms: u32,
    init: impl FnOnce() -> T,
    synced: bool,
) -> Signal<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + Sync + PartialEq + 'static,
{
    #[cfg(feature = "server")]
    {
        let _ = (key, persist_after_ms, synced);
        use_signal(init)
    }

    #[cfg(not(feature = "server"))]
    {
        use std::{cell::RefCell, rc::Rc};

        let mut value = use_signal(init);
        let mut hydrated = use_signal(|| false);
        let key_literal = serde_json::to_string(key).expect("cache key is serializable");
        // What storage held when this copy last read or wrote it. Only a synced
        // value keeps it - see `merge_changes`.
        let base = use_hook(|| Rc::new(RefCell::new(None::<Value>)));

        let hydrated_base = base.clone();
        use_effect(move || {
            if hydrated() {
                return;
            }
            let key_literal = key_literal.clone();
            let base = hydrated_base.clone();
            spawn(async move {
                let raw = read_stored(&key_literal).await;
                if let Some(raw) = raw.as_deref()
                    && let Ok(cached) = serde_json::from_str::<T>(raw)
                {
                    if synced {
                        *base.borrow_mut() = serde_json::from_str::<Value>(raw).ok();
                    }
                    value.set(cached);
                }
                hydrated.set(true);
            });
        });

        // Whether a write is already waiting. Later changes ride along with it:
        // it serializes whatever the value is by the time it goes out.
        let scheduled = use_hook(|| Rc::new(std::cell::Cell::new(false)));
        let written_base = base.clone();
        use_effect(move || {
            // Read rather than cloned: this only subscribes, and a clone of the
            // library on every change was itself a cost.
            let _ = value.read();
            if !hydrated() || scheduled.replace(true) {
                return;
            }
            let scheduled = scheduled.clone();
            let base = written_base.clone();
            spawn(async move {
                let gate = PERSIST_WHEN_IDLE_JS
                    .replace("__PERSIST_DELAY_MS__", &persist_after_ms.to_string());
                let _ = document::eval(&gate).recv::<bool>().await;
                // Released before serializing, so a change that lands while
                // this write is out schedules the next one instead of being
                // folded into a snapshot already taken.
                scheduled.set(false);
                let key_literal = serde_json::to_string(key).expect("cache key is serializable");
                let serialized = if synced {
                    let Ok(ours) = serde_json::to_value(&*value.peek()) else {
                        return;
                    };
                    let stored = read_stored(&key_literal)
                        .await
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                        .unwrap_or(Value::Null);
                    let merged = merge_changes(base.borrow().as_ref(), &ours, &stored);
                    // Shown here too, so this copy stops holding what another
                    // tab has since changed. Writing it again is a no-op.
                    let updated = changed_value(&*value.peek(), &merged);
                    if let Some(updated) = updated {
                        value.set(updated);
                    }
                    let text = merged.to_string();
                    *base.borrow_mut() = Some(merged);
                    text
                } else {
                    let Ok(text) = serde_json::to_string(&*value.peek()) else {
                        return;
                    };
                    text
                };
                let serialized_literal = serde_json::to_string(&serialized)
                    .expect("serialized cache snapshot is a valid JS literal");
                let script = format!(
                    "window.localStorage.setItem({key_literal}, {serialized_literal}); dioxus.send(true);"
                );
                let _ = document::eval(&script).recv::<bool>().await;
            });
        });

        // Another tab's write. The browser fires `storage` only in the tabs that
        // did not write, and not at all for an unchanged value, so taking it in
        // (and this tab then writing the same text back) cannot bounce between
        // tabs.
        use_effect(move || {
            if !synced {
                return;
            }
            let base = base.clone();
            spawn(async move {
                let key_literal = serde_json::to_string(key).expect("cache key is serializable");
                let script = format!(
                    "addEventListener('storage', (event) => {{
                        if (event.key === {key_literal} && event.storageArea === window.localStorage) {{
                            dioxus.send(event.newValue ?? '');
                        }}
                    }});
                    await new Promise(() => {{}});"
                );
                let mut eval = document::eval(&script);
                while let Ok(raw) = eval.recv::<String>().await {
                    let Ok(theirs) = serde_json::from_str::<Value>(&raw) else {
                        continue;
                    };
                    let Ok(ours) = serde_json::to_value(&*value.peek()) else {
                        continue;
                    };
                    let merged = merge_changes(base.borrow().as_ref(), &ours, &theirs);
                    *base.borrow_mut() = Some(theirs);
                    let updated = changed_value(&*value.peek(), &merged);
                    if let Some(updated) = updated {
                        value.set(updated);
                    }
                }
            });
        });

        value
    }
}

/// What storage holds for this key, or `None` when nothing has been written.
#[cfg(not(feature = "server"))]
async fn read_stored(key_literal: &str) -> Option<String> {
    let script = format!("dioxus.send(window.localStorage.getItem({key_literal}) ?? '');");
    let raw = document::eval(&script).recv::<String>().await.ok()?;
    (!raw.is_empty()).then_some(raw)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{changed_value, merge_changes};
    use crate::models::AppSettings;

    #[test]
    fn a_field_from_a_newer_version_is_kept_but_is_no_change() {
        let current = AppSettings::default();
        let ours = serde_json::to_value(&current).unwrap();
        let mut stored = ours.clone();
        stored["from_a_newer_version"] = json!({});
        let merged = merge_changes(Some(&stored), &ours, &stored);
        assert_eq!(merged, stored);
        assert_eq!(changed_value(&current, &merged), None);

        stored["theater_mode"] = json!(true);
        let updated = changed_value(&current, &merge_changes(Some(&merged), &ours, &stored));
        assert!(updated.is_some_and(|settings| settings.theater_mode));
    }

    #[test]
    fn a_stale_copy_claims_only_what_it_changed() {
        // Opened while theater mode was off; another tab has since turned it on.
        let base = json!({ "theater_mode": false, "shorts_autoplay": true });
        let stored = json!({ "theater_mode": true, "shorts_autoplay": true });
        // This copy changed only the Shorts switch.
        let ours = json!({ "theater_mode": false, "shorts_autoplay": false });
        assert_eq!(
            merge_changes(Some(&base), &ours, &stored),
            json!({ "theater_mode": true, "shorts_autoplay": false }),
        );
    }

    #[test]
    fn a_field_this_copy_changed_wins_over_the_stored_one() {
        let base = json!({ "theater_mode": false });
        let stored = json!({ "theater_mode": false });
        let ours = json!({ "theater_mode": true });
        assert_eq!(merge_changes(Some(&base), &ours, &stored), ours);
    }

    #[test]
    fn a_new_field_survives_storage_that_predates_it() {
        let base = json!({ "theater_mode": false });
        let stored = json!({ "theater_mode": false });
        let ours = json!({ "theater_mode": false, "added_later": 3 });
        assert_eq!(merge_changes(Some(&base), &ours, &stored), ours);
    }

    #[test]
    fn without_a_base_or_an_object_it_is_simply_ours() {
        let ours = json!({ "theater_mode": true });
        let stored = json!({ "theater_mode": false });
        assert_eq!(merge_changes(None, &ours, &stored), ours);
        assert_eq!(
            merge_changes(Some(&json!({})), &ours, &serde_json::Value::Null),
            ours
        );
    }
}
