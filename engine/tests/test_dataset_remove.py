import numpy as np
from mimvox_engine import voices
from mimvox_engine.audio_util import write_wav
from mimvox_engine.dataset import store


class Ctx:
    def __init__(self, path):
        self.data_dir = str(path)


def test_all_removes_every_recording_of_a_voice(tmp_path):
    ctx = Ctx(tmp_path)
    vid = voices.voices_create(ctx, {"name": "Huyang", "language": "zh"})["voice"]["id"]
    vdir = store._voice_dir(ctx, {"voice_id": vid})
    tone = (0.1 * np.sin(np.linspace(0, 400, 48000))).astype(np.float32)
    for n in (1, 2, 824053):
        write_wav(store._part_path(vdir, n), tone, 48000)
    got = store.dataset_remove(ctx, {"voice_id": vid, "all": True})
    assert store._existing_parts(vdir) == []
    assert got["summary"]["parts"] == []
