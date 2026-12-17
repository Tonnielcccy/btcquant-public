"""确定性参数扫描：展开网格、逐组执行、汇总结果。

只负责"跑很多次并收集"，不规定 runner 具体做什么——传
`BacktestEngine(...).run()` 也行，传一次 HTTP 回测也行：

    grid = expand_grid(fast=[5, 10, 20], slow=[40, 60])
    rows = run_grid(lambda p: {"metrics": run_once(**p)}, grid)
    write_results_csv("runtime/sweep.csv", rows)

约束：
  * 结果顺序与网格顺序一致（多线程也一样），方便复现；
  * 单个组合抛异常不会中断整批，错误记在该行；
  * 不做隐式的随机/时间戳，输出可以直接 diff。
"""

from __future__ import annotations

import csv
import hashlib
import itertools
import json
import math
import multiprocessing
import sqlite3
import tempfile
from collections import deque
from concurrent.futures import CancelledError, ProcessPoolExecutor, ThreadPoolExecutor, TimeoutError
from contextlib import ExitStack, closing
from datetime import date, datetime, timedelta
from decimal import Decimal
from functools import partial
from pathlib import Path
from typing import Any, Callable, Iterable, Mapping, Sequence

Runner = Callable[[dict], dict]


def expand_grid(
    params: Mapping[str, Sequence[Any]] | None = None, **kwargs: Sequence[Any]
) -> list[dict]:
    """展开参数组合，键按字典序排序，因此顺序稳定。

    `expand_grid(fast=[5, 10], slow=[20])`
    → `[{"fast": 5, "slow": 20}, {"fast": 10, "slow": 20}]`
    """
    merged = dict(params or {})
    merged.update(kwargs)
    if not merged:
        raise ValueError("网格至少需要一个参数")
    keys = sorted(merged)
    columns = []
    for key in keys:
        values = list(merged[key])
        if not values:
            raise ValueError(f"参数 {key} 没有候选值")
        columns.append(values)
    return [dict(zip(keys, combo)) for combo in itertools.product(*columns)]


def _one(runner, params):
    try:
        result = runner(dict(params))
        return {"params": params, "ok": True, "result": result, "error": None}
    except Exception as exc:
        return {
            "params": params,
            "ok": False,
            "result": None,
            "error": f"{type(exc).__name__}: {exc}",
        }


def _init_process(runner, initializer, initargs):
    # 只在子进程设置，每个进程仅反序列化一次策略和共享的只读输入。
    global _process_runner
    _process_runner = runner
    if initializer is not None:
        initializer(*initargs)


_process_runner: Runner


def _process_one(params):
    return _one(_process_runner, params)


def _pack(value):
    if isinstance(value, Decimal):
        return ["decimal", str(value)]
    if isinstance(value, (date, datetime)):
        return [type(value).__name__, value.isoformat()]
    if isinstance(value, dict):
        if not all(isinstance(k, str) for k in value):
            raise TypeError("断点仅支持字符串字典键")
        return ["dict", {k: _pack(v) for k, v in value.items()}]
    if isinstance(value, (list, tuple)):
        return [type(value).__name__, [_pack(v) for v in value]]
    return ["scalar", value]


def _unpack(pair):
    kind, value = pair
    if kind == "dict":
        return {k: _unpack(v) for k, v in value.items()}
    if kind in ("tuple", "list"):
        return (tuple if kind == "tuple" else list)(_unpack(v) for v in value)
    return {
        "date": date.fromisoformat,
        "datetime": datetime.fromisoformat,
        "decimal": Decimal,
        "scalar": lambda x: x,
    }[kind](value)


def _open_checkpoint(stack, path, run_id, items):
    if not isinstance(run_id, str) or not run_id.strip():
        raise ValueError("使用断点时需提供 run_id 标识策略版本、数据和成本设置")
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    config = json.dumps([1, run_id, _pack(items)], sort_keys=True, allow_nan=False)
    signature = hashlib.sha256(config.encode()).hexdigest()
    db = stack.enter_context(closing(sqlite3.connect(path)))
    with db:
        db.execute("CREATE TABLE IF NOT EXISTS batch (id INTEGER PRIMARY KEY, fingerprint TEXT)")
        db.execute("CREATE TABLE IF NOT EXISTS results (idx INTEGER PRIMARY KEY, payload TEXT)")
        db.execute("INSERT OR IGNORE INTO batch VALUES (1,?)", (signature,))
        if db.execute("SELECT fingerprint FROM batch WHERE id=1").fetchone()[0] != signature:
            raise ValueError("断点与当前 run_id 或参数网格不匹配")
    return db


