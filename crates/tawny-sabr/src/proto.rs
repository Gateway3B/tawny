//! The protobuf messages SABR exchanges, declared by hand so building needs no
//! `protoc`. Only the fields this client sends or reads: prost skips the rest.
//! Field numbers are those in yt-dlp's SABR branch (yt-dlp/yt-dlp#13515,
//! public domain).

use prost::Message;

#[derive(Clone, PartialEq, Eq, Hash, Message)]
pub struct FormatId {
    #[prost(int32, optional, tag = "1")]
    pub itag: Option<i32>,
    #[prost(uint64, optional, tag = "2")]
    pub last_modified: Option<u64>,
    #[prost(string, optional, tag = "3")]
    pub xtags: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ClientInfo {
    #[prost(string, optional, tag = "12")]
    pub device_make: Option<String>,
    #[prost(string, optional, tag = "13")]
    pub device_model: Option<String>,
    #[prost(int32, optional, tag = "16")]
    pub client_name: Option<i32>,
    #[prost(string, optional, tag = "17")]
    pub client_version: Option<String>,
    #[prost(string, optional, tag = "18")]
    pub os_name: Option<String>,
    #[prost(string, optional, tag = "19")]
    pub os_version: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VideoFormatCapability {
    #[prost(int32, optional, tag = "1")]
    pub video_codec: Option<i32>,
    #[prost(bool, optional, tag = "2")]
    pub efficient: Option<bool>,
    #[prost(bool, optional, tag = "15")]
    pub is_10_bit_supported: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct MediaCapabilities {
    #[prost(message, repeated, tag = "1")]
    pub video_format_capabilities: Vec<VideoFormatCapability>,
    #[prost(int32, optional, tag = "5")]
    pub hdr_mode_bitmask: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ClientAbrState {
    #[prost(int64, optional, tag = "28")]
    pub player_time_ms: Option<i64>,
    #[prost(message, optional, tag = "38")]
    pub media_capabilities: Option<MediaCapabilities>,
    /// 0 for audio and video, 1 for audio alone.
    #[prost(int32, optional, tag = "40")]
    pub enabled_track_types_bitfield: Option<i32>,
    #[prost(bool, optional, tag = "46")]
    pub drc_enabled: Option<bool>,
    #[prost(bool, optional, tag = "76")]
    pub enable_voice_boost: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TimeRange {
    #[prost(int64, optional, tag = "1")]
    pub start_ticks: Option<i64>,
    #[prost(int64, optional, tag = "2")]
    pub duration_ticks: Option<i64>,
    #[prost(int32, optional, tag = "3")]
    pub timescale: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct BufferedRange {
    #[prost(message, optional, tag = "1")]
    pub format_id: Option<FormatId>,
    #[prost(int64, optional, tag = "2")]
    pub start_time_ms: Option<i64>,
    #[prost(int64, optional, tag = "3")]
    pub duration_ms: Option<i64>,
    #[prost(int32, optional, tag = "4")]
    pub start_segment_index: Option<i32>,
    #[prost(int32, optional, tag = "5")]
    pub end_segment_index: Option<i32>,
    #[prost(message, optional, tag = "6")]
    pub time_range: Option<TimeRange>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SabrContext {
    #[prost(int32, optional, tag = "1")]
    pub kind: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub value: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct StreamerContext {
    #[prost(message, optional, tag = "1")]
    pub client_info: Option<ClientInfo>,
    #[prost(bytes = "vec", optional, tag = "2")]
    pub po_token: Option<Vec<u8>>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub playback_cookie: Option<Vec<u8>>,
    #[prost(message, repeated, tag = "5")]
    pub sabr_contexts: Vec<SabrContext>,
    #[prost(int32, repeated, tag = "6")]
    pub unsent_sabr_contexts: Vec<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct VideoPlaybackAbrRequest {
    #[prost(message, optional, tag = "1")]
    pub client_abr_state: Option<ClientAbrState>,
    #[prost(message, repeated, tag = "2")]
    pub initialized_format_ids: Vec<FormatId>,
    #[prost(message, repeated, tag = "3")]
    pub buffered_ranges: Vec<BufferedRange>,
    #[prost(bytes = "vec", optional, tag = "5")]
    pub video_playback_ustreamer_config: Option<Vec<u8>>,
    #[prost(message, repeated, tag = "16")]
    pub preferred_audio_format_ids: Vec<FormatId>,
    #[prost(message, repeated, tag = "17")]
    pub preferred_video_format_ids: Vec<FormatId>,
    #[prost(message, optional, tag = "19")]
    pub streamer_context: Option<StreamerContext>,
}

#[derive(Clone, PartialEq, Message)]
pub struct MediaHeader {
    #[prost(uint32, optional, tag = "1")]
    pub header_id: Option<u32>,
    #[prost(string, optional, tag = "2")]
    pub video_id: Option<String>,
    #[prost(int32, optional, tag = "7")]
    pub compression: Option<i32>,
    #[prost(bool, optional, tag = "8")]
    pub is_init_segment: Option<bool>,
    #[prost(int64, optional, tag = "9")]
    pub sequence_number: Option<i64>,
    #[prost(message, optional, tag = "13")]
    pub format_id: Option<FormatId>,
    #[prost(int64, optional, tag = "14")]
    pub content_length: Option<i64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct FormatInitializationMetadata {
    #[prost(message, optional, tag = "2")]
    pub format_id: Option<FormatId>,
    #[prost(int32, optional, tag = "4")]
    pub total_segments: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct NextRequestPolicy {
    #[prost(int32, optional, tag = "4")]
    pub backoff_time_ms: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "7")]
    pub playback_cookie: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SabrRedirect {
    #[prost(string, optional, tag = "1")]
    pub redirect_url: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SabrError {
    #[prost(string, optional, tag = "1")]
    pub kind: Option<String>,
    #[prost(int32, optional, tag = "2")]
    pub action: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct StreamProtectionStatus {
    /// 1 fine, 2 a token is wanted soon, 3 nothing more without one.
    #[prost(int32, optional, tag = "1")]
    pub status: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SabrContextUpdate {
    #[prost(int32, optional, tag = "1")]
    pub kind: Option<i32>,
    #[prost(bytes = "vec", optional, tag = "3")]
    pub value: Option<Vec<u8>>,
    #[prost(bool, optional, tag = "4")]
    pub send_by_default: Option<bool>,
    /// 1 overwrite, 2 keep what is already held.
    #[prost(int32, optional, tag = "5")]
    pub write_policy: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct SabrContextSendingPolicy {
    #[prost(int32, repeated, packed = "false", tag = "1")]
    pub start: Vec<i32>,
    #[prost(int32, repeated, packed = "false", tag = "2")]
    pub stop: Vec<i32>,
    #[prost(int32, repeated, packed = "false", tag = "3")]
    pub discard: Vec<i32>,
}
