//! Updating the installed app from GitHub releases: check, download, install.
//!
//! Only the native builds have the updater. The web and server builds get an
//! empty card, so a server render and the page it hydrates still match, and
//! a native build with no release (iOS, macOS, Linux) renders nothing either.

#[cfg(not(any(
    feature = "desktop",
    feature = "mobile",
    all(feature = "hosted-page", target_arch = "wasm32")
)))]
use dioxus::prelude::*;

#[cfg(not(any(
    feature = "desktop",
    feature = "mobile",
    all(feature = "hosted-page", target_arch = "wasm32")
)))]
#[component]
pub fn AppUpdatesCard() -> Element {
    rsx! {}
}

#[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
pub use hosted::AppUpdatesCard;

/// The hosted page's card: the app's updater lives in the host, which says
/// what to show (the native card's words) and does what the button asks.
#[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
mod hosted {
    use crate::{hosted_page, state::AppState};
    use dioxus::prelude::*;
    use dioxus_icons::lucide::{Download, RefreshCw};
    use g3_ui::{
        Button, ButtonFill, Card, Color, ControlSize, Item, List, ListVariant, Space, Stack, Text,
        TextVariant,
    };
    use serde::Deserialize;

    #[derive(Clone, Debug, Deserialize, PartialEq)]
    struct View {
        version: String,
        description: String,
        action: Option<Action>,
    }

    #[derive(Clone, Debug, Deserialize, PartialEq)]
    struct Action {
        kind: String,
        label: String,
    }

    async fn look() -> Option<View> {
        hosted_page::call::<Option<View>>("/__tawny/updater", &())
            .await
            .ok()
            .flatten()
    }

    #[component]
    pub fn AppUpdatesCard() -> Element {
        let app_state = use_context::<AppState>();
        let mut view = use_signal(|| None::<View>);

        // Read while the card is open, as the native card reads its updater.
        use_future(move || async move {
            loop {
                let next = look().await;
                if *view.peek() != next {
                    view.set(next);
                }
                let mut tick = document::eval(
                    "await new Promise((resolve) => setTimeout(resolve, 500)); dioxus.send(true);",
                );
                if tick.recv::<bool>().await.is_err() {
                    return;
                }
            }
        });

        let Some(current) = view() else {
            return rsx! {};
        };
        // The page can be newer than the app around it once one has arrived
        // over the air, and nothing else on screen says that it has.
        let page = env!("CARGO_PKG_VERSION");
        let label = if page == current.version {
            format!("Tawny {}", current.version)
        } else {
            format!("Tawny {} · page {page}", current.version)
        };

        rsx! {
            Card { title: "App updates",
                Stack { gap: Space::Md,
                    List { variant: ListVariant::Filled,
                        Item {
                            wrap: true,
                            start: rsx! { RefreshCw { size: 18 } },
                            label: "{label}",
                            description: "{current.description}",
                        }
                    }
                    if let Some(action) = current.action {
                        Stack { horizontal: true, gap: Space::Sm,
                            Button {
                                fill: if action.kind == "Check" { ButtonFill::Outline } else { ButtonFill::Solid },
                                color: if action.kind == "Check" { Color::Neutral } else { Color::Accent },
                                size: ControlSize::Sm,
                                start: rsx! { Download { size: 16 } },
                                onclick: move |_| {
                                    let kind = action.kind.clone();
                                    spawn(async move {
                                        let request = serde_json::json!({ "kind": kind });
                                        match hosted_page::call::<()>("/__tawny/updater/act", &request).await {
                                            Ok(()) => view.set(look().await),
                                            Err(error) => app_state.show_toast(error, Color::Danger),
                                        }
                                    });
                                },
                                "{action.label}"
                            }
                        }
                    }
                    Text { variant: TextVariant::Caption,
                        "Releases come from github.com/Gateway3B/tawny and are checked against Tawny's signing key before they install."
                    }
                }
            }
        }
    }
}

#[cfg(any(feature = "desktop", feature = "mobile"))]
pub use native::AppUpdatesCard;

#[cfg(any(feature = "desktop", feature = "mobile"))]
pub(crate) mod native {
    use crate::{state::AppState, updater};
    use dioxus::prelude::*;
    use dioxus_icons::lucide::{Download, RefreshCw};
    use g3_native_plugins::{Updater, UpdaterState};
    use g3_ui::{
        Button, ButtonFill, Card, Color, ControlSize, Item, List, ListVariant, Space, Stack, Text,
        TextVariant,
    };

