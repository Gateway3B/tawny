use crate::{
    api::{get_feed_page, refresh_subscription_feed},
    models::{DurationFilter, FeedFilter, FeedGroup, FeedQuery, caught_up_index},
    state::AppState,
};
use dioxus::prelude::*;
use g3_cache::{invalidate_cached, use_cached};
use g3_ui::{
    Chip, Color, Content, Divider, DividerOrientation, Grid, GridColumns, InfiniteScroll,
    SegmentButton, SegmentGroup, Shelf, ShellSize, Space, Stack, Text, TextTone,
};
use std::collections::BTreeMap;

use super::{PageHeader, VideoGrid, VideoGridSkeleton, use_duration_hydration};

/// The segmented control that picks what kind of upload a list shows. Shared
/// by the feed and a channel page.
#[component]
pub fn FeedFilterSegments(value: Signal<FeedFilter>) -> Element {
    rsx! {
        SegmentGroup { value, aria_label: "Show",
            for filter in FeedFilter::ALL {
                SegmentButton { key: "{filter.label()}", value: filter, "{filter.label()}" }
            }
        }
    }
}

/// What the feed's pages share to place the "caught up" marker.
#[derive(Clone, Copy)]
struct CaughtUp {
    /// The newest feed key the reader had looked at when this visit began.
    /// None: never looked, or not known yet.
    through: Memo<Option<String>>,
    /// The first page's newest key: what the reader has seen once the top of
    /// the feed is in view.
    newest: Signal<Option<String>>,
    /// Per page, whether its last video is newer than `through`, so the next
    /// page can tell whether the boundary falls at its first video.
    ends_newer: Signal<BTreeMap<usize, bool>>,
}

/// Reports whether the feed is scrolled to its top: `true` or `false`, each
/// time that changes. One listener for every visit to the feed; each visit
/// takes over where it reports to.
const FEED_AT_TOP_JS: &str = r#"
const key = Symbol.for("tawny.feed-at-top");
const state = window[key] ??= { send: null, last: null };
state.send = (value) => dioxus.send(value);
state.last = null;
const report = () => {
    const scroller = document.querySelector(".g3-content-scroll:not(.tawny-covered-page *)");
    const top = location.pathname === "/" && !!scroller && scroller.scrollTop <= 4;
    if (top !== state.last) {
        state.last = top;
        try {
            state.send?.(top);
        } catch (_) {}
    }
};
if (!state.listening) {
    state.listening = true;
    document.addEventListener("scroll", report, { capture: true, passive: true });
    // Opening a video or coming back to the feed scrolls nothing.
    addEventListener("popstate", report);
    setInterval(report, 1000);
}
requestAnimationFrame(report);
await new Promise(() => {});
"#;

