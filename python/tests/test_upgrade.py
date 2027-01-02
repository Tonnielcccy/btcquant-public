"""No live instances, accounts, network, or Docker daemon needed."""

import hashlib
import importlib.util
import io
import json
import tarfile
from pathlib import Path
from unittest.mock import Mock

import pytest


def script(name):
    spec = importlib.util.spec_from_file_location(
        name, Path(__file__).resolve().parents[2] / "env" / (name + ".py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


up = script("upgrade")
backend = script("upgrade_backend")


def release(target="0.1.0", preview=False):
    return dict(
        tag_name="v" + target,
        draft=False,
        prerelease=preview,
        assets=[
            dict(
                name=f"BTCQuant-windows-{target}.tar",
                state="uploaded",
                size=100,
                digest="sha256:" + "f" * 64,
            )
        ],
    )


def test_upgrade_channels_and_digest():
    assert up.asset_info(release(), "0.1.0-rc10", "0.1.0")[1:] == (100, "f" * 64)
    rc = release("0.1.0-rc10", True)
    assert up.asset_info(rc, "0.1.0-rc9", "0.1.0-rc10")
    for current, target in [
        ("0.0.9", "0.1.0-rc10"),
        ("0.1.0-rc11", "0.1.0-rc10"),
        ("0.1.0-rc10", "0.1.0-rc10"),
        ("0.1.0-rc1", "../attack"),
    ]:
        with pytest.raises(up.UpgradeError):
            up.asset_info(rc, current, target)
    for bad in (
        release(preview=True),
        dict(release(), draft=True),
        dict(release(), assets=[]),
        dict(release(), assets=[dict(release()["assets"][0], digest=None)]),
    ):
        with pytest.raises(up.UpgradeError):
            up.asset_info(bad, "0.0.9", "0.1.0")
    with pytest.raises(up.UpgradeError):
        up.stream(io.BytesIO(b"short"), size=12)


def archive(path, extra=None):
    files = dict.fromkeys(sorted(up.REQUIRED), b"new")
    files["VERSION"] = b"0.1.0"
    files["manifest.json"] = json.dumps(
        {
            "version": "0.1.0",
            "server": {"image": "btcq-server:0.1.0"},
            "images_tar_sha256": hashlib.sha256(b"new").hexdigest(),
        }
    ).encode()
    files["SHA256SUMS"] = "".join(
        f"{hashlib.sha256(v).hexdigest()}  {k}\n" for k, v in files.items()
    ).encode()
    if extra:
        files[extra] = b"bad"
    with tarfile.open(path, "w") as f:
        for name, data in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = len(data)
            f.addfile(entry, io.BytesIO(data))


@pytest.mark.parametrize(
    "bad",
    [
        "../outside",
        "env/installation.json",
        "ENV/INSTALLATION.JSON",
        "x\\..\\bad",
        "C:/bad",
        "c:bad",
        "aux",
        "runtime/extra",
        "VERSION",
        "btcquant.exe",
    ],
)
def test_reject_unsafe_or_modified_package(tmp_path, bad):
    archive(tmp_path / "new.tar", bad)
    with pytest.raises(up.UpgradeError):
        up.unpack(tmp_path / "new.tar", tmp_path / "stage", "0.1.0")
    assert not (tmp_path / "outside").exists()


@pytest.fixture
def transaction(tmp_path, monkeypatch):
    app = tmp_path / "旧 安装"
    (app / "env").mkdir(parents=True)
    (app / "BTCQuant.exe").write_bytes(b"old")
    data = tmp_path / "数据"
    for name in [
        "settings/view.json",
        "strategies/策略.py",
        "paper/session/ledger",
        "notebooks/x.ipynb",
        "backtests/result/runtime.txt",
    ]:
        file = data / name
        file.parent.mkdir(parents=True)
        file.write_bytes(name.encode())
    record = {"BTCQ_DATA_DIR": str(data), "BTCQ_INSTANCE_ID": "test-only"}
    (app / "env/installation.json").write_text(json.dumps(record), encoding="utf-8")
    (app / "manifest.json").write_text("{}", encoding="utf-8")
    work = tmp_path / "work"
    work.mkdir()
    archive(work / "new.tar")
    manifest, sums = up.unpack(work / "new.tar", work / "stage", "0.1.0")
    plan = dict(app=str(app), ticket="a" * 32, old={}, record=record, new=manifest, sums=sums)
    (work / "plan.json").write_text(json.dumps(plan), encoding="utf-8")
    monkeypatch.setattr(up, "health", Mock())
    monkeypatch.setattr(up, "backend", Mock())
    monkeypatch.setattr(up, "launch", Mock())
    monkeypatch.setattr(up, "await_start", Mock())
    return up.Transaction(work, lambda _: None)


def test_preserves_installation_and_all_files(transaction):
    task = transaction
    before = (task.app / "env/installation.json").read_bytes()
    task.apply()
    assert (task.app / "env/installation.json").read_bytes() == before
    assert (task.app / "BTCQuant.exe").read_bytes() == b"new"
    assert (task.previous / "BTCQuant.exe").read_bytes() == b"old"
    assert (task.work / "committed").exists() and not task.marker.exists()
    assert len(list(up.inventory(task.backup))) == 5
    for file in up.inventory(task.backup):
        assert (task.data / file.relative_to(task.backup)).read_bytes() == file.read_bytes()
    with pytest.raises(up.UpgradeError):
        task.rollback()


@pytest.mark.parametrize("failure", ["switch", "start", "desktop", "health", "rename"])
def test_failure_rolls_back(transaction, monkeypatch, failure):
    task = transaction
    calls = []
    settings = task.data / "settings/view.json"
    config = (task.app / "env/installation.json").read_bytes()
    initial = settings.read_bytes()

    def simulate(work, plan, action):
        calls.append(action)
        if action == "start" and "revert" not in calls:
            settings.write_bytes(b"new-format")
        if action == failure and "revert" not in calls:
            raise RuntimeError("test")

    monkeypatch.setattr(up, "backend", simulate)
    if failure == "desktop":
        up.await_start.side_effect = RuntimeError("test")
    if failure == "health":
        up.health.side_effect = [None, None, RuntimeError("test"), None]
    if failure == "rename":
        rename = Path.rename

        def locked(src, dst):
            if src == task.stage:
                raise PermissionError("test")
            return rename(src, dst)

        monkeypatch.setattr(Path, "rename", locked)
    with pytest.raises((RuntimeError, PermissionError)):
        task.apply()
    assert calls[-2:] == ["revert", "start"]
    assert not task.marker.exists()
    assert (task.app / "BTCQuant.exe").read_bytes() == b"old"
    assert settings.read_bytes() == initial
    assert (task.app / "env/installation.json").read_bytes() == config
    assert not (task.work / "committed").exists()


def test_tampered_stage_and_active_task_stop_before_switch(transaction):
    task = transaction
    up.health.side_effect = up.UpgradeError("忙")
    with pytest.raises(up.UpgradeError, match="忙"):
        task.apply()
    up.backend.assert_not_called()
    up.health.reset_mock(side_effect=True)
    (task.stage / "BTCQuant.exe").write_bytes(b"bad")
    with pytest.raises(up.UpgradeError, match="文件已变化"):
        task.check()
    up.backend.assert_not_called()
    assert not task.marker.exists()


def test_backup_failure_does_not_stop_the_service(transaction, monkeypatch):
    monkeypatch.setattr(up, "snapshot", Mock(side_effect=OSError("disk full")))
    with pytest.raises(OSError):
        transaction.apply()
    assert [c.args[2] for c in up.backend.call_args_list] == ["check"]
    assert not transaction.marker.exists()


def test_isolated_database_and_preserved_config():
    original = (
        "# 保留配置\nBTCQ_SERVER_IMAGE=server:old\nBTCQ_PG_IMAGE=postgres:17-alpine\n"
        "POSTGRES_DB=btcquant\nBTCQ_API_PORT=5555\nINSTRUMENTS=ETH-USDT\n"
    )
    plan = dict(
        ticket="1" * 32,
        new={"server": {"image": "server:new"}, "database": {"id": "sha256:" + "a" * 64}},
    )
    new = backend.parse_config(backend.updated_config(original, plan))
    assert new["POSTGRES_DB"] == "btcq_" + plan["ticket"]
    assert new["INSTRUMENTS"] == "ETH-USDT" and new["BTCQ_API_PORT"] == "5555"
    assert new["BTCQ_SERVER_IMAGE"] == "server:new"
    with pytest.raises(ValueError):
        backend.updated_config(original + "POSTGRES_DB=other\n", plan)
    with pytest.raises(ValueError):
        backend.validate_instance({"BTCQ_INSTANCE_ID": "other"}, {"BTCQ_INSTANCE_ID": "test"}, {})


def test_final_ledger_write_is_never_overwritten(transaction, monkeypatch):
    task = transaction
    ledger = task.data / "paper/session/ledger"

    def shutdown(work, plan, action):
        if action == "switch":
            ledger.write_bytes(b"last confirmed entry")

    monkeypatch.setattr(up, "backend", shutdown)
    with pytest.raises(up.UpgradeError, match="数据已变化"):
        task.apply()
    assert ledger.read_bytes() == b"last confirmed entry"
    assert (task.app / "BTCQuant.exe").read_bytes() == b"old"


@pytest.mark.parametrize("case", ["foreign", "live", "history", "paper"])
def test_busy_or_unrelated_instance_blocks_switch(monkeypatch, case):
    service = {
        "name": "btcq-server",
        "api": 2,
        "instance": "other" if case == "foreign" else "bound",
        "version": "0.1.0-rc8",
    }
    events = [
        {"ok": True, "db": True, "service": service, "live_clients": int(case == "live")},
        {"download": {"state": "running"} if case == "history" else None},
        [{"running": case == "paper"}],
    ]
    conn = Mock()
    conn.getresponse.return_value.status = 200
    conn.getresponse.return_value.read.side_effect = [json.dumps(e).encode() for e in events]
    monkeypatch.setattr(up.http.client, "HTTPConnection", Mock(return_value=conn))
    with pytest.raises(up.UpgradeError):
        up.health(
            {"BTCQ_INSTANCE_ID": "bound", "BTCQ_API_PORT": "8788"},
            {"version": "0.1.0-rc8", "server": {"api_compatibility": 2}},
            idle=True,
        )


def test_interrupted_swap_can_be_recovered_once(transaction):
    task = transaction
    up.mark(task.marker, task.ticket)
    up.mark(task.work / "switching", task.ticket)
    task.app.rename(task.previous)
    up.Transaction(task.work, lambda _: None).rollback()
    assert (task.app / "BTCQuant.exe").read_bytes() == b"old"
    assert not task.marker.exists()
    with pytest.raises((up.UpgradeError, FileNotFoundError)):
        task.rollback()
