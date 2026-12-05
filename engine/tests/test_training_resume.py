import subprocess
from types import SimpleNamespace

import pytest
from mimvox_engine.training import resume

NOT_FOUND_CP866 = "Информация: задачи, отвечающие заданным критериям, отсутствуют.\r\n".encode("cp866")


@pytest.mark.parametrize(
    ("stdout", "applio"),
    [
        (NOT_FOUND_CP866, False),
        (None, False),
        (b'"python.exe","4242","Console","1","2,048,000 K"\r\n', True),
    ],
)
def test_a_localized_tasklist_answer_is_read_as_bytes(monkeypatch, stdout, applio):
    monkeypatch.setattr(resume, "sys", SimpleNamespace(platform="win32"))
    monkeypatch.setattr(subprocess, "CREATE_NO_WINDOW", 0, raising=False)
    seen = {}

    def run(args, **kwargs):
        seen.update(kwargs)
        return subprocess.CompletedProcess(args, 0, stdout=stdout)

    monkeypatch.setattr(resume.subprocess, "run", run)
    assert resume._pid_is_applio(4242) is applio
    assert "text" not in seen and "encoding" not in seen
