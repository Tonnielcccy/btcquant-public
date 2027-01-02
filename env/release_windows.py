"""Build the desktop tar from a fresh, explicitly populated staging directory."""
import hashlib
import io
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import stat
import sys
import tarfile

SDK = """
__init__ __main__ api broker data desktop_backtest desktop_runner engine events
experiment http_data indicators inspect_script market_snapshot metrics paper
paper_events paper_runner paper_script paths preflight replay report result_analysis review
rules run_logging simple simulation strategy strategy_archive sweep timeframes usdt
""".split()
APP = {"python/btcquant/" + name + ".py" for name in SDK} | {
    "python/btcquant/py.typed", "python/scripts/desktop_backtest.py",
    # The built-in desktop form imports this example at execution time.
    "python/strategies/ma_cross.py",
}
SKIP = {".git", "__pycache__", ".pytest_cache", ".ruff_cache", ".mypy_cache",
        "node_modules", ".venv", "webview", "workspace", "paper", "paper-runs"}
SUFFIX = {".pyc", ".pyo", ".log", ".jsonl", ".sqlite", ".sqlite3", ".db", ".tmp", ".part"}
CREDS = re.compile(rb"(?im)^\s*(?:POSTGRES_PASSWORD=([^\r\n]*)|DATABASE_URL=postgres(?:ql)?://[^:\s]+:([^@\s]+)@)")
PLACEHOLDER = re.compile(rb"(?:replace-me|changeme|your-.*|example|\$.*|<.*>)?", re.I)


def safe_file(p):
    info = p.lstat()
    if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
        raise ValueError(f"Unexpected link: {p}")


def excluded(path):
    return (path.suffix.lower() in SUFFIX or re.match(r"^\.env($|\.)", path.name, re.I)
            or any(x.lower() in SKIP for x in path.parts))


def walk(root):
    safe_file(root)
    def visit(folder):
        for entry in os.scandir(folder):
            if entry.stat(follow_symlinks=False).st_file_attributes & 0x400:
                raise ValueError(f"Unexpected link: {entry.name}")
            if entry.is_dir(follow_symlinks=False):
                yield from visit(entry.path)
            else:
                yield Path(entry.path).relative_to(root)
    yield from visit(root)


def main(stage, output):
    repo = Path(__file__).resolve().parents[1]
    runtime = Path("runtime/python312")
    base = list(walk(stage))
    paths = {p: stage / p for p in base}
    # Both release pipelines use this explicit allowlist.
    for script in ("upgrade.py", "upgrade_backend.py"):
        src = repo / "env" / script
        safe_file(src)
        paths[Path("env") / script] = src
    # Console launchers in Scripts/ embed the build machine's absolute
    # interpreter path in their Windows exe headers. Packaged runs invoke
    # `python -m ...`; ship the runtime without that directory.
    for rel in walk(repo / runtime):
        if rel.parts[0].lower() == "scripts":
            continue
        if not excluded(rel):
            paths[runtime / rel] = repo / runtime / rel
    for name in APP:
        src = repo / name
        if not src.resolve().is_relative_to(repo / "python"):
            raise ValueError(name)
        safe_file(src)
        paths[Path(name)] = src
    if {p.as_posix() for p in paths if p.parts[0].lower() == "python"} != APP:
        raise ValueError("Unexpected Python payload")
    for parent in {p.parent for p in paths}:
        (stage / parent).mkdir(parents=True, exist_ok=True)

    def read(rel):
        if excluded(rel) or rel.name.lower() == "installation.json":
            raise ValueError(f"Excluded path: {rel}")
        data = paths[rel].read_bytes()
        if rel.suffix.lower() in {".py", ".ps1", ".md", ".yaml", ".yml", ".toml", ".txt", ".json", ".example"}:
            for a, b in CREDS.findall(data):
                if not PLACEHOLDER.fullmatch((a or b).strip()):
                    raise ValueError(f"Credential in {rel}")
        if paths[rel] != stage / rel:
            with (stage / rel).open("xb") as f:
                f.write(data)
        return data

    def add(rel, data):
        info = tarfile.TarInfo(rel.as_posix())
        info.size = len(data)
        info.mode = 0o755 if rel.name in ("btcq", "verify-acceptance.sh") else 0o644
        tar.addfile(info, io.BytesIO(data))

    names = sorted(paths, key=Path.as_posix)
    lines = []
    with tarfile.open(output, "x", format=tarfile.PAX_FORMAT) as tar, ThreadPoolExecutor(4) as pool:
        for i in range(0, len(names), 64):
            batch = names[i:i + 64]
            for rel, data in zip(batch, pool.map(read, batch)):
                add(rel, data)
                lines.append(f"{hashlib.sha256(data).hexdigest()}  {rel.as_posix()}\n")
        sums = "".join(lines).encode("utf-8")
        (stage / "SHA256SUMS").write_bytes(sums)
        add(Path("SHA256SUMS"), sums)
    print(f"Desktop package: {len(paths) + 1} files, {len(APP)} approved Python application files")


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
