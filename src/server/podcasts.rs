//! Which videos are podcast episodes, as their channels say.
//!
//! A channel can mark a playlist as a podcast, and YouTube then lists it on the
//! channel's Podcasts tab. That tells an episode from the channel's other
//! videos, which no guess from a title does. The lists are read ahead of time,
//! because the player has to know before it loads a video.
use super::*;
use crate::models::PodcastListing;

/// The Podcasts tab, as YouTube's own channel page asks for it.
const PODCASTS_TAB_PARAMS: &str = "Eghwb2RjYXN0c_IGBQoDugEA";
/// Shows read per channel. A few networks list dozens.
const SHOWS_PER_CHANNEL: usize = 20;
/// Pages of a hundred episodes read the first time. Later rounds stop at the
/// first page holding an episode already known.
const EPISODE_PAGES_MAX: usize = 60;
/// Channels read per round of the poller, so a large library does not arrive
/// at YouTube as one burst.
const CHANNELS_PER_ROUND: usize = 6;

const HOUR_SECONDS: i64 = 60 * 60;
/// An episode can be added to its list some time after it was published.
const RECHECK_SHOWS_SECONDS: i64 = 24 * HOUR_SECONDS;
/// Channels rarely start a podcast.
const RECHECK_NONE_SECONDS: i64 = 7 * 24 * HOUR_SECONDS;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PodcastShow {
    id: String,
    title: String,
}

#[derive(Debug, Deserialize, SurrealValue)]
struct DbPodcastShow {
    show_id: String,
    channel_id: String,
    checked_at: i64,
    video_ids: Vec<String>,
}

#[derive(Debug, Deserialize, SurrealValue)]
struct DbPodcastsDue {
    channel_id: String,
    podcasts_due_at: Option<i64>,
}

