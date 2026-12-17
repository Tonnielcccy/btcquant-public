"""量化策略模拟运行器：导入策略、历史预热、实时事件、自动订单及成交回调。"""

from __future__ import annotations

import inspect
import json
import os
import queue
import runpy
import sys
import threading
import time
from collections import deque
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from pathlib import Path

from .api import ApiClient
from .broker import Fill, Order, OrderStatus, OrderType, Position, Request, Side
from .data import Bar, BarSeries, aggregate
from .engine import BacktestEngine
from .paper import PaperBroker, PaperQuote
from .simple import SimpleContext, _FunctionStrategy
from .strategy import Context, Strategy
from .timeframes import period_start, shift_open, timeframe_minutes

UTC = timezone.utc
ZERO = Decimal(0)


def current_time_ms(broker):
    clock = getattr(broker, "current_time_ms", None)
    return clock() if clock else time.time_ns() // 1_000_000


def from_bar_dto(value: dict) -> Bar:
    return Bar(
        datetime.fromtimestamp(value["ts"], UTC),
        *(Decimal(value[k]) for k in ("o", "h", "l", "c", "v")),
        bool(value["closed"]),
    )


def load_strategy(path: str | Path, inst: str, parameters: dict, event_mode: str):
    """不执行 __main__ 回测入口；复用回测策略函数或 Strategy 子类。"""
    original = BacktestEngine.run
    package = sys.modules["btcquant"]
    paper_module = sys.modules["btcquant.paper"]
    originals = [(package, name, getattr(package, name)) for name in ("run_paper", "simulate")]
    originals.append((paper_module, "run_paper", paper_module.run_paper))
    original_create = PaperBroker.__dict__["create"]

    def refuse_loop(*args, **kwargs):
        raise ValueError("请导出策略回调，移除模块顶层的运行循环；账户与循环由模拟运行器管理")

    def refuse_backtest(*args, **kwargs):
        raise ValueError(
            "模拟入口不能执行历史回测；请导出 strategy/build_strategy 或 Strategy 子类，并将回测入口放入 if __name__ == '__main__'"
        )

    BacktestEngine.run = refuse_backtest
    for owner, name, _ in originals:
        setattr(owner, name, refuse_loop)
    PaperBroker.create = classmethod(refuse_loop)
    try:
        namespace = runpy.run_path(str(path), run_name="__btcquant_paper_strategy__")
    finally:
        BacktestEngine.run = original
        for owner, name, value in originals:
            setattr(owner, name, value)
        PaperBroker.create = original_create
    factory = namespace.get("build_strategy") or namespace.get("make_strategy")
    candidate = factory(**parameters) if callable(factory) else namespace.get("strategy")
    if event_mode == "quote":
        callback = namespace.get("on_quote") or candidate
        if not callable(callback) or isinstance(callback, Strategy):
            raise ValueError("盘口模式需要 on_quote(ctx, quote) 函数或返回该函数的 build_strategy")
        return callback, namespace
    if candidate is None:
        classes = [
            value
            for value in namespace.values()
            if inspect.isclass(value)
            and issubclass(value, Strategy)
            and value is not Strategy
            and value.__module__ == "__btcquant_paper_strategy__"
        ]
        if len(classes) != 1:
            raise ValueError(
                "请导出 strategy(ctx, bar)、build_strategy(**参数)，或一个 Strategy 子类"
            )
        candidate = classes[0](**parameters)
    if isinstance(candidate, Strategy):
        candidate.inst = inst
        return candidate, namespace
    if callable(candidate):
        if parameters and not factory:
            raise ValueError("可配置策略参数时请使用 build_strategy(**参数) 返回策略函数")
        return _FunctionStrategy(
            inst,
            candidate,
            **{
                "_".join(("on", hook)): namespace.get("_".join(("on", hook)))
                for hook in ("start", "fill", "funding", "data_gap", "end")
            },
        ), namespace
    raise ValueError("无法识别策略入口")


