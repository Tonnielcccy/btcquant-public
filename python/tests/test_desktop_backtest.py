"""HTTP 分页、收盘确认、桌面文件任务与完整报告的回归测试。"""

import json
import os
import runpy
import shutil
import subprocess
import sys
import threading
from dataclasses import replace
from datetime import timedelta, timezone
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import pytest
from conftest import FakeData, spot_instrument, swap_instrument, synthetic_bars

from btcquant import (
    ApiClient,
    ApiError,
    BacktestConfig,
    BacktestEngine,
    HttpDataClient,
    Strategy,
    StrategyViolation,
    save_backtest,
)
from btcquant.data import BarSeries, aggregate
from btcquant.desktop_backtest import run_request, validate_request, write_report


@pytest.fixture
def request_data():
    return {
        "inst": "BTC-USDT-SWAP", "timeframe": "1m", "start": "2026-01-01", "end": "2026-01-02",
        "fast": "5", "slow": "20", "cash": "10000", "size": "1", "leverage": "1",
        "slippage_bps": "1", "maker": "0.0002", "taker": "0.0005", "stop": "0.005",
        "take": "0.01", "participation": "0.1",
    }


def test_aggregation_requires_every_base_bar_closed_and_aligned():
    bars = synthetic_bars(10)
    raw = list(bars)
    raw[2] = replace(raw[2], is_closed=False)
    aggregated = aggregate(BarSeries(bars.inst, "1m", raw), "5m")
    assert [b.is_closed for b in aggregated] == [False, True]
    assert aggregated[0].vol == sum(b.vol for b in raw[:5])
    missing = aggregate(BarSeries(bars.inst, "1m", [b for i, b in enumerate(raw) if i != 7]), "5m")
    assert not missing[-1].is_closed
    assert not aggregate(BarSeries(bars.inst, "1m", raw[1:]), "5m")[0].is_closed


def test_aggregation_uses_utc_even_for_non_utc_input():
    bars = synthetic_bars(60)
    local = [replace(b, ts=b.ts.astimezone(timezone(timedelta(hours=8)))) for b in bars]
    assert list(aggregate(BarSeries(bars.inst, "1m", local), "1H")) == list(aggregate(bars, "1H"))


def test_custom_periods_support_all_integer_minutes_with_matching_closed_buckets():
    from datetime import datetime

    from btcquant.data import TIMEFRAME_MINUTES

    for n in range(1, 1441):
        assert TIMEFRAME_MINUTES[f"{n}m"] == n
    assert TIMEFRAME_MINUTES["90m"] == 90
    assert TIMEFRAME_MINUTES["2h"] == 120
    assert TIMEFRAME_MINUTES["1d"] == TIMEFRAME_MINUTES["1D"] == 1440
    bars = synthetic_bars(21)
    start = int(bars[0].ts.timestamp()) // 420 * 420
    source = BarSeries(bars.inst, "1m", [replace(b, ts=datetime.fromtimestamp(start + i * 60, timezone.utc)) for i, b in enumerate(bars)])
    result = aggregate(source, "7m")
    assert len(result) == 3
    assert all(b.is_closed for b in result)
    assert (result[1].ts - result[0].ts).total_seconds() == 420
    assert result[0].vol == sum(b.vol for b in source[:7])
    with pytest.raises(ValueError):
        aggregate(source, "1441m")


class RecordBars(Strategy):
    def __init__(self):
        self.seen = []

    def on_bar(self, ctx, bar):
        self.seen.append(bar.ts)


def test_engine_never_dispatches_an_unclosed_bar():
    bars = synthetic_bars(30)
    rows = list(bars)
    rows[7] = replace(rows[7], is_closed=False)
    rows[-1] = replace(rows[-1], is_closed=False)
    strategy = RecordBars()
    data = FakeData(BarSeries(bars.inst, "1m", rows))
    result = BacktestEngine(data, strategy, BacktestConfig(
        bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1),
    )).run()
    assert len(strategy.seen) == 28
    assert bars[7].ts not in strategy.seen and bars[-1].ts not in strategy.seen
    assert result.gaps[0][2] == 1


