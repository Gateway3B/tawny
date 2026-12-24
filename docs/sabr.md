# SABR

SABR ("server adaptive bit rate") is how YouTube's own players stream. Tawny
plays a video on demand through it whenever yt-dlp's extraction offers it, on
the server and on an Android phone resolving for itself. HLS or DASH from the
same extraction is the fallback.

## What it is

One address serves every format of a video. The player `POST`s a protobuf that
says where it is, which audio and video formats it wants, and which segments it
already holds. The server answers with the segments that come next, audio and
video together, framed in UMP: parts one after another, each a type, a size
and that many bytes. The server keeps no player state. What has to persist (a
playback cookie, "contexts") it hands to the client to send back.

YouTube is moving its clients to it: `mweb` lost its plain URLs in December
2026, and `web_embedded` has in some sessions (yt-dlp/yt-dlp#17666).

What it does not change is the "confirm you're not a bot" check, which refuses
the extraction itself, before any stream exists.

## How it fits together

```
yt-dlp ─ tawny_sabr.py keeps the SABR address, config and formats it drops
   │     sidecar: docker/extractor/yt_dlp_plugins (a yt-dlp plugin, `tawny_sabr` in the dump)
   │     phone:   android/localstreams (the same file, called by tawny_local.py)
src/sabr.rs ─ lists the formats as DASH tracks, each at an unguessable address
   │     server: /api/v1/playback/proxy/{token}   phone: the 127.0.0.1 relay
crates/tawny-sabr ─ answers byte ranges of a format by asking YouTube over SABR
   │
Shaka ─ plays an ordinary DASH manifest; it knows nothing of SABR
```

The key to it is that a SABR segment is exactly one entry of the file's own
index (an MP4's `sidx`, a WebM's cues), and the "init" segment is the file up
to the end of that index. So a byte range the player asks for is a segment
number and a time, which is what a SABR request needs, and the answer is the
file's own bytes. Everything built on DASH keeps working: choosing a quality
or a dub, audio alone, downloads and exporting them as MP4.

## The crate

`crates/tawny-sabr` knows nothing of Tawny. `Stream::new(http, &source)` costs
nothing; `stream.read(format, start, end)` answers bytes.

| File | What it holds |
| --- | --- |
| `source.rs` | `Source`: what the extraction says, as the yt-dlp plugin writes it |
| `ump.rs` | Splitting an answer into parts |
| `proto.rs` | The protobuf messages, declared by hand (no `protoc`) |
| `index.rs` | Byte offsets and times from `sidx` or cues |
| `session.rs` | The protocol's state, without I/O: the next request, what each part changes, the segment cache |
| `host.rs` | Which servers may be asked, and the next one when a server fails |
| `stream.rs` | Readers waiting on one task that asks YouTube, one request at a time |

- **One stream per player.** Two players at different places would pull one
  session back and forth, so each hand-out of a held extraction starts its own.
- **Audio and video share requests.** The player asks for them separately, a
  few milliseconds apart; a short pause before the first request gathers both.
- **Seeks and quality changes** abandon an answer that can no longer bring
  what is being waited for.
- **A slow or silent answer is dropped** after four seconds and asked for
  again, from another of the servers the address names the second time. A
  segment trickled at a tenth of its bitrate is what froze videos about 25
  seconds in. When that does not help, the player's own early renewal does
  ([playback.md](playback.md#stalls)).
- **Refusals (403) are waited out** for about 14 seconds, as the proxy does.
- **A token only where one is needed.** `visionos`, `tv` and `ios_producer`
  streams need no PO token, and come first when an extraction has both kinds.
  `web_embedded` and `web` do need one ([PO tokens](#po-tokens)).
- **Only `*.googlevideo.com` over HTTPS is asked**, redirects included, since
  requests carry the token.
- **Not live streams.** Those stay on HLS.

The protocol was learned from yt-dlp's SABR branch (yt-dlp/yt-dlp#13515, public
domain), which downloads whole videos in order, and from how LibreTube's player
behaves on seeks and quality changes. LibreTube is GPL and none of its code is
here; keep it that way.

## PO tokens

A stream that needs a PO token plays about a minute without a good one, and then
YouTube refuses it (`YouTube wants a PO token`). The plugin asks yt-dlp for the
token of such a client (`TOKEN_CLIENTS` in `tawny_sabr.py`) and yt-dlp asks the
`pot-provider` container. With no provider, as on the phone, the client is left
out and the video plays its HLS, which has no such limit.

The provider is [grqz/yt-dlp-bgptp](https://github.com/grqz/yt-dlp-bgptp) at the
head of its pull request #1, a rewrite of bgutil that has no release yet. It runs
YouTube's BotGuard script with the challenge of the video's own page. Measured
2026-12-23 from a home address, at playing speed, 180 s at 720p, then a seek and
a change of quality:

| Tokens for `web_embedded` | Videos played through | Refused |
| --- | --- | --- |
| bgptp, commit `06e4677` | 6 of 6 | none |
| bgutil 2.0.2 (Brainicism/bgutil-ytdlp-pot-provider#293) | 0 of 6 | at 60 to 65 s of media |

One of the six was played for 1000 s instead, also without a refusal. `web` was
offered for one video only, where it went the same way: played through with
bgptp, refused at 69 s with bgutil. YouTube answered it with the bot check for
the rest, which no token changes. Tawny does not ask for `web` itself.
`web_safari`, `mweb` and `tv_simply` are untried and left out
(`UNTRIED_CLIENTS`).

The provider's commit is written in `compose.yml`, `.env.template`, the
extractor's Dockerfile and `publish-staging.yml`, and a test keeps them the same.
Before moving it, or when token streams start stopping at a minute again, play a
few videos `paced` as below, from a dump made with
`--extractor-args youtube:player_client=web_embedded`.

## When it breaks

YouTube changes this without notice. Settings, "Stream the way YouTube does",
turns it off per device: the session then leads with HLS. The player also falls
back by itself when a SABR stream fails to start.

`playback_sabr` in the server's log is a session handed out with SABR, and
`playback_sabr_failed` a range that could not be served. To see why, play a
video through the crate alone:

```sh
curl http://127.0.0.1:8090/v1/videos/dQw4w9WgXcQ > dump.json
cargo run -p tawny-sabr --example play -- dump.json 1080 60
```

It reads a minute of 1080p, seeks, drops to a lower quality and plays audio
alone, timing each. Add `paced` to read at playing speed instead: some refusals
only come after a minute of real time.

When yt-dlp ships SABR itself, `tawny_sabr.py` can go, if its dump then says
what `Source` needs.