class StrategyBroker:
    """兼容 Context 的实时账户适配；预热和陈旧事件均不产生订单。"""

    def __init__(self, broker: PaperBroker):
        self.broker = broker
        self.initial_cash = Decimal(broker._snapshot["config"]["capital"])
        self.inst = broker._snapshot["config"]["inst"]
        self.enabled = False
        self.signal_ms: int | None = None
        self.orders: dict[str, Order] = {}
        self.sequence = 0
        self.callback_count = 0
        self.signal_count = 0
        self.fill_count = 0
        self.callback_view = None

    @property
    def cash(self):
        if self.callback_view is not None:
            return self.callback_view["cash"]
        return self.broker.cash

    def position(self, inst):
        if inst != self.inst:
            return Position(inst)
        if self.callback_view is not None:
            return Position(
                inst, self.callback_view["position"], self.callback_view["average_entry"]
            )
        return Position(inst, self.broker.position, self.broker.avg_price)

    def submit(self, req: Request, now: datetime):
        self.sequence += 1
        coid = req.coid or f"strategy-{self.sequence:08d}"
        order = Order(
            coid,
            req.inst,
            req.side,
            req.sz,
            req.type,
            req.px,
            req.reduce_only,
            req.tag,
            created_ts=now,
            close_all=req.close_all,
            activate_at=req.activate_at,
            trigger_source=req.trigger_source,
        )
        if not self.enabled:
            order.status = OrderStatus.REJECTED
            order.reject_reason = "预热、行情暂停或策略事件已过期，未发送订单"
        elif req.inst != self.inst:
            raise ValueError("当前模拟任务只允许交易配置的标的")
        elif req.type not in (OrderType.MARKET, OrderType.LIMIT):
            raise ValueError("当前盘口模拟支持市价单和限价 IOC；策略触发止损时请发出平仓意图")
        else:
            self.signal_count += 1
            raw = self.broker.place(
                req.side.value,
                req.sz,
                limit=req.px if req.type == OrderType.LIMIT else None,
                reduce_only=req.reduce_only,
                client_order_id=coid,
                signal_ms=self.signal_ms,
                close_all=req.close_all,
            )
            apply_order(order, raw, allow_unknown=self.broker._snapshot.get("config", {}).get("execution") in ("okx_demo", "okx_live"))
        self.orders[coid] = order
        return order

    def cancel(self, coid):
        order = self.orders.get(coid)
        if order is None or order.status != OrderStatus.PENDING:
            return False
        self.broker.cancel_order(coid)
        return True

    def cancel_tag(self, inst, tag):
        return sum(
            int(self.cancel(coid))
            for coid, order in list(self.orders.items())
            if order.inst == inst and order.tag == tag
        )


def apply_order(order: Order, raw: dict, *, allow_unknown=False):
    status = raw["status"]
    if status == "unknown" and not allow_unknown:
        raise RuntimeError("服务重启后委托结果未确认，停止策略并保留账户核对提示")
    order.status = {
        "unknown": OrderStatus.PENDING,
        "pending": OrderStatus.PENDING,
        "filled": OrderStatus.FILLED,
        "rejected": OrderStatus.REJECTED,
        "canceled": OrderStatus.CANCELED,
        "partially_filled_canceled": OrderStatus.CANCELED,
    }[status]
    order.filled_sz = Decimal(raw["filled"])
    order.avg_px = Decimal(raw["average"]) if order.filled_sz else None
    order.reject_reason = raw["reason"]


class ClosedBars:
    """从本地实时 WS 接收收盘分钟，不等待数据库批次落盘。"""

    def __init__(self, broker: PaperBroker):
        self.inst = broker._snapshot["config"]["inst"]
        self.url = broker.base.replace("http://", "ws://").replace("https://", "wss://") + "/ws"
        self.events = queue.Queue(maxsize=64)
        self.stop = threading.Event()
        self.ready = threading.Event()
        self.error = None
        self.reconnects = 0
        self.thread = threading.Thread(target=self._read, daemon=True, name="strategy-bars")
        self.thread.start()

    def _read(self):
        import urllib.parse

        import websocket

        while not self.stop.is_set():
            socket = None
            try:
                socket = websocket.create_connection(
                    self.url, timeout=2, http_no_proxy=[urllib.parse.urlsplit(self.url).hostname]
                )
                self.ready.set()
                last_received = time.monotonic()
                while not self.stop.is_set():
                    try:
                        body = socket.recv()
                    except websocket.WebSocketTimeoutException:
                        if time.monotonic() - last_received < 10:
                            continue
                        raise
                    if not body:
                        break
                    last_received = time.monotonic()
                    frame = json.loads(body)
                    if (
                        frame.get("type") == "candle"
                        and frame.get("inst") == self.inst
                        and frame["bar"]["closed"]
                    ):
                        self.events.put_nowait(from_bar_dto(frame["bar"]))
            except queue.Full:
                self.error = RuntimeError("策略未及时消费收盘事件，已停止，避免执行积压信号")
                return
            except Exception as exc:
                if not self.stop.is_set():
                    self.reconnects += 1
                    print(f"收盘行情连接重建（{type(exc).__name__}）", flush=True)
                    self.stop.wait(0.3)
            finally:
                if socket is not None:
                    socket.close()

    def close(self):
        self.stop.set()
        self.thread.join(timeout=2.5)


