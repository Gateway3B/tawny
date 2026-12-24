-- A show from a channel's Podcasts tab: a playlist the channel marked as a
-- podcast, with the ids of its episodes, newest first (src/server/podcasts.rs).
DEFINE TABLE IF NOT EXISTS podcast_show TYPE NORMAL SCHEMAFULL PERMISSIONS NONE;

DEFINE FIELD IF NOT EXISTS show_id ON podcast_show TYPE string;
DEFINE FIELD IF NOT EXISTS channel_id ON podcast_show TYPE string;
DEFINE FIELD IF NOT EXISTS title ON podcast_show TYPE string;
DEFINE FIELD IF NOT EXISTS video_ids ON podcast_show TYPE array<string>;
-- When the list was last read, in epoch seconds. A video published since then
-- may be an episode this does not know about.
DEFINE FIELD IF NOT EXISTS checked_at ON podcast_show TYPE int;

DEFINE INDEX IF NOT EXISTS podcast_show_id_idx ON podcast_show FIELDS show_id UNIQUE;
DEFINE INDEX IF NOT EXISTS podcast_show_channel_idx ON podcast_show FIELDS channel_id;