    #[component]
    pub fn AppUpdatesCard() -> Element {
        let app_state = use_context::<AppState>();
        let mut state = use_signal(|| Updater::new().state());

        // Follows the updater while the card is open: each state it moves to
        // is shown as it reports it.
        use_future(move || async move {
            if !updater::SUPPORTED {
                return;
            }
            // A check the first time Settings opens, so an update is on show
            // without looking for it.
            if Updater::new().state() == UpdaterState::Idle {
                let _ = Updater::new().start_check();
            }
            let updater = Updater::new();
            loop {
                // Owned, so no borrow is held across the wait.
                let seen = state.peek().clone();
                let next = updater.state_changed(&seen).await;
                if *state.peek() != next {
                    state.set(next);
                }
            }
        });

        if !updater::SUPPORTED {
            return rsx! {};
        }

        let current = env!("CARGO_PKG_VERSION");
        let (description, action) = describe(&state.read());

        rsx! {
            Card { title: "App updates",
                Stack { gap: Space::Md,
                    List { variant: ListVariant::Filled,
                        Item {
                            wrap: true,
                            start: rsx! { RefreshCw { size: 18 } },
                            label: "Tawny {current}",
                            description: "{description}",
                        }
                    }
                    if let Some(action) = action {
                        Stack { horizontal: true, gap: Space::Sm,
                            Button {
                                fill: if action == Action::Check { ButtonFill::Outline } else { ButtonFill::Solid },
                                color: if action == Action::Check { Color::Neutral } else { Color::Accent },
                                size: ControlSize::Sm,
                                start: rsx! { Download { size: 16 } },
                                onclick: move |_| {
                                    let updater = Updater::new();
                                    let started = match action {
                                        Action::Check => updater.start_check(),
                                        Action::Download => updater.start_download(),
                                        // A store page opens without a download first.
                                        Action::Install | Action::OpenStore => updater.install(),
                                    };
                                    match started {
                                        Ok(()) => state.set(updater.state()),
                                        Err(error) => app_state.show_toast(error, Color::Danger),
                                    }
                                },
                                "{action.label()}"
                            }
                        }
                    }
                    Text { variant: TextVariant::Caption,
                        "Releases come from github.com/Gateway3B/tawny and are checked against Tawny's signing key before they install."
                    }
                }
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) enum Action {
        Check,
        Download,
        Install,
        OpenStore,
    }

    impl Action {
        pub(crate) fn label(self) -> &'static str {
            match self {
                Action::Check => "Check for updates",
                Action::Download => "Download",
                Action::OpenStore => "Open the store",
                // Desktop closes and reopens; Android may show the system's own
                // confirmation.
                Action::Install => {
                    if cfg!(target_os = "android") {
                        "Install"
                    } else {
                        "Restart and install"
                    }
                }
            }
        }
    }

    /// What to say about the updater's state, and the button that moves it on.
    pub(crate) fn describe(state: &UpdaterState) -> (String, Option<Action>) {
        match state {
            UpdaterState::Idle => (
                "Check GitHub for a newer release".to_string(),
                Some(Action::Check),
            ),
            UpdaterState::Checking => ("Checking for updates\u{2026}".to_string(), None),
            UpdaterState::UpToDate => (
                "This is the latest version".to_string(),
                Some(Action::Check),
            ),
            UpdaterState::Available(update) if update.store => (
                format!("Version {} is in the store", update.version),
                Some(Action::OpenStore),
            ),
            UpdaterState::Available(update) => (
                format!("Version {} is available", update.version),
                Some(Action::Download),
            ),
            UpdaterState::Downloading { update, progress } => {
                let done = megabytes(progress.bytes_done);
                let text = match progress.bytes_total {
                    Some(total) if total > 0 => format!(
                        "Downloading {}: {}%",
                        update.version,
                        progress.bytes_done.saturating_mul(100) / total
                    ),
                    _ => format!("Downloading {}: {done}", update.version),
                };
                (text, None)
            }
            UpdaterState::Ready(update) => (
                format!("Version {} is downloaded and verified", update.version),
                Some(Action::Install),
            ),
            UpdaterState::NeedsPermission(_) => (
                "Allow Tawny to install apps in the screen that opened, then come back and install"
                    .to_string(),
                Some(Action::Install),
            ),
            UpdaterState::Installing(update) => {
                (format!("Installing {}\u{2026}", update.version), None)
            }
            UpdaterState::Failed(error) => {
                (format!("Could not update: {error}"), Some(Action::Check))
            }
        }
    }

    fn megabytes(bytes: u64) -> String {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use g3_native_plugins::{DownloadProgress, Update};

        fn update() -> Update {
            Update {
                version: "0.2.0".to_string(),
                current_version: "0.1.0".to_string(),
                notes: None,
                pub_date: None,
                store: false,
            }
        }

        #[test]
        fn each_state_offers_the_step_that_moves_it_on() {
            assert_eq!(describe(&UpdaterState::Idle).1, Some(Action::Check));
            assert_eq!(describe(&UpdaterState::Checking).1, None);
            let (text, action) = describe(&UpdaterState::Available(update()));
            assert_eq!(text, "Version 0.2.0 is available");
            assert_eq!(action, Some(Action::Download));
            let store = Update {
                store: true,
                ..update()
            };
            assert_eq!(
                describe(&UpdaterState::Available(store)).1,
                Some(Action::OpenStore)
            );
            let downloading = UpdaterState::Downloading {
                update: update(),
                progress: DownloadProgress {
                    bytes_done: 25,
                    bytes_total: Some(100),
                },
            };
            assert_eq!(
                describe(&downloading),
                ("Downloading 0.2.0: 25%".to_string(), None)
            );
            let unknown = UpdaterState::Downloading {
                update: update(),
                progress: DownloadProgress {
                    bytes_done: 2_500_000,
                    bytes_total: None,
                },
            };
            assert_eq!(describe(&unknown).0, "Downloading 0.2.0: 2.5 MB");
            assert_eq!(
                describe(&UpdaterState::Ready(update())).1,
                Some(Action::Install)
            );
            assert_eq!(
                describe(&UpdaterState::NeedsPermission(update())).1,
                Some(Action::Install)
            );
            assert_eq!(
                describe(&UpdaterState::Failed("offline".to_string())).1,
                Some(Action::Check)
            );
        }
    }
}

/// Asks at launch, through the app's alert, to download a newer release and
/// then to install it, as the other g3 apps do. Settings' card stays the
/// place to look again after "Later". Builds without the updater render
/// nothing, like the card.
#[cfg(not(any(
    feature = "desktop",
    feature = "mobile",
    all(feature = "hosted-page", target_arch = "wasm32")
)))]
#[component]
pub fn UpdatePrompt() -> Element {
    rsx! {}
}