class BarClock:
    """分钟连续性与周期聚合；重复收盘事件不重复触发策略。"""

    def __init__(self, inst, timeframe, seed=()):
        if not 1 <= timeframe_minutes(timeframe) <= 1440:
            raise ValueError("实时收盘策略当前支持 1 分钟至 1 日周期")
        self.inst, self.timeframe = inst, timeframe
        self.minutes = {bar.ts: bar for bar in seed if bar.is_closed}
        self.last_minute = max(self.minutes) if self.minutes else None
        self.last_period = None

    def push(self, bar: Bar):
        if not bar.is_closed or self.last_minute is not None and bar.ts <= self.last_minute:
            return None, None
        gap = None
        if self.last_minute and bar.ts > self.last_minute + timedelta(minutes=1):
            gap = (
                self.last_minute + timedelta(minutes=1),
                bar.ts,
                int((bar.ts - self.last_minute).total_seconds() // 60) - 1,
            )
        self.last_minute = bar.ts
        self.minutes[bar.ts] = bar
        start = period_start(bar.ts, self.timeframe)
        self.minutes = {ts: value for ts, value in self.minutes.items() if ts >= start}
        if self.timeframe == "1m":
            result = bar
        else:
            result = aggregate(BarSeries(self.inst, "1m", self.minutes.values()), self.timeframe)[0]
        if not result.is_closed or self.last_period is not None and result.ts <= self.last_period:
            return None, gap
        self.last_period = result.ts
        return result, gap


def recover_closed_minutes(api, inst, previous, current):
    """Recover a bounded transport gap from collected data, never invent bars."""
    missing = int((current - previous).total_seconds() // 60) - 1
    if not 1 <= missing <= 64:
        return []
    rows = api.candles(
        inst, "1m", missing, end=int(current.timestamp()), require_collected=True
    )
    bars = [from_bar_dto(row) for row in rows]
    return sorted(
        (b for b in bars if b.is_closed and previous < b.ts < current), key=lambda b: b.ts
    )


def run_strategy(entry, folder, *, broker=None, options=None, duration=None, strategy_override=None):
    from .run_logging import execution_logging, trade_recording

    with trade_recording(folder) as log, execution_logging(folder):
        start = len(log.events)
        outcome = _run_strategy(entry, folder, broker=broker, options=options,
                                duration=duration, strategy_override=strategy_override)
        outcome["trade_events"] = log.events[start:]
        return outcome


def _run_strategy(
    entry: str | Path,
    folder: str | Path,
    *,
    broker: PaperBroker | None = None,
    options: dict | None = None,
    duration: float | None = None,
    strategy_override=None,
):
    """运行声明式策略；所有订单均由策略回调通过 Context 产生。"""
    entry, folder = Path(entry).resolve(), Path(folder).resolve()
    options = options or json.loads(os.environ.get("BTCQUANT_PAPER_OPTIONS", "{}"))
    parameters = options.get("parameters", {})
    if not isinstance(parameters, dict):
        raise ValueError("策略参数须为 JSON 对象")
    mode, timeframe = options.get("event_mode", "bar"), options.get("timeframe", "1m")
    if mode not in ("bar", "quote"):
        raise ValueError("策略事件模式须为 bar 或 quote")
    warmup = int(options.get("warmup", 200))
    if not 0 <= warmup <= 2000:
        raise ValueError("预热根数须为 0–2000")
    broker = broker or PaperBroker()
    adapter = StrategyBroker(broker)
    ctx = Context(adapter)
    inst = adapter.inst
    start = time.monotonic()
    initial_ms = current_time_ms(broker)
    from .run_logging import begin_run, record, record_order

    begin_run(datetime.fromtimestamp(initial_ms / 1000, UTC), inst)
    ctx._set_now(datetime.fromtimestamp(initial_ms / 1000, UTC), broker.equity)
    original_argv, original_path = sys.argv, sys.path[:]
    sys.argv = [str(entry)]
    sys.path.insert(0, str(entry.parent))
    feed = None
    stream = None
    completed = False
    peak = broker.equity
    max_drawdown = ZERO
    from .paper_events import ExchangeEventLedger, PaperEventLedger

    exchange_mode = broker._snapshot.get("config", {}).get("execution") in ("okx_demo", "okx_live")
    ledger = (ExchangeEventLedger if exchange_mode else PaperEventLedger)(broker._snapshot)
    last_quote = None
    last_funding = Decimal(broker._snapshot.get("settled_funding", "0"))
    from .engine import EquityPoint

    equity_history = [
        EquityPoint(
            datetime.fromtimestamp(initial_ms / 1000, UTC),
            broker.equity,
            broker.cash,
            broker.position,
        )
    ]
    actual_fills = []
    data_gaps = []
    strategy = None
    report = {
        "strategy": entry.name,
        "session": broker.session_id,
        "options": options,
        "phase": "loading",
        "callbacks": 0,
        "signals": 0,
        "fills": 0,
    }
    folder.mkdir(parents=True, exist_ok=True)

    def save(phase):
        report.update(
            phase=phase,
            callbacks=adapter.callback_count,
            signals=adapter.signal_count,
            fills=adapter.fill_count,
            equity=str(broker.equity),
            cash=str(broker.cash),
            position=str(broker.position),
            max_drawdown=str(max_drawdown),
            net_value=str(broker.equity / adapter.initial_cash),
            return_pct=str((broker.equity / adapter.initial_cash - 1) * 100),
            max_drawdown_pct=str(max_drawdown * 100),
            fees_pct=str(Decimal(broker._snapshot.get("fees", "0")) / adapter.initial_cash * 100),
            funding_pct=str(
                Decimal(broker._snapshot.get("settled_funding", "0")) / adapter.initial_cash * 100
            ),
            strategy_state=ctx.state.get("monitor", {}),
            updated_ms=time.time_ns() // 1_000_000,
            callback_account_approximations=ledger.approximations,
            last_fill_sequence=ledger.last_sequence,
            bar_feed_reconnects=getattr(feed, "reconnects", 0),
            market_reason=broker._snapshot.get("reason"),
            clock_offset_ms=broker._snapshot.get("clock_offset_ms"),
            clock_uncertainty_ms=broker._snapshot.get("clock_uncertainty_ms"),
            clock_rate=broker._snapshot.get("clock_rate"),
            connection_state=broker._snapshot.get("client_connection", "connected"),
            recovery_warning=broker._snapshot.get("recovery_warning"),
            unknown_orders=sorted(getattr(broker, "_unknown_ids", set())),
            account_revision=broker._snapshot.get("revision"),
        )
        temp = folder / "strategy-state.json.tmp"
        temp.write_text(
            json.dumps(report, ensure_ascii=False, indent=2, default=str), encoding="utf-8"
        )
        for attempt in range(4):
            try:
                temp.replace(folder / "strategy-state.json")
                return
            except PermissionError:
                # Windows readers may briefly deny FILE_SHARE_DELETE. Preserve
                # the previous complete UI snapshot and keep the account alive.
                report["state_write_retries"] = report.get("state_write_retries", 0) + 1
                if attempt == 3:
                    skipped = report.get("state_write_skips", 0) + 1
                    report["state_write_skips"] = skipped
                    if skipped == 1 or skipped % 30 == 0:
                        print(
                            "状态文件正被读取，本次刷新延后；成交与资金账本继续由服务端归档",
                            flush=True,
                        )
                    return
                time.sleep(0.01 * (2**attempt))

    try:
        strategy, hooks = (
            strategy_override
            if strategy_override is not None
            else load_strategy(entry, inst, parameters, mode)
        )
        print(
            f"加载策略 {entry.name} · {inst} · {timeframe} · {mode} · 参数 {parameters}", flush=True
        )
        if mode == "bar":
            feed = ClosedBars(broker)
            if not feed.ready.wait(timeout=5):
                raise RuntimeError("收盘行情流未就绪，策略尚未启动")
            api = ApiClient(broker.base, timeout=5, retries=0)
            history = [from_bar_dto(v) for v in api.candles(inst, timeframe, max(2, warmup + 5))]
            strategy.on_start(ctx)
            print(f"预热 {warmup} 根已收盘 K 线，预热期间禁止交易", flush=True)
            closed = [bar for bar in history if bar.is_closed][-warmup:] if warmup else []
            if len(closed) < warmup:
                raise ValueError(
                    f"预热数据不足：需要 {warmup} 根已收盘 K 线，实际 {len(closed)} 根"
                )
            for bar in closed:
                ctx._set_now(bar.ts, broker.equity, activate_at=shift_open(bar.ts, timeframe))
                strategy.on_bar(ctx, bar)
            count = timeframe_minutes(timeframe)
            partial = [from_bar_dto(v) for v in api.candles(inst, "1m", min(count + 2, 1500))]
            # Seed only minutes already delivered by warmup. A close arriving
            # during the HTTP requests still has to pass through the strategy.
            cutoff = (
                shift_open(closed[-1].ts, timeframe)
                if closed
                else period_start(datetime.fromtimestamp(initial_ms / 1000, UTC), timeframe)
            )
            clock = BarClock(inst, timeframe, [b for b in partial if b.ts < cutoff])
            startup_minutes = deque(b for b in partial if b.is_closed and b.ts >= cutoff)
            # 只消费策略实际启动后的新收盘；绝不把预热或启动间隙的历史变成成交。
            if closed:
                clock.last_period = closed[-1].ts
        elif isinstance(strategy, Strategy):
            strategy.on_start(ctx)
        elif callable(hooks.get("on_start")):
            hooks["on_start"](SimpleContext(ctx, inst))
        print("策略已运行，等待实时事件；订单将由策略自动提交", flush=True)
        save("running")
        last_save = time.monotonic()
        stream = broker.snapshots(duration=duration)
        for snapshot in stream:
            if snapshot.get("client_connection") == "reconciling":
                adapter.enabled = False
                save("reconciling")
                continue
            now_ms = current_time_ms(broker)
            ctx._set_now(datetime.fromtimestamp(snapshot["now_ms"] / 1000, UTC), broker.equity)
            for raw in snapshot["orders"]:
                coid = raw["request"]["client_order_id"]
                if coid in adapter.orders:
                    apply_order(adapter.orders[coid], raw, allow_unknown=exchange_mode)
                    record_order(adapter.orders[coid],
                                 datetime.fromtimestamp(snapshot["now_ms"] / 1000, UTC))
            for kind, raw in ledger.events(snapshot):
                view, pnl = ledger.apply(kind, raw)
                adapter.callback_view = view
                record(kind, datetime.fromtimestamp(
                    raw["time_ms" if kind == "funding" else "timestamp_ms"] / 1000, UTC),
                    event=raw, callback_account=view, realized_pnl=pnl)
                try:
                    if kind == "funding":
                        adapter.enabled = False
                        ctx._set_now(
                            datetime.fromtimestamp(raw["time_ms"] / 1000, UTC), view["equity"]
                        )
                        if isinstance(strategy, Strategy):
                            strategy.on_funding(ctx, Decimal(raw["rate"]), Decimal(raw["payment"]))
                        elif callable(hooks.get("on_funding")):
                            hooks["on_funding"](
                                SimpleContext(ctx, inst),
                                Decimal(raw["rate"]),
                                Decimal(raw["payment"]),
                            )
                    else:
                        order = adapter.orders.get(raw["order_id"])
                        fill = Fill(
                            datetime.fromtimestamp(raw["timestamp_ms"] / 1000, UTC),
                            inst,
                            raw["order_id"],
                            Side(raw["side"]),
                            Decimal(raw["size"]),
                            Decimal(raw["price"]),
                            Decimal(raw["fee"]),
                            "taker",
                            pnl,
                            order.tag if order else "",
                            unit="USDT",
                            phase="realtime",
                        )
                        adapter.fill_count += 1
                        actual_fills.append(fill)
                        adapter.signal_ms = raw["timestamp_ms"]
                        event_now_ms = current_time_ms(broker)
                        adapter.enabled = (
                            snapshot["tradable"]
                            and -250
                            <= event_now_ms - adapter.signal_ms
                            <= snapshot["config"]["max_age_ms"]
                        )
                        ctx._set_now(fill.ts, view["equity"])
                        if isinstance(strategy, Strategy):
                            strategy.on_fill(ctx, fill)
                        elif callable(hooks.get("on_fill")):
                            hooks["on_fill"](SimpleContext(ctx, inst), fill)
                finally:
                    adapter.callback_view = None
            ctx._set_now(datetime.fromtimestamp(snapshot["now_ms"] / 1000, UTC), broker.equity)
            funding = Decimal(snapshot.get("settled_funding", "0"))
            if funding != last_funding:
                # 未提供精确费率时不伪造 on_funding 的 rate 参数；结算金额直接记录。
                print(f"实际资金费结算 {funding - last_funding} USDT", flush=True)
                last_funding = funding
            peak = max(peak, broker.equity)
            if peak > 0:
                max_drawdown = max(max_drawdown, (peak - broker.equity) / peak)
            book = snapshot.get("book")
            price = snapshot.get("mark_price")
            if price is None and book:
                price = book["bids" if broker.position >= 0 else "asks"][0]["price"]
            point = EquityPoint(
                datetime.fromtimestamp(snapshot["now_ms"] / 1000, UTC),
                broker.equity,
                broker.cash,
                broker.position,
                None if price is None else Decimal(price),
            )
            if (point.ts - equity_history[-1].ts).total_seconds() >= 1:
                equity_history.append(point)
            if not snapshot["running"]:
                break
            if mode == "quote":
                book = snapshot.get("book")
                if book and snapshot["tradable"] and book["sequence"] != last_quote:
                    last_quote = book["sequence"]
                    adapter.signal_ms = book["exchange_ms"]
                    adapter.enabled = (
                        -250 <= now_ms - adapter.signal_ms <= snapshot["config"]["max_age_ms"]
                    )
                    if adapter.enabled:
                        quote = PaperQuote(
                            book["exchange_ms"],
                            Decimal(book["bids"][0]["price"]),
                            Decimal(book["asks"][0]["price"]),
                            None
                            if snapshot["mark_price"] is None
                            else Decimal(snapshot["mark_price"]),
                            book["sequence"],
                        )
                        ctx._set_now(
                            datetime.fromtimestamp(quote.timestamp_ms / 1000, UTC), broker.equity
                        )
                        adapter.callback_count += 1
                        if isinstance(strategy, Strategy):
                            getattr(strategy, "on_quote", strategy.on_bar)(ctx, quote)
                        else:
                            strategy(SimpleContext(ctx, inst), quote)
            else:
                if feed.error:
                    raise feed.error
                while True:
                    if startup_minutes:
                        minute = startup_minutes.popleft()
                    else:
                        try:
                            minute = feed.events.get_nowait()
                        except queue.Empty:
                            break
                    # A transient clock/market pause need not discard an entire
                    # minute. Keep consuming account snapshots (and fills) first,
                    # then dispatch this minute once ready or once its ORIGINAL
                    # freshness window expires. No timestamp refresh or replay.
                    minute_close_ms = int((minute.ts + timedelta(minutes=1)).timestamp() * 1000)
                    minute_age = current_time_ms(broker) - minute_close_ms
                    if (
                        not snapshot["tradable"]
                        and -250 <= minute_age <= snapshot["config"]["max_age_ms"]
                    ):
                        startup_minutes.appendleft(minute)
                        break
                    if clock.last_minute and minute.ts > clock.last_minute + timedelta(minutes=1):
                        try:
                            recovered = recover_closed_minutes(api, inst, clock.last_minute, minute.ts)
                        except Exception as exc:
                            recovered = []
                            print(f"已采集分钟补接失败（{type(exc).__name__}），保留缺口处理", flush=True)
                        if recovered:
                            # Put the fresh minute behind the recovered history. Each
                            # callback still passes the original signal-age gate.
                            startup_minutes.extendleft(reversed([*recovered[1:], minute]))
                            minute = recovered[0]
                            print(f"从已采集数据补接 {len(recovered)} 个收盘分钟，不补成交", flush=True)
                    bar, gap = clock.push(minute)
                    if gap:
                        data_gaps.append(gap)
                        adapter.enabled = False
                        ctx._set_now(minute.ts, broker.equity)
                        strategy.on_data_gap(ctx, *gap)
                        print(f"收盘行情缺口 {gap}，不填充历史成交", flush=True)
                    if bar is None:
                        continue
                    end = shift_open(bar.ts, timeframe)
                    adapter.signal_ms = int(end.timestamp() * 1000)
                    ctx._set_now(bar.ts, broker.equity, activate_at=end)
                    now_ms = current_time_ms(broker)
                    adapter.enabled = (
                        snapshot["tradable"]
                        and -250 <= now_ms - adapter.signal_ms <= snapshot["config"]["max_age_ms"]
                    )
                    adapter.callback_count += 1
                    strategy.on_bar(ctx, bar)
            if time.monotonic() - last_save >= 1:
                save("running" if snapshot["tradable"] else "market_paused")
                last_save = time.monotonic()
            if duration is not None and time.monotonic() - start >= duration:
                break
        completed = True
    except BaseException as exc:
        report["error"] = str(exc)
        raise
    finally:
        adapter.enabled = False
        adapter.callback_view = None
        if stream is not None:
            stream.close()
        if feed is not None:
            feed.close()
        try:
            if isinstance(strategy, Strategy):
                strategy.on_end(ctx)
            save("stopped" if completed else "failed")
        finally:
            # 无论正常结束、报错还是中断，都停止账户并撤销未执行订单。
            broker.stop()
            sys.argv, sys.path[:] = original_argv, original_path
    if "point" in locals() and point.ts > equity_history[-1].ts:
        equity_history.append(point)
    return {
        "equity": equity_history,
        "fills": actual_fills,
        "orders": adapter.orders,
        "gaps": data_gaps,
        "snapshot": broker._snapshot,
        "summary": report,
    }


def simulate(
    strategy_file,
    *,
    inst="BTC-USDT",
    capital=10000,
    timeframe="1m",
    parameters=None,
    warmup=200,
    event_mode="bar",
    fee_bps=5,
    latency_ms=50,
    max_age_ms=1000,
    duration=None,
    output_dir=None,
):
    """一键创建策略任务并运行；结束时自动停止虚拟账户。"""
    strategy_file = Path(strategy_file).resolve()
    if not strategy_file.is_file():
        raise ValueError(f"找不到策略文件：{strategy_file}")
    options = {
        "timeframe": timeframe,
        "parameters": parameters or {},
        "warmup": warmup,
        "event_mode": event_mode,
    }
    if not isinstance(options["parameters"], dict):
        raise ValueError("策略参数必须是对象")
    if event_mode not in ("bar", "quote") or not 0 <= int(warmup) <= 2000:
        raise ValueError("触发模式或预热根数不合法")
    if event_mode == "bar" and not 1 <= timeframe_minutes(timeframe) <= 1440:
        raise ValueError("收盘策略周期须为 1 分钟至 1 日")
    broker = PaperBroker.create(
        inst,
        capital=capital,
        fee_bps=fee_bps,
        latency_ms=latency_ms,
        max_age_ms=max_age_ms,
        strategy={
            "name": strategy_file.name,
            "timeframe": timeframe,
            "event_mode": event_mode,
            "parameters": options["parameters"],
        },
    )
    from .paths import simulation_logs

    folder = Path(output_dir or simulation_logs() / broker.session_id)
    run_strategy(strategy_file, folder, broker=broker, options=options, duration=duration)
    return json.loads((folder / "strategy-state.json").read_text(encoding="utf-8"))


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit("usage: python -m btcquant.paper_runner STRATEGY RUN_DIR")
    run_strategy(sys.argv[1], sys.argv[2])
