from types import SimpleNamespace

import pytest
from mimvox_engine import media

FFMPEG_7 = """Filters:
  T.. = Timeline support
 ..C atempo            A->A       Adjust audio tempo.
 T.C rubberband        A->A       Apply time-stretching and pitch-shifting.
 ... anullsrc          |->A       Null audio source, return empty audio frames.
"""
FFMPEG_8 = """Filters:
  T.. = Timeline support
 .. atempo            A->A       Adjust audio tempo.
 .. rubberband        A->A       Apply time-stretching and pitch-shifting.
 .. anullsrc          |->A       Null audio source, return empty audio frames.
"""


@pytest.mark.parametrize("listing", [FFMPEG_7, FFMPEG_8])
def test_stretch_filters_read_from_both_listings(monkeypatch, listing):
    monkeypatch.setattr(media, "ffmpeg_path", lambda: "ffmpeg")
    monkeypatch.setattr(media, "_run", lambda cmd, timeout: SimpleNamespace(stdout=listing.encode()))
    monkeypatch.delitem(media._cache, "filters", raising=False)
    assert media.stretch_filters() == ["rubberband", "atempo"]
    assert "anullsrc" in media._ffmpeg_filters()
