use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use dioxus::prelude::*;

/// False for a page's first frame, true once that frame has been painted.
///
/// A route transition holds the outgoing page on screen until the incoming one
/// has rendered, so a page that works through the whole library before its
/// first frame reads as the app freezing on the page being left. Pages with
/// that kind of work draw their frame and placeholders first, and wait on this
/// before doing it.
pub fn use_after_first_paint() -> ReadSignal<bool> {
    let mut painted = use_signal(|| false);
    use_effect(move || {
        spawn(async move {
            // A frame, then a task, so the work lands after that frame's paint.
            // The timer is a ceiling for a webview that has stopped drawing,
            // where frame callbacks never come.
            let mut eval = document::eval(
                "let sent = false;
                const done = () => { if (!sent) { sent = true; dioxus.send(true); } };
                requestAnimationFrame(() => setTimeout(done, 0));
                setTimeout(done, 200);",
            );
            let _ = eval.recv::<bool>().await;
            painted.set(true);
        });
    });
    painted.into()
}

/// False until the route transition that brought this page in has finished.
///
/// Anything that re-renders the page while it is sliding in - a request
/// landing, a library write - runs on the main thread the animation needs, and
/// shows as the slide stuttering. Work that can wait a moment waits on this.
/// The library owns the wait, so every g3 app settles the same way.
///
/// Only a page arriving waits. A grid that mounts later with no slide running,
/// such as the feed's next page or one of its pages drawn again by a refetch,
/// is settled from its first frame. It used to start unsettled like any other,
/// draw its first screenful, and the rest a few frames later: a page above
/// the reader shrank by a dozen cards and grew back, and the feed jumped
/// under them and back while they scrolled.
pub fn use_after_route_transition() -> ReadSignal<bool> {
    // Read once, at mount. Never during hydration: the server drew a first
    // screenful, and the client's first frame has to match it.
    let immediate = use_hook(|| HYDRATED.load(Ordering::Relaxed) && !route_transition_running());
    let settled = g3_route_transitions::use_route_transition_settled();
    use_memo(move || immediate || settled()).into()
}

/// Set once the shell has rendered on the client, which is after hydration.
static HYDRATED: AtomicBool = AtomicBool::new(false);

/// Whether a route transition is sliding a page in right now. g3-route-
/// transitions marks the document for exactly that long.
fn route_transition_running() -> bool {
    #[cfg(feature = "web")]
    {
        web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.document_element())
            .is_some_and(|root| root.has_attribute("data-route-transition"))
    }
    #[cfg(not(feature = "web"))]
    {
        false
    }
}

/// How many cards a grid draws before the slide that brought its page in has
/// finished: enough to fill this window, and no more. A phone fills with
/// eight; a desktop window needs three or four rows of four or more, and a
/// fixed eight left the rest popping in once the slide had landed. Landscape
/// cards and portrait Shorts fill a window differently, so each has its own.
static FIRST_SCREEN_CARDS: AtomicUsize = AtomicUsize::new(MIN_FIRST_SCREEN_CARDS);
static FIRST_SCREEN_SHORTS: AtomicUsize = AtomicUsize::new(MIN_FIRST_SCREEN_CARDS);

const MIN_FIRST_SCREEN_CARDS: usize = 8;

/// Read by a grid as it renders. A plain number, not a signal: a resize
/// should change the next page's first frame, not re-render the one showing.
pub fn first_screen_cards(shorts: bool) -> usize {
    if shorts {
        FIRST_SCREEN_SHORTS.load(Ordering::Relaxed)
    } else {
        FIRST_SCREEN_CARDS.load(Ordering::Relaxed)
    }
}

/// Keep [`first_screen_cards`] in step with the window. Mounted once, by the
/// shell.
///
/// Estimated from the grid's column rules (`VideoGrid`: 18rem landscape cards,
/// 10rem portrait Shorts, a 1rem gap) and the height of a card's text, rather
/// than measured off a grid, because the page that needs the number has not
/// drawn its grid yet. One row past the bottom, so the first scroll does not
/// meet an edge either.
pub fn use_first_screen_measure() {
    use_effect(move || {
        // The shell's first effect: hydration is over.
        HYDRATED.store(true, Ordering::Relaxed);
        spawn(async move {
            let mut eval = document::eval(
                "const measure = () => {
                    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
                    const scroller = document.querySelector('.g3-content-scroll');
                    const width = Math.max(1, (scroller?.clientWidth || innerWidth) - 2 * rem);
                    const height = scroller?.clientHeight || innerHeight;
                    const gap = rem;
                    const fit = (minRem, aspect, textRem) => {
                        const cols = Math.max(1, Math.floor((width + gap) / (minRem * rem + gap)));
                        const colWidth = (width - gap * (cols - 1)) / cols;
                        const rowHeight = colWidth * aspect + textRem * rem + gap;
                        return cols * (Math.ceil(height / rowHeight) + 1);
                    };
                    dioxus.send([fit(18, 9 / 16, 7.25), fit(10, 16 / 9, 4)]);
                };
                let pending = 0;
                addEventListener('resize', () => {
                    clearTimeout(pending);
                    pending = setTimeout(measure, 250);
                });
                measure();",
            );
            while let Ok([cards, shorts]) = eval.recv::<[usize; 2]>().await {
                let fit = |count: usize| count.clamp(MIN_FIRST_SCREEN_CARDS, 60);
                FIRST_SCREEN_CARDS.store(fit(cards), Ordering::Relaxed);
                FIRST_SCREEN_SHORTS.store(fit(shorts), Ordering::Relaxed);
            }
        });
    });
}