#[cfg(any(
    feature = "desktop",
    feature = "mobile",
    all(feature = "hosted-page", target_arch = "wasm32")
))]
pub use prompt::UpdatePrompt;

/// What the launch prompt asks for an updater step: the alert's title,
/// message and confirming button. `None` for steps it leaves to Settings
/// (checking, up to date, failed, downloading).
#[cfg_attr(
    not(any(
        feature = "desktop",
        feature = "mobile",
        all(feature = "hosted-page", target_arch = "wasm32"),
        test
    )),
    allow(dead_code, reason = "only builds with an updater ask")
)]
fn prompt_for(kind: &str, description: &str) -> Option<(&'static str, String)> {
    match kind {
        "Download" => Some((
            "Update available",
            format!("{description}. Download it now?"),
        )),
        // The permission step's description already says what to do.
        "Install" if description.starts_with("Allow") => {
            Some(("Allow installing apps", format!("{description}.")))
        }
        "Install" => Some(("Update downloaded", format!("{description}."))),
        _ => None,
    }
}

#[cfg(any(
    feature = "desktop",
    feature = "mobile",
    all(feature = "hosted-page", target_arch = "wasm32")
))]
mod prompt {
    use crate::state::AppState;
    use dioxus::prelude::*;
    use g3_ui::{AlertButton, AlertOptions, Color, use_alert};

    /// The updater's state as the card words it: its description and the
    /// kind and label of the step that moves it on.
    #[derive(Clone, Debug, PartialEq)]
    struct Step {
        description: String,
        kind: Option<String>,
        label: String,
    }

    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    async fn read() -> Option<Step> {
        #[derive(serde::Deserialize)]
        struct View {
            description: String,
            action: Option<Action>,
        }
        #[derive(serde::Deserialize)]
        struct Action {
            kind: String,
            label: String,
        }
        // The host starts a check when its updater is idle.
        let view = crate::hosted_page::call::<Option<View>>("/__tawny/updater", &())
            .await
            .ok()
            .flatten()?;
        Some(Step {
            description: view.description,
            label: view
                .action
                .as_ref()
                .map(|action| action.label.clone())
                .unwrap_or_default(),
            kind: view.action.map(|action| action.kind),
        })
    }

    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    async fn act(kind: &str) -> Result<(), String> {
        crate::hosted_page::call::<()>("/__tawny/updater/act", &serde_json::json!({ "kind": kind }))
            .await
            .map_err(|error| error.to_string())
    }