#[derive(Debug, Deserialize, SurrealValue)]
struct DbRecentUpload {
    channel_id: String,
    published_sort: String,
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// The shows on a channel's Podcasts tab. `None` when the answer is not a
/// channel page at all, which says nothing about its podcasts.
///
/// A channel without the tab answers with its Home tab instead, whose shelves
/// can feature other channels' podcasts, so only the right tab is read. It is
/// told by its address: its title is in the language of the answer.
fn podcast_shows(response: &serde_json::Value) -> Option<Vec<PodcastShow>> {
    let tabs = response
        .pointer("/contents/twoColumnBrowseResultsRenderer/tabs")?
        .as_array()?;
    let tab = tabs
        .iter()
        .filter_map(|tab| tab.get("tabRenderer"))
        .find(|tab| {
            tab.get("selected").and_then(|selected| selected.as_bool()) == Some(true)
                && tab
                    .pointer("/endpoint/commandMetadata/webCommandMetadata/url")
                    .and_then(|url| url.as_str())
                    .is_some_and(|url| url.ends_with("/podcasts"))
        });
    let mut shows = Vec::new();
    if let Some(tab) = tab {
        collect_podcast_shows(tab, &mut shows);
        shows.truncate(SHOWS_PER_CHANNEL);
    }
    Some(shows)
}

fn collect_podcast_shows(value: &serde_json::Value, shows: &mut Vec<PodcastShow>) {
    match value {
        serde_json::Value::Object(fields) => {
            if let Some(lockup) = fields.get("lockupViewModel")
                && lockup.get("contentType").and_then(|kind| kind.as_str())
                    == Some("LOCKUP_CONTENT_TYPE_PODCAST")
                && let Some(id) = lockup.get("contentId").and_then(|id| id.as_str())
            {
                let title = lockup
                    .pointer("/metadata/lockupMetadataViewModel/title/content")
                    .and_then(|title| title.as_str())
                    .unwrap_or_default();
                if shows.iter().all(|show| show.id != id) {
                    shows.push(PodcastShow {
                        id: id.to_string(),
                        title: title.to_string(),
                    });
                }
                return;
            }
            for field in fields.values() {
                collect_podcast_shows(field, shows);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_podcast_shows(item, shows);
            }
        }
        _ => {}
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct EpisodesPage {
    episodes: Vec<String>,
    next: Option<String>,
}

/// One page of a podcast's playlist, as YouTube writes them since late 2026.
/// Read here because rustypipe finds these pages empty.
///
/// Only a token among the episodes is the next page. A first page has another
/// one after the whole list, on a short show the only one, and that answers
/// with nothing.
fn episodes_page(response: &serde_json::Value) -> EpisodesPage {
    fn episode(item: &serde_json::Value) -> Option<&str> {
        let lockup = item.get("lockupViewModel")?;
        (lockup.get("contentType")?.as_str()? == "LOCKUP_CONTENT_TYPE_VIDEO")
            .then(|| lockup.get("contentId")?.as_str())?
    }

    fn read(value: &serde_json::Value, page: &mut EpisodesPage) {
        match value {
            serde_json::Value::Object(fields) => {
                for field in fields.values() {
                    read(field, page);
                }
            }
            serde_json::Value::Array(items) => {
                let episodes = items.iter().filter_map(episode).collect::<Vec<_>>();
                if episodes.is_empty() {
                    for item in items {
                        read(item, page);
                    }
                    return;
                }
                page.episodes
                    .extend(episodes.into_iter().map(str::to_string));
                page.next = items
                    .iter()
                    .find_map(|item| item.get("continuationItemViewModel"))
                    .and_then(continuation_token);
            }
            _ => {}
        }
    }

    let mut page = EpisodesPage::default();
    read(response, &mut page);
    page
}

fn continuation_token(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(fields) => fields
            .get("token")
            .and_then(|token| token.as_str())
            .map(str::to_string)
            .or_else(|| fields.values().find_map(continuation_token)),
        serde_json::Value::Array(items) => items.iter().find_map(continuation_token),
        _ => None,
    }
}

/// `latest` read from the top of a list, then what was known below it.
fn merge_episodes(latest: Vec<String>, known: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    latest
        .into_iter()
        .chain(known)
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

impl AppServerState {
    /// Say which of these videos are podcast episodes. A video published after
    /// its channel's list was read is left open rather than called no episode.
    pub(super) async fn mark_podcasts(&self, videos: &mut [Video]) -> Result<()> {
        let mut shows: Vec<DbPodcastShow> = self
            .db
            .query("SELECT show_id, channel_id, checked_at, array::intersect(video_ids, $ids) AS video_ids FROM podcast_show WHERE channel_id IN $channel_ids")
            .bind((
                "ids",
                videos
                    .iter()
                    .map(|video| video.id.clone())
                    .collect::<Vec<_>>(),
            ))
            .bind((
                "channel_ids",
                videos
                    .iter()
                    .map(|video| video.channel_id.clone())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>(),
            ))
            .await?
            .check()?
            .take(0)?;
        // An episode in two lists always belongs to the same one of them, so
        // the viewer's answer for a show keeps applying.
        shows.sort_by(|left, right| left.show_id.cmp(&right.show_id));
        for video in videos.iter_mut() {
            let episode = shows.iter().find(|show| {
                show.channel_id == video.channel_id && show.video_ids.contains(&video.id)
            });
            let checked_at = shows
                .iter()
                .filter(|show| show.channel_id == video.channel_id)
                .map(|show| show.checked_at)
                .min();
            video.podcast = match (episode, checked_at) {
                (Some(show), _) => PodcastListing::Episode(show.show_id.clone()),
                (None, Some(checked)) if video_published_epoch(&video.published_at) <= checked => {
                    PodcastListing::NotListed
                }
                _ => PodcastListing::Unknown,
            };
        }
        Ok(())
    }

    /// Read one channel's Podcasts tab and the lists on it.
    async fn refresh_podcasts(&self, channel_id: &str) -> Result<()> {
        let result = self.read_podcasts(channel_id).await;
        let wait = match &result {
            Ok(true) => RECHECK_SHOWS_SECONDS,
            Ok(false) => RECHECK_NONE_SECONDS,
            Err(_) => HOUR_SECONDS,
        };
        self.db
            .query("UPDATE channel SET podcasts_due_at = $due_at WHERE channel_id = $channel_id")
            .bind(("due_at", now_seconds() + wait))
            .bind(("channel_id", channel_id.to_string()))
            .await?
            .check()?;
        result.map(|_| ())
    }

    /// Returns whether the channel lists any podcasts.
    async fn read_podcasts(&self, channel_id: &str) -> Result<bool> {
        let body = serde_json::json!({ "browseId": channel_id, "params": PODCASTS_TAB_PARAMS });
        let response = youtube_call(
            self.youtube
                .query()
                .raw(ClientType::Desktop, "browse", &body),
            "read a channel's Podcasts tab",
        )
        .await?;
        let response: serde_json::Value =
            serde_json::from_str(&response).context("read a channel's Podcasts tab")?;
        let shows = podcast_shows(&response)
            .ok_or_else(|| anyhow!("YouTube's answer was not a channel page"))?;
        let mut failure = None;
        let mut read = 0;
        for show in &shows {
            let known = self.known_episodes(&show.id).await?;
            match self.read_episodes(&show.id, known).await {
                Ok(episodes) => {
                    self.store_podcast_show(channel_id, show, episodes).await?;
                    read += 1;
                }
                // One show that cannot be read, an empty one for instance,
                // does not hold back the channel's others.
                Err(error) => failure = Some(error),
            }
        }
        if let Some(error) = failure.filter(|_| read == 0) {
            return Err(error);
        }
        self.db
            .query(
                "DELETE podcast_show WHERE channel_id = $channel_id AND show_id NOT IN $show_ids",
            )
            .bind(("channel_id", channel_id.to_string()))
            .bind((
                "show_ids",
                shows.iter().map(|show| show.id.clone()).collect::<Vec<_>>(),
            ))
            .await?
            .check()?;
        Ok(!shows.is_empty())
    }

    async fn known_episodes(&self, show_id: &str) -> Result<Vec<String>> {
        let rows: Vec<Vec<String>> = self
            .db
            .query("SELECT VALUE video_ids FROM podcast_show WHERE show_id = $show_id LIMIT 1")
            .bind(("show_id", show_id.to_string()))
            .await?
            .check()?
            .take(0)?;
        Ok(rows.into_iter().next().unwrap_or_default())
    }

    /// The show's episodes, newest first. Reads down from the top only until
    /// it meets one already known, so a refresh is a single request. A read
    /// that breaks off is an error: stored, the rest would never be read.
    async fn read_episodes(&self, show_id: &str, known: Vec<String>) -> Result<Vec<String>> {
        let known_ids = known.iter().cloned().collect::<HashSet<_>>();
        let mut latest = Vec::new();
        let mut body = serde_json::json!({ "browseId": format!("VL{show_id}") });
        for _ in 0..EPISODE_PAGES_MAX {
            let response = youtube_call(
                self.youtube
                    .query()
                    .raw(ClientType::Desktop, "browse", &body),
                "read a podcast's episodes",
            )
            .await?;
            let response: serde_json::Value =
                serde_json::from_str(&response).context("read a podcast's episodes")?;
            let page = episodes_page(&response);
            if page.episodes.is_empty() {
                return Err(anyhow!("no episodes on a podcast's page"));
            }
            let caught_up = page.episodes.iter().any(|id| known_ids.contains(id));
            latest.extend(page.episodes);
            match page.next {
                Some(token) if !caught_up => {
                    body = serde_json::json!({ "continuation": token });
                }
                _ => break,
            }
        }
        Ok(merge_episodes(latest, known))
    }

    async fn store_podcast_show(
        &self,
        channel_id: &str,
        show: &PodcastShow,
        episodes: Vec<String>,
    ) -> Result<()> {
        self.db
            .query(
                r#"UPSERT type::record('podcast_show', $show_id) SET
                    show_id = $show_id,
                    channel_id = $channel_id,
                    title = $title,
                    video_ids = $video_ids,
                    checked_at = $checked_at"#,
            )
            .bind(("show_id", show.id.clone()))
            .bind(("channel_id", channel_id.to_string()))
            .bind(("title", show.title.clone()))
            .bind(("video_ids", episodes))
            .bind(("checked_at", now_seconds()))
            .await?
            .check()?;
        Ok(())
    }

    /// Followed channels whose lists should be read now. First those with a
    /// podcast and an upload newer than their list, which is a new episode
    /// more often than not; then the ones never read; then the stalest.
    async fn channels_due_for_podcasts(&self, now: i64) -> Result<Vec<String>> {
        let channels: Vec<DbPodcastsDue> = self
            .db
            .query("SELECT channel_id, podcasts_due_at FROM channel WHERE subscribed = true")
            .await?
            .check()?
            .take(0)?;
        let shows: Vec<DbPodcastShow> = self
            .db
            .query("SELECT show_id, channel_id, checked_at, [] AS video_ids FROM podcast_show")
            .await?
            .check()?
            .take(0)?;
        let mut checked = HashMap::<String, i64>::new();
        for show in shows {
            let at = checked.entry(show.channel_id).or_insert(show.checked_at);
            *at = (*at).min(show.checked_at);
        }
        // Anything older is covered by the daily check.
        let recent: Vec<DbRecentUpload> = self
            .db
            .query("SELECT channel_id, published_sort FROM video WHERE channel_id IN $channel_ids AND published_sort > $since")
            .bind(("channel_ids", checked.keys().cloned().collect::<Vec<_>>()))
            .bind(("since", format!("{:020}", now - RECHECK_SHOWS_SECONDS)))
            .await?
            .check()?
            .take(0)?;
        let has_new = recent
            .into_iter()
            .filter(|upload| {
                let published = upload.published_sort.parse::<i64>().unwrap_or_default();
                checked
                    .get(&upload.channel_id)
                    // A premiere is published in the future until it airs.
                    .is_some_and(|checked| published > *checked && published <= now)
            })
            .map(|upload| upload.channel_id)
            .collect::<HashSet<_>>();
        let mut due = channels
            .into_iter()
            .filter(|channel| {
                channel.channel_id.starts_with("UC") && !channel.channel_id.starts_with("UC-tawny")
            })
            .filter(|channel| {
                has_new.contains(&channel.channel_id)
                    || channel.podcasts_due_at.is_none_or(|due_at| due_at <= now)
            })
            .collect::<Vec<_>>();
        due.sort_by_key(|channel| {
            (
                !has_new.contains(&channel.channel_id),
                channel.podcasts_due_at.unwrap_or_default(),
            )
        });
        Ok(due.into_iter().map(|channel| channel.channel_id).collect())
    }

    /// One round of the poller: a few channels' lists, one after another.
    pub(super) async fn refresh_due_podcasts(&self) -> Result<()> {
        let due = self.channels_due_for_podcasts(now_seconds()).await?;
        for channel_id in due.into_iter().take(CHANNELS_PER_ROUND) {
            if self.refresh_podcasts(&channel_id).await.is_err() {
                crate::telemetry::diagnostic(crate::telemetry::Diagnostic::MetadataExtractFailed);
            }
        }
        Ok(())
    }

    /// Whether a read that still holds found no podcasts on this channel.
    async fn is_known_without_podcasts(&self, channel_id: &str) -> Result<bool> {
        let mut answer = self
            .db
            .query("SELECT channel_id, podcasts_due_at FROM channel WHERE channel_id = $channel_id LIMIT 1")
            .query("SELECT VALUE show_id FROM podcast_show WHERE channel_id = $channel_id LIMIT 1")
            .bind(("channel_id", channel_id.to_string()))
            .await?
            .check()?;
        let channel: Vec<DbPodcastsDue> = answer.take(0)?;
        let shows: Vec<String> = answer.take(1)?;
        let read_lately = channel
            .first()
            .and_then(|channel| channel.podcasts_due_at)
            .is_some_and(|due_at| due_at > now_seconds());
        Ok(read_lately && shows.is_empty())
    }

    /// Look a channel up after one of its videos was opened, so its next one
    /// is known about: the poller only reads followed channels.
    pub(super) fn look_up_podcasts(&self, video: &Video) {
        static LOOKING_UP: ServerCache<String, ()> =
            ServerCache::new(Duration::from_secs(HOUR_SECONDS as u64), 256);
        // A length YouTube would not tell reads as zero, and is no clip.
        let clip = video.duration_seconds > 0 && !video.is_long_form();
        if video.podcast != PodcastListing::Unknown || video.is_live || video.is_short || clip {
            return;
        }
        let state = self.clone();
        let channel_id = video.channel_id.clone();
        tokio::spawn(async move {
            if LOOKING_UP.get(&channel_id).await.is_some() {
                return;
            }
            LOOKING_UP.insert(channel_id.clone(), ()).await;
            let looked_up = match state.is_known_without_podcasts(&channel_id).await {
                Ok(true) => return,
                Ok(false) => state.refresh_podcasts(&channel_id).await,
                Err(error) => Err(error),
            };
            if looked_up.is_err() {
                crate::telemetry::diagnostic(crate::telemetry::Diagnostic::MetadataExtractFailed);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, selected: bool, content: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "tabRenderer": {
            "selected": selected,
            "endpoint": { "commandMetadata": { "webCommandMetadata": { "url": url } } },
            "content": content,
        } })
    }

    fn page(tabs: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({ "contents": { "twoColumnBrowseResultsRenderer": { "tabs": tabs } } })
    }

    fn lockup(id: &str, kind: &str) -> serde_json::Value {
        serde_json::json!({ "richItemRenderer": { "content": { "lockupViewModel": {
            "contentId": id,
            "contentType": kind,
            "metadata": { "lockupMetadataViewModel": { "title": { "content": "A show" } } },
        } } } })
    }

    #[test]
    fn only_the_podcasts_tab_names_a_channels_shows() {
        let podcast = "LOCKUP_CONTENT_TYPE_PODCAST";
        let shows = podcast_shows(&page(vec![
            tab("/@channel/featured", false, serde_json::json!({})),
            tab(
                "/@channel/podcasts",
                true,
                serde_json::json!([
                    lockup("PLshow", podcast),
                    lockup("PLshow", podcast),
                    lockup("PLother", "LOCKUP_CONTENT_TYPE_PLAYLIST"),
                ]),
            ),
        ]));
        assert_eq!(
            shows,
            Some(vec![PodcastShow {
                id: "PLshow".into(),
                title: "A show".into(),
            }])
        );

        // Without the tab YouTube answers with Home, here featuring somebody
        // else's podcast.
        let home = page(vec![tab(
            "/@channel/featured",
            true,
            lockup("PLfeatured", podcast),
        )]);
        assert_eq!(podcast_shows(&home), Some(Vec::new()));
        // Not a channel page: no answer, rather than "no podcasts".
        assert_eq!(podcast_shows(&serde_json::json!({ "alerts": [] })), None);
    }

    #[test]
    fn a_podcasts_page_names_its_episodes_and_the_next_page() {
        let more = |token: &str| {
            serde_json::json!({ "continuationItemViewModel": { "continuationCommand": {
                "innertubeCommand": { "continuationCommand": { "token": token } },
            } } })
        };
        let item = |id: &str, kind: &str| {
            lockup(id, kind)
                .pointer("/richItemRenderer/content")
                .cloned()
                .unwrap()
        };
        let video = "LOCKUP_CONTENT_TYPE_VIDEO";
        let list = |items: Vec<serde_json::Value>| {
            let sections = serde_json::json!([
                { "itemSectionRenderer": { "contents": items } },
                more("after the list"),
            ]);
            page(vec![tab(
                "/playlist",
                true,
                serde_json::json!({ "sectionListRenderer": { "contents": sections } }),
            )])
        };
        let long = episodes_page(&list(vec![
            item("newest", video),
            item("PLanother", "LOCKUP_CONTENT_TYPE_PLAYLIST"),
            item("older", video),
            more("next"),
        ]));
        assert_eq!(long.episodes, ["newest", "older"]);
        assert_eq!(long.next.as_deref(), Some("next"));

        // A show that fits on one page has nothing more to ask for.
        let short = episodes_page(&list(vec![item("only", video)]));
        assert_eq!(short.episodes, ["only"]);
        assert_eq!(short.next, None);

        let continued = serde_json::json!({ "onResponseReceivedActions": [
            { "appendContinuationItemsAction": { "continuationItems": [item("oldest", video), more("then")] } },
        ] });
        assert_eq!(
            episodes_page(&continued),
            EpisodesPage {
                episodes: vec!["oldest".into()],
                next: Some("then".into()),
            }
        );
    }

    #[test]
    fn a_refresh_keeps_the_episodes_below_the_ones_it_read() {
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(
            merge_episodes(ids(&["new", "b", "a"]), ids(&["b", "a", "oldest"])),
            ids(&["new", "b", "a", "oldest"])
        );
    }

    const CHANNEL: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER_CHANNEL: &str = "UCbbbbbbbbbbbbbbbbbbbbbb";

    fn channel(id: &str) -> Channel {
        Channel {
            id: id.into(),
            subscribed: true,
            ..crate::models::DemoLibrary::demo().channels[0].clone()
        }
    }

    fn video(id: &str, channel_id: &str, published: i64) -> Video {
        Video {
            id: id.into(),
            channel_id: channel_id.into(),
            published_at: format!("{published:020}"),
            ..crate::models::DemoLibrary::demo().videos[0].clone()
        }
    }

    async fn state_with_a_show() -> AppServerState {
        let state = AppServerState::initialize().await.unwrap();
        for id in [CHANNEL, OTHER_CHANNEL] {
            state.upsert_channel(&channel(id)).await.unwrap();
        }
        let show = PodcastShow {
            id: "PLshow".into(),
            title: "A show".into(),
        };
        state
            .store_podcast_show(CHANNEL, &show, vec!["episode".into()])
            .await
            .unwrap();
        state
    }

    #[tokio::test]
    async fn a_channels_other_videos_are_not_episodes() {
        let state = state_with_a_show().await;
        let now = now_seconds();
        let at = |seconds: i64| {
            time::OffsetDateTime::from_unix_timestamp(seconds)
                .unwrap()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap()
        };
        let mut videos = [
            video("episode", CHANNEL, 0),
            video("regular", CHANNEL, 0),
            video("too-new", CHANNEL, 0),
            video("elsewhere", OTHER_CHANNEL, 0),
        ];
        for (video, published) in
            videos
                .iter_mut()
                .zip([now - 9_000, now - 9_000, now + 600, now - 9_000])
        {
            video.published_at = at(published);
        }
        state.overlay_viewer("", &mut videos).await.unwrap();
        assert_eq!(
            videos.map(|video| video.podcast),
            [
                PodcastListing::Episode("PLshow".into()),
                PodcastListing::NotListed,
                PodcastListing::Unknown,
                PodcastListing::Unknown,
            ]
        );
    }

    #[tokio::test]
    async fn a_new_upload_makes_its_channels_list_due() {
        let state = state_with_a_show().await;
        let now = now_seconds();
        let due = |now: i64| {
            let state = state.clone();
            async move {
                let mut due = state.channels_due_for_podcasts(now).await.unwrap();
                due.retain(|id| id == CHANNEL || id == OTHER_CHANNEL);
                due
            }
        };
        for id in [CHANNEL, OTHER_CHANNEL] {
            state
                .db
                .query("UPDATE channel SET podcasts_due_at = $due_at WHERE channel_id = $id")
                .bind(("due_at", now + RECHECK_SHOWS_SECONDS))
                .bind(("id", id))
                .await
                .unwrap()
                .check()
                .unwrap();
        }
        assert!(due(now).await.is_empty());

        // The channel without a show has a new video too, and is left alone.
        for (id, channel_id) in [("one", CHANNEL), ("two", OTHER_CHANNEL)] {
            let video = video(id, channel_id, now + 60);
            state
                .upsert_video(&video, video.published_at.clone())
                .await
                .unwrap();
        }
        assert!(due(now).await.is_empty(), "a premiere is not out yet");
        assert_eq!(due(now + 120).await, [CHANNEL]);
        assert_eq!(due(now + RECHECK_SHOWS_SECONDS).await.len(), 2);
    }
}
