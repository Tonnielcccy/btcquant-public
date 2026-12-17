"""完整归档必须在没有行情服务的条件下重现结果，损坏输入必须失败。"""
import json
from datetime import timedelta
from decimal import Decimal as D

import pytest
from conftest import FakeData, spot_instrument, swap_instrument, synthetic_bars

from btcquant import BacktestConfig, BacktestEngine, Fees, Strategy, save_backtest
from btcquant.data import BarSeries, FundingRate, MemoryData
from btcquant.desktop_backtest import make_report
from btcquant.experiment import _signature, load_experiment, replay_backtest, replay_script


class RoundTrip(Strategy):
    def __init__(self, inst="BTC-USDT-SWAP"):
        self.inst = inst

    def on_bar(self, ctx, bar):
        count = ctx.state.get("count", 0)
        ctx.state["count"] = count + 1
        if count == 0:
            ctx.submit(self.inst, "buy", D(".01"))
        if count == 2:
            ctx.close_position(self.inst)


@pytest.mark.parametrize("swap,unit", [(False, "native"), (True, "native"), (True, "USDT")])
def test_minute_archive_replays_full_inputs_without_source(tmp_path, swap, unit):
    inst = swap_instrument() if swap else spot_instrument()
    bars = synthetic_bars(20, inst=inst.inst_id)
    marks = synthetic_bars(20, inst=inst.inst_id, base=D("68100")) if swap else None
    data = MemoryData(bars, inst,
                      [FundingRate(bars[8].ts, D(".0001"))] if swap else [],
                      [(D(0), D(1000000000), D(".005"))] if swap else [], mark_bars=marks)
    cfg = BacktestConfig(inst.inst_id, bars[0].ts, bars[-1].ts + timedelta(minutes=1),
                         timeframe="5m", order_unit=unit, execution_mode="minute",
                         mark_price_mode="required" if swap else "auto")
    result = BacktestEngine(data, RoundTrip(inst.inst_id), cfg).run()
    assert len(result.fills) == 2
    folder = save_backtest(result, folder=tmp_path / "original")
    payload, manifest = load_experiment(folder)
    assert "experiment/sdk/btcquant/engine.py" in manifest["files"]
    assert payload["decimal"]["prec"]
    # 原数据源已变，重跑仍使用归档的 1m、mark、资金费和产品规则。
    data._series = BarSeries(inst.inst_id, "1m", [])
    rerun = replay_backtest(folder, RoundTrip(inst.inst_id))
    assert rerun.equity == result.equity
    assert rerun.fills == result.fills
    assert _signature(make_report(rerun)) == _signature(make_report(result))


def test_legacy_bar_mode_records_funding_lookup_and_optional_absence(tmp_path):
    bars = synthetic_bars(25)
    source = FakeData(bars, fundings=[FundingRate(bars[8].ts, D(".01"))])
    cfg = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1),
                         timeframe="5m", fees=Fees(), execution_mode="bar")
    result = BacktestEngine(source, RoundTrip(), cfg).run()
    assert "execution_bars" not in result.input_snapshot["available"]
    folder = save_backtest(result, folder=tmp_path)
    assert replay_backtest(folder, RoundTrip()).equity == result.equity


@pytest.mark.parametrize("relative", ["experiment/inputs.json.gz", "experiment/sdk/btcquant/broker.py",
                                      "experiment.json"])
def test_archive_corruption_is_rejected_before_execution(tmp_path, relative):
    bars = synthetic_bars(6)
    cfg = BacktestConfig(bars.inst, bars[0].ts, bars[-1].ts + timedelta(minutes=1))
    save_backtest(BacktestEngine(FakeData(bars), RoundTrip(), cfg).run(), folder=tmp_path)
    with (tmp_path / relative).open("ab") as file:
        file.write(b"changed")
    with pytest.raises(ValueError, match="校验失败"):
        load_experiment(tmp_path)


