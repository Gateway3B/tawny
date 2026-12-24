//! Which videos are podcasts, to play them as audio.
//!
//! Where a channel lists its podcasts on YouTube, that list decides
//! ([`PodcastListing`], filled in by `src/server/podcasts.rs`). A channel that
//! lists none leaves a guess from the title and length, which prefers missing
//! a podcast to taking the picture from a video. The channel's name alone never
//! decides: plenty of channels post podcasts among other things.
//!
//! Decided from what a card already knows, before the stream is attached:
//! switching to audio later would load the video a second time.
use super::*;

/// What a video's channel says about it being a podcast.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, SurrealValue)]
pub enum PodcastListing {
    /// Its channel lists no podcasts, or has not been asked, or was asked
    /// before this video came out. Left to the guess.
    #[default]
    Unknown,
    /// Its channel lists its podcasts, and this is not one of them.
    NotListed,
    /// An episode of the show with this playlist id.
    Episode(String),
}

/// Shorter than this is a clip, whatever it is a clip of.
const PODCAST_MIN_SECONDS: u64 = 15 * 60;
/// How long a title that never says "podcast" has to be to count.
const UNNAMED_PODCAST_MIN_SECONDS: u64 = 40 * 60;

/// Words that turn a numbered episode into people talking, rather than a
/// series, a course or a game being played.
const TALK_WORDS: [&str; 11] = [
    "podcast",
    "show",
    "talk",
    "talks",
    "radio",
    "interview",
    "interviews",
    "conversation",
    "conversations",
    "experience",
    "chat",
];

/// A title with "podcast" and one of these is about making one.
const MAKING_ONE_WORDS: [&str; 10] = [
    "how",
    "start",
    "setup",
    "studio",
    "mic",
    "microphone",
    "microphones",
    "editing",
    "equipment",
    "gear",
];

/// The words of `text` in lower case, with the `#` of a number kept on it.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|letter: char| !letter.is_alphanumeric() && letter != '#')
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|letter| letter.is_ascii_digit())
}

/// "#2600", "Ep. 12", "Episode 12", "EP12" or "E12".
fn has_episode_number(title: &[String]) -> bool {
    let joined = title.iter().any(|word| {
        ["#", "ep", "e"]
            .iter()
            .any(|mark| word.strip_prefix(mark).is_some_and(is_number))
    });
    joined
        || title.windows(2).any(|pair| {
            matches!(pair[0].as_str(), "ep" | "episode") && is_number(pair[1].trim_matches('#'))
        })
}

fn has_any(words: &[String], wanted: &[&str]) -> bool {
    words.iter().any(|word| wanted.contains(&word.as_str()))
}

impl Video {
    /// Whether this is long enough to be an episode of something. A length not
    /// known yet reads as zero, and is not.
    pub fn is_long_form(&self) -> bool {
        !self.is_live && !self.is_short && self.duration_seconds >= PODCAST_MIN_SECONDS
    }

    /// The guess, for a channel that lists no podcasts.
    pub fn looks_like_podcast(&self) -> bool {
        if !self.is_long_form() {
            return false;
        }
        const NAMES: [&str; 2] = ["podcast", "podcasts"];
        let channel = words(&self.channel_name);
        let title = words(&self.title);
        if has_any(&title, &NAMES) {
            return !has_any(&title, &MAKING_ONE_WORDS);
        }
        if self.duration_seconds < UNNAMED_PODCAST_MIN_SECONDS {
            return false;
        }
        has_any(&title, &["interview", "interviews"])
            || (has_episode_number(&title)
                && (has_any(&title, &TALK_WORDS) || has_any(&channel, &TALK_WORDS)))
    }
}

impl AppSettings {
    /// Whether this video opens as audio because it is a podcast. What the
    /// viewer last said about the show goes first, or about the video itself
    /// where there is no show to go by.
    pub fn plays_as_podcast(&self, video: &Video) -> bool {
        if !self.podcasts_as_audio || video.is_live || video.is_short {
            return false;
        }
        let said = |id: &str| self.podcast_answers.get(id).copied();
        match &video.podcast {
            PodcastListing::Episode(show) => said(show).unwrap_or(true),
            PodcastListing::NotListed => false,
            PodcastListing::Unknown => {
                said(&video.id).unwrap_or_else(|| video.looks_like_podcast())
            }
        }
    }

