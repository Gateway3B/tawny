"""Adds each video's SABR streams to yt-dlp's dump, as `tawny_sabr`.

See `tawny_sabr.py` for what they are, and docs/sabr.md for what they are for.
"""

from __future__ import annotations

from yt_dlp.extractor.youtube import YoutubeIE

from .tawny_sabr import sabr_sources


class _TawnySabrIE(YoutubeIE, plugin_name="tawny-sabr"):
    def _real_extract(self, url):
        self._tawny_sabr = []
        info = super()._real_extract(url)
        if self._tawny_sabr and isinstance(info, dict):
            info["tawny_sabr"] = self._tawny_sabr
        return info

    def _extract_formats_and_subtitles(
        self, video_id, player_responses, player_url_map, *args, **kwargs
    ):
        result = super()._extract_formats_and_subtitles(
            video_id, player_responses, player_url_map, *args, **kwargs
        )
        self._tawny_sabr = sabr_sources(self, video_id, player_responses, player_url_map)
        return result
