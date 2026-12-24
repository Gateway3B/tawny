use super::*;

impl AppServerState {
    pub async fn comments_page(&self, _video_id: &str, next_page: &str) -> Result<CommentsPage> {
        if next_page.starts_with("local-comments:") {
            let paginator = decode_page::<RustyComment>(next_page, "local-comments")?;
            let page = youtube_call(
                paginator.next(self.youtube.query()),
                "fetch next direct comments page",
            )
            .await?
            .ok_or_else(|| anyhow!("comments are exhausted"))?;
            return Ok(rusty_comments_page(&page));
        }
        Ok(CommentsPage::default())
    }

    pub(crate) async fn fetch_direct_video_details(
        &self,
        video_id: &str,
        fallback_video: Option<Video>,
        fallback_channel: Option<Channel>,
    ) -> Result<VideoDetails> {
        let query = self.youtube.query();
        let (details, player) = tokio::join!(
            youtube_call(
                query.video_details(video_id),
                "extract direct YouTube video details"
            ),
            youtube_call(
                query.player_from_clients(video_id, PLAYER_CLIENTS),
                "extract direct YouTube player"
            ),
        );
        let details = match details {
            Ok(details) => details,
            // The first error is the one worth reporting: when YouTube itself
            // is the trouble, both fail.
            Err(error) => self
                .read_watch_page(video_id, player.as_ref().ok())
                .await
                .map_err(|_| error)?,
        };
        let comments = match youtube_call(
            details.top_comments.clone().next(query),
            "extract direct YouTube comments",
        )
        .await
        {
            Ok(Some(page)) => {
                let page = rusty_comments_page(&page);
                CommentsPage {
                    total: page.total.or(details.top_comments.count),
                    ..page
                }
            }
            Ok(None) => CommentsPage {
                disabled: true,
                remote_available: true,
                ..CommentsPage::default()
            },
            Err(_) => {
                crate::telemetry::diagnostic(crate::telemetry::Diagnostic::MetadataExtractFailed);
                CommentsPage::default()
            }
        };
        Ok(normalize_rusty_video_details(
            video_id,
            details,
            player.ok(),
            comments,
            fallback_video,
            fallback_channel,
        ))
    }