    /// Waits until the updater has moved on from `seen`: the host's, asked
    /// again after a second, since its route answers at once.
    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    async fn changed(_seen: &Step) -> bool {
        pause(1000).await
    }

    #[cfg(not(all(feature = "hosted-page", target_arch = "wasm32")))]
    async fn read() -> Option<Step> {
        use g3_native_plugins::{Updater, UpdaterState};
        if !crate::updater::SUPPORTED {
            return None;
        }
        if Updater::new().state() == UpdaterState::Idle {
            let _ = Updater::new().start_check();
        }
        Some(step(&Updater::new().state()))
    }

    /// Waits until the updater reads differently from `seen`, as it reports
    /// each change.
    #[cfg(not(all(feature = "hosted-page", target_arch = "wasm32")))]
    async fn changed(seen: &Step) -> bool {
        let updater = g3_native_plugins::Updater::new();
        let mut state = updater.state();
        while step(&state) == *seen {
            state = updater.state_changed(&state).await;
        }
        true
    }

    #[cfg(not(all(feature = "hosted-page", target_arch = "wasm32")))]
    fn step(state: &g3_native_plugins::UpdaterState) -> Step {
        let (description, action) = super::native::describe(state);
        Step {
            description,
            label: action
                .map(|action| action.label())
                .unwrap_or_default()
                .into(),
            kind: action.map(|action| format!("{action:?}")),
        }
    }

    #[cfg(not(all(feature = "hosted-page", target_arch = "wasm32")))]
    async fn act(kind: &str) -> Result<(), String> {
        let updater = g3_native_plugins::Updater::new();
        match kind {
            "Download" => updater.start_download(),
            _ => updater.install(),
        }
    }

    #[cfg(all(feature = "hosted-page", target_arch = "wasm32"))]
    async fn pause(ms: u32) -> bool {
        let mut tick = document::eval(&format!(
            "await new Promise((resolve) => setTimeout(resolve, {ms})); dioxus.send(true);"
        ));
        tick.recv::<bool>().await.is_ok()
    }

    #[component]
    pub fn UpdatePrompt() -> Element {
        let app_state = use_context::<AppState>();
        let alerts = use_alert();

        // Follows the updater until there is nothing left to ask this launch:
        // it is up to date or failed, or "Later" was pressed. Each step is
        // offered once.
        use_future(move || async move {
            let mut offered = None::<Step>;
            let mut acting = false;
            loop {
                let Some(step) = read().await else {
                    return;
                };
                let kind = step.kind.clone().unwrap_or_default();
                if kind == "Check" {
                    // Up to date, or a check or download failed. A failure
                    // after the viewer asked for the update is worth saying.
                    if acting {
                        app_state.show_toast(step.description, Color::Danger);
                    }
                    return;
                }
                if let Some((title, message)) = super::prompt_for(&kind, &step.description)
                    && offered.as_ref() != Some(&step)
                {
                    offered = Some(step.clone());
                    let buttons = vec![
                        AlertButton::cancel("Later"),
                        AlertButton::new(step.label.clone()),
                    ];
                    let yes = alerts
                        .show(AlertOptions {
                            title: title.to_string(),
                            message: Some(message),
                            buttons: buttons.clone(),
                            input: None,
                        })
                        .await
                        .confirmed(&buttons);
                    if !yes {
                        return;
                    }
                    acting = true;
                    if let Err(error) = act(&kind).await {
                        app_state.show_toast(format!("Could not update: {error}"), Color::Danger);
                        return;
                    }
                }
                if !changed(&step).await {
                    return;
                }
            }
        });

        rsx! {}
    }
}

#[cfg(test)]
mod prompt_tests {
    use super::prompt_for;

    #[test]
    fn the_prompt_asks_to_download_then_to_install() {
        let (title, message) = prompt_for("Download", "Version 0.2.0 is available").unwrap();
        assert_eq!(title, "Update available");
        assert_eq!(message, "Version 0.2.0 is available. Download it now?");
        assert_eq!(
            prompt_for("Install", "Version 0.2.0 is downloaded and verified")
                .unwrap()
                .0,
            "Update downloaded"
        );
        assert_eq!(
            prompt_for(
                "Install",
                "Allow Tawny to install apps in the screen that opened, then come back and install"
            )
            .unwrap()
            .0,
            "Allow installing apps"
        );
        assert!(prompt_for("Check", "This is the latest version").is_none());
        assert!(prompt_for("OpenStore", "Version 0.2.0 is in the store").is_none());
    }
}