    /// Remember the viewer switching this video to audio, or back to its
    /// picture. An episode answers for its show. A wrong guess answers for that
    /// video alone, and any other video keeps the choice in its own
    /// `audio_only`, so neither needs remembering here.
    pub fn learn_podcast(&mut self, video: &Video, audio_only: bool) {
        if !self.podcasts_as_audio {
            return;
        }
        match &video.podcast {
            PodcastListing::Episode(show) => {
                self.podcast_answers.insert(show.clone(), audio_only);
            }
            PodcastListing::Unknown if !audio_only && video.looks_like_podcast() => {
                self.podcast_answers.insert(video.id.clone(), false);
            }
            PodcastListing::Unknown => {
                self.podcast_answers.remove(&video.id);
            }
            PodcastListing::NotListed => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(channel: &str, minutes: u64, title: &str) -> Video {
        Video {
            id: "video".to_string(),
            title: title.to_string(),
            channel_id: channel.to_string(),
            channel_name: channel.to_string(),
            thumbnail_url: String::new(),
            published_at: String::new(),
            duration_seconds: minutes * 60,
            view_count: String::new(),
            progress_seconds: 0,
            watched: false,
            is_live: false,
            is_short: false,
            audio_only: false,
            channel_avatar_url: None,
            podcast: PodcastListing::Unknown,
        }
    }

    // Titles as YouTube listed them in December 2026.
    #[test]
    fn podcasts_are_recognized_by_name_or_by_numbered_talk() {
        for (channel, minutes, title) in [
            (
                "Lex Fridman",
                220,
                "Threat of Superintelligent AI and the Future of Human Civilization | Lex Fridman Podcast #506",
            ),
            ("The Foo Podcast", 65, "#41 A Guest With Opinions"),
            (
                "PowerfulJRE",
                167,
                "Joe Rogan Experience #2600 - Matt McCusker",
            ),
            ("PowerfulJRE", 189, "JRE MMA Show #191 - Protect Ya Neck"),
        ] {
            assert!(
                video(channel, minutes, title).looks_like_podcast(),
                "{title}"
            );
        }
    }

    #[test]
    fn long_videos_worth_looking_at_keep_their_picture() {
        for (channel, minutes, title) in [
            (
                "Critical Role",
                237,
                "Hidden Dangers | Critical Role | Campaign 4, Episode 46",
            ),
            (
                "MIT OpenCourseWare",
                46,
                "Lecture 4: Cryptographic Commitments and Digital Signatures",
            ),
            (
                "Northernlion",
                69,
                "Who needs attacks? (Slay the Spire 2 Multiplayer)",
            ),
            (
                "Veritasium",
                66,
                "I finally saw quantum physics with my own eyes...",
            ),
            (
                "Lofi Girl",
                480,
                "a rainy night 🌧️ lofi rain for deep focus",
            ),
            // The channel's name alone says nothing about one video.
            (
                "H3 Podcast",
                34,
                "We went camping, but I had other plans...",
            ),
            ("Some Channel", 45, "How to Start a Podcast in 2026"),
            ("Some Channel", 50, "My Podcast Studio Tour"),
        ] {
            assert!(
                !video(channel, minutes, title).looks_like_podcast(),
                "{title}"
            );
        }
    }

    #[test]
    fn clips_shorts_and_live_streams_are_never_podcasts() {
        let title = "Something | Lex Fridman Podcast #506";
        assert!(!video("Lex Fridman", 9, title).looks_like_podcast());
        let unknown_length = video("Lex Fridman", 0, title);
        assert!(!unknown_length.looks_like_podcast());
        let episode = video("Lex Fridman", 60, title);
        assert!(episode.looks_like_podcast());
        assert!(
            !Video {
                is_live: true,
                ..episode.clone()
            }
            .looks_like_podcast()
        );
        assert!(
            !Video {
                is_short: true,
                ..episode
            }
            .looks_like_podcast()
        );
    }

    fn listed(podcast: PodcastListing, video: Video) -> Video {
        Video { podcast, ..video }
    }

    #[test]
    fn a_channels_own_list_goes_before_the_guess() {
        let settings = AppSettings {
            podcasts_as_audio: true,
            ..AppSettings::default()
        };
        let show = || PodcastListing::Episode("PLshow".to_string());
        let psychedelics = video("Andrew Huberman", 157, "How Psychedelics Change Your Brain");
        assert!(!settings.plays_as_podcast(&psychedelics));
        assert!(settings.plays_as_podcast(&listed(show(), psychedelics.clone())));
        assert!(!AppSettings::default().plays_as_podcast(&listed(show(), psychedelics)));

        // One channel, both kinds of video.
        let regular = video("Linus Tech Tips", 25, "Our Podcast Set Got an Upgrade");
        assert!(settings.plays_as_podcast(&regular), "the guess is fooled");
        assert!(!settings.plays_as_podcast(&listed(PodcastListing::NotListed, regular)));
    }

    #[test]
    fn an_answer_covers_its_show_and_no_other_video_of_the_channel() {
        let episode = |show: &str| {
            listed(
                PodcastListing::Episode(show.to_string()),
                video("Critical Role", 237, "Hidden Dangers"),
            )
        };
        let mut settings = AppSettings {
            podcasts_as_audio: true,
            ..AppSettings::default()
        };
        settings.learn_podcast(&episode("PLcampaign"), false);
        assert!(!settings.plays_as_podcast(&episode("PLcampaign")));
        assert!(settings.plays_as_podcast(&episode("PLradio")));
        settings.learn_podcast(&episode("PLcampaign"), true);
        assert!(settings.plays_as_podcast(&episode("PLcampaign")));
    }

    #[test]
    fn a_wrong_guess_is_corrected_for_that_video() {
        let guessed = video("Some Channel", 60, "Our Podcast Trailer Explained");
        let another = Video {
            id: "another".to_string(),
            ..guessed.clone()
        };
        let mut settings = AppSettings {
            podcasts_as_audio: true,
            ..AppSettings::default()
        };
        settings.learn_podcast(&guessed, false);
        assert!(!settings.plays_as_podcast(&guessed));
        assert!(settings.plays_as_podcast(&another));

        // Listening to one long video says nothing about the rest, and is kept
        // with the video itself.
        let plain = video("Some Channel", 60, "A Long Video");
        settings.learn_podcast(&plain, true);
        assert!(!settings.plays_as_podcast(&plain));
    }
}
