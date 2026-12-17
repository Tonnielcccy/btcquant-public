"""仅使用临时目录，数据库恢复另由隔离 PostgreSQL 验收。"""
import hashlib
import importlib.util
import json
import zipfile
from argparse import Namespace
from pathlib import Path

import pytest

spec = importlib.util.spec_from_file_location(
    "btcq_backup", Path(__file__).resolve().parents[2] / "env" / "backup.py"
)
backup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(backup)


def test_files_only_roundtrip_excludes_cache_and_protects_existing_targets(tmp_path):
    root = tmp_path / "source"
    name = "strategies/示例/main.py"
    (root / name).parent.mkdir(parents=True)
    (root / name).write_bytes(b"print(1)")
    (root / "cache").mkdir()
    (root / "cache" / "temp").write_bytes(b"cache")
    args = Namespace(data=root, archive=tmp_path / "backup.zip", files_only=True)
    index = backup.create(args)
    assert list(index["files"]) == ["data/" + name]
    assert index == backup.check(args.archive)
    with pytest.raises(ValueError, match="新的备份文件"):
        backup.create(args)

    args.data = tmp_path / "recovered"
    args.files_only = False
    with pytest.raises(ValueError, match="不含数据库"):
        backup.restore(args)
    assert not args.data.exists()
    args.files_only = True
    backup.restore(args)
    assert (args.data / name).read_bytes() == b"print(1)"
    assert not (args.data / "cache" / "temp").exists()
    (args.data / name).write_bytes(b"new")
    with pytest.raises(ValueError, match="恢复目录已存在"):
        backup.restore(args)
    assert (args.data / name).read_bytes() == b"new"


@pytest.mark.parametrize(
    ("name", "error"),
    [
        ("data/paper/snapshot.json", "文件校验失败"),
        ("data/paper/../../../outside", "非法备份路径"),
        ("data/settings/a:stream", "非法备份路径"),
        ("data/logs/system/other", "不属于备份范围"),
    ],
)
def test_invalid_bundle_never_publishes_files(tmp_path, name, error):
    args = Namespace(data=tmp_path / "restored", archive=tmp_path / "bad.zip", files_only=True)
    content = b"original"
    index = {"version": 1, "database": False, "files": {name: hashlib.sha256(content).hexdigest()}}
    with zipfile.ZipFile(args.archive, "w") as archive:
        archive.writestr(name, b"changed" if name.endswith(".json") else content)
        archive.writestr("manifest.json", json.dumps(index))
    with pytest.raises(ValueError, match=error):
        backup.restore(args)
    assert not args.data.exists()
    assert not (tmp_path / "outside").exists()


def test_deploy_backup_tracks_attempts_and_uses_mounted_ledger(tmp_path, monkeypatch):
    root = tmp_path / "用户 文件"
    dest = root / "backups"
    ledger = tmp_path / "实际 账本"
    for folder in (root / "strategies", root / "paper", ledger):
        folder.mkdir(parents=True)
    (root / "paper" / "old.txt").write_bytes(b"wrong")
    (ledger / "live.txt").write_bytes(b"right")
    (root / "strategies" / "test.py").write_bytes(b"pass")

    def run(action, database="btcquant"):
        monkeypatch.setattr("sys.argv", [
            "backup.py", action, "--project", "qa", "--instance", "demo",
            "--archive", str(dest), "--directory", "--data", str(root), "--files-only",
            "--paper", str(ledger), "--database", database,
        ])
        backup.main()

    run("backup")
    run("verify")
    with pytest.raises(ValueError, match="不属于当前"):
        run("verify", "other")
    with zipfile.ZipFile(next(dest.glob("*.zip"))) as z:
        assert z.read("data/paper/live.txt") == b"right"
        assert "data/paper/old.txt" not in z.namelist()
        assert z.read("data/strategies/test.py") == b"pass"
    ledger.rename(tmp_path / "offline")
    with pytest.raises(ValueError, match="实际账本"):
        run("backup")
    with pytest.raises(ValueError, match="未完成"):
        run("verify")
    assert len(list(dest.glob("*.zip"))) == 1
    assert not list(dest.rglob("*.dump"))
    (tmp_path / "offline").rename(ledger)
    run("backup")
    run("verify")
    assert len(list(dest.glob("*.zip"))) == 2