#[component]
pub fn Feed() -> Element {
    let mut app_state = use_context::<AppState>();
    let mut selected_group = app_state.feed_group;
    let mut selected_duration = app_state.feed_duration;
    // How many pages are on screen. Each is its own cached read, so asking
    // for the next one appends it without redrawing the ones above.
    let mut pages = app_state.feed_pages;
    // Whether the last page on screen said there is more.
    let has_more = use_signal(|| false);

    // The "caught up" marker is measured against how far up the feed the
    // reader had looked when this visit began, not as they look now: it marks
    // where the new uploads end, and looking at them must not move it.
    let mut visit_seen = use_signal(|| None::<Option<String>>);
    // A first launch has nothing stored, so storage never says what it holds.
    let mut storage_waited = use_signal(|| false);
    use_effect(move || {
        let seen = app_state.feed_seen.read();
        if visit_seen.peek().is_none() && (seen.known || storage_waited()) {
            visit_seen.set(Some(seen.through.clone()));
        }
    });
    use_effect(move || {
        spawn(async move {
            let mut wait = document::eval(
                "await new Promise((resolve) => setTimeout(resolve, 2000)); dioxus.send(true);",
            );
            let _ = wait.recv::<bool>().await;
            storage_waited.set(true);
        });
    });
    let caught_up = use_context_provider(|| CaughtUp {
        through: Memo::new(move || visit_seen().flatten()),
        newest: Signal::new(None),
        ends_newer: Signal::new(BTreeMap::new()),
    });
    // Seen means the top of the feed in view, on the feed itself: not the
    // feed hidden under a video, which a refetch can put new uploads on top of.
    // The script checks both.
    let mut at_top = use_signal(|| false);
    use_effect(move || {
        spawn(async move {
            let mut reports = document::eval(FEED_AT_TOP_JS);
            while let Ok(top) = reports.recv::<bool>().await {
                at_top.set(top);
            }
        });
    });
    use_effect(move || {
        let newest = caught_up.newest.read().clone();
        if at_top()
            && visit_seen.read().is_some()
            && let Some(newest) = newest
        {
            app_state.mark_feed_seen(&newest);
        }
    });
    let groups =
        use_memo(move || app_state.with_viewer(|viewer| viewer.subscription_groups.clone()));
    // The question every page asks. A memo, so the pages share it rather than
    // each taking a copy on every render, and so a change is one event.
    let query = use_memo(move || {
        let settings = app_state.settings.read();
        FeedQuery {
            group: selected_group(),
            kind: (app_state.feed_filter)(),
            duration: selected_duration(),
            hide_watched: settings.hide_watched,
            thresholds: (&*settings).into(),
        }
    });
    // A different question starts again at one page. The first run is not a
    // different question: the filters and the pages are the ones this screen
    // was left with.
    let mut asked = use_signal(|| query.peek().clone());
    use_effect(move || {
        let current = query.read().clone();
        if *asked.peek() != current {
            asked.set(current);
            pages.set(1);
        }
    });

    let mut refresh = move || {
        if *app_state.syncing.peek() {
            return;
        }
        app_state.syncing.set(true);
        // A refresh belongs to the library, not this route. Leaving Feed must
        // not cancel the request and strand its shared busy flag forever.
        dioxus::core::spawn_forever(async move {
            match refresh_subscription_feed().await {
                Ok(refresh) => {
                    invalidate_cached(get_feed_page);
                    let message = if refresh.imported == 0 {
                        "No new videos".to_string()
                    } else {
                        "New videos added".to_string()
                    };
                    app_state.show_toast(message, Color::Success);
                }
                Err(_) => {
                    app_state.show_toast("You're offline. Showing your saved feed.", Color::Warning)
                }
            }
            app_state.syncing.set(false);
        });
    };
    // Tapping the Feed tab again while here. A phone pulls down to refresh,
    // so the tap only goes back to the top; the wide layout has no pull, so
    // it refreshes as well, from the top where the new uploads land.
    let shell_size = use_hook(try_consume_context::<Signal<ShellSize>>);
    // Taps counted before this feed mounted were answered by an earlier one.
    let mut answered = use_signal(|| *app_state.feed_reselected.peek());
    use_effect(move || {
        let taps = (app_state.feed_reselected)();
        if taps == *answered.peek() {
            return;
        }
        answered.set(taps);
        spawn(async move {
            let mut eval = document::eval(
                "window[Symbol.for('tawny.scroll-memory')]?.release?.(); document.querySelector('.g3-content-scroll')?.scrollTo({ top: 0, behavior: 'smooth' }); dioxus.send(true);",
            );
            let _ = eval.recv::<bool>().await;
        });
        let wide = shell_size.is_some_and(|size| size.peek().is_wide());
        if wide && !*app_state.syncing.peek() {
            refresh();
        }
    });

    let load_next_page = move |_| {
        if has_more() {
            pages += 1;
        }
    };
    let page_count = pages();

    rsx! {
        PageHeader {
            toolbar: rsx! { FeedFilterSegments { value: app_state.feed_filter } },
        }

        Content {
            // Pull down to refresh, replacing the button that sat in the intro row.
            on_refresh: move |_| refresh(),
            refreshing: app_state.syncing(),
            Stack { gap: Space::Md,
                // Length and group filters share one strip rather than stacking
                // two thin bands above the grid.
                // It scrolls freely: a snapping strip stopped a fling at the
                // next chip, so it never kept its momentum.
                Shelf { aria_label: "Filters", gap: Space::Sm, snap: false,
                    for duration in DurationFilter::ALL {
                        Chip {
                            key: "{duration.label()}",
                            selected: selected_duration() == Some(duration),
                            onclick: move |_| {
                                selected_duration.set(
                                    if selected_duration() == Some(duration) { None } else { Some(duration) },
                                );
                            },
                            "{duration.label()}"
                        }
                    }
                    Divider { orientation: DividerOrientation::Vertical }
                    Chip {
                        selected: selected_group() == FeedGroup::All,
                        onclick: move |_| selected_group.set(FeedGroup::All),
                        "All channels"
                    }
                    for group in groups.read().iter() {
                        {
                            let group_id = FeedGroup::Group(group.id.clone());
                            let selected = selected_group() == group_id;
                            rsx! {
                                Chip {
                                    key: "{group.id}",
                                    selected,
                                    onclick: move |_| selected_group.set(group_id.clone()),
                                    "{group.name}"
                                }
                            }
                        }
                    }
                    Chip {
                        selected: selected_group() == FeedGroup::Ungrouped,
                        onclick: move |_| selected_group.set(FeedGroup::Ungrouped),
                        "Ungrouped"
                    }
                }

                // Keep independent cached reads, but share the layout: 24
                // cards leave a hole when each page starts a five-column grid.
                Grid {
                    class: "video-grid relative content-start",
                    columns: GridColumns::Fit(18.0),
                    gap: Space::Lg,
                    for page in 0..page_count {
                        FeedPageView {
                            key: "{page}",
                            query,
                            page,
                            last: page + 1 == page_count,
                            has_more,
                            in_grid: true,
                            empty_message: "Try another filter, or find channels to follow in Search.".to_string(),
                        }
                    }
                }

                InfiniteScroll {
                    loading: false,
                    complete: !has_more(),
                    on_load: load_next_page,
                }
            }
        }
    }
}