    /// The details of a video whose page rustypipe refuses (`watch_page`).
    async fn read_watch_page(
        &self,
        video_id: &str,
        player: Option<&RustyVideoPlayer>,
    ) -> Result<RustyVideoDetails> {
        let query = self.youtube.query();
        let body = serde_json::json!({
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let response = youtube_call(
            query.raw(ClientType::Desktop, "next", &body),
            "read a YouTube watch page",
        )
        .await?;
        let response = serde_json::from_str(&response).context("read a YouTube watch page")?;
        let mut details = watch_page::watch_page_details(video_id, &response, player)?;
        // The page after the first is in a form rustypipe reads. Without it
        // the video only goes without related ones.
        if let Ok(Some(related)) = youtube_call(
            details.recommended.next(&query),
            "read a video's related videos",
        )
        .await
        {
            details.recommended = related;
        }
        Ok(details)
    }

    pub async fn video_details(&self, owner: &str, video_id: &str) -> Result<VideoDetails> {
        let mut details = self.video_details_for_anyone(owner, video_id).await?;
        // The details are cached for every account; the progress in them is
        // this one's.
        self.overlay_viewer(owner, std::slice::from_mut(&mut details.video))
            .await?;
        self.overlay_viewer(owner, &mut details.related_videos)
            .await?;
        if details.remote_available {
            self.look_up_podcasts(&details.video);
        }
        self.with_owner_follow_state(owner, details).await
    }

    /// The details any account would see. The follow state in them is not
    /// this account's - [`Self::video_details`] sets that.
    pub(crate) async fn video_details_for_anyone(
        &self,
        owner: &str,
        video_id: &str,
    ) -> Result<VideoDetails> {
        if let Some(cached) = self.read_video_details_cache(video_id, true).await? {
            return Ok(self.proxy_captions(cached).await);
        }
        let stale = self.read_video_details_cache(video_id, false).await?;
        let _ = owner;
        let local_video = self
            .videos_by_id("", &[video_id.to_string()])
            .await?
            .into_iter()
            .next();
        let (local_channel, local_related) = match &local_video {
            Some(video) => (
                self.catalog_channel(&video.channel_id).await?,
                // The channel's other uploads stand in for related videos.
                self.catalog_channel_videos(&video.channel_id, 9)
                    .await?
                    .into_iter()
                    .filter(|related| related.id != video_id)
                    .take(8)
                    .collect(),
            ),
            None => (None, Vec::new()),
        };

        if let Ok(mut details) = self
            .fetch_direct_video_details(video_id, local_video.clone(), local_channel.clone())
            .await
        {
            self.keep_finer_dates(std::slice::from_mut(&mut details.video))
                .await?;
            self.keep_finer_dates(&mut details.related_videos).await?;
            if let Some(channel) = &details.channel {
                self.upsert_discovered_channel(channel).await?;
            }
            self.upsert_feed_video(&details.video, video_sort_key(&details.video))
                .await?;
            for related in &details.related_videos {
                self.upsert_feed_video(related, video_sort_key(related))
                    .await?;
            }
            self.write_video_details_cache(&details).await?;
            return Ok(self.proxy_captions(details).await);
        }

        // Direct extraction is the only remote source. When it fails, serve the
        // most recent cached payload, then fall back to whatever the library
        // already knows about the video.
        crate::telemetry::diagnostic(crate::telemetry::Diagnostic::MetadataExtractFailed);
        if let Some(cached) = stale {
            return Ok(self.proxy_captions(cached).await);
        }
        let video = local_video.ok_or_else(|| anyhow!("video is not in the local cache"))?;
        Ok(VideoDetails {
            video,
            channel: local_channel,
            description: String::new(),
            like_count: 0,
            dislike_count: 0,
            captions: Vec::new(),
            chapters: Vec::new(),
            preview_frames: None,
            related_videos: local_related,
            comments: CommentsPage::default(),
            remote_available: false,
        })
    }

    pub(crate) async fn read_video_details_cache(
        &self,
        video_id: &str,
        fresh_only: bool,
    ) -> Result<Option<VideoDetails>> {
        let query = if fresh_only {
            "SELECT payload_json FROM video_detail_cache WHERE video_id = $video_id AND fetched_at > time::now() - 2h LIMIT 1"
        } else {
            "SELECT payload_json FROM video_detail_cache WHERE video_id = $video_id LIMIT 1"
        };
        let cached: Vec<DbVideoDetailCache> = self
            .db
            .query(query)
            .bind(("video_id", video_id.to_string()))
            .await?
            .take(0)?;
        Ok(cached
            .into_iter()
            .next()
            .and_then(|cached| serde_json::from_str::<VideoDetails>(&cached.payload_json).ok())
            // A failed comments request must not be treated as a complete
            // answer for two hours. Keep it only as a stale fallback.
            .filter(|details| {
                !fresh_only || (details.remote_available && details.comments.remote_available)
            }))
    }

    pub(crate) async fn write_video_details_cache(&self, details: &VideoDetails) -> Result<()> {
        self.db
            .query(
                r#"UPSERT type::record('video_detail_cache', $record_key) SET
                    video_id = $video_id,
                    payload_json = $payload_json,
                    fetched_at = time::now()"#,
            )
            .bind(("record_key", details.video.id.clone()))
            .bind(("video_id", details.video.id.clone()))
            .bind(("payload_json", serde_json::to_string(details)?))
            .await?
            .check()?;
        Ok(())
    }

    pub(crate) async fn channel_is_subscribed(&self, channel_id: &str) -> Result<bool> {
        let flags: Vec<DbSubscriptionFlag> = self
            .db
            .query("SELECT subscribed FROM channel WHERE channel_id = $channel_id LIMIT 1")
            .bind(("channel_id", channel_id.to_string()))
            .await?
            .take(0)?;
        Ok(flags
            .first()
            .map(|channel| channel.subscribed)
            .unwrap_or(false))
    }

    pub(crate) async fn search_direct(&self, query: &str, filter: &str) -> Result<SearchResults> {
        if filter == "shorts" {
            return self.search_shorts(query).await;
        }
        let result = youtube_call(
            self.youtube.query().search::<YouTubeItem, _>(query),
            "search YouTube directly",
        )
        .await?;
        let (videos, channels, next_page) = self
            .read_search_pages(result.items, filter, Vec::new())
            .await?;
        Ok(SearchResults {
            query: query.to_string(),
            videos,
            channels,
            suggestion: result.corrected_query,
            remote_available: true,
            next_page,
        })
    }

    /// A search for Shorts, with YouTube's own Shorts type.
    ///
    /// rustypipe's `SearchFilter` has no way to ask for that type, and the
    /// videos a plain or a short-length search lists are not marked as
    /// Shorts, so the first page is asked for directly and read here. Its
    /// continuation goes into a rustypipe paginator, which reads every later
    /// page as it reads any search.
    async fn search_shorts(&self, query: &str) -> Result<SearchResults> {
        let body = serde_json::json!({ "query": query, "params": SHORTS_SEARCH_PARAMS });
        let response = youtube_call(
            self.youtube
                .query()
                .raw(ClientType::Desktop, "search", &body),
            "search YouTube directly for Shorts",
        )
        .await?;
        let response: serde_json::Value =
            serde_json::from_str(&response).context("read the Shorts search")?;
        let first = shorts_search_page(&response);
        for video in &first.videos {
            self.upsert_feed_video(video, video_sort_key(video)).await?;
        }
        let paginator: Paginator<YouTubeItem> = serde_json::from_value(serde_json::json!({
            "count": null,
            "items": [],
            "ctoken": first.continuation,
            "visitor_data": first.visitor_data,
            "endpoint": "search",
        }))
        .context("continue the Shorts search")?;
        let (videos, channels, next_page) = self
            .read_search_pages(paginator, "shorts", first.videos)
            .await?;
        Ok(SearchResults {
            query: query.to_string(),
            videos,
            channels,
            suggestion: None,
            remote_available: true,
            next_page,
        })
    }

    /// The videos and channels pages of search results hold for `filter`,
    /// stored in the catalog, and the token for the page after them.
    ///
    /// A Shorts search reads on while a page kept too few, so that a page
    /// adding nothing never leaves the list's end in view with no more to
    /// load. `videos` are those already read: the first page of a Shorts
    /// search.
    async fn read_search_pages(
        &self,
        mut page: Paginator<YouTubeItem>,
        filter: &str,
        mut videos: Vec<Video>,
    ) -> Result<(Vec<Video>, Vec<Channel>, Option<String>)> {
        const SHORTS_WANTED: usize = 12;
        const SHORTS_PAGES: usize = 3;
        let mut channels = Vec::new();
        let mut read = 0;
        loop {
            read += 1;
            for item in &page.items {
                match item {
                    YouTubeItem::Video(item) if search_wants_video(filter, item.is_short) => {
                        let video = rusty_video_item_to_video(item, None, item.is_short);
                        self.upsert_feed_video(&video, video_sort_key(&video))
                            .await?;
                        push_unique_video(&mut videos, video);
                    }
                    YouTubeItem::Channel(item) if search_wants_channels(filter) => {
                        let mut channel = rusty_channel_item_to_channel(item);
                        channel.subscribed = self.channel_is_subscribed(&channel.id).await?;
                        self.upsert_discovered_channel(&channel).await?;
                        push_unique_channel(&mut channels, channel);
                    }
                    _ => {}
                }
            }
            if filter != "shorts"
                || videos.len() >= SHORTS_WANTED
                || read >= SHORTS_PAGES
                || page.is_exhausted()
            {
                break;
            }
            match youtube_call(
                page.next(self.youtube.query()),
                "fetch next direct YouTube search page",
            )
            .await?
            {
                Some(next) => page = next,
                None => break,
            }
        }
        Ok((videos, channels, encode_page("local-search", &page)))
    }

    pub(crate) async fn classify_rss_videos(
        &self,
        channel: &Channel,
        items: Vec<RustyChannelRssVideo>,
    ) -> Vec<(Video, String)> {
        use futures_util::{StreamExt, stream};

        stream::iter(items.into_iter().map(|item| async move {
            let video = Video {
                id: item.id,
                title: item.name,
                channel_id: channel.id.clone(),
                channel_name: channel.name.clone(),
                thumbnail_url: item.thumbnail.url,
                published_at: item.publish_date.to_string(),
                duration_seconds: 0,
                view_count: compact_count(item.view_count as i64, " views"),
                progress_seconds: 0,
                watched: false,
                is_live: false,
                is_short: false,
                audio_only: false,
                channel_avatar_url: None,
                podcast: Default::default(),
            };
            let video = self.enrich_video_player(video).await;
            let published = video.published_at.clone();
            (video, published)
        }))
        .buffer_unordered(4)
        .collect()
        .await
    }

    pub(crate) async fn enrich_video_player(&self, mut video: Video) -> Video {
        let Ok(player) = youtube_call(
            self.youtube
                .query()
                .player_from_clients(&video.id, PLAYER_CLIENTS),
            "enrich YouTube upload",
        )
        .await
        else {
            return video;
        };
        let vertical = player
            .video_streams
            .iter()
            .chain(player.video_only_streams.iter())
            .any(|stream| stream.height > stream.width);
        video.duration_seconds = player.details.duration as u64;
        video.is_live = player.details.is_live;
        video.is_short = !video.is_live
            && video.duration_seconds > 0
            && video.duration_seconds <= 180
            && vertical;
        if let Some(title) = player.details.name.filter(|title| !title.trim().is_empty()) {
            video.title = title;
        }
        if let Some(thumbnail) = best_thumbnail(&player.details.thumbnail) {
            video.thumbnail_url = thumbnail;
        }
        if let Some(views) = player.details.view_count {
            video.view_count = compact_count(views as i64, " views");
        }
        video
    }

    /// The channel id behind a link that names a channel only by `@handle`
    /// or a vanity path, which YouTube has to be asked about.
    pub async fn resolve_channel_url(&self, url: &str) -> Result<String> {
        match youtube_call(
            self.youtube.query().resolve_url(url, false),
            "resolve a channel link",
        )
        .await?
        {
            rustypipe::model::UrlTarget::Channel { id } => Ok(id),
            _ => Err(anyhow!("the link is not a channel")),
        }
    }

    pub async fn channel_details(
        &self,
        owner: &str,
        channel_id: &str,
        order: &str,
    ) -> Result<ChannelDetails> {
        let mut details = self
            .channel_details_unviewed(owner, channel_id, order)
            .await?;
        for page in [&mut details.videos, &mut details.shorts, &mut details.live] {
            self.overlay_viewer(owner, &mut page.videos).await?;
        }
        Ok(details)
    }

    /// [`Self::channel_details`] before this viewer's progress is applied.
    pub(crate) async fn channel_details_unviewed(
        &self,
        owner: &str,
        channel_id: &str,
        order: &str,
    ) -> Result<ChannelDetails> {
        // Only the header waits on YouTube here. Each tab's uploads come from
        // a yt-dlp listing, which takes seconds, so the page asks for those
        // itself (the visible tab first) unless one is already cached.
        let query = self.youtube.query();
        let (videos_result, info_result, catalog) = tokio::join!(
            youtube_call(query.channel_videos(channel_id), "extract channel videos"),
            youtube_call(
                query.channel_info(channel_id),
                "extract channel subscriber metadata"
            ),
            self.catalog_channel_videos(channel_id, 200),
        );
        if let Ok(videos_channel) = videos_result {
            // This account's follow, not the instance's - see `user_follows`.
            let follow = self.user_follows(owner, channel_id).await?;
            let mut channel = rusty_channel_to_channel(
                &videos_channel,
                follow.is_some_and(|(subscribed, _)| subscribed),
            );
            // The header parser uses metadata positions and can mistake the
            // upload count for subscribers. About exposes a named field.
            if let Ok(info) = &info_result {
                channel.subscriber_count = info
                    .subscriber_count
                    .map(|count| compact_count(count as i64, ""))
                    .unwrap_or_default();
            } else if let Some(cached) = self.catalog_channel(channel_id).await? {
                channel.merge_metadata_from(&cached);
            }
            if let Some((_, content)) = follow {
                channel.subscription_content = content;
            }
            self.upsert_discovered_channel(&channel).await?;
            if let Ok(info) = info_result {
                self.store_subscriber_count(channel_id, info.subscriber_count)
                    .await?;
            }
            // Until a tab's listing arrives it shows what is at hand: the
            // header's own Videos page, or what the catalog has of the rest.
            let rusty_videos = rusty_page(
                channel_id,
                ChannelMediaTab::Videos,
                &videos_channel.content,
                &channel.name,
            )
            .videos
            .into_iter()
            .filter(|video| !video.is_short)
            .collect::<Vec<_>>();
            let catalog = catalog.unwrap_or_default();
            let mut pages = Vec::with_capacity(3);
            for tab in [
                ChannelMediaTab::Videos,
                ChannelMediaTab::Shorts,
                ChannelMediaTab::Live,
            ] {
                if let Some(listed) = self
                    .cached_channel_uploads_page(channel_id, tab, order)
                    .await
                {
                    pages.push(listed);
                    continue;
                }
                let placeholder = match tab {
                    ChannelMediaTab::Videos if !rusty_videos.is_empty() => rusty_videos.clone(),
                    _ => catalog
                        .iter()
                        .filter(|video| channel_media_tab_of(video) == tab)
                        .take(CHANNEL_PAGE_SIZE)
                        .cloned()
                        .collect(),
                };
                pages.push(ChannelMediaPage {
                    channel_id: channel_id.into(),
                    tab,
                    videos: placeholder,
                    next_page: Some(crate::models::channel_first_page_token(
                        channel_upload_order(order),
                    )),
                    source: "Direct YouTube".into(),
                });
            }
            let live = pages.pop().expect("three tabs");
            let shorts = pages.pop().expect("three tabs");
            let videos = pages.pop().expect("three tabs");
            return Ok(ChannelDetails {
                channel,
                videos,
                shorts,
                live,
                remote_available: true,
            });
        }

        let mut channel = self
            .catalog_channel(channel_id)
            .await?
            .ok_or_else(|| anyhow!("channel is unavailable"))?;
        let (subscribed, content) = self
            .user_follows(owner, channel_id)
            .await?
            .unwrap_or((false, channel.subscription_content));
        channel.subscribed = subscribed;
        channel.subscription_content = content;
        let mut videos = Vec::new();
        let mut shorts = Vec::new();
        let mut live = Vec::new();
        for video in self.catalog_channel_videos(channel_id, 200).await? {
            if video.is_short {
                shorts.push(video);
            } else if video.is_live {
                live.push(video);
            } else {
                videos.push(video);
            }
        }
        Ok(ChannelDetails {
            channel,
            videos: ChannelMediaPage {
                channel_id: channel_id.into(),
                tab: ChannelMediaTab::Videos,
                videos,
                next_page: None,
                source: "Cache".into(),
            },
            shorts: ChannelMediaPage {
                channel_id: channel_id.into(),
                tab: ChannelMediaTab::Shorts,
                videos: shorts,
                next_page: None,
                source: "Cache".into(),
            },
            live: ChannelMediaPage {
                channel_id: channel_id.into(),
                tab: ChannelMediaTab::Live,
                videos: live,
                next_page: None,
                source: "Cache".into(),
            },
            remote_available: false,
        })
    }

    /// A page of a channel's uploads.
    ///
    /// Pure catalog data - the rows here are the same for everyone. The owner
    /// is taken so the endpoint still refuses an unauthenticated caller, and is
    /// otherwise unused: watched state reaches these cards from the client's
    /// own library, which is already scoped to the account.
    pub async fn channel_media_page(
        &self,
        _owner: &str,
        channel_id: &str,
        tab: ChannelMediaTab,
        next_page: &str,
    ) -> Result<ChannelMediaPage> {
        if let Some(token) = next_page.strip_prefix("ytdlp-channel:") {
            let (order, offset) = token
                .split_once(':')
                .ok_or_else(|| anyhow!("invalid channel continuation"))?;
            let offset = offset.parse::<usize>()?;
            let name = self
                .catalog_channel(channel_id)
                .await?
                .map(|channel| channel.name)
                .unwrap_or_default();
            let page = match self
                .channel_uploads_page(channel_id, &name, tab, order, offset)
                .await
            {
                Ok(page) => page,
                // A channel with no Shorts or Live tab fails here at once.
                // That is an answer, not an error: the tab keeps what the
                // catalog has of it, and the page stops asking.
                Err(_) if offset == 0 => {
                    return Ok(ChannelMediaPage {
                        channel_id: channel_id.into(),
                        tab,
                        videos: self
                            .catalog_channel_videos(channel_id, 200)
                            .await?
                            .into_iter()
                            .filter(|video| channel_media_tab_of(video) == tab)
                            .take(CHANNEL_PAGE_SIZE)
                            .collect(),
                        next_page: None,
                        source: "Cache".into(),
                    });
                }
                Err(error) => return Err(error),
            };
            for video in &page.videos {
                self.upsert_feed_video(video, video_sort_key(video)).await?;
            }
            return Ok(page);
        }
        if next_page.starts_with("local-channel:") {
            let paginator = decode_page::<RustyVideoItem>(next_page, "local-channel")?;
            let page = youtube_call(
                paginator.next(self.youtube.query()),
                "fetch next direct channel page",
            )
            .await?
            .ok_or_else(|| anyhow!("channel page is exhausted"))?;
            let channel_name = self
                .catalog_channel(channel_id)
                .await?
                .map(|channel| channel.name)
                .unwrap_or_else(|| "YouTube channel".into());
            let result = rusty_page(channel_id, tab, &page, &channel_name);
            for video in &result.videos {
                self.upsert_feed_video(video, video_sort_key(video)).await?;
            }
            return Ok(result);
        }
        Err(anyhow!("invalid channel continuation"))
    }

    async fn channel_uploads_page(
        &self,
        channel_id: &str,
        name: &str,
        tab: ChannelMediaTab,
        order: &str,
        offset: usize,
    ) -> Result<ChannelMediaPage> {
        let listed = CHANNEL_UPLOADS
            .try_get_with(
                (channel_id.into(), channel_tab_key(tab).into()),
                self.ytdlp_channel_uploads(channel_id, name, tab),
            )
            .await
            .map_err(|error| anyhow!("{error}"));
        let uploads = match listed {
            Ok(uploads) => uploads,
            // The listing can fail on the Shorts tab where yt-dlp's Shorts
            // extractor still reads it.
            Err(error) if tab == ChannelMediaTab::Shorts && offset == 0 => {
                let shorts = self.ytdlp_channel_shorts(channel_id, name).await;
                if shorts.is_empty() {
                    return Err(error);
                }
                shorts
            }
            Err(error) => return Err(error),
        };
        Ok(channel_uploads_slice(
            channel_id, tab, uploads, order, offset,
        ))
    }

    /// The first page of a tab when its listing is already cached, without
    /// asking yt-dlp.
    async fn cached_channel_uploads_page(
        &self,
        channel_id: &str,
        tab: ChannelMediaTab,
        order: &str,
    ) -> Option<ChannelMediaPage> {
        let uploads = CHANNEL_UPLOADS
            .get(&(channel_id.to_string(), channel_tab_key(tab).to_string()))
            .await?;
        Some(channel_uploads_slice(channel_id, tab, uploads, order, 0))
    }

    pub async fn search_catalog(
        &self,
        owner: &str,
        query: &str,
        filter: &str,
    ) -> Result<SearchResults> {
        let results = self.search_catalog_for_anyone(owner, query, filter).await?;
        self.with_owner_follows_in_search(owner, results).await
    }

    /// Search as any account would see it; the follow state in it is set by
    /// [`Self::search_catalog`].
    pub(crate) async fn search_catalog_for_anyone(
        &self,
        owner: &str,
        query: &str,
        filter: &str,
    ) -> Result<SearchResults> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResults {
                query: String::new(),
                videos: Vec::new(),
                channels: Vec::new(),
                suggestion: None,
                remote_available: true,
                next_page: None,
            });
        }
        let filter = match filter {
            "videos" | "shorts" | "channels" | "playlists" => filter,
            _ => "all",
        };
        let cache_key = (query.to_lowercase(), filter.to_string());
        // Identical searches share one upstream request, and searches take
        // turns: type-ahead bursts and several clients never reach YouTube at
        // once.
        let searched = SEARCHES
            .try_get_with(cache_key, async {
                let _turn = self.search_lock.lock().await;
                self.search_direct(query, filter).await
            })
            .await;
        match searched {
            Ok(result) => Ok(result),
            // Never into the shared cache: this searches the catalog for the
            // asking account, with its own progress.
            Err(_) => self.search_cached(owner, query, filter).await,
        }
    }

    pub async fn search_page(
        &self,
        owner: &str,
        query_text: &str,
        filter: &str,
        next_page: &str,
    ) -> Result<SearchResults> {
        let results = self
            .search_page_for_anyone(query_text, filter, next_page)
            .await?;
        self.with_owner_follows_in_search(owner, results).await
    }

    pub(crate) async fn search_page_for_anyone(
        &self,
        query_text: &str,
        filter: &str,
        next_page: &str,
    ) -> Result<SearchResults> {
        let paginator = decode_page::<YouTubeItem>(next_page, "local-search")?;
        let page = youtube_call(
            paginator.next(self.youtube.query()),
            "fetch next direct YouTube search page",
        )
        .await?
        .ok_or_else(|| anyhow!("search results are exhausted"))?;
        let (videos, channels, next_page) =
            self.read_search_pages(page, filter, Vec::new()).await?;
        Ok(SearchResults {
            query: query_text.to_string(),
            videos,
            channels,
            suggestion: None,
            remote_available: true,
            next_page,
        })
    }

    /// Search what the catalog already holds, for when YouTube cannot be
    /// reached. Matched in the database and capped, never by loading it all.
    pub(crate) async fn search_cached(
        &self,
        owner: &str,
        query: &str,
        filter: &str,
    ) -> Result<SearchResults> {
        const LIMIT: i64 = 60;
        let needle = query.to_lowercase();
        let mut videos = if !search_wants_video(filter, true) && !search_wants_video(filter, false)
        {
            Vec::new()
        } else {
            let kind = match filter {
                "videos" => " AND is_short = false",
                "shorts" => " AND is_short = true",
                _ => "",
            };
            let rows: Vec<DbVideo> = self
                .db
                .query(format!(
                    "SELECT {} FROM video WHERE (string::contains(string::lowercase(title), $needle) OR string::contains(string::lowercase(channel_name), $needle)){kind} ORDER BY published_sort DESC LIMIT $limit",
                    viewer::VIDEO_COLUMNS
                ))
                .bind(("needle", needle.clone()))
                .bind(("limit", LIMIT))
                .await?
                .check()?
                .take(0)?;
            rows.into_iter().map(Video::from).collect::<Vec<_>>()
        };
        self.overlay_viewer(owner, &mut videos).await?;
        let channels = if !search_wants_channels(filter) {
            Vec::new()
        } else {
            let rows: Vec<DbChannel> = self
                .db
                .query(format!(
                    "SELECT {} FROM channel WHERE string::contains(string::lowercase(name), $needle) OR string::contains(string::lowercase(handle), $needle) LIMIT $limit",
                    viewer::CHANNEL_COLUMNS
                ))
                .bind(("needle", needle))
                .bind(("limit", LIMIT))
                .await?
                .check()?
                .take(0)?;
            rows.into_iter().map(Channel::from).collect()
        };
        Ok(SearchResults {
            query: query.to_string(),
            videos,
            channels,
            suggestion: None,
            remote_available: false,
            next_page: None,
        })
    }
}

