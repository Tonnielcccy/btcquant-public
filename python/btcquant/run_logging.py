"""内部运行日志：交易事件写 JSON，运行、标准输出和异常写 TXT。"""

from __future__ import annotations

import contextvars
import json
import logging
import os
import sys
import threading
import time
import traceback
from contextlib import contextmanager
from dataclasses import asdict, is_dataclass
from datetime import datetime, timezone
from decimal import Decimal
from enum import Enum
from pathlib import Path

_ACTIVE = contextvars.ContextVar("btcquant_trade_log", default=None)
_OUTPUT = contextvars.ContextVar("btcquant_runtime_log", default=None)


def json_value(value):
    if isinstance(value, (Decimal, datetime)):
        return str(value) if isinstance(value, Decimal) else value.isoformat()
    if isinstance(value, Enum):
        return value.value
    if is_dataclass(value):
        return json_value(asdict(value))
    if isinstance(value, dict):
        return {str(k): json_value(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [json_value(v) for v in value]
    return value


class TradeLog:
    def __init__(self, folder=None):
        self.events = []
        self.now = None
        self.inst = None
        self.order_id = None
        self.run_index = 0
        self._orders = {}
        self._file = None
        self._offset = 1
        if folder is not None:
            folder = Path(folder)
            folder.mkdir(parents=True, exist_ok=True)
            # 每次追加只改数组末尾；复用目录时保留已有交易，拒绝覆盖损坏日志。
            path = folder / "trades.json"
            try:
                self._file = path.open("x+b")
                self._file.write(b"[]\n")
                self._file.flush()
            except FileExistsError:
                if path.is_symlink():
                    raise ValueError("交易日志不能是符号链接") from None
                raw = path.read_bytes()
                events = json.loads(raw)
                if not isinstance(events, list):
                    raise ValueError("交易日志必须是 JSON 数组，不覆盖已有内容")
                self.events = events
                self.run_index = max((e.get("run", 1) for e in events), default=0)
                self._offset = len(raw.rstrip()) - 1
                self._file = path.open("r+b")

    def record(self, kind, ts=None, **data):
        ts = ts if ts is not None else self.now
        if kind == "fill":
            fill = data.get("fill")
            self.order_id = getattr(fill, "coid", None) or data.get("event", {}).get("order_id")
        event = json_value({"kind": kind, "ts": ts, "run": self.run_index or 1, **data})
        self.events.append(event)
        if self._file is not None:
            encoded = json.dumps(event, ensure_ascii=False, allow_nan=False,
                                 separators=(",", ":")).encode("utf-8")
            self._file.seek(self._offset)
            self._file.write((b",\n" if len(self.events) > 1 else b"\n") + encoded)
            self._offset = self._file.tell()
            self._file.write(b"]\n")
            self._file.truncate()
            self._file.flush()
        return event

    def order(self, order, ts=None):
        value = json_value(order)
        # 不重复记录未变化的订单；重复 coid 拒单仍保留独立信号。
        if self._orders.get(order.coid) != value:
            self._orders[order.coid] = value
            self.record("order", ts, order=value)
            if order.reject_reason:
                print(f"订单 {order.coid} · 事件时间 {ts or self.now} · "
                      f"{order.reject_reason}", file=sys.stderr, flush=True)

    def close(self):
        if self._file is not None:
            self._file.close()


@contextmanager
def trade_recording(folder=None):
    existing = _ACTIVE.get()
    if existing is not None:
        yield existing
        return
    log = TradeLog(folder)
    token = _ACTIVE.set(log)
    try:
        yield log
    finally:
        _ACTIVE.reset(token)
        log.close()


def event_context(ts, inst=None):
    log = _ACTIVE.get()
    if log is not None:
        log.now = ts
        if inst is not None:
            log.inst = inst


def begin_run(ts, inst):
    log = _ACTIVE.get()
    if log is not None:
        log.run_index += 1
        log._orders.clear()
        log.order_id = None
    event_context(ts, inst)


def record(kind, ts=None, **data):
    log = _ACTIVE.get()
    if log is not None:
        return log.record(kind, ts, **data)


def record_order(order, ts=None):
    log = _ACTIVE.get()
    if log is not None:
        log.order_id = order.coid
        log.inst = order.inst
        log.order(order, ts)


def record_fill(ctx, fill):
    record("fill", fill.ts, fill=fill, cash=ctx.cash,
           position=ctx.position(fill.inst), equity=ctx.equity)
    order = getattr(ctx._broker, "orders", {}).get(fill.coid)
    if order is not None:
        record_order(order, fill.ts)


def error_context():
    log = _ACTIVE.get()
    if log is None:
        return ""
    return f" · 事件时间 {log.now} · 标的 {log.inst} · 最近订单 {log.order_id}"


def append_runtime(folder, message, level="INFO"):
    _append_lines(folder, [message], level)


def _append_lines(folder, lines, level):
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    stamp = datetime.now(timezone.utc).isoformat(timespec="milliseconds")
    with (folder / "runtime.txt").open("a", encoding="utf-8") as file:
        for line in lines:
            file.write(f"{stamp} [{level}] {line}\n")


def log_preflight_errors(lines):
    """在异常交给策略脚本之前记下明细，即使脚本自行捕获异常也能查到。"""
    output = _OUTPUT.get()
    if output is not None:
        # 桌面任务的 stderr 已指向 runtime.txt，每行都要有 ERROR 标记。
        for line in lines:
            output.write(line + "\n")
        return True
    folder = os.environ.get("BTCQUANT_REPORT_DIR")
    if not folder:
        return False
    # 独立 SDK 调用只写调用方指定的任务目录。
    _append_lines(folder, lines, "ERROR")
    return True


class _Output:
    def __init__(self, original, file, level, lock):
        self.original, self.file, self.level, self.lock = original, file, level, lock
        self.pending = ""

    def write(self, text):
        with self.lock:
            self.pending += text
            while "\n" in self.pending or len(self.pending) >= 16384:
                if "\n" in self.pending:
                    line, self.pending = self.pending.split("\n", 1)
                else:
                    line, self.pending = self.pending[:16384], self.pending[16384:]
                self._line(line)
        return len(text)

    def _line(self, line):
        stamp = datetime.now(timezone.utc).isoformat(timespec="milliseconds")
        value = f"{stamp} [{self.level}] {line}\n"
        self.original.write(value)
        self.original.flush()
        if self.file is not None:
            self.file.write(value)
            self.file.flush()

    def flush(self):
        with self.lock:
            if self.pending:
                self._line(self.pending)
                self.pending = ""
            self.original.flush()

    def __getattr__(self, name):
        return getattr(self.original, name)


@contextmanager
def execution_logging(folder):
    """嵌套入口只捕获一次；桌面已重定向到同一 TXT 时避免再次写盘。"""
    if _OUTPUT.get():
        yield
        return
    folder = Path(folder)
    folder.mkdir(parents=True, exist_ok=True)
    file = None if os.environ.get("BTCQUANT_LOG_CAPTURED") == "1" else (
        folder / "runtime.txt"
    ).open("a", encoding="utf-8")
    stdout, stderr = sys.stdout, sys.stderr
    lock = threading.RLock()
    sys.stdout, sys.stderr = _Output(stdout, file, "INFO", lock), _Output(stderr, file, "ERROR", lock)
    original_factory = logging.getLogRecordFactory()

    def capture_record(*args, **kwargs):
        record = original_factory(*args, **kwargs)
        logger = logging.getLogger(record.name)
        has_handlers = False
        while logger is not None:
            has_handlers |= bool(logger.handlers)
            if any(isinstance(getattr(h, "stream", None), _Output)
                   and record.levelno >= h.level for h in logger.handlers):
                break
            if not logger.propagate:
                logger = None
                break
            logger = logger.parent
        if logger is None:
            fallback = logging.lastResort
            captured_fallback = (not has_handlers and fallback is not None
                                 and record.levelno >= fallback.level
                                 and isinstance(getattr(fallback, "stream", None), _Output))
            if not captured_fallback:
                append_runtime(folder, logging.Formatter().format(record), record.levelname)
        return record

    logging.setLogRecordFactory(capture_record)
    token = _OUTPUT.set(sys.stderr)
    try:
        print("任务开始", flush=True)
        yield
    except BaseException as exc:
        if not isinstance(exc, SystemExit) or exc.code not in (None, 0):
            print(f"运行失败{error_context()}", file=sys.stderr)
            traceback.print_exception(type(exc), exc, exc.__traceback__)
        raise
    else:
        print("任务结束", flush=True)
    finally:
        sys.stdout.flush()
        sys.stderr.flush()
        sys.stdout, sys.stderr = stdout, stderr
        logging.setLogRecordFactory(original_factory)
        _OUTPUT.reset(token)
        if file is not None:
            file.close()


def save_events(events, folder):
    folder = Path(folder)
    if not (folder / "trades.json").exists():
        log = TradeLog(folder)
        try:
            for event in events:
                log.record(**event)
        finally:
            log.close()


def read_trade_events(folder):
    """新日志为 JSON 数组，历史 JSONL 仍可读取；避开活动写入的短暂窗口。"""
    folder = Path(folder)
    path = folder / "trades.json"
    if not path.exists():
        return [json.loads(line) for line in (folder / "events.jsonl").read_text(
            encoding="utf-8").splitlines() if line.strip()]
    for attempt in range(4):
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            if attempt == 3:
                raise
            time.sleep(0.01)