@pytest.fixture
def http_source():
    bars = synthetic_bars(240)
    rows = [{"ts": int(b.ts.timestamp()), "o": str(b.open), "h": str(b.high), "l": str(b.low),
             "c": str(b.close), "v": str(b.vol), "closed": b.is_closed} for b in bars]
    requests = []
    inst = swap_instrument()
    spot = spot_instrument()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            parsed = urlparse(self.path)
            query = parse_qs(parsed.query)
            requests.append((parsed.path, query))
            status = 200
            if parsed.path in ("/api/candles", "/api/mark-candles"):
                cursor = int(query.get("end", [2**62])[0])
                limit = int(query["limit"][0])
                payload = {"bars": [r for r in rows if r["ts"] < cursor][-limit:]}
            elif parsed.path == "/api/instruments":
                payload = [{k: (str(v) if isinstance(v, Decimal) else v) for k, v in {
                    "inst_id": i.inst_id, "inst_type": i.inst_type, "ct_val": i.ct_val,
                    "lot_sz": i.lot_sz, "min_sz": i.min_sz, "tick_sz": i.tick_sz, "max_lever": i.max_lever,
                }.items()} for i in (inst, spot)]
            elif parsed.path == "/api/funding/coverage":
                boundary = rows[150]["ts"] * 1000
                payload = [[(rows[0]["ts"] - 60) * 1000, boundary, True],
                           [boundary, (rows[-1]["ts"] + 60) * 1000, True]]
            elif parsed.path == "/api/funding":
                payload = [{"ts": rows[150]["ts"], "rate": "0.000012345678901234"}]
            elif parsed.path == "/api/position-tiers":
                payload = [{"min_sz": "0", "max_sz": None, "mmr": "0.005"}]
            else:
                status, payload = 500, {"error": "database unavailable"}
            body = json.dumps(payload).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", bars, requests
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def test_http_history_paginates_exclusive_end_and_preserves_decimal(http_source):
    base, bars, requests = http_source
    data = HttpDataClient(base, page_size=31)
    got = data.bars(bars.inst, bars[13].ts, bars[217].ts)
    assert list(got) == list(bars)[13:217]
    assert all(q["tf"] == ["1m"] for p, q in requests if p == "/api/candles")
    assert data.instrument(bars.inst) == swap_instrument()
    assert data.funding(bars.inst, bars[0].ts, bars[-1].ts)[0].rate == Decimal("0.000012345678901234")
    assert data.position_tiers(bars.inst) == [(Decimal(0), None, Decimal("0.005"))]


def test_http_aggregation_does_not_truncate_at_page_boundaries(http_source):
    base, bars, _ = http_source
    got = HttpDataClient(base, page_size=17).bars(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1), "1H")
    assert list(got) == list(aggregate(bars, "1H"))
    assert all(b.is_closed for b in got)


def test_http_error_does_not_turn_into_empty_data(http_source):
    base, _, _ = http_source
    with pytest.raises(ApiError, match="HTTP 500.*database unavailable"):
        ApiClient(base).health()


def test_http_pagination_rejects_nonadvancing_server(monkeypatch):
    bars = synthetic_bars(5)
    data = HttpDataClient(page_size=2)
    row = {"ts": int(bars[-1].ts.timestamp()), "o": "68000", "h": "68001", "l": "67999", "c": "68000", "v": "1", "closed": True}
    monkeypatch.setattr(data.api, "candles", lambda *args, **kw: [row])
    with pytest.raises(ApiError, match="分页未向前推进"):
        data.bars(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1))


@pytest.mark.parametrize("patch", [
    {"cash": "NaN"}, {"size": "Infinity"}, {"cash": "0"}, {"fast": "20"},
    {"slow": "-1"}, {"fast": "1.5"}, {"participation": "1.1"}, {"maker": "-0.1"},
    {"leverage": "0"}, {"inst": "ETH-USDT"}, {"timeframe": "0m"},
    {"end": "2025-01-01"}, {"start": "not-a-date"}, {"inst": "BTC-USDT", "leverage": "2"},
])
def test_task_rejects_invalid_parameters_before_loading_data(request_data, patch):
    with pytest.raises(ValueError):
        validate_request({**request_data, **patch})