def run_grid(
    runner: Runner,
    grid: Iterable[dict],
    *,
    workers: int = 1,
    on_result: Callable[[dict], None] | None = None,
    backend: str = "thread",
    checkpoint: str | Path | None = None,
    run_id: str | None = None,
    cancelled: Callable[[], bool] | None = None,
    initializer: Callable | None = None,
    initargs: tuple = (),
) -> list[dict]:
    """保持网格顺序。进程模式请用模块级函数和 __main__ 守卫。

    断点保存已成功组合，失败组合下次重试。取消会抛出 CancelledError，
    停止提交并撤销排队任务，等待已开始的任务自行结束。
    """
    if workers < 1:
        raise ValueError("workers 必须 ≥ 1")
    if backend not in ("thread", "process"):
        raise ValueError("backend 必须为 thread 或 process")
    items = [dict(item) for item in grid]
    rows: list[dict] = []

    def check_cancel():
        if cancelled is not None and cancelled():
            raise CancelledError("参数扫描已取消")

    with ExitStack() as stack:
        db = _open_checkpoint(stack, checkpoint, run_id, items) if checkpoint is not None else None
        cached = dict(db.execute("SELECT idx, payload FROM results")) if db is not None else {}
        remaining = iter(i for i in range(len(items)) if i not in cached)
        submit = None
        check_cancel()
        if len(cached) < len(items):
            if backend == "process":
                pool = ProcessPoolExecutor(
                    workers,
                    mp_context=multiprocessing.get_context("spawn"),
                    initializer=_init_process,
                    initargs=(runner, initializer, initargs),
                )
                submit = partial(pool.submit, _process_one)
            elif workers > 1:
                pool = ThreadPoolExecutor(workers, initializer=initializer, initargs=initargs)
                submit = partial(pool.submit, _one, runner)
            elif initializer is not None:
                initializer(*initargs)
            if submit is not None:
                stack.callback(pool.shutdown, wait=True, cancel_futures=True)
        pending = deque()
        for index, params in enumerate(items):
            check_cancel()
            if index in cached:
                row = {
                    "params": params,
                    "ok": True,
                    "result": _unpack(json.loads(cached[index])),
                    "error": None,
                }
            else:
                if submit is None:
                    row = _one(runner, params)
                else:
                    while len(pending) < workers:
                        upcoming = next(remaining, None)
                        if upcoming is None:
                            break
                        pending.append(submit(items[upcoming]))
                    future = pending.popleft()
                    while True:
                        check_cancel()
                        try:
                            row = future.result(timeout=0.1)
                            break
                        except TimeoutError:
                            if future.done():
                                row = future.result()
                                break
                if db is not None and row["ok"]:
                    payload = json.dumps(_pack(row["result"]), ensure_ascii=False, allow_nan=False)
                    with db:
                        db.execute("INSERT OR REPLACE INTO results VALUES (?,?)", (index, payload))
            rows.append(row)
            if on_result is not None:
                on_result(row)
    return rows


def _metric(row: dict, path: str) -> Any:
    """从结果行里取指标；`total_return` 默认去 `result["metrics"]` 下找。

    也支持显式路径（`metrics.sharpe` / `result.metrics.sharpe`）。
    """
    value: Any = row.get("result")
    if not isinstance(value, dict):
        return None
    parts = path.removeprefix("result.").split(".")
    metrics = value.get("metrics")
    if "metrics" not in parts and isinstance(metrics, dict) and parts[0] in metrics:
        parts = ["metrics", *parts]
    for part in parts:
        if not isinstance(value, dict) or part not in value:
            return None
        value = value[part]
    return value


def best(
    rows: Iterable[dict], metric: str = "total_return", *, reverse: bool = True
) -> dict | None:
    """按某个指标挑最好的一行；失败行和非数值会被跳过。"""
    candidates = []
    for row in rows:
        if not row.get("ok"):
            continue
        value = _metric(row, metric)
        if (
            isinstance(value, (int, float, Decimal))
            and not isinstance(value, bool)
            and math.isfinite(value)
        ):
            candidates.append((float(value), row))
    if not candidates:
        return None
    return (max if reverse else min)(candidates, key=lambda pair: pair[0])[1]