/// Whether a search with `filter` lists a video, a Short when `is_short`.
fn search_wants_video(filter: &str, is_short: bool) -> bool {
    match filter {
        "channels" => false,
        "videos" => !is_short,
        "shorts" => is_short,
        _ => true,
    }
}

/// Whether a search with `filter` lists channels.
fn search_wants_channels(filter: &str) -> bool {
    !matches!(filter, "videos" | "shorts")
}

/// YouTube's "Type: Shorts" search filter, as its own search page sends it.
const SHORTS_SEARCH_PARAMS: &str = "EgIQCQ%3D%3D";

/// The first page of a Shorts search, as read from YouTube's answer.
#[derive(Debug, Default)]
struct ShortsSearchPage {
    videos: Vec<Video>,
    continuation: Option<String>,
    visitor_data: Option<String>,
}

fn shorts_search_page(response: &serde_json::Value) -> ShortsSearchPage {
    let text = |value: &serde_json::Value, path: &str| {
        value
            .pointer(&format!("{path}/simpleText"))
            .or_else(|| value.pointer(&format!("{path}/runs/0/text")))
            .and_then(|text| text.as_str())
            .map(str::to_string)
    };
    let mut page = ShortsSearchPage {
        visitor_data: response
            .pointer("/responseContext/visitorData")
            .and_then(|value| value.as_str())
            .map(str::to_string),
        ..ShortsSearchPage::default()
    };
    let sections = response
        .pointer(
            "/contents/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents",
        )
        .and_then(|value| value.as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    for section in sections {
        if let Some(token) = section
            .pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token")
            .and_then(|value| value.as_str())
        {
            page.continuation = Some(token.to_string());
        }
        let items = section
            .pointer("/itemSectionRenderer/contents")
            .and_then(|value| value.as_array())
            .map(Vec::as_slice)
            .unwrap_or_default();
        for renderer in items.iter().filter_map(|item| item.get("videoRenderer")) {
            let Some(id) = renderer.get("videoId").and_then(|value| value.as_str()) else {
                continue;
            };
            let channel_id = renderer
                .pointer("/ownerText/runs/0/navigationEndpoint/browseEndpoint/browseId")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| fallback_channel_id("Unknown channel"));
            let views = text(renderer, "/viewCountText")
                .map(|label| {
                    label
                        .chars()
                        .filter(char::is_ascii_digit)
                        .collect::<String>()
                })
                .and_then(|digits| digits.parse::<i64>().ok());
            let duration_seconds = text(renderer, "/lengthText")
                .map(|label| {
                    label
                        .split(':')
                        .filter_map(|part| part.trim().parse::<u64>().ok())
                        .fold(0, |total, part| total * 60 + part)
                })
                .unwrap_or_default();
            let thumbnail_url = renderer
                .pointer("/thumbnail/thumbnails")
                .and_then(|value| value.as_array())
                .and_then(|thumbnails| thumbnails.last())
                .and_then(|thumbnail| thumbnail.get("url"))
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
            let video = Video {
                id: id.to_string(),
                title: text(renderer, "/title").unwrap_or_default(),
                channel_id,
                channel_name: text(renderer, "/ownerText").unwrap_or_default(),
                thumbnail_url,
                published_at: text(renderer, "/publishedTimeText")
                    .unwrap_or_else(|| "From YouTube".into()),
                duration_seconds,
                view_count: views
                    .map(|count| compact_count(count, " views"))
                    .unwrap_or_default(),
                progress_seconds: 0,
                watched: false,
                is_live: false,
                is_short: true,
                audio_only: false,
                channel_avatar_url: None,
                podcast: Default::default(),
            };
            push_unique_video(&mut page.videos, video);
        }
    }
    page
}

