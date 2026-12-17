"""任意完整 Python 策略的有界源码归档，不依赖策略名称或指标字段。"""

import ast
import hashlib
import json
import os
import shutil
from pathlib import Path

IGNORED = {
    ".git",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    "target",
    "runtime",
    "node_modules",
    "logs",
}
MAX_FILES = 10000
MAX_BYTES = 512 * 1024 * 1024


def file_hash(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def runnable_entry(path):
    if not path:
        return None
    path = Path(path)
    if not path.is_file() or path.suffix.lower() != ".py":
        return None
    try:
        tree = ast.parse(path.read_text(encoding="utf-8-sig"))
    except (OSError, UnicodeError, SyntaxError):
        return None
    for node in tree.body:
        if isinstance(node, ast.If) and isinstance(node.test, ast.Compare):
            if isinstance(node.test.left, ast.Name) and node.test.left.id == "__name__":
                if any(
                    isinstance(v, ast.Constant) and v.value == "__main__"
                    for v in node.test.comparators
                ):
                    return path
        value = getattr(node, "value", None)
        if isinstance(value, ast.Call):
            function = value.func
            if (
                isinstance(function, ast.Name) and function.id in {"backtest", "save_backtest"}
            ) or (isinstance(function, ast.Attribute) and function.attr == "run"):
                return path
    return None


def restore_legacy_workspace(output, name):
    """从旧版批量回测的平铺源码快照重建工作区，保留报告和用户编辑。"""
    output = Path(output)
    if not name or name in {".", ".."} or Path(name).name != name:
        raise ValueError("无效的策略目录名")
    folder = output / name
    if not (folder / "report.json").is_file():
        raise FileNotFoundError(f"回测报告不存在：{folder}")
    source = output / "strategy_source"
    hashes = json.loads((output / "strategy_source_sha256.json").read_text(encoding="utf-8"))
    if not isinstance(hashes, dict) or f"{name}.py" not in hashes:
        raise ValueError("原始策略快照校验缺少入口")
    files = list(source.iterdir())
    if {p.name for p in files} != set(hashes) or any(
        p.is_symlink() or not p.is_file() or file_hash(p) != hashes[p.name] for p in files
    ):
        raise ValueError("原始策略快照校验失败")
    return archive_strategy(folder, source / f"{name}.py", source)


def archive_strategy(folder, entry, source_root=None):
    """默认保存本地 Python 源码；显式 source_root 保存含数据/配置的完整策略包。"""
    folder, entry = Path(folder).resolve(), Path(entry).resolve()
    if not entry.is_file() or entry.suffix.lower() != ".py":
        raise ValueError("策略入口必须是存在的 Python 文件")
    root = Path(source_root).resolve() if source_root is not None else entry.parent
    if not entry.is_relative_to(root):
        raise ValueError("策略入口必须位于策略包目录内")
    workspace = folder / "workspace"
    relative_entry = entry.relative_to(root)
    manifest_path = folder / "run.json"
    if manifest_path.exists():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
        if Path(manifest.get("entry", "")) != relative_entry:
            raise ValueError("已有工作区的策略入口不同，不覆盖")
    plan, total = [], 0
    exclude_output = folder.is_relative_to(root)
    for current, directories, filenames in os.walk(root, followlinks=False):
        parent = Path(current)
        directories[:] = [
            name
            for name in directories
            if name not in IGNORED
            and not (parent / name).is_symlink()
            and not (getattr(parent / name, "is_junction", lambda: False)())
            and not (exclude_output and (parent / name).resolve().is_relative_to(folder))
        ]
        for name in filenames:
            source = parent / name
            if source.is_symlink() or not source.resolve().is_relative_to(root):
                continue
            if source_root is None and source.suffix.lower() != ".py":
                continue
            relative = source.relative_to(root)
            total += source.stat().st_size
            if len(plan) >= MAX_FILES or total > MAX_BYTES:
                raise ValueError("策略包超过 10000 文件或 512 MB，请缩小 strategy_root")
            digest = file_hash(source)
            destination = workspace / relative
            if destination.exists() and file_hash(destination) != digest:
                raise FileExistsError(f"已有工作区代码不同，不覆盖：{relative}")
            plan.append((source, destination, relative.as_posix(), digest))
    if not any(source == entry for source, *_ in plan):
        raise ValueError("策略入口未包含在可归档文件中")
    for source, destination, _, digest in plan:
        if source != destination:
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, destination)
        if file_hash(destination) != digest:
            raise ValueError("复制期间策略文件发生变化，请重新保存报告")
    if not manifest_path.exists():
        manifest_path.write_text(
            json.dumps(
                {
                    "entry": relative_entry.as_posix(),
                    "origin": str(entry),
                    "mode": "backtest",
                    "source_root": str(root),
                },
                ensure_ascii=False,
                indent=2,
            ),
            encoding="utf-8",
        )
    return {
        "entry": relative_entry.as_posix(),
        "scope": "bundle" if source_root is not None else "python_sources",
        "files": {
            relative: digest for _, _, relative, digest in sorted(plan, key=lambda item: item[2])
        },
    }
