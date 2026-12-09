//! What the web view's small page scripts do, done in Rust for Dioxus Native,
//! which runs no script. There a `document::eval` answers nothing at once, so
//! a timer made of one fires straight away and a read finds nothing.

use dioxus::prelude::*;
use dioxus_native::DocumentHandle;
use std::{path::PathBuf, time::Duration};

/// `setTimeout`'s stand-in.
pub async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// About one frame: the web view waits for a frame callback where this waits.
pub async fn next_frame() {
    sleep(16).await;
}

/// The viewer's offset from UTC in minutes, east positive, as
/// `-new Date().getTimezoneOffset()` gives it.
pub fn local_utc_offset_minutes() -> i32 {
    chrono::Local::now().offset().local_minus_utc() / 60
}

/// Runs `work` on the window's document once nothing else holds it (the
/// renderer can be mid-frame). Nothing happens outside a window.
async fn with_document(work: impl FnOnce(&mut blitz_dom::BaseDocument)) {
    let Some(handle) = try_consume_context::<DocumentHandle>() else {
        return;
    };
    loop {
        if let Some(mut document) = handle.try_doc_mut() {
            work(&mut document);
            return;
        }
        sleep(1).await;
    }
}

/// Sets custom properties on the root element, as
/// `document.documentElement.style.setProperty` does.
pub async fn set_root_properties(properties: Vec<(&'static str, String)>) {
    with_document(move |document| {
        let Some(root) = document.try_root_element().map(|root| root.id) else {
            return;
        };
        for (name, value) in &properties {
            document.set_style_property(root, name, value);
        }
    })
    .await;
}

/// Scrolls the page's content area (`.g3-content-scroll`) to the top.
pub async fn scroll_content_to_top(smooth: bool) {
    with_document(move |document| {
        let Ok(Some(scroller)) = document.query_selector(".g3-content-scroll") else {
            return;
        };
        let behavior = if smooth {
            blitz_dom::ScrollBehavior::Smooth
        } else {
            blitz_dom::ScrollBehavior::Instant
        };
        let left = document
            .get_node(scroller)
            .map_or(0.0, |node| node.scroll_offset().x);
        document.scroll_to(scroller, left, 0.0, behavior);
    })
    .await;
}

/// localStorage's stand-in: a file for each key beside the device library.
pub mod storage {
    use super::PathBuf;

    fn directory() -> Option<PathBuf> {
        let library = crate::device_backend::data_dir()?;
        Some(library.parent()?.join("page-storage"))
    }

    /// A key as a file name: anything but ASCII letters, digits, `-` and `.`
    /// is written out as its code, so two keys never share a file.
    fn file(key: &str) -> Option<PathBuf> {
        let mut name = String::with_capacity(key.len());
        for character in key.chars() {
            if character.is_ascii_alphanumeric() || character == '-' || character == '.' {
                name.push(character);
            } else {
                name.push_str(&format!("_{:x}_", u32::from(character)));
            }
        }
        Some(directory()?.join(name))
    }

    pub fn get(key: &str) -> Option<String> {
        std::fs::read_to_string(file(key)?).ok()
    }

    /// Written beside and renamed over, so a crash mid-write leaves the old
    /// value rather than half of the new one.
    pub fn set(key: &str, value: &str) {
        let Some(path) = file(key) else { return };
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                let partial = path.with_extension("partial");
                std::fs::write(&partial, value)?;
                std::fs::rename(&partial, &path)
            });
        if let Err(error) = written {
            eprintln!("tawny: could not save {key}: {error}");
        }
    }

    pub fn remove(key: &str) {
        if let Some(path) = file(key) {
            let _ = std::fs::remove_file(path);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::file;

        #[test]
        fn keys_that_differ_get_different_files() {
            let plain = file("tawny-library").unwrap();
            let dotted = file("tawny.library").unwrap();
            let spaced = file("tawny library").unwrap();
            assert_ne!(plain, dotted);
            assert_ne!(plain, spaced);
            assert_ne!(dotted, spaced);
            assert!(spaced.ends_with("tawny_20_library"));
        }
    }
}