def test_short_history_reports_missing_minutes_before_sample_size(http_source, request_data, tmp_path):
    from btcquant.run_logging import execution_logging

    base, bars, _ = http_source
    data = HttpDataClient(base)
    end = bars[-1].ts + timedelta(minutes=1)
    request_data.update(inst="BTC-USDT", size="0.001", start=(end - timedelta(minutes=10)).isoformat())
    with execution_logging(tmp_path):
        with pytest.raises(ValueError, match="成交行情缺口"):
            run_request({**request_data, "end": (end + timedelta(minutes=5)).isoformat()}, data)
        with pytest.raises(ValueError, match="至少需要慢线周期"):
            run_request({**request_data, "end": end.isoformat()}, data)
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert text.count("应有 15 根 · 实有 10 根 · 缺失 5 根 · 完整率 66.67%") == 1
    assert text.count("回测数据完整性检查未通过") == 1


def test_report_is_repeatable_complete_and_exportable(http_source, request_data, tmp_path):
    base, bars, _ = http_source
    request_data["end"] = (bars[-1].ts + timedelta(minutes=1)).isoformat()
    data = HttpDataClient(base, page_size=37)
    first = run_request(request_data, data)
    second = run_request(request_data, data)
    assert first == second
    assert first["fills"]
    assert len(first["equity"]) == len(bars)
    assert first["data"]["funding_records"] == 1
    assert first["data"]["tier_records"] == 1
    assert first["metrics"]["fees"] > 0
    assert all(f["ts"] > int(bars[20].ts.timestamp()) for f in first["fills"])
    write_report(first, tmp_path)
    assert json.loads((tmp_path / "report.json").read_text(encoding="utf-8")) == first
    assert all(p.suffix in (".json", ".txt") or p.name == "market.json.gz"
               or (p.name == "experiment" and p.is_dir()) for p in tmp_path.iterdir())
    from btcquant.experiment import load_experiment
    assert load_experiment(tmp_path)[0]["records"]
    assert first["replay"]["snapshot"] == "market.json.gz"
    assert not (tmp_path / "performance.json").exists()
    assert first["orders"] and first["orders"][0]["created_ts"]
    assert (tmp_path / "runtime.txt").is_file()
    assert not (tmp_path / "report.json.tmp").exists()


@pytest.mark.parametrize("packaged", [False, True], ids=["source", "windows-package"])
def test_desktop_worker_runs_as_a_real_subprocess(http_source, request_data, tmp_path, packaged):
    base, bars, _ = http_source
    request_data["end"] = (bars[-1].ts + timedelta(minutes=1)).isoformat()
    config = tmp_path / "request.json"
    config.write_text(json.dumps(request_data), encoding="utf-8")
    repo = Path(__file__).resolve().parents[2]
    root = repo
    flags = []
    if packaged:
        # A checkout or editable install would mask missing runtime imports.
        root = tmp_path / "桌面 包"
        for name in runpy.run_path(str(repo / "env/release_windows.py"))["APP"]:
            dest = root / name
            dest.parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(repo / name, dest)
        flags = ["-I", "-S", "-X", "utf8"]
    script = root / "python/scripts/desktop_backtest.py"
    run = subprocess.run([sys.executable, *flags, str(script), "--config", str(config), "--output", str(tmp_path)],
                         env={**os.environ, "BTCQUANT_API": base, "PYTHONUTF8": "1"}, capture_output=True, timeout=20)
    assert run.returncode == 0, run.stderr.decode("utf-8")
    report = json.loads((tmp_path / "report.json").read_text(encoding="utf-8"))
    assert report["data"]["bars"] == len(bars)
    assert report["fills"]


