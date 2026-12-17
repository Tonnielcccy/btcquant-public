"""桌面入口：执行用户脚本，并在成功时补存最后一次 SDK 回测结果。"""
from __future__ import annotations

import functools
import runpy
import sys
from pathlib import Path


def run_script(entry: str | Path, report_dir: str | Path) -> None:
    from .run_logging import execution_logging, trade_recording

    with trade_recording(report_dir), execution_logging(report_dir):
        _run_script(entry, report_dir)


def _run_script(entry: str | Path, report_dir: str | Path) -> None:
    from .desktop_backtest import make_report, write_report
    from .engine import BacktestEngine

    entry, report_dir = Path(entry).resolve(), Path(report_dir).resolve()
    original_run = BacktestEngine.run
    captured = []
    capture_count = 0

    @functools.wraps(original_run)
    def capture(engine, *args, **kwargs):
        nonlocal capture_count
        result = original_run(engine, *args, **kwargs)
        # 只保留最后一次对象，不复制也不修改指标和成交。
        captured[:] = [result]
        capture_count += 1
        return result

    original_argv = sys.argv
    original_path = sys.path[:]
    BacktestEngine.run = capture
    sys.argv = [str(entry)]
    sys.path.insert(0, str(entry.parent))
    try:
        try:
            runpy.run_path(str(entry), run_name="__main__")
        except SystemExit as exit_:
            if exit_.code not in (None, 0):
                raise
        # 显式保存的报告优先；异常退出不会执行到这里。
        if captured and not (report_dir / "report.json").is_file():
            report = make_report(captured[-1], strategy_name=entry.stem)
            if capture_count > 1:
                report["warnings"].append("脚本包含多次回测，自动摘要取最后一次。")
            write_report(report, report_dir, timings=captured[-1].timings)
    finally:
        BacktestEngine.run = original_run
        sys.argv = original_argv
        sys.path[:] = original_path


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: python -m btcquant.desktop_runner ENTRY REPORT_DIR")
    try:
        run_script(sys.argv[1], sys.argv[2])
    except Exception:
        raise SystemExit(1) from None
