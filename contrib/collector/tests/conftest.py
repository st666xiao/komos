"""离线测试把全局 E 站间隔置零，避免测试进程真实等待限流窗口。"""
import atexit
import os
import tempfile

import pytest

# app.main constructs production stores at import time. Isolate that import too,
# before any test modules load it; individual motion services use tmp_path.
_test_data = tempfile.TemporaryDirectory(prefix="ehentai-tests-")
atexit.register(_test_data.cleanup)
os.environ["DATA_DIR"] = _test_data.name


@pytest.fixture(autouse=True)
def no_real_eh_throttle(monkeypatch):
    monkeypatch.setattr("app.ehentai.REQUEST_INTERVAL", 0.0)
    monkeypatch.setattr("app.ehentai._GLOBAL_LAST_REQUEST", 0.0)