def test_product_quantity_grid_is_checked(request_data):
    bars = synthetic_bars(100)
    with pytest.raises(ValueError, match="整数倍"):
        run_request({**request_data, "size": "0.015"}, FakeData(bars))


def test_spot_task_does_not_request_derivative_data(request_data):
    bars = synthetic_bars(100, inst="BTC-USDT")
    report = run_request({**request_data, "inst": "BTC-USDT", "size": "0.001"}, FakeData(bars, spot_instrument()))
    assert report["data"]["funding_records"] == 0
    assert report["data"]["tier_records"] == 0


def test_notebook_can_save_any_strategy_and_arbitrary_parameters(tmp_path):
    bars = synthetic_bars(30, inst="BTC-USDT")
    result = BacktestEngine(FakeData(bars, spot_instrument()), RecordBars(), BacktestConfig(
        bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1),
    )).run()
    folder = save_backtest(result, strategy_name="MyCustomStrategy", parameters={"threshold": Decimal("0.123456789012345678")}, folder=tmp_path)
    report = json.loads((folder / "report.json").read_text(encoding="utf-8"))
    assert report["config"]["strategy"] == "MyCustomStrategy"
    assert report["config"]["parameters"]["threshold"] == "0.123456789012345678"
    assert "fast" not in report["config"]
    assert report["data"]["bars"] == 30
    with pytest.raises(FileExistsError):
        save_backtest(result, folder=folder)


def test_notebook_method_source_is_checked_when_class_source_is_unavailable(monkeypatch):
    import inspect

    from btcquant.strategy import validate_strategy_source

    class NotebookClock(Strategy):
        def on_bar(self, ctx, bar):
            from datetime import datetime
            datetime.now()

    original = inspect.getsource
    def notebook_getsource(value):
        if value is NotebookClock:
            raise OSError("IPython class")
        return original(value)
    monkeypatch.setattr(inspect, "getsource", notebook_getsource)
    with pytest.raises(StrategyViolation, match="读真实时间"):
        validate_strategy_source(NotebookClock)


def test_bundled_strategy_runs_from_single_file_and_replays_offline(http_source, tmp_path, monkeypatch):
    from btcquant.experiment import replay_script

    base, bars, _ = http_source
    root = Path(__file__).resolve().parents[1]
    script = tmp_path / "imported" / "strategy.py"
    script.parent.mkdir()
    shutil.copyfile(root / "strategies/ma_cross.py", script)
    report_dir = tmp_path / "result"
    env = {
        **os.environ,
        "BTCQUANT_API": base,
        "PYTHONPATH": os.pathsep.join(filter(None, (str(root), os.getenv("PYTHONPATH")))),
        "BTCQUANT_REPORT_DIR": str(report_dir),
        "BTCQUANT_REPLAY_END": (bars[-1].ts + timedelta(minutes=1)).isoformat(),
        "PYTHONUTF8": "1",
        "PYTHONIOENCODING": "utf-8",
        "PYTHONNOUSERSITE": "1",
    }
    run = subprocess.run(
        [sys.executable, str(script)], env=env, capture_output=True, timeout=30,
    )
    assert run.returncode == 0, run.stderr.decode("utf-8")
    report = json.loads((report_dir / "report.json").read_text(encoding="utf-8"))
    assert report["config"]["strategy"] == "双均线测试"
    assert report["config"]["order_unit"] == "USDT"
    assert report["data"]["bars"] == len(bars)
    assert {fill["side"] for fill in report["fills"]} == {"buy", "sell"}
    assert not report["rejections"]
    # 模拟英文 Windows 上父进程的默认代码页，子进程仍须能输出中文。
    monkeypatch.setenv("PYTHONUTF8", "0")
    monkeypatch.setenv("PYTHONIOENCODING", "cp1252")
    rerun = replay_script(report_dir, tmp_path / "replay")
    assert "回测报告" in (rerun / "stdout.log").read_text(encoding="utf-8")
    assert json.loads((rerun / "replay-check.json").read_text())["matched"]
