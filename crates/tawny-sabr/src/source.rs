//! What a video's extraction says about its SABR stream: the JSON the yt-dlp
//! plugin adds to the dump (docker/extractor/yt_dlp_plugins), which keeps
//! YouTube's own names and its numbers written as strings.

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    /// The yt-dlp client that was offered it, for logs.
    #[serde(default)]
    pub client: String,
    pub url: String,
    pub ustreamer_config: String,
    #[serde(default)]
    pub po_token: Option<String>,
    pub client_info: Client,
    #[serde(default)]
    pub is_live: bool,
    pub formats: Vec<Format>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Client {
    /// YouTube's number for the client (`INNERTUBE_CONTEXT_CLIENT_NAME`).
    pub name: i32,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub os_name: Option<String>,
    #[serde(default)]
    pub os_version: Option<String>,
    #[serde(default)]
    pub device_make: Option<String>,
    #[serde(default)]
    pub device_model: Option<String>,
    #[serde(default)]
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Format {
    pub itag: i32,
    #[serde(default, deserialize_with = "number")]
    pub last_modified: Option<u64>,
    #[serde(default)]
    pub xtags: Option<String>,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub bitrate: Option<u64>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub quality_label: Option<String>,
    #[serde(default, deserialize_with = "number")]
    pub content_length: Option<u64>,
    #[serde(default, deserialize_with = "number")]
    pub approx_duration_ms: Option<u64>,
    #[serde(default)]
    pub init_range: Option<ByteRange>,
    #[serde(default)]
    pub index_range: Option<ByteRange>,
    #[serde(default)]
    pub is_drc: bool,
    #[serde(default)]
    pub audio_track: Option<AudioTrack>,
}

impl Format {
    pub fn is_audio(&self) -> bool {
        self.mime_type.starts_with("audio/")
    }

    /// Whether byte ranges of it can be served: its size and index are known.
    pub fn is_indexed(&self) -> bool {
        self.content_length.is_some() && self.init_range.is_some() && self.index_range.is_some()
    }
}

/// Inclusive at both ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteRange {
    #[serde(deserialize_with = "required")]
    pub start: u64,
    #[serde(deserialize_with = "required")]
    pub end: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrack {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub audio_is_default: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Written {
    Number(u64),
    Text(String),
}

fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Ok(match Option::<Written>::deserialize(deserializer)? {
        Some(Written::Number(value)) => Some(value),
        Some(Written::Text(text)) => text.parse().ok(),
        None => None,
    })
}

fn required<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    number(deserializer)?.ok_or_else(|| serde::de::Error::custom("not a number"))
}
