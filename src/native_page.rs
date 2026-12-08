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
