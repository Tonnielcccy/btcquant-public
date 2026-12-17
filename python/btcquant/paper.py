"""策略执行接口：通过本机交易服务连接本地模拟或 OKX 模拟盘。"""

from __future__ import annotations

import http.client
import json
import os
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from dataclasses import dataclass
from datetime import datetime, timezone
from decimal import Decimal
from typing import Callable, Iterator

from .api import DEFAULT_BASE, ApiError
from .broker import OrderType, Position, Request


class UnknownPaperOrder(ApiError):
    """请求超时，订单是否被接受未知；用 client_order_id 查单。"""

    def __init__(self, client_order_id: str):
        self.client_order_id = client_order_id
        super().__init__(f"订单状态未知：{client_order_id}；请调用 query_order 查单，勿换键重发")


@dataclass(frozen=True, slots=True)
class PaperQuote:
    timestamp_ms: int
    bid: Decimal
    ask: Decimal
    mark: Decimal | None
    sequence: int

    @property
    def close(self) -> Decimal:
        """盘口中间价，仅用于信号；模拟成交使用买卖盘。"""
        return (self.bid + self.ask) / 2


class PaperBroker:
    """连接桌面模拟账户。创建新账户用 create()；桌面脚本直接 PaperBroker()。"""

    def __init__(
        self, session_id: str | None = None, *, base_url: str | None = None, timeout: float = 2.0
    ):
        self.base = (base_url or os.environ.get("BTCQUANT_API") or DEFAULT_BASE).rstrip("/")
        parsed = urllib.parse.urlsplit(self.base)
        if parsed.scheme not in ("http", "https") or not parsed.netloc:
            raise ValueError("base_url 必须是 http(s) URL")
        if timeout <= 0:
            raise ValueError("timeout 必须为正数")
        self.timeout = timeout
        self.session_id = session_id or os.environ.get("BTCQUANT_PAPER_SESSION")
        self._opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self._intents: dict[str, dict] = {}
        self._pending_ids: set[str] = set()
        self._unknown_ids: set[str] = set()
        self._snapshot: dict = {}
        if self.session_id:
            self.refresh()
            if self._snapshot.get("unit") != "USDT":
                raise ApiError("模拟服务版本不匹配，请重启行情服务以使用 USDT 金额账本")
        else:
            raise ValueError("未选择模拟账户：在模拟页运行脚本，或使用 PaperBroker.create()")

    @classmethod
    def create(
        cls,
        inst: str = "BTC-USDT",
        *,
        capital=10000,
        fee_bps=5,
        latency_ms: int = 50,
        max_age_ms: int = 1000,
        base_url: str | None = None,
        strategy: dict | None = None,
        leverage=1,
        include_funding=True,
        allow_liquidation=True,
        use_position_tiers=True,
        maintenance_margin_ratio="0.005",
        execution: str | None = None,
        profile_id: str | None = None,
        live_confirmed: bool = False,
    ) -> PaperBroker:
        base = (base_url or os.environ.get("BTCQUANT_API") or DEFAULT_BASE).rstrip("/")
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        launch_execution = os.environ.get("BTCQUANT_EXECUTION")
        launch_profile = os.environ.get("BTCQUANT_OKX_PROFILE")
        if os.environ.get("BTCQUANT_PAPER_RUN_ID"):
            if execution and launch_execution and execution != launch_execution:
                raise ApiError("脚本执行环境与桌面选择的账户不一致，任务未启动")
            if profile_id and launch_profile and profile_id != launch_profile:
                raise ApiError("脚本账户与桌面选择的账户不一致，任务未启动")
        payload = {
            "execution": execution or os.environ.get("BTCQUANT_EXECUTION", "local"),
            "inst": inst.upper().replace("/", "-"),
            "capital": str(capital),
            "fee_bps": str(fee_bps),
            "latency_ms": latency_ms,
            "max_age_ms": max_age_ms,
            "strategy": strategy,
            "leverage": str(leverage),
            "include_funding": include_funding,
            "allow_liquidation": allow_liquidation,
            "use_position_tiers": use_position_tiers,
            "maintenance_margin_ratio": str(maintenance_margin_ratio),
        }
        if payload["execution"] != "local":
            account = profile_id or os.environ.get("BTCQUANT_OKX_PROFILE")
            if account:
                payload["profile_id"] = account
            payload["live_confirmed"] = live_confirmed or os.environ.get("BTCQUANT_LIVE_CONFIRMED") == "1"
            if payload["execution"] == "okx_live" and not (account and payload["live_confirmed"]):
                raise ApiError("实盘运行须明确选择账户并确认使用真实资金")
        request = urllib.request.Request(
            base + "/api/paper/sessions",
            json.dumps(payload).encode(),
            {"Content-Type": "application/json"},
        )
        try:
            # Catalog refresh plus margin-tier lookup can require three 15s
            # upstream requests. Creation has a separate budget from orders.
            with opener.open(request, timeout=60) as response:
                snapshot = json.load(response)
        except urllib.error.HTTPError as exc:
            raise ApiError(exc.read(2048).decode("utf-8", "replace")) from exc
        actual_execution = snapshot.get("config", {}).get("execution", "local")
        backend_matches = actual_execution == payload["execution"] and (
            actual_execution == "local"
            or (snapshot.get("exchange") or {}).get("source") == payload["execution"]
        )
        if payload.get("profile_id"):
            backend_matches = backend_matches and (snapshot.get("exchange") or {}).get("profile_id") == payload["profile_id"]
        if snapshot.get("unit") != "USDT" or not backend_matches:
            stop_request = urllib.request.Request(
                base
                + "/api/paper/sessions/"
                + urllib.parse.quote(snapshot["id"], safe="")
                + "/stop",
                b"{}",
                {"Content-Type": "application/json"},
            )
            with opener.open(stop_request, timeout=2):
                pass
            raise ApiError("模拟服务版本或执行环境不匹配，已取消账户；请更新并重启行情服务")
        return cls(snapshot["id"], base_url=base, timeout=15 if payload["execution"] != "local" else 2)

    def _request(self, suffix: str = "", payload: dict | None = None) -> dict:
        path = "/api/paper/sessions/" + urllib.parse.quote(self.session_id, safe="") + suffix
        request = urllib.request.Request(
            self.base + path,
            None if payload is None else json.dumps(payload).encode(),
            {"Content-Type": "application/json"},
        )
        # 变更请求不做自动重试，超时后由幂等键查单。
        try:
            with self._opener.open(request, timeout=self.timeout) as response:
                return json.load(response)
        except urllib.error.HTTPError as exc:
            detail = exc.read(2048).decode("utf-8", "replace")
            try:
                detail = json.loads(detail).get("error", detail)
            except (ValueError, AttributeError):
                pass
            if suffix == "/orders" and payload is not None and exc.code >= 500:
                raise UnknownPaperOrder(payload["client_order_id"]) from exc
            raise ApiError(f"模拟服务 HTTP {exc.code}：{detail}") from exc

    def refresh(self) -> dict:
        self._snapshot = self._request()
        self._snapshot_received_ns = time.monotonic_ns()
        self._observe_orders(self._snapshot.get("orders", []))
        return self._snapshot

    def _observe_orders(self, orders):
        for order in orders:
            coid = order["request"]["client_order_id"]
            if order["status"] == "unknown":
                self._unknown_ids.add(coid)
                self._pending_ids.add(coid)
                continue
            self._unknown_ids.discard(coid)
            if order["status"] == "pending":
                self._pending_ids.add(coid)
            else:
                self._pending_ids.discard(coid)

    def reconcile(self) -> dict:
        """Fetch a complete ledger; never interpret a missing acknowledgement as no fill."""
        from .paper_events import verify_complete_snapshot

        try:
            snapshot = self._request("/ledger")
        except ApiError as error:
            if "HTTP 404" not in str(error):
                raise
            # Older services can prove completeness only while the complete
            # fill sequence still fits in their transport window.
            snapshot = self._request()
            if int(snapshot.get("fill_count", 0)) > len(snapshot.get("fills", [])):
                raise ApiError("旧服务的成交窗口已截断，请更新行情服务以核对完整账本") from error
        if snapshot.get("id") != self.session_id or snapshot.get("config") != self._snapshot.get("config"):
            raise ApiError("会话或账户配置发生变化，保持暂停")
        if int(snapshot.get("revision", 0)) < int(self._snapshot.get("revision", 0)):
            raise ApiError("服务端账户版本回退，保持暂停并核对最后归档")
        verify_complete_snapshot(snapshot)
        self._observe_orders(snapshot.get("orders", []))
        if self._unknown_ids and snapshot.get("running", True):
            raise ApiError("完整账本中仍有未确认委托，保持暂停；勿换键重发")
        self._snapshot = snapshot
        self._snapshot_received_ns = time.monotonic_ns()
        return snapshot

    def current_time_ms(self) -> int:
        """Advance the calibrated server clock with elapsed monotonic client time."""
        received = getattr(self, "_snapshot_received_ns", time.monotonic_ns())
        return int(self._snapshot["now_ms"]) + (time.monotonic_ns() - received) // 1_000_000

    @property
    def position(self) -> Decimal:
        return Decimal(self._snapshot["position"])

    @property
    def avg_price(self) -> Decimal:
        return Decimal(self._snapshot["average_entry"])

    @property
    def equity(self) -> Decimal:
        return Decimal(self._snapshot["equity"])

    @property
    def cash(self) -> Decimal:
        return Decimal(self._snapshot["cash"])

    @property
    def min_size(self) -> Decimal:
        return Decimal("0.00000001")

    @property
    def now(self) -> datetime:
        return datetime.fromtimestamp(self.current_time_ms() / 1000, tz=timezone.utc)

    @property
    def pending(self) -> bool:
        return bool(self._pending_ids) or any(
            order["status"] == "pending" for order in self._snapshot["orders"]
        )

    def place(
        self,
        side: str,
        size,
        *,
        limit=None,
        reduce_only: bool = False,
        client_order_id: str | None = None,
        signal_ms: int | None = None,
        close_all: bool = False,
    ) -> dict:
        coid = client_order_id or uuid.uuid4().hex
        if getattr(self, "_reconciling", False) and not reduce_only:
            raise ApiError("连接状态尚未核对，暂停开仓")
        if self._unknown_ids and coid not in self._unknown_ids and not reduce_only:
            raise ApiError("存在未确认委托，暂停开仓；请按原 client_order_id 查单")
        book = self._snapshot.get("book") or {}
        signal = signal_ms if signal_ms is not None else book.get("exchange_ms")
        payload = {
            "client_order_id": coid,
            "side": side,
            "size": str(size),
            "limit": None if limit is None else str(limit),
            "reduce_only": reduce_only,
            "signal_ms": signal,
            "close_all": close_all,
        }
        if coid in self._intents and self._intents[coid] != payload:
            raise ValueError("订单幂等键已用于不同请求")
        self._intents[coid] = payload
        try:
            order = self._request("/orders", payload)
        except (urllib.error.URLError, TimeoutError, ConnectionError,
                http.client.HTTPException, json.JSONDecodeError) as exc:
            self._unknown_ids.add(coid)
            self._pending_ids.add(coid)
            raise UnknownPaperOrder(coid) from exc
        except ApiError as exc:
            if "状态未知" not in str(exc):
                raise
            self._unknown_ids.add(coid)
            self._pending_ids.add(coid)
            raise UnknownPaperOrder(coid) from exc
        # 立即更新本地订单视图，避免下一快照到达前同一回调重复下单。
        orders = self._snapshot.setdefault("orders", [])
        orders[:] = [order] + [o for o in orders if o["request"]["client_order_id"] != coid]
        self._observe_orders([order])
        return order

    def buy(self, size, **kwargs) -> dict:
        return self.place("buy", size, **kwargs)

    def sell(self, size, **kwargs) -> dict:
        return self.place("sell", size, **kwargs)

    def close(self) -> dict | None:
        if self.position == 0:
            return None
        return self.place(
            "sell" if self.position > 0 else "buy",
            abs(self.position),
            reduce_only=True,
            close_all=True,
        )

    def submit_order(self, req: Request) -> str:
        if req.inst != self._snapshot["config"]["inst"]:
            raise ValueError("订单标的与模拟账户不同")
        if req.type not in (OrderType.MARKET, OrderType.LIMIT):
            raise ValueError("实时模拟支持市价 IOC 和限价 IOC")
        if req.type == OrderType.LIMIT and req.px is None:
            raise ValueError("限价单需要 px")
        return self.place(
            req.side.value,
            req.sz,
            limit=req.px if req.type == OrderType.LIMIT else None,
            reduce_only=req.reduce_only,
            client_order_id=req.coid,
            close_all=req.close_all,
        )["request"]["client_order_id"]

    def cancel_order(self, coid: str) -> None:
        self._request("/orders/" + urllib.parse.quote(coid, safe="") + "/cancel", {})

    def query_order(self, coid: str) -> dict:
        order = self._request("/orders/" + urllib.parse.quote(coid, safe=""))
        self._observe_orders([order])
        return order

    def query_position(self, inst: str) -> Position | None:
        self.refresh()
        if inst != self._snapshot["config"]["inst"] or self.position == 0:
            return None
        return Position(inst, self.position, self.avg_price)

    def query_balance(self) -> dict[str, Decimal]:
        self.refresh()
        return {"cash": self.cash, "equity": self.equity}

    def stop(self) -> None:
        """停止账户，撤销待执行订单；持仓估值冻结并归档。"""
        if self._snapshot.get("running") is False:
            return
        self._request("/stop", {})

    def snapshots(
        self, *, stop_event: threading.Event | None = None, duration: float | None = None
    ) -> Iterator[dict]:
        """独立线程读取 WS，只保留最新一份快照，慢策略不会堆积旧报价。"""
        try:
            import websocket
        except ImportError as exc:
            raise RuntimeError(
                "请安装 btcquant[paper]，桌面内置环境已包含 websocket-client"
            ) from exc
        stop = stop_event or threading.Event()
        condition = threading.Condition()
        latest: list = [None, 0, None, None]
        parsed = urllib.parse.urlsplit(self.base)
        url = urllib.parse.urlunsplit(
            (
                "wss" if parsed.scheme == "https" else "ws",
                parsed.netloc,
                parsed.path
                + "/api/paper/sessions/"
                + urllib.parse.quote(self.session_id, safe="")
                + "/stream",
                "",
                "",
            )
        )

        def reader():
            while not stop.is_set():
                socket = None
                try:
                    socket = websocket.create_connection(
                        url, timeout=2, http_no_proxy=[parsed.hostname]
                    )
                    self._reconciling = True
                    snapshot = self.reconcile()
                    with condition:
                        latest[:] = [snapshot, latest[1] + 1, None, time.monotonic_ns()]
                        condition.notify()
                    self._reconciling = False
                    if not snapshot.get("running", True):
                        return
                    while not stop.is_set():
                        body = socket.recv()
                        if not body:
                            raise ConnectionError("账户快照连接已关闭")
                        snapshot = json.loads(body)
                        if int(snapshot.get("revision", 0)) < int(self._snapshot.get("revision", 0)):
                            continue
                        with condition:
                            latest[:] = [snapshot, latest[1] + 1, None, time.monotonic_ns()]
                            condition.notify()
                        if not snapshot.get("running", True):
                            return
                except Exception as exc:
                    self._reconciling = True
                    with condition:
                        paused = {**self._snapshot, "tradable": False,
                                  "client_connection": "reconciling",
                                  "reason": f"控制链路断开或核对失败（{type(exc).__name__}）：{exc}"}
                        latest[:] = [paused, latest[1] + 1, None, time.monotonic_ns()]
                        condition.notify()
                    # A restart may have converted the account to a historical
                    # record, which has no WS endpoint. HTTP can confirm it.
                    try:
                        final = self._request()
                        if not final.get("running", True):
                            try:
                                final = self.reconcile()
                            except Exception as verification_error:
                                with condition:
                                    latest[:] = [self._snapshot, latest[1] + 1, verification_error, time.monotonic_ns()]
                                    condition.notify()
                                return
                            with condition:
                                latest[:] = [final, latest[1] + 1, None, time.monotonic_ns()]
                                condition.notify()
                            return
                    except Exception:
                        pass
                    stop.wait(0.5)
                finally:
                    if socket is not None:
                        socket.close()

        thread = threading.Thread(target=reader, daemon=True, name="paper-quotes")
        delivered_fills = int(self._snapshot.get("fill_count", 0))
        thread.start()
        seen = 0
        started = time.monotonic()
        try:
            while not stop.is_set():
                if duration is not None and time.monotonic() - started >= duration:
                    return
                with condition:
                    condition.wait_for(lambda: latest[1] != seen or stop.is_set(), timeout=0.25)
                    if latest[1] == seen:
                        continue
                    snapshot, seen, error, received_ns = latest
                if error is not None:
                    raise ApiError(f"重启后账户核对失败，停止策略：{error}") from error
                if (snapshot.get("client_connection") != "reconciling"
                        and int(snapshot.get("fill_count", 0)) - delivered_fills > len(snapshot.get("fills", []))):
                    self._reconciling = True
                    try:
                        snapshot = self.reconcile()
                    except Exception as exc:
                        snapshot = {**self._snapshot, "tradable": False, "client_connection": "reconciling",
                                    "reason": f"完整账本核对失败：{exc}"}
                    else:
                        self._reconciling = False
                        received_ns = time.monotonic_ns()
                self._snapshot = snapshot
                self._snapshot_received_ns = received_ns
                self._observe_orders(snapshot.get("orders", []))
                if snapshot.get("client_connection") != "reconciling":
                    delivered_fills = int(snapshot.get("fill_count", delivered_fills))
                yield snapshot
                if not snapshot.get("running", True):
                    return
        finally:
            stop.set()
            thread.join(timeout=2.5)


def run_paper(
    strategy: Callable[[PaperBroker, PaperQuote], None],
    *,
    broker: PaperBroker | None = None,
    duration: float | None = None,
) -> PaperBroker:
    """实时回调；每次取最新快照。陈旧信号会被服务端拒绝。异常会结束策略。"""
    broker = broker or PaperBroker()
    started = time.monotonic()
    stream = broker.snapshots(duration=duration)
    last_sequence = None
    try:
        for snapshot in stream:
            if duration is not None and time.monotonic() - started >= duration:
                break
            book = snapshot.get("book")
            if not book or not snapshot["tradable"]:
                continue
            if book["sequence"] == last_sequence:
                continue
            age = broker.current_time_ms() - book["exchange_ms"]
            if age < -250 or age > snapshot["config"]["max_age_ms"]:
                continue
            last_sequence = book["sequence"]
            quote = PaperQuote(
                book["exchange_ms"],
                Decimal(book["bids"][0]["price"]),
                Decimal(book["asks"][0]["price"]),
                None if snapshot["mark_price"] is None else Decimal(snapshot["mark_price"]),
                book["sequence"],
            )
            strategy(broker, quote)
    finally:
        stream.close()
    return broker
