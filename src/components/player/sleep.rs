//! The two timers that stop a video nobody is watching any more: the sleep
//! timer, started for one sitting, and the screen-off timer, a setting. Both
//! run in the page (`assets/tawny_sleep_timer.js`), which keeps going while
//! media plays; this sets them and shows how long is left.
use dioxus::prelude::*;
use dioxus_icons::lucide::Moon;
use g3_ui::{
    BottomSheet, Button, ButtonExpand, ButtonFill, Color, ControlSize, Picker, PickerColumn,
    SelectOption, Space, Stack, Text, TextTone,
};

use super::clock_label;
use crate::state::AppState;

/// The lengths the wheel offers, in minutes.
const MINUTES: std::ops::RangeInclusive<u64> = 5..=60;
const MINUTE_STEP: usize = 5;

/// Reports the sleep timer's remaining seconds, `null` once it is over.
const SLEEP_TIMER_REPORTER_JS: &str = r#"
const key = Symbol.for('tawny.sleep-timer-reporter');
window[key]?.dispose?.();
const onChange = (event) => dioxus.send(event.detail);
document.addEventListener('tawnysleeptimer', onChange);
window[key] = { dispose: () => document.removeEventListener('tawnysleeptimer', onChange) };
"#;

/// Minutes left as a button says them: a timer in its last minute still has
/// one, and zero would read as over.
fn minutes_left(seconds: u64) -> u64 {
    seconds.div_ceil(60).max(1)
}

/// Keeps the page's timers and the app's state in step. Mounted once with the
/// shell, so a timer outlives the watch page it was started from.
#[component]
pub fn SleepTimers() -> Element {
    let app_state = use_context::<AppState>();
    let mut seconds_left = app_state.sleep_seconds_left;
    use_effect(move || {
        spawn(async move {
            let mut eval = document::eval(SLEEP_TIMER_REPORTER_JS);
            while let Ok(left) = eval.recv::<Option<u64>>().await {
                seconds_left.set(left);
            }
        });
    });

    // Through a memo of the one field, so other settings do not send it again.
    // Kept on the window as well, for a script that has not loaded yet.
    let screen_off_minutes = use_memo(move || app_state.settings.read().screen_off_minutes);
    use_effect(move || {
        let minutes = screen_off_minutes();
        let _ = document::eval(&format!(
            "window.__tawnyScreenOffMinutes = {minutes};
            window.TawnySleepTimer?.setScreenOff({minutes});"
        ));
    });

    rsx! {}
}

/// Shown over the picture for the last seconds of either timer. The page's
/// script shows it, counts it down and answers it.
#[component]
pub(super) fn SleepNotice() -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "player-sleep-notice",
            "data-player-sleep-notice": "",
            hidden: true,
            Moon { size: 16 }
            span { "data-player-sleep-countdown": "" }
            strong { "Keep watching" }
        }
    }
}

/// The watch page's way to the timer, with the time left once one runs. Its
/// own component: the time changes every second, and the page around it is
/// long.
#[component]
pub(super) fn SleepTimerButton() -> Element {
    let app_state = use_context::<AppState>();
    let mut open = app_state.sleep_timer_open;
    let minutes = use_memo(move || (app_state.sleep_seconds_left)().map(minutes_left));

    rsx! {
        Button {
            fill: ButtonFill::Outline,
            color: if minutes().is_some() { Color::Accent } else { Color::Neutral },
            size: ControlSize::Sm,
            start: rsx! { Moon { size: 17 } },
            aria_label: match minutes() {
                Some(minutes) => format!("Sleep timer, {minutes} minutes left"),
                None => "Sleep timer".to_string(),
            },
            onclick: move |_| open.set(true),
            match minutes() {
                Some(minutes) => rsx! { "{minutes} min" },
                None => rsx! { "Sleep timer" },
            }
        }
    }
}

/// The same in the player's own menu, which is all there is in fullscreen.
#[component]
pub(super) fn SleepTimerOption() -> Element {
    let app_state = use_context::<AppState>();
    let mut open = app_state.sleep_timer_open;
    let minutes = use_memo(move || (app_state.sleep_seconds_left)().map(minutes_left));

    rsx! {
        div { class: "player-options-section",
            strong { "Sleep timer" }
            div { class: "player-option-grid",
                button {
                    r#type: "button",
                    class: if minutes().is_some() { "player-option-button selected" } else { "player-option-button" },
                    // Puts the menu away, so the sheet closes onto the video.
                    "data-player-action": "sleep-timer",
                    onclick: move |_| open.set(true),
                    match minutes() {
                        Some(minutes) => rsx! { "{minutes} min left" },
                        None => rsx! { "Set a timer" },
                    }
                }
            }
        }
    }
}

/// Where the timer is set. Inside `#tawny-player` for the same reason as the
/// chapter list: outside it, nothing can be tapped while it is fullscreen.
#[component]
pub(super) fn SleepTimerSheet() -> Element {
    let app_state = use_context::<AppState>();
    let open = app_state.sleep_timer_open;

    rsx! {
        BottomSheet { open, title: "Sleep timer", class: "player-sheet",
            // Mounted by the opening, so the wheel starts on the last length
            // used and a closed sheet does not redraw every second.
            if open() {
                SleepTimerPicker {}
            }
        }
    }
}

#[component]
fn SleepTimerPicker() -> Element {
    let app_state = use_context::<AppState>();
    let minutes = use_signal(|| app_state.settings.peek().sleep_timer_minutes);
    let seconds_left = (app_state.sleep_seconds_left)();
    let options = MINUTES
        .step_by(MINUTE_STEP)
        .map(|minutes| SelectOption::new(minutes, format!("{minutes} min")))
        .collect::<Vec<_>>();

    rsx! {
        Stack { gap: Space::Md,
            Text { tone: TextTone::Secondary,
                if let Some(seconds) = seconds_left {
                    "Pausing in {clock_label(seconds)}"
                } else {
                    "Fades the sound out and pauses, so the screen can turn off."
                }
            }

            Picker { aria_label: "Sleep timer",
                PickerColumn { value: minutes, aria_label: "Minutes", options }
            }

            Stack { horizontal: true, gap: Space::Sm,
                if seconds_left.is_some() {
                    Button {
                        fill: ButtonFill::Outline,
                        color: Color::Neutral,
                        class: "flex-1",
                        onclick: move |_| app_state.cancel_sleep_timer(),
                        "Turn off"
                    }
                }
                Button {
                    class: "flex-1",
                    expand: ButtonExpand::Block,
                    onclick: move |_| app_state.start_sleep_timer(minutes()),
                    if seconds_left.is_some() { "Start again" } else { "Start" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AppSettings;

    #[test]
    fn the_last_minute_still_reads_as_one() {
        assert_eq!(minutes_left(0), 1);
        assert_eq!(minutes_left(59), 1);
        assert_eq!(minutes_left(60), 1);
        assert_eq!(minutes_left(61), 2);
        assert_eq!(minutes_left(20 * 60), 20);
    }

    /// The wheel shows the first option for a value it does not have, so a
    /// default outside it would silently become five minutes.
    #[test]
    fn the_wheel_offers_the_default_length() {
        let default = AppSettings::default().sleep_timer_minutes;
        assert!(
            MINUTES
                .step_by(MINUTE_STEP)
                .any(|minutes| minutes == default)
        );
    }
}
