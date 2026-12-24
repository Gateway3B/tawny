"""Keeps what YouTube's SABR protocol needs, which yt-dlp reads and drops.

yt-dlp has no SABR support yet (yt-dlp/yt-dlp#13515), but every player response
it parses names the SABR endpoint and its configuration. `sabr_sources` reads
them, one entry per client that offered it, with the address's `n` challenge
solved by yt-dlp's own solver. Tawny's `tawny-sabr` crate does the streaming
(docs/sabr.md).

It has to be Python: it works on yt-dlp's own objects, inside yt-dlp. The
sidecar calls it from `tawny_sabr_ie.py`, a yt-dlp plugin. The phone has a copy
of this file (android/localstreams/src/main/python), kept the same by a test,
and calls it from `tawny_local.py`.

Never fatal: a video whose SABR details cannot be read plays as it did before.
"""

from __future__ import annotations

import urllib.parse

from yt_dlp.extractor.youtube._video import (
    STREAMING_DATA_CLIENT_NAME,
    STREAMING_DATA_FETCH_GVS_PO_TOKEN,
    STREAMING_DATA_INNERTUBE_CONTEXT,
)
from yt_dlp.extractor.youtube.jsc.provider import (
    JsChallengeRequest,
    JsChallengeType,
    NChallengeInput,
)

# Clients whose SABR streams need a PO token, as yt-dlp's SABR branch has it.
# YouTube plays about a minute and then refuses a stream whose token it does
# not accept. It accepts the bgptp provider's for these (docs/sabr.md).
TOKEN_CLIENTS = ("web_embedded", "web")
# These need one too, and no stream of theirs has been tried: left out, so
# they play their HLS.
UNTRIED_CLIENTS = ("web_safari", "mweb", "tv_simply")

FORMAT_KEYS = (
    "itag",
    "lastModified",
    "xtags",
    "mimeType",
    "bitrate",
    "width",
    "height",
    "fps",
    "qualityLabel",
    "contentLength",
    "approxDurationMs",
    "initRange",
    "indexRange",
    "isDrc",
    "audioTrack",
)


def sabr_source(ie, video_id, response, player_url_map):
    """One player response's SABR stream (`tawny_sabr::Source`), or None."""
    streaming = response.get("streamingData") or {}
    media_config = (response.get("playerConfig") or {}).get("mediaCommonConfig") or {}
    config = (media_config.get("mediaUstreamerRequestConfig") or {}).get(
        "videoPlaybackUstreamerConfig"
    )
    url = streaming.get("serverAbrStreamingUrl")
    if not url or not config:
        return None
    client = streaming.get(STREAMING_DATA_CLIENT_NAME) or ""
    base_client = client.split(".")[0]
    if base_client in UNTRIED_CLIENTS:
        return None
    po_token = None
    if base_client in TOKEN_CLIENTS:
        # None without a provider, as on the phone.
        po_token = streaming[STREAMING_DATA_FETCH_GVS_PO_TOKEN](required=True)
        if not po_token:
            return None
    url = _solve_n(ie, video_id, url, player_url_map.get(client))
    if not url:
        return None
    context = (streaming.get(STREAMING_DATA_INNERTUBE_CONTEXT) or {}).get("client") or {}
    details = response.get("videoDetails") or {}
    return {
        "client": client,
        # Some clients are given the same servers under another name.
        "url": url.replace(".c.youtube.com/", ".googlevideo.com/"),
        "ustreamer_config": config,
        "po_token": po_token,
        "client_info": {
            "name": ie._get_default_ytcfg(client).get("INNERTUBE_CONTEXT_CLIENT_NAME"),
            "version": context.get("clientVersion"),
            "os_name": context.get("osName"),
            "os_version": context.get("osVersion"),
            "device_make": context.get("deviceMake"),
            "device_model": context.get("deviceModel"),
            "user_agent": context.get("userAgent"),
        },
        "is_live": bool(details.get("isLive") or details.get("isPostLiveDvr")),
        "formats": [
            {key: fmt[key] for key in FORMAT_KEYS if key in fmt}
            for fmt in streaming.get("adaptiveFormats") or []
        ],
    }


def sabr_sources(ie, video_id, responses, player_url_map):
    sources = []
    for response in responses:
        try:
            source = sabr_source(ie, video_id, response, player_url_map)
        except Exception as error:  # noqa: BLE001  (never fatal, see above)
            ie.write_debug(f"tawny-sabr: {type(error).__name__}")
            continue
        if source:
            sources.append(source)
    # The app plays the first it can: one that needs no token, if there is one.
    return sorted(sources, key=lambda source: source["po_token"] is not None)


def _solve_n(ie, video_id, url, player_url):
    """The address with its `n` challenge solved, or None when it cannot be."""
    parts = urllib.parse.urlsplit(url)
    query = urllib.parse.parse_qsl(parts.query, keep_blank_values=True)
    challenge = dict(query).get("n")
    if not challenge:
        return url
    if not player_url:
        return None
    # Usually solved already, along with the formats' own.
    solved = ie._load_player_data_from_cache("n", player_url, challenge)
    if not solved:
        request = JsChallengeRequest(
            type=JsChallengeType.N,
            video_id=video_id,
            input=NChallengeInput(challenges=[challenge], player_url=player_url),
        )
        for _, answer in ie._jsc_director.bulk_solve([request]):
            solved = answer.output.results.get(challenge)
    if not solved:
        return None
    query = [(name, solved if name == "n" else value) for name, value in query]
    return urllib.parse.urlunsplit(parts._replace(query=urllib.parse.urlencode(query)))