/// Uploads on a page of a channel tab.
const CHANNEL_PAGE_SIZE: usize = 30;

/// Each channel tab's yt-dlp listing, kept long enough that reopening a
/// channel or paging through it does not list it again.
static CHANNEL_UPLOADS: ServerCache<(String, String), Vec<Video>> =
    ServerCache::new(Duration::from_secs(600), 32);

fn channel_tab_key(tab: ChannelMediaTab) -> &'static str {
    match tab {
        ChannelMediaTab::Videos => "videos",
        ChannelMediaTab::Shorts => "shorts",
        ChannelMediaTab::Live => "live",
    }
}

fn channel_media_tab_of(video: &Video) -> ChannelMediaTab {
    if video.is_short {
        ChannelMediaTab::Shorts
    } else if video.is_live {
        ChannelMediaTab::Live
    } else {
        ChannelMediaTab::Videos
    }
}

fn channel_upload_order(order: &str) -> &str {
    match order {
        "oldest" | "popular" | "unpopular" => order,
        _ => "newest",
    }
}

fn channel_uploads_slice(
    channel_id: &str,
    tab: ChannelMediaTab,
    mut uploads: Vec<Video>,
    order: &str,
    offset: usize,
) -> ChannelMediaPage {
    let order = channel_upload_order(order);
    sort_channel_uploads(&mut uploads, order);
    let next_offset = offset.saturating_add(CHANNEL_PAGE_SIZE);
    ChannelMediaPage {
        channel_id: channel_id.into(),
        tab,
        videos: uploads
            .iter()
            .skip(offset)
            .take(CHANNEL_PAGE_SIZE)
            .cloned()
            .collect(),
        next_page: (next_offset < uploads.len())
            .then(|| format!("ytdlp-channel:{order}:{next_offset}")),
        source: "Direct YouTube · yt-dlp".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn incomplete_video_details_remain_stale_until_comments_recover() {
        let state = AppServerState::initialize().await.unwrap();
        let mut details = VideoDetails {
            video: crate::models::DemoLibrary::demo().videos[0].clone(),
            channel: None,
            description: String::new(),
            like_count: 0,
            dislike_count: 0,
            captions: Vec::new(),
            chapters: Vec::new(),
            preview_frames: None,
            related_videos: Vec::new(),
            comments: CommentsPage::default(),
            remote_available: false,
        };
        for remote_available in [false, true] {
            details.remote_available = remote_available;
            state.write_video_details_cache(&details).await.unwrap();
            assert!(
                state
                    .read_video_details_cache(&details.video.id, true)
                    .await
                    .unwrap()
                    .is_none(),
                "an incomplete response would prevent the next request from retrying"
            );
            assert_eq!(
                state
                    .read_video_details_cache(&details.video.id, false)
                    .await
                    .unwrap(),
                Some(details.clone()),
                "partial metadata must remain available offline"
            );
        }

        // Disabled comments are a successful response, not a retryable error.
        details.comments.remote_available = true;
        details.comments.disabled = true;
        state.write_video_details_cache(&details).await.unwrap();
        assert_eq!(
            state
                .read_video_details_cache(&details.video.id, true)
                .await
                .unwrap(),
            Some(details)
        );
    }
}

#[cfg(test)]
mod shorts_search_tests {
    use super::*;

    #[test]
    fn reads_the_shorts_and_continuation_of_a_shorts_search() {
        let response = serde_json::json!({
            "responseContext": { "visitorData": "visitor" },
            "contents": { "twoColumnSearchResultsRenderer": { "primaryContents": {
                "sectionListRenderer": { "contents": [
                    { "itemSectionRenderer": { "contents": [
                        { "videoRenderer": {
                            "videoId": "K1hX54cdhA8",
                            "title": { "runs": [{ "text": "Guess the Weight?" }] },
                            "ownerText": { "runs": [{
                                "text": "MrBeast",
                                "navigationEndpoint": { "browseEndpoint": {
                                    "browseId": "UCX6OQ3DkcsbYNE6H8uQQuVA"
                                } }
                            }] },
                            "lengthText": { "simpleText": "1:02" },
                            "viewCountText": { "simpleText": "87,654,321 views" },
                            "publishedTimeText": { "simpleText": "2 weeks ago" },
                            "thumbnail": { "thumbnails": [
                                { "url": "https://i.ytimg.com/small.jpg" },
                                { "url": "https://i.ytimg.com/large.jpg" }
                            ] }
                        } },
                        { "shelfRenderer": {} }
                    ] } },
                    { "continuationItemRenderer": { "continuationEndpoint": {
                        "continuationCommand": { "token": "next" }
                    } } }
                ] }
            } } }
        });
        let page = shorts_search_page(&response);
        assert_eq!(page.continuation.as_deref(), Some("next"));
        assert_eq!(page.visitor_data.as_deref(), Some("visitor"));
        assert_eq!(page.videos.len(), 1);
        let short = &page.videos[0];
        assert_eq!(short.id, "K1hX54cdhA8");
        assert_eq!(short.title, "Guess the Weight?");
        assert_eq!(short.channel_id, "UCX6OQ3DkcsbYNE6H8uQQuVA");
        assert_eq!(short.channel_name, "MrBeast");
        assert_eq!(short.duration_seconds, 62);
        assert_eq!(short.thumbnail_url, "https://i.ytimg.com/large.jpg");
        assert!(short.is_short);
        assert!(!short.view_count.is_empty());
    }

    #[test]
    fn a_search_lists_by_its_filter() {
        assert!(search_wants_video("shorts", true));
        assert!(!search_wants_video("shorts", false));
        assert!(search_wants_video("videos", false));
        assert!(!search_wants_video("videos", true));
        assert!(search_wants_video("all", true));
        assert!(!search_wants_video("channels", false));
        assert!(search_wants_channels("all"));
        assert!(!search_wants_channels("shorts"));
    }
}
