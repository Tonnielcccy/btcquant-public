"""参数网格：展开、执行、排序与 CSV 汇总。"""

import csv

import pytest

from btcquant.sweep import best, expand_grid, run_grid, write_results_csv


def runner(params):
    if params["x"] == 2:
        raise RuntimeError("boom")
    return {"metrics": {"total_return": params["x"] / 10, "sharpe": float(params["x"])}}


def test_expand_grid_is_sorted_and_complete():
    grid = expand_grid(x=[1, 2], y=["a", "b"])
    assert grid == [
        {"x": 1, "y": "a"},
        {"x": 1, "y": "b"},
        {"x": 2, "y": "a"},
        {"x": 2, "y": "b"},
    ]
    assert expand_grid({"only": [7]}) == [{"only": 7}]
    with pytest.raises(ValueError, match="至少需要一个参数"):
        expand_grid()
    with pytest.raises(ValueError, match="没有候选值"):
        expand_grid(x=[])


def test_run_grid_preserves_order_and_isolates_failures():
    rows = run_grid(runner, expand_grid(x=[1, 2, 3]))
    assert [row["params"]["x"] for row in rows] == [1, 2, 3]
    assert [row["ok"] for row in rows] == [True, False, True]
    assert "boom" in rows[1]["error"]
    assert rows[1]["result"] is None
    assert best(rows)["params"]["x"] == 3


def test_run_grid_with_workers_keeps_grid_order():
    rows = run_grid(runner, expand_grid(x=[1, 2, 3]), workers=2)
    assert [row["params"]["x"] for row in rows] == [1, 2, 3]
    with pytest.raises(ValueError):
        run_grid(runner, [], workers=0)


def test_write_results_csv_flattens_params_and_metrics(tmp_path):
    rows = run_grid(runner, expand_grid(x=[1, 2, 3]))
    target = write_results_csv(tmp_path / "sweep.csv", rows)
    with target.open(encoding="utf-8-sig", newline="") as handle:
        records = list(csv.DictReader(handle))
    assert len(records) == 3
    assert {"ok", "error", "param.x", "metric.total_return", "metric.sharpe"} <= set(records[0])
    assert records[0]["param.x"] == "1"
    assert records[1]["ok"] == "0"
    assert "boom" in records[1]["error"]
    assert float(records[2]["metric.total_return"]) == 0.3


def test_best_skips_failed_rows_and_missing_metrics():
    rows = [
        {"ok": True, "result": {"metrics": {"total_return": 0.1}}},
        {"ok": False, "error": "x", "result": None},
        {"ok": True, "result": {"metrics": {}}},
    ]
    assert best(rows) is rows[0]
    assert best(rows, metric="missing") is None
    assert best(rows, reverse=False) is rows[0]


def _process_runner(params):
    import os
    from decimal import Decimal

    return {"pid": os.getpid(), "metrics": {"value": Decimal("1.012345678901234567") * params["x"]}}


def test_spawn_checkpoint_keeps_order_and_decimal(tmp_path):
    import os

    checkpoint = tmp_path / "grid.sqlite"
    grid = expand_grid(x=[3, 1, 2])
    rows = run_grid(
        _process_runner, grid, backend="process", workers=2, checkpoint=checkpoint, run_id="data1"
    )
    assert all(row["result"]["pid"] != os.getpid() for row in rows)
    assert [row["params"] for row in rows] == grid
    assert (
        run_grid(
            lambda _: pytest.fail("已完成组合不应再次执行"),
            grid,
            checkpoint=checkpoint,
            run_id="data1",
        )
        == rows
    )
    with pytest.raises(ValueError, match="不匹配"):
        run_grid(runner, grid, checkpoint=checkpoint, run_id="data2")
    with pytest.raises(ValueError, match="不匹配"):
        run_grid(runner, grid[::-1], checkpoint=checkpoint, run_id="data1")


def test_cancellation_resumes_only_unfinished_or_failed_rows(tmp_path):
    from concurrent.futures import CancelledError

    done = []
    opts = {"checkpoint": tmp_path / "resume.db", "run_id": "prices-v1"}
    grid = expand_grid(x=[1, 2, 3, 4])
    with pytest.raises(CancelledError):
        run_grid(runner, grid, on_result=done.append, cancelled=lambda: len(done) == 2, **opts)
    retried = []

    def retry(params):
        retried.append(params["x"])
        return {"metrics": {"total_return": 1}}

    rows = run_grid(retry, grid, **opts)
    assert retried == [2, 3, 4]
    assert all(row["ok"] for row in rows)
    assert rows[0] == done[0]


def test_walk_forward_does_not_fit_on_test_windows_and_ranges_break_at_errors():
    from datetime import datetime, timedelta, timezone

    from btcquant import cost_sensitivity, stable_ranges, walk_forward

    start = datetime(2025, 1, 1, tzinfo=timezone.utc)
    day = timedelta(days=1)
    calls = []

    def evaluate(params, *, start, end):
        calls.append((start, end, params["x"]))
        direction = 1 if (end - start) == 2 * day else -1
        return {"metrics": {"total_return": direction * params["x"]}}

    result = walk_forward(
        evaluate, expand_grid(x=[1, 2]), start=start, end=start + 4 * day, train=2 * day, test=day
    )
    assert len(result) == 2
    assert calls[2] == (start + 2 * day, start + 3 * day, 2)
    assert calls[5] == (start + 3 * day, start + 4 * day, 2)
    assert all(row["out_of_sample"]["result"]["metrics"]["total_return"] == -2 for row in result)
    rows = run_grid(runner, expand_grid(x=[1, 2, 3, 4]))
    assert [(r["low"], r["high"]) for r in stable_ranges(rows, "x", threshold=0)] == [
        (1, 1),
        (3, 4),
    ]
    assert best(rows, "result.metrics.sharpe")["params"]["x"] == 4
    scenarios = cost_sensitivity(
        lambda p: p["fee"] * p["size"], {"size": 5}, scenarios=[{"fee": 1}, {"fee": 2}]
    )
    assert [r["result"] for r in scenarios] == [5, 10]