/// Where each page was scrolled, put back when it is returned to: what
/// `tawny_scroll_memory.js` does in the web view, less its holding the top
/// card in place while a list changes (the offset alone is kept here).
pub mod scroll_memory {
    use super::{sleep, with_document};
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// The pages that keep their place whenever they are switched to
    const ROOTS: [&str; 4] = ["/", "/subscriptions", "/playlists", "/explore"];
    /// The scroll area of the page on show (not one kept under a sheet)
    const SCROLLER: &str = ".g3-content-scroll:not(.tawny-covered-page *)";
    /// How often the page's offset is noted while it is on show
    const NOTE_EVERY_MS: u64 = 250;
    /// How long a page that is still filling in is given to reach its offset
    const RESTORE_FOR_MS: u64 = 2500;

    #[derive(Default)]
    struct State {
        saved: HashMap<String, f64>,
        /// Bumped by each arrival, which ends the last page's work
        visit: u64,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::default();
    }

    /// The scroll area's offset, and the navigation under way, if any
    async fn read() -> (Option<f64>, Option<String>) {
        let mut out = (None, None);
        with_document(|document| {
            let top = document
                .query_selector(SCROLLER)
                .ok()
                .flatten()
                .and_then(|id| document.get_node(id))
                .map(|node| node.scroll_offset().y);
            let transition = document
                .try_root_element()
                .and_then(|root| {
                    let name = blitz_dom::QualName::new(
                        None,
                        blitz_dom::ns!(),
                        "data-route-transition".into(),
                    );
                    root.attr(name.local)
                })
                .map(str::to_string);
            out = (top, transition);
        })
        .await;
        out
    }

    async fn scroll_to(top: f64) {
        with_document(move |document| {
            let Ok(Some(scroller)) = document.query_selector(SCROLLER) else {
                return;
            };
            let left = document
                .get_node(scroller)
                .map_or(0.0, |node| node.scroll_offset().x);
            document.scroll_to(scroller, left, top, blitz_dom::ScrollBehavior::Instant);
        })
        .await;
    }

    /// The page at `path` is arriving: put back its place if it is being
    /// returned to (Back, a sheet closing) or is a tab root, then note its
    /// place for as long as it is on show.
    pub async fn arrive(path: String) {
        let visit = STATE.with_borrow_mut(|state| {
            state.visit += 1;
            state.visit
        });
        let current = move || STATE.with_borrow(|state| state.visit) == visit;
        let (_, transition) = read().await;
        let returning = matches!(transition.as_deref(), Some("backward" | "dismiss-sheet"));
        let restore = !path.starts_with("/watch/") && (returning || ROOTS.contains(&path.as_str()));
        let target = STATE.with_borrow_mut(|state| {
            if restore {
                state.saved.get(&path).copied()
            } else {
                state.saved.remove(&path);
                None
            }
        });
        if let Some(target) = target.filter(|top| *top > 0.0) {
            // Lists arrive in stages: a page too short for the offset yet is
            // given a moment to grow
            let mut waited = 0;
            while waited < RESTORE_FOR_MS && current() {
                scroll_to(target).await;
                if read()
                    .await
                    .0
                    .is_some_and(|top| (top - target).abs() <= 1.0)
                    && waited >= 250
                {
                    break;
                }
                sleep(50).await;
                waited += 50;
            }
        }
        while current() {
            sleep(NOTE_EVERY_MS).await;
            if !current() {
                break;
            }
            // Not mid-navigation: the offset then is the transition's
            if let (Some(top), None) = read().await {
                STATE.with_borrow_mut(|state| {
                    state.saved.insert(path.clone(), top);
                });
            }
        }
    }
}
