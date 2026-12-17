"""SDK 审计遵循桌面任务与独立运行的数据目录优先级。"""

from pathlib import Path

import pytest

from btcquant import paths
from scripts.audit_sdk_replay import report_directory


@pytest.mark.parametrize("empty", [None, ""])
def test_audit_default_uses_data_root(monkeypatch, tmp_path, empty):
    for key in ("BTCQUANT_REPORT_DIR", "BTCQ_DATA_DIR"):
        if empty is None:
            monkeypatch.delenv(key, raising=False)
        else:
            monkeypatch.setenv(key, empty)
    relative = Path("backtests/sdk-audit-20261201")
    assert report_directory() == paths.data_root() / relative
    data = tmp_path / "独立数据 目录"
    monkeypatch.setenv("BTCQ_DATA_DIR", str(data))
    assert report_directory() == data / relative
    target = tmp_path / "桌面任务"
    monkeypatch.setenv("BTCQUANT_REPORT_DIR", str(target))
    assert report_directory() == target