@pytest.mark.parametrize("transport", ["memory", "http", "pg"])
def test_complete_script_reruns_with_frozen_sdk_in_new_directory(tmp_path, transport):
    from btcquant.desktop_runner import run_script

    entry = tmp_path / "source" / "entry.py"
    entry.parent.mkdir()
    entry.write_text('''from datetime import datetime, timedelta, timezone
from decimal import Decimal as D
from btcquant import Bar, BarSeries, Instrument, MemoryData, backtest, save_backtest
T = datetime(2026, 1, 1, tzinfo=timezone.utc)
I = Instrument("BTC-USDT", "SPOT", None, D(".00001"), D(".00001"), D(".1"), None)
bars = BarSeries(I.inst_id, "1m", [Bar(T+timedelta(minutes=n), D(100), D(101), D(99), D(100), D(100), True) for n in range(8)])
def strategy(ctx, bar):
    n = ctx.state.get("n", 0)
    ctx.state["n"] = n+1
    if n == 0: ctx.buy(1)
    if n == 4: ctx.close()
if __name__ == "__main__":
    result = backtest(I.inst_id, T, T+timedelta(minutes=8), strategy, data=MemoryData(bars, I))
    save_backtest(result, strategy_name="测试")
''', encoding="utf-8")
    if transport != "memory":
        client_name = "HttpDataClient" if transport == "http" else "DataClient"
        code = entry.read_text(encoding="utf-8")
        code = code.replace("from btcquant import Bar,", f"from btcquant import {client_name}, Bar,")
        endpoint = "http://127.0.0.1:1" if transport == "http" else "postgres://test@127.0.0.1:1/test"
        code = code.replace("data=MemoryData(bars, I)", "data=client")
        code = code.replace('if __name__ == "__main__":',
                            f'if __name__ == "__main__":\n    client = {client_name}({endpoint!r})')
        if transport == "pg":
            code += "    client.close()\n"
        entry.write_text(code, encoding="utf-8")
    original = tmp_path / "original"
    original.mkdir()
    # 与桌面任务一致，入口在已冻结工作区内。
    workspace = original / "workspace"
    workspace.mkdir()
    import shutil
    shutil.copyfile(entry, workspace / "entry.py")
    (original / "run.json").write_text(json.dumps({"entry": "entry.py"}), encoding="utf-8")
    with pytest.MonkeyPatch.context() as patch:
        patch.setenv("BTCQUANT_REPORT_DIR", str(original))
        if transport != "memory":
            from datetime import datetime, timezone

            from btcquant import DataClient, HttpDataClient
            from btcquant.data import Bar

            start = datetime(2026, 1, 1, tzinfo=timezone.utc)
            series = BarSeries("BTC-USDT", "1m", [
                Bar(start+timedelta(minutes=n), D(100), D(101), D(99), D(100), D(100), True)
                for n in range(8)])
            client_type = HttpDataClient if transport == "http" else DataClient
            patch.setattr(client_type, "instrument", lambda *args: spot_instrument())
            patch.setattr(client_type, "execution_bars", lambda *args: series)
        run_script(workspace / "entry.py", original)
    before = (original / "report.json").read_bytes()
    output = replay_script(original, tmp_path / "rerun")
    assert json.loads((output / "replay-check.json").read_text())["matched"] is True
    assert (original / "report.json").read_bytes() == before
    with pytest.raises(ValueError, match="原始归档之外"):
        replay_script(original, original / "nested")
    with (original / "workspace/entry.py").open("a", encoding="utf-8") as file:
        file.write("\nraise RuntimeError('changed')\n")
    with pytest.raises(ValueError, match="校验失败"):
        replay_script(original)


def test_old_report_remains_viewable_but_cannot_claim_offline_replay(tmp_path):
    (tmp_path / "report.json").write_text('{"schema_version":1}', encoding="utf-8")
    with pytest.raises(ValueError, match="旧报告"):
        load_experiment(tmp_path)


def test_notebook_function_can_replay_without_a_script_entry(tmp_path):
    from btcquant import backtest

    def strategy(ctx, bar):
        n = ctx.state.get("n", 0)
        ctx.state["n"] = n + 1
        if n == 0:
            ctx.buy(".01")
        if n == 2:
            ctx.close()

    bars = synthetic_bars(6, inst="BTC-USDT")
    result = backtest("BTC-USDT", bars[0].ts, bars[-1].ts + timedelta(minutes=1), strategy,
                      timeframe="1m", data=MemoryData(bars, spot_instrument()))
    folder = save_backtest(result, folder=tmp_path)
    assert load_experiment(folder)[1]["entry"] is None
    assert replay_backtest(folder, strategy).fills == result.fills