def walk_forward(
    runner,
    grid,
    *,
    start,
    end,
    train: timedelta,
    test: timedelta,
    metric="total_return",
    reverse=True,
    workers=1,
    backend="thread",
):
    """按左闭右开窗口滚动。runner(params, *, start, end) 必须仅读取给定区间。
    训练选参后只用胜出组合执行紧随的完整验证窗，验证窗互不重叠。
    """
    if not isinstance(start, datetime) or not isinstance(end, datetime):
        raise TypeError("start 和 end 必须为 datetime")
    if train <= timedelta(0) or test <= timedelta(0) or start + train + test > end:
        raise ValueError("至少需要一个完整且长度为正的训练和验证窗口")
    grid = list(grid)
    windows = []
    split = start + train
    while split + test <= end:
        rows = run_grid(
            partial(runner, start=split - train, end=split), grid, workers=workers, backend=backend
        )
        winner = best(rows, metric, reverse=reverse)
        validation = None
        if winner is not None:
            validation = _one(
                partial(runner, start=split, end=split + test), dict(winner["params"])
            )
        windows.append(
            {
                "train_start": split - train,
                "test_start": split,
                "test_end": split + test,
                "training": rows,
                "winner": winner,
                "out_of_sample": validation,
            }
        )
        split += test
    return windows


def stable_ranges(rows, parameter, *, threshold, metric="total_return", reverse=True):
    """固定其他参数后，返回指标达标的连续候选点区间。失败点切断区间。"""
    groups = {}
    for row in rows:
        fixed = dict(row["params"])
        x = fixed.pop(parameter)
        if not isinstance(x, (int, float, Decimal)) or not math.isfinite(x):
            raise ValueError("稳定区间要求有限数值参数")
        key = json.dumps(_pack(fixed), sort_keys=True, allow_nan=False)
        points = groups.setdefault(key, (fixed, {}))[1]
        if x in points:
            raise ValueError("稳定区间存在重复参数组合")
        score = _metric(row, metric)
        points[x] = bool(
            row.get("ok")
            and isinstance(score, (int, float, Decimal))
            and math.isfinite(score)
            and (score >= threshold if reverse else score <= threshold)
        )
    spans = []
    for fixed, points in groups.values():
        for passed, block in itertools.groupby(sorted(points), key=points.get):
            if passed:
                values = list(block)
                spans.append(
                    {
                        "fixed": fixed,
                        "parameter": parameter,
                        "low": values[0],
                        "high": values[-1],
                        "count": len(values),
                    }
                )
    return spans


def cost_sensitivity(runner, params, *, scenarios, **options):
    """以同一组策略参数按场景重算，场景显式覆盖费率、滑点等成本参数。"""
    return run_grid(runner, ({**params, **scenario} for scenario in scenarios), **options)


def _cell(value: Any) -> str:
    if value is None:
        return ""
    if isinstance(value, Decimal):
        return str(value)
    if isinstance(value, float):
        return repr(value)
    if isinstance(value, (dict, list, tuple)):
        return json.dumps(value, ensure_ascii=False, sort_keys=True, default=str)
    text = str(value)
    # CSV 注入防护：用户参数/错误信息可能以 = + - @ 开头；只处理字符串，
    # 不动负数的数值单元格。
    if isinstance(value, str) and text.startswith(("=", "+", "-", "@")):
        return "'" + text
    return text


def write_results_csv(
    path: str | Path, rows: Iterable[dict], columns: Sequence[str] | None = None
) -> Path:
    """把结果写成 CSV：参数列 `param.*`，指标列 `metric.*`，另有 ok/error。"""
    rows = list(rows)
    if columns is None:
        params = sorted({key for row in rows for key in row.get("params", {})})
        metrics = sorted(
            {
                key
                for row in rows
                if isinstance(row.get("result"), dict)
                for key in row["result"].get("metrics", {})
            }
        )
        columns = (
            ["ok", "error"]
            + [f"param.{key}" for key in params]
            + [f"metric.{key}" for key in metrics]
        )

    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    temporary: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            "w",
            encoding="utf-8-sig",
            newline="",
            dir=target.parent,
            prefix=".sweep-",
            suffix=".tmp",
            delete=False,
        ) as handle:
            writer = csv.DictWriter(handle, fieldnames=list(columns))
            writer.writeheader()
            for row in rows:
                record: dict[str, Any] = {
                    "ok": "1" if row.get("ok") else "0",
                    "error": row.get("error") or "",
                }
                for key, value in row.get("params", {}).items():
                    record[f"param.{key}"] = value
                result = row.get("result") or {}
                if isinstance(result, dict):
                    for key, value in result.get("metrics", {}).items():
                        record[f"metric.{key}"] = value
                writer.writerow({column: _cell(record.get(column)) for column in columns})
            temporary = Path(handle.name)
        temporary.replace(target)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)
    return target.resolve()


__all__ = [
    "Runner",
    "walk_forward",
    "stable_ranges",
    "cost_sensitivity",
    "best",
    "expand_grid",
    "run_grid",
    "write_results_csv",
]
