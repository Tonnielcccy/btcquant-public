"""Internal, deterministic storage for the candles used by a historical report."""
from __future__ import annotations

import gzip
import hashlib
import json
import tempfile
from pathlib import Path


def write_market_snapshot(payload, path):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    raw = json.dumps(payload, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(dir=path.parent, prefix=".market-", delete=False) as file:
            temporary = Path(file.name)
            with gzip.GzipFile(fileobj=file, mode="wb", mtime=0, filename="") as compressed:
                compressed.write(raw)
        temporary.replace(path)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    return hashlib.sha256(path.read_bytes()).hexdigest()
