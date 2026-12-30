"""策略启动前的数据核验。时间与结算间隔均为人为构造，测试不访问网络。"""
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from decimal import Decimal

import pytest
from conftest import spot_instrument, swap_instrument, synthetic_bars

from btcquant import BacktestConfig, BacktestEngine, Strategy
from btcquant.data import BarSeries, FundingRate, MemoryData
from btcquant.experiment import FrozenData
from btcquant.run_logging import execution_logging


class Probe(Strategy):
    started = False

    def on_start(self, ctx):
        self.started = True

    def on_bar(self, ctx, bar):
        pass


def source(*, spot=False, missing=None, mark_gap=None, unknown=False, lost=False):
    inst = spot_instrument() if spot else swap_instrument()
    bars = synthetic_bars(12, inst=inst.inst_id)
    start = bars[0].ts
    minute = timedelta(minutes=1)
    def at(i):
        return int((start + i * minute).timestamp()) * 1000
    # 实际结算间距不固定，最后一个时点恰好等于不包含的右边界。
    records = [FundingRate(start + i * minute, Decimal("0.0001"))
               for i in (2, 7, 9, 12) if not (lost and i == 7)]
    def series(gap):
        skip = gap if isinstance(gap, set) else {gap}
        return BarSeries(inst.inst_id, "1m", [b for i, b in enumerate(bars) if i not in skip])
    data = MemoryData(series(missing), inst, records, mark_bars=series(mark_gap))
    data.requires_preflight = True
    data._funding_windows = [(at(a), at(b), True) for a, b in [(-3, 2), (2, 7), (7, 9), (9, 12)]
                             if not (unknown and a == 2)]
    cfg = BacktestConfig(inst.inst_id, start, start + 12 * minute, use_position_tiers=False)
    return data, cfg


@pytest.mark.parametrize("options,label", [
    ({"missing": 0}, "成交行情缺口"),
    ({"missing": 5}, "成交行情缺口"),
    ({"missing": 11}, "成交行情缺口"),
    ({"mark_gap": 4}, "标记价格缺口"),
    ({"lost": True}, "资金费率缺失"),
    ({"unknown": True}, "资金费率覆盖尚未核实"),
])
def test_before_strategy_start(options, label):
    data, cfg = source(**options)
    strategy = Probe()
    with pytest.raises(ValueError, match=label):
        BacktestEngine(data, strategy, cfg).run()
    assert not strategy.started


def test_windows_and_snapshot_replay_are_self_contained():
    data, cfg = source()
    frozen = MemoryData.load(data, cfg.inst, cfg.start, cfg.end)
    result = BacktestEngine(frozen, Probe(), cfg).run()
    assert result.data_summary["funding_records"] == 3
    replay = BacktestEngine(FrozenData(result.input_snapshot), Probe(), cfg).run()
    assert replay.data_summary["funding_records"] == 3
    cfg.start += timedelta(minutes=3)
    cfg.end = cfg.start + timedelta(minutes=4)
    result = BacktestEngine(frozen, Probe(), cfg).run()
    assert result.data_summary["funding_records"] == 0
    assert result.data_summary["funding_verified"] is True


def test_spot_and_opt_out_do_not_require_funding_but_bar_mode_still_checks_it():
    data, cfg = source(spot=True, unknown=True, mark_gap=5)
    BacktestEngine(data, Probe(), cfg).run()
    data, cfg = source(unknown=True)
    cfg.execution_mode = "bar"
    with pytest.raises(ValueError, match="资金费率覆盖"):
        BacktestEngine(data, Probe(), cfg).run()
    cfg.include_funding = False
    BacktestEngine(data, Probe(), cfg).run()

def test_before_listing_is_not_a_repairable_minute():
    data, cfg = source(spot=True)
    data._instrument = replace(data._instrument, listed_at=int(cfg.start.timestamp()) + 72)
    strategy = Probe()
    with pytest.raises(ValueError, match="早于上市.*00:01 UTC"):
        BacktestEngine(data, strategy, cfg).run()
    assert not strategy.started
    cfg.start += timedelta(minutes=1)
    BacktestEngine(data, strategy, cfg).run()
    assert strategy.started


def test_all_series_logged_before_start_even_if_script_catches_error(tmp_path):
    data, cfg = source(missing={0, 1, 5, 8, 9, 10, 11}, mark_gap={2, 6}, lost=True)
    data._funding_windows[-1] = (*data._funding_windows[-1][:2], False)
    strategy = Probe()
    with execution_logging(tmp_path):
        print("保留前一次输出")
        with pytest.raises(ValueError, match="成交行情缺口、标记价格缺口、资金费率缺失"):
            BacktestEngine(data, strategy, cfg).run()
    assert not strategy.started
    assert list(tmp_path.iterdir()) == [tmp_path / "runtime.txt"]
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert "保留前一次输出" in text
    assert "[ERROR] BTC-USDT-SWAP 回测数据完整性检查未通过" in text
    assert "成交行情 · 1m · 应有 12 根 · 实有 5 根 · 缺失 7 根 · 完整率 41.67%" in text
    assert "共 3 段" in text
    assert "00:00 UTC 至 2026-01-01 00:01 UTC  缺失 2 根" in text
    assert "00:05 UTC  缺失 1 根" in text
    assert "00:08 UTC 至 2026-01-01 00:11 UTC  缺失 4 根" in text
    assert "标记价格 · 1m · 应有 12 根 · 实有 10 根 · 缺失 2 根 · 完整率 83.33%" in text
    assert "00:02 UTC  缺失 1 根" in text and "00:06 UTC  缺失 1 根" in text
    assert "资金费率 · 应有 3 条 · 实有 1 条 · 缺失 2 条 · 完整率 33.33%" in text
    assert "00:07 UTC  缺失 1 条结算记录" in text and "00:09 UTC  缺失 1 条结算记录" in text
    assert "已阻止回测启动" in text and "缺口补齐" in text