/// One page of the feed: its own cached read, so the pages above it stay put
/// while it loads.
///
/// Also the search page's list of followed uploads, with its own `empty_message`.
#[component]
pub(super) fn FeedPageView(
    query: ReadSignal<FeedQuery>,
    page: usize,
    last: ReadSignal<bool>,
    has_more: Signal<bool>,
    empty_message: String,
    #[props(default)] in_grid: bool,
) -> Element {
    let feed = use_cached(get_feed_page, (query(), page));
    // Copied out when the page's answer changes, not on every render.
    let videos = use_memo(move || match &*feed.read() {
        Some(Ok(found)) => found.videos.clone(),
        _ => Vec::new(),
    });

    let candidates = use_memo(move || match &*feed.read() {
        Some(Ok(found)) => found.unknown_durations.clone(),
        _ => Vec::new(),
    });

    use_duration_hydration(candidates);

    // Only the feed has a marker: the search page's list of followed uploads
    // is the same view without one.
    let caught_up = use_hook(try_consume_context::<CaughtUp>);
    // Where this page's stretch of the feed meets what the reader had seen.
    // The page above says whether it ended with something new, for a
    // boundary that falls exactly between two pages.
    let caught_up_before = use_memo(move || {
        let caught_up = caught_up?;
        let through = (caught_up.through)()?;
        let Some(Ok(found)) = &*feed.read() else {
            return None;
        };
        if found.sort_keys.len() != found.videos.len() {
            return None;
        }
        let above_newer = page > 0
            && caught_up
                .ends_newer
                .read()
                .get(&(page - 1))
                .copied()
                .unwrap_or(false);
        caught_up_index(&found.sort_keys, &through, above_newer)
            .map(|index| found.videos[index].id.clone())
    });
    use_effect(move || {
        let Some(mut caught_up) = caught_up else {
            return;
        };
        let through = (caught_up.through)();
        let Some(Ok(found)) = &*feed.read() else {
            return;
        };
        if page == 0 {
            let newest = found.sort_keys.first().cloned();
            if *caught_up.newest.peek() != newest {
                caught_up.newest.set(newest);
            }
        }
        let ends_newer = match (&through, found.sort_keys.last()) {
            (Some(through), Some(last)) => last > through,
            _ => false,
        };
        if caught_up.ends_newer.peek().get(&page) != Some(&ends_newer) {
            caught_up.ends_newer.write().insert(page, ends_newer);
        }
    });

    // The last page decides whether there is another.
    use_effect(move || {
        let more = matches!(&*feed.read(), Some(Ok(found)) if found.has_more);
        if last() && *has_more.peek() != more {
            has_more.set(more);
        }
    });

    match &*feed.read() {
        None => rsx! { VideoGridSkeleton { count: if page == 0 { 8 } else { 4 }, in_grid } },
        Some(Err(_)) if page == 0 => rsx! {
            VideoGrid {
                videos: Vec::new(),
                empty_message: "Could not load your feed. Pull down to try again.".to_string(),
                in_grid,
            }
        },
        Some(Err(_)) => rsx! {},
        Some(Ok(found)) => {
            let without = found.without_duration;
            rsx! {
                if without > 0 {
                    div { class: "col-span-full",
                        Text { tone: TextTone::Secondary,
                            "Some video lengths are still loading. Those videos will appear once their lengths are known."
                        }
                    }
                }
                // "Nothing here yet" speaks for the whole feed, so only a first
                // page with no others under it says it. On a cold start the
                // first page can show its cached answer from before any follows
                // while the second has already loaded videos.
                if !found.videos.is_empty() || (page == 0 && last()) {
                    VideoGrid {
                        videos,
                        empty_message: empty_message.clone(),
                        in_grid,
                        caught_up_before: caught_up_before(),
                    }
                }
            }
        }
    }
}
