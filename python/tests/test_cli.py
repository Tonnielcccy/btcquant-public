"""命令行入口（python -m btcquant）。"""

import os
import subprocess
import sys
from pathlib import Path

PYTHON_ROOT = Path(__file__).resolve().parents[1]


def run_cli(*args, env=None):
    return subprocess.run(
        [sys.executable, "-m", "btcquant", *args],
        cwd=PYTHON_ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=30,
        env={
            **os.environ,
            "PYTHONPATH": str(PYTHON_ROOT),
            "PYTHONNOUSERSITE": "1",
            "PYTHONUTF8": "1",
            **(env or {}),
        },
    )


def test_version():
    result = run_cli("version")
    assert result.returncode == 0
    assert result.stdout.strip() == "0.6.1"


def test_reports_list_on_empty_root(tmp_path):
    result = run_cli("reports", "list", "--root", str(tmp_path))
    assert result.returncode == 0
    assert "没有报告" in result.stdout


def test_help_lists_subcommands():
    result = run_cli("--help")
    assert result.returncode == 0
    assert "health" in result.stdout and "reports" in result.stdout