def test_uncaught_failure_is_logged_once_and_opted_out_series_are_skipped(tmp_path):
    data, cfg = source(missing={5, 8}, mark_gap=2, lost=True)
    cfg.mark_price_mode = "trade"
    cfg.include_funding = False
    with pytest.raises(ValueError, match="成交行情缺口"), execution_logging(tmp_path):
        BacktestEngine(data, Probe(), cfg).run()
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert text.count("完整率 83.33%") == 1
    assert text.count("00:05 UTC  缺失") == text.count("00:08 UTC  缺失") == 1
    assert "标记价格缺口" not in text and "资金费率缺失" not in text
    assert "Traceback" in text


def test_unknown_funding_reports_every_unverified_interval_without_guessing(monkeypatch):
    monkeypatch.delenv("BTCQUANT_REPORT_DIR", raising=False)
    data, cfg = source(unknown=True, lost=True)
    data._funding_windows.pop()
    with pytest.raises(ValueError) as error:
        BacktestEngine(data, Probe(), cfg).run()
    text = str(error.value)
    assert "已确认缺失 1 条" in text and "全区间完整率未知" in text
    assert "00:02 UTC, 2026-01-01 00:07 UTC)" in text
    assert "00:09 UTC, 2026-01-01 00:12 UTC)" in text
    assert "00:07 UTC  缺失 1 条" in text
    assert "00:02 UTC  结算记录未匹配核验窗口" in text


def test_empty_history_and_unclosed_bars_do_not_count_partial_boundaries(tmp_path, monkeypatch):
    data, cfg = source(spot=True)
    cfg.start += timedelta(seconds=1)
    cfg.end -= timedelta(seconds=1)
    cfg.execution_mode = "bar"
    data._series = BarSeries(cfg.inst, "1m", [replace(b, is_closed=False) for b in data.series])
    monkeypatch.setenv("BTCQUANT_REPORT_DIR", str(tmp_path))
    with pytest.raises(ValueError, match="成交行情缺口"):
        BacktestEngine(data, Probe(), cfg).run()
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert "应有 10 根 · 实有 0 根 · 缺失 10 根 · 完整率 0.00%" in text
    assert "00:01 UTC 至 2026-01-01 00:10 UTC  缺失 10 根" in text
    assert all("[ERROR]" in line for line in text.splitlines())


def test_bar_mode_uses_calendar_months_and_skips_partial_edges(monkeypatch):
    monkeypatch.delenv("BTCQUANT_REPORT_DIR", raising=False)
    data, cfg = source(spot=True)
    cfg.execution_mode, cfg.timeframe = "bar", "1M"
    cfg.start = datetime(2024, 1, 2, tzinfo=timezone.utc)
    cfg.end = datetime(2024, 6, 15, tzinfo=timezone.utc)
    data._series = BarSeries(cfg.inst, "1M", [
        replace(data.series[0], ts=cfg.start.replace(month=i, day=1)) for i in (2, 5)
    ])
    with pytest.raises(ValueError) as error:
        BacktestEngine(data, Probe(), cfg).run()
    assert "1M · 应有 4 根 · 实有 2 根 · 缺失 2 根 · 完整率 50.00%" in str(error.value)
    assert "2024-03-01 00:00 UTC 至 2024-04-01 00:00 UTC" in str(error.value)


def test_no_gap_limit_and_no_error_on_complete_history(tmp_path):
    data, cfg = source(spot=True)
    with execution_logging(tmp_path):
        BacktestEngine(data, Probe(), cfg).run()
    assert "缺口" not in (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    total = 502
    bars = synthetic_bars(total, inst=cfg.inst)
    cfg.end = cfg.start + timedelta(minutes=total)
    data._execution = BarSeries(cfg.inst, "1m", bars[::2])
    with pytest.raises(ValueError), execution_logging(tmp_path):
        BacktestEngine(data, Probe(), cfg).run()
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert "共 251 段" in text
    assert text.count("  缺失 1 根") == 251
    assert "08:21 UTC  缺失 1 根" in text


def test_strict_minute_snapshot_reports_gaps_without_requiring_funding_windows(tmp_path):
    data, cfg = source(missing={1, 2, 6}, mark_gap=8, unknown=True)
    data.requires_preflight = False
    cfg.execution_mode = "minute"
    with pytest.raises(ValueError, match="缺少成交行情"), execution_logging(tmp_path):
        BacktestEngine(data, Probe(), cfg).run()
    text = (tmp_path / "runtime.txt").read_text(encoding="utf-8")
    assert "缺失 3 根 · 完整率 75.00%" in text
    assert "缺失 1 根 · 完整率 91.67%" in text
    assert "资金费率覆盖尚未核实" not in text
