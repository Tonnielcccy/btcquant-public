"""回测撮合：订单、持仓、手续费、资金费率、强平。

规则全部来自 `docs/backtest_event_model.md` §5，其中三条是硬约束：

1. **next-bar fill**：在 t 收盘时下的单，只能在 t+1 根 K 线成交。
   用本根收盘价成交等于用未来信息，是散户回测最常见的作弊点。
2. **同根 K 线止损与止盈同时触发时，先判止损**（保守解释），并在报告里标注。
3. 成交锚点来自当根开盘价或触发价格；不利滑点可能超出原始 OHLC 区间，不能通过裁剪价格撤销已配置的成本。

金额全程 `Decimal`，不出现 float。
"""

from __future__ import annotations

from dataclasses import dataclass, replace
from datetime import datetime
from decimal import ROUND_DOWN, Decimal, InvalidOperation
from enum import Enum
from typing import Callable

from .data import Bar, Instrument

ZERO = Decimal(0)
ONE = Decimal(1)


class Side(str, Enum):
    BUY = "buy"
    SELL = "sell"

    @property
    def sign(self) -> int:
        return 1 if self is Side.BUY else -1


class OrderType(str, Enum):
    MARKET = "market"
    LIMIT = "limit"
    STOP = "stop"


class OrderStatus(str, Enum):
    PENDING = "pending"
    FILLED = "filled"
    PARTIALLY_FILLED = "partially_filled"
    CANCELED = "canceled"
    REJECTED = "rejected"


@dataclass(slots=True)
class Order:
    coid: str
    inst: str
    side: Side
    sz: Decimal
    type: OrderType
    px: Decimal | None = None
    reduce_only: bool = False
    tag: str = ""
    status: OrderStatus = OrderStatus.PENDING
    filled_sz: Decimal = ZERO
    avg_px: Decimal | None = None
    created_ts: datetime | None = None
    reject_reason: str = ""
    close_all: bool = False
    triggered: bool = False
    activate_at: datetime | None = None
    trigger_source: str = "last"
    resting: bool = False

    @property
    def remaining(self) -> Decimal:
        return max(self.sz - self.filled_sz, ZERO)


@dataclass(slots=True)
class Request:
    """策略提交的订单意图。"""

    inst: str
    side: Side
    sz: Decimal
    type: OrderType = OrderType.MARKET
    px: Decimal | None = None
    reduce_only: bool = False
    tag: str = ""
    coid: str | None = None
    close_all: bool = False
    activate_at: datetime | None = None
    trigger_source: str = "last"


@dataclass(frozen=True, slots=True)
class Fill:
    ts: datetime
    inst: str
    coid: str
    side: Side
    sz: Decimal
    px: Decimal
    fee: Decimal
    liquidity: str  # "maker" / "taker"
    realized_pnl: Decimal
    tag: str = ""
    unit: str = "native"
    contract_size: Decimal = ONE
    phase: str = "bar"

    @property
    def notional(self) -> Decimal:
        return self.sz if self.unit == "USDT" else self.px * self.sz * self.contract_size


@dataclass(slots=True)
class Position:
    inst: str
    sz: Decimal = ZERO
    avg_px: Decimal = ZERO
    opened_ts: datetime | None = None

    @property
    def is_flat(self) -> bool:
        return self.sz == ZERO


@dataclass(slots=True)
class Fees:
    """手续费率，按成交金额计。默认取 OKX 普通档。

    `min_fee` 是按笔最低手续费；默认 0，保持旧行为。加密交易所通常
    没有最低手续费，需要时显式设置。
    """

    spot_maker: Decimal = Decimal("0.0008")
    spot_taker: Decimal = Decimal("0.0010")
    swap_maker: Decimal = Decimal("0.0002")
    swap_taker: Decimal = Decimal("0.0005")
    min_fee: Decimal = Decimal("0")

    def __post_init__(self) -> None:
        for name in ("spot_maker", "spot_taker", "swap_maker", "swap_taker", "min_fee"):
            value = getattr(self, name)
            if not isinstance(value, Decimal):
                try:
                    value = Decimal(str(value))
                except (InvalidOperation, ValueError, TypeError) as exc:
                    raise ValueError(f"fees.{name} 不是有效数字") from exc
                setattr(self, name, value)
            if not value.is_finite() or value < ZERO:
                raise ValueError(f"fees.{name} 必须是有限的非负数")

    def rate(self, inst: Instrument, liquidity: str) -> Decimal:
        if inst.is_swap:
            return self.swap_maker if liquidity == "maker" else self.swap_taker
        return self.spot_maker if liquidity == "maker" else self.spot_taker


class Slippage:
    """滑点模型：把理论成交价调整为考虑滑点后的价格。"""

    def apply(self, px: Decimal, side: Side, inst: Instrument) -> Decimal:  # pragma: no cover
        raise NotImplementedError


@dataclass(frozen=True, slots=True)
class FixedBpsSlippage(Slippage):
    """固定比例滑点：`bps=1` 表示万分之一。"""

    bps: Decimal

    def __post_init__(self) -> None:
        value = self.bps
        if not isinstance(value, Decimal):
            try:
                value = Decimal(str(value))
            except (InvalidOperation, ValueError, TypeError) as exc:
                raise ValueError("滑点必须是有限的非负数") from exc
            object.__setattr__(self, "bps", value)
        if not value.is_finite() or value < ZERO:
            raise ValueError("滑点必须是有限的非负数")

    def apply(self, px: Decimal, side: Side, inst: Instrument) -> Decimal:
        adj = px * self.bps / Decimal(10000)
        return px + adj if side is Side.BUY else px - adj


@dataclass(frozen=True, slots=True)
class FixedPriceSlippage(Slippage):
    """固定价差滑点，单位与标的报价相同。"""

    amount: Decimal

    def __post_init__(self) -> None:
        value = self.amount
        if not isinstance(value, Decimal):
            try:
                value = Decimal(str(value))
            except (InvalidOperation, ValueError, TypeError) as exc:
                raise ValueError("滑点必须是有限的非负数") from exc
            object.__setattr__(self, "amount", value)
        if not value.is_finite() or value < ZERO:
            raise ValueError("滑点必须是有限的非负数")

    def apply(self, px: Decimal, side: Side, inst: Instrument) -> Decimal:
        return px + self.amount if side is Side.BUY else px - self.amount


@dataclass(frozen=True, slots=True)
class PriceRelatedSlippage(Slippage):
    """价格比例滑点：`rate=0.001` 表示 0.1%。"""

    rate: Decimal

    def __post_init__(self) -> None:
        value = self.rate
        if not isinstance(value, Decimal):
            try:
                value = Decimal(str(value))
            except (InvalidOperation, ValueError, TypeError) as exc:
                raise ValueError("滑点必须是有限的非负数") from exc
            object.__setattr__(self, "rate", value)
        if not value.is_finite() or value < ZERO:
            raise ValueError("滑点必须是有限的非负数")

    def apply(self, px: Decimal, side: Side, inst: Instrument) -> Decimal:
        adj = px * self.rate
        return px + adj if side is Side.BUY else px - adj


@dataclass(frozen=True, slots=True)
class StepSlippage(Slippage):
    """按最小报价单位的整数倍滑点。"""

    steps: Decimal

    def __post_init__(self) -> None:
        value = self.steps
        if not isinstance(value, Decimal):
            try:
                value = Decimal(str(value))
            except (InvalidOperation, ValueError, TypeError) as exc:
                raise ValueError("滑点必须是有限的非负数") from exc
            object.__setattr__(self, "steps", value)
        if not value.is_finite() or value < ZERO:
            raise ValueError("滑点必须是有限的非负数")

    def apply(self, px: Decimal, side: Side, inst: Instrument) -> Decimal:
        adj = inst.tick_sz * self.steps
        return px + adj if side is Side.BUY else px - adj


class Liquidation(Exception):
    def __init__(self, ts: datetime, inst: str, equity: Decimal):
        super().__init__(f"强平 @ {ts} {inst} equity={equity}")
        self.ts = ts
        self.inst = inst
        self.equity = equity


class BacktestBroker:
    """单账户撮合器；当前发动机只喂一个品种，但账户层已按多品种建模。"""

    def __init__(
        self,
        instruments: dict[str, Instrument],
        initial_cash: Decimal,
        *,
        fees: Fees | None = None,
        slippage_bps: Decimal = Decimal("1"),
        slippage_model: Slippage | None = None,
        participation_cap: Decimal = Decimal("0.1"),
        leverage: Decimal = Decimal("1"),
        maintenance_margin_ratio: Decimal = Decimal("0.005"),
        tiers: dict[str, list[tuple[Decimal, Decimal | None, Decimal]]] | None = None,
        allow_liquidation: bool = True,
    ):
        if not isinstance(initial_cash, Decimal):
            try:
                initial_cash = Decimal(str(initial_cash))
            except (InvalidOperation, ValueError, TypeError) as exc:
                raise ValueError("initial_cash 不是有效数字") from exc
        if not initial_cash.is_finite() or initial_cash <= ZERO:
            raise ValueError("initial_cash 必须是正的有限数")
        if not isinstance(participation_cap, Decimal):
            participation_cap = Decimal(str(participation_cap))
        if not isinstance(slippage_bps, Decimal):
            slippage_bps = Decimal(str(slippage_bps))
        if not isinstance(leverage, Decimal):
            leverage = Decimal(str(leverage))
        if not isinstance(maintenance_margin_ratio, Decimal):
            maintenance_margin_ratio = Decimal(str(maintenance_margin_ratio))
        if not participation_cap.is_finite() or participation_cap <= ZERO or participation_cap > ONE:
            raise ValueError("participation_cap 必须在 (0, 1]")
        if not slippage_bps.is_finite() or slippage_bps < ZERO:
            raise ValueError("slippage_bps 必须是非负有限数")
        if not leverage.is_finite() or leverage < ONE:
            raise ValueError("leverage 必须是 ≥ 1 的有限数")
        if not maintenance_margin_ratio.is_finite() or not 0 <= maintenance_margin_ratio < ONE:
            raise ValueError("maintenance_margin_ratio 必须在 [0, 1)")
        for inst in instruments.values():
            if inst.is_swap:
                if not inst.inst_id.endswith("-USDT-SWAP"):
                    raise ValueError(f"{inst.inst_id} 不支持回测：当前账户只支持 USDT 本位线性永续")
                if inst.ct_val is None or inst.ct_val <= ZERO:
                    raise ValueError(f"{inst.inst_id} 是永续但缺少有效的 ct_val")
                if inst.max_lever is not None and leverage > inst.max_lever:
                    raise ValueError(
                        f"{inst.inst_id} 的最大杠杆是 {inst.max_lever}，"
                        f"leverage={leverage} 超过上限"
                    )
            elif leverage != ONE:
                raise ValueError(
                    f"{inst.inst_id} 是 OKX 现货，现货账户不支持杠杆；"
                    "需要杠杆请使用永续合约"
                )
        self.instruments = instruments
        self.initial_cash = initial_cash
        self.cash = initial_cash
        if fees is not None and not isinstance(fees, Fees):
            raise TypeError("fees 必须是 Fees 或 None")
        self.fees = fees or Fees()
        self.slippage_bps = slippage_bps
        self.slippage_model = slippage_model
        self.participation_cap = participation_cap
        self.leverage = leverage
        self.mmr = maintenance_margin_ratio
        # inst_id -> [(min_sz, max_sz, mmr), ...] 按 tier 升序
        self.tiers = self._validate_tiers(tiers or {})
        self.allow_liquidation = allow_liquidation

        self.positions: dict[str, Position] = {}
        self.orders: dict[str, Order] = {}
        self.pending: list[str] = []
        self.fills: list[Fill] = []
        self.rejected: list[Order] = []
        self.fees_paid = ZERO
        self.funding_paid = ZERO
        self.realized_pnl = ZERO
        self.turnover = ZERO
        self.liquidated = False
        self._marks: dict[str, Decimal] = {}
        self._bar_volume: dict[str, tuple[datetime, Decimal]] = {}

    # ------------------------------------------------------------------ 查询

    @staticmethod
    def _validate_tiers(
        tiers: dict[str, list[tuple[Decimal, Decimal | None, Decimal]]],
    ) -> dict[str, list[tuple[Decimal, Decimal | None, Decimal]]]:
        """校验并排序保证金阶梯，避免 NaN/负 MMR 让强平检查失效。"""
        clean: dict[str, list[tuple[Decimal, Decimal | None, Decimal]]] = {}
        for inst_id, rows in tiers.items():
            parsed: list[tuple[Decimal, Decimal | None, Decimal]] = []
            for row in rows:
                if len(row) != 3:
                    raise ValueError(f"{inst_id} 的保证金阶梯必须是 (min_sz, max_sz, mmr)")
                min_sz, max_sz, mmr = row

                def as_decimal(value, label):
                    if isinstance(value, Decimal):
                        return value
                    try:
                        return Decimal(str(value))
                    except (InvalidOperation, ValueError, TypeError) as exc:
                        raise ValueError(f"{inst_id} 的阶梯 {label} 非法：{value}") from exc

                min_sz = as_decimal(min_sz, "min_sz")
                max_sz = None if max_sz is None else as_decimal(max_sz, "max_sz")
                mmr = as_decimal(mmr, "mmr")
                if not min_sz.is_finite() or min_sz < ZERO:
                    raise ValueError(f"{inst_id} 的阶梯 min_sz 非法：{min_sz}")
                if max_sz is not None and (not max_sz.is_finite() or max_sz < min_sz):
                    raise ValueError(f"{inst_id} 的阶梯 max_sz 非法：{max_sz}")
                if not mmr.is_finite() or not ZERO <= mmr < ONE:
                    raise ValueError(f"{inst_id} 的阶梯 mmr 非法：{mmr}")
                parsed.append((min_sz, max_sz, mmr))
            parsed.sort(key=lambda row: row[0])
            previous_mmr: Decimal | None = None
            for _, _, mmr in parsed:
                if previous_mmr is not None and mmr < previous_mmr:
                    raise ValueError(f"{inst_id} 的保证金阶梯 MMR 必须随档位不下降")
                previous_mmr = mmr
            clean[inst_id] = parsed
        return clean

    def position(self, inst: str) -> Position:
        return self.positions.get(inst) or Position(inst)

    def equity(self, marks: dict[str, Decimal]) -> Decimal:
        self._marks.update(marks)
        total = self.cash
        for inst_id, pos in self.positions.items():
            if pos.sz == ZERO:
                continue
            px = marks.get(inst_id)
            if px is None:
                raise KeyError(f"缺少 {inst_id} 的标记价格")
            inst = self.instruments[inst_id]
            if inst.is_swap:
                # 合约：现金只在平仓时变化，这里加浮盈亏
                total += (px - pos.avg_px) * pos.sz * inst.contract_size
            else:
                total += pos.sz * px
        return total

    def margin_used(self, marks: dict[str, Decimal]) -> Decimal:
        used = ZERO
        for inst_id, pos in self.positions.items():
            if pos.sz == ZERO or not self.instruments[inst_id].is_swap:
                continue
            px = marks[inst_id]
            notional = abs(pos.sz) * self.instruments[inst_id].contract_size * px
            used += notional / self.leverage
        return used

    def _equity_at(self, inst_id: str, px: Decimal) -> Decimal:
        """按给定价格估算净值（其它品种用持仓均价近似，单品种场景是精确的）。"""
        total = self.cash
        for iid, p in self.positions.items():
            if p.sz == ZERO:
                continue
            mark = px if iid == inst_id else self._marks.get(iid, p.avg_px)
            inst = self.instruments[iid]
            if inst.is_swap:
                total += (mark - p.avg_px) * p.sz * inst.contract_size
            else:
                total += p.sz * mark
        return total

    # ------------------------------------------------------------------ 下单

    def submit(self, req: Request, ts: datetime) -> Order:
        if req.activate_at is not None and (req.activate_at.tzinfo is None or req.activate_at < ts):
            return self._reject(req,ts,"订单生效时间不能早于创建时间，且必须带时区")
        if req.trigger_source not in ("last", "mark") or (req.trigger_source == "mark" and req.type is not OrderType.STOP):
            return self._reject(req, ts, "mark 触发只适用于 STOP 条件单")
        if self.liquidated:
            return self._reject(req, ts, "账户已强平，不能继续下单")
        inst = self.instruments.get(req.inst)
        if inst is None:
            return self._reject(req, ts, f"未知产品 {req.inst}")
        if not isinstance(req.sz, Decimal) or not req.sz.is_finite():
            return self._reject(req, ts, "数量必须是有限数")
        if not isinstance(req.px, Decimal) and req.px is not None:
            return self._reject(req, ts, "价格必须是 Decimal")
        if not isinstance(req.side, Side) or not isinstance(req.type, OrderType):
            return self._reject(req, ts, "订单方向/类型非法")
        if req.sz <= ZERO:
            return self._reject(req, ts, "数量必须为正")
        if inst.min_sz and req.sz < inst.min_sz:
            return self._reject(req, ts, f"低于最小下单量 {inst.min_sz}")
        if inst.lot_sz and inst.lot_sz > ZERO and (req.sz % inst.lot_sz) != ZERO:
            return self._reject(req, ts, f"不是 lot_sz({inst.lot_sz}) 的整数倍")
        if req.type in (OrderType.LIMIT, OrderType.STOP):
            if req.px is None:
                return self._reject(req, ts, f"{req.type.value} 单必须给价格")
            if not req.px.is_finite() or req.px <= ZERO:
                return self._reject(req, ts, "价格必须是正的有限数")
            if inst.tick_sz > ZERO and (req.px % inst.tick_sz) != ZERO:
                return self._reject(req, ts, f"价格不是 tick_sz({inst.tick_sz}) 的整数倍")
        if req.coid and req.coid in self.orders:
            # 覆盖已有订单会悄悄丢掉原单的状态，撤单/报表都会对不上
            return self._reject(req, ts, f"重复的 coid {req.coid}")

        # OKX 现货卖出必须有对应的 base 余额。这里把尚未成交的卖单也占用掉，
        # 避免同一份持仓被两张卖单重复卖出；成交阶段还会再校验一次。
        if not inst.is_swap and req.side is Side.SELL:
            pos = self.position(req.inst)
            reserved = sum(
                (
                    self.orders[coid].remaining
                    for coid in self.pending
                    if self.orders[coid].inst == req.inst
                    and self.orders[coid].side is Side.SELL
                    and self.orders[coid].status in (OrderStatus.PENDING, OrderStatus.PARTIALLY_FILLED)
                ),
                ZERO,
            )
            available = pos.sz - reserved
            if req.sz > available:
                return self._reject(
                    req,
                    ts,
                    f"OKX 现货可卖数量不足：需要 {req.sz}，可用 {max(available, ZERO)}",
                )

        coid = req.coid
        if not coid:
            index = len(self.orders) + 1
            coid = f"o{index:06d}"
            # 用户可能提前占用了未来自动编号（例如手工传 coid="o000005"），
            # 绝不能因为编号碰撞而覆盖一张已经存在的订单。
            while coid in self.orders:
                index += 1
                coid = f"o{index:06d}"
        order = Order(
            coid=coid,
            inst=req.inst,
            side=req.side,
            sz=req.sz,
            type=req.type,
            px=req.px,
            reduce_only=req.reduce_only,
            tag=req.tag,
            created_ts=ts,
            close_all=req.close_all,
            activate_at=req.activate_at,
            trigger_source=req.trigger_source,
        )
        self.orders[coid] = order
        self.pending.append(coid)
        return order

    def cancel(self, coid: str) -> bool:
        order = self.orders.get(coid)
        if order is None or order.status in (
            OrderStatus.FILLED,
            OrderStatus.CANCELED,
            OrderStatus.REJECTED,
        ):
            return False
        order.status = OrderStatus.CANCELED
        from .run_logging import record_order

        record_order(order)
        if coid in self.pending:
            self.pending.remove(coid)
        return True

    def cancel_tag(self, inst: str, tag: str) -> int:
        """撤掉某品种某类挂单（例如平仓后清掉残留的 SL/TP）。"""
        n = 0
        for coid in list(self.pending):
            o = self.orders[coid]
            if o.inst == inst and o.tag == tag:
                if self.cancel(coid):
                    n += 1
        return n

    def _reject(self, req: Request, ts: datetime, reason: str) -> Order:
        coid = req.coid
        if not coid:
            index = len(self.rejected) + 1
            coid = f"r{index:06d}"
            while coid in self.orders or any(o.coid == coid for o in self.rejected):
                index += 1
                coid = f"r{index:06d}"
        order = Order(
            coid=coid,
            inst=req.inst,
            side=req.side,
            sz=req.sz,
            type=req.type,
            px=req.px,
            status=OrderStatus.REJECTED,
            reject_reason=reason,
            created_ts=ts,
        )
        self.rejected.append(order)
        return order

    def _remove_pending(self, coid: str) -> None:
        if coid in self.pending:
            self.pending.remove(coid)

    def _reject_order(self, order: Order, reason: str) -> list[Fill]:
        """成交阶段拒单：状态、挂单队列、拒单明细一次改齐。"""
        order.status = OrderStatus.REJECTED
        order.reject_reason = reason
        from .run_logging import record_order

        record_order(order)
        self._remove_pending(order.coid)
        if not any(o is order for o in self.rejected):
            self.rejected.append(order)
        return []

    # -------------------------------------------------------------- 撮合主循环

    def _remaining_volume(self, inst_id: str, bar: Bar) -> Decimal:
        previous, used = self._bar_volume.get(inst_id, (bar.ts, ZERO))
        if bar.ts < previous:
            raise ValueError("撮合 K 线必须按时间递增")
        if bar.ts > previous:
            used = ZERO
        self._bar_volume[inst_id] = (bar.ts, used)
        return max(bar.vol * self.participation_cap - used, ZERO)

    def process_bar(
        self, inst_id: str, bar: Bar, *, on_fill: Callable[[Fill], None] | None = None,
        chronological: bool = False, mark_bar: Bar | None = None,
    ) -> list[Fill]:
        """处理一根 K 线：成交挂单。

        本方法在**派发 BAR 事件之前**调用，所以策略在 `on_bar` 里下的单
        不可能在本根成交。
        """
        if chronological:
            return self._process_minute(inst_id, bar, mark_bar, on_fill)
        new_fills: list[Fill] = []
        if not bar.is_closed or self.liquidated:
            return new_fills
        self._remaining_volume(inst_id, bar)
        self._marks[inst_id] = bar.open

        triggered: list[tuple[Order, Decimal, str]] = []
        for coid in list(self.pending):
            order = self.orders[coid]
            if order.status not in (OrderStatus.PENDING, OrderStatus.PARTIALLY_FILLED) or order.inst != inst_id:
                continue
            # 撮合层自己守卫 next-bar：本根或之后创建的单，绝不在本根成交。
            # 不依赖调用方"先 process_bar 再派发 on_bar"的顺序。
            if not self._eligible(order, bar.ts):
                continue
            if order.trigger_source == "mark":
                raise ValueError("mark 条件单需要分钟回放及独立历史标记价格")
            hit = self._match(order, bar)
            if hit is None:
                continue
            px, liquidity = hit
            triggered.append((order, px, liquidity))

        # 保守规则：同一根 K 线里 SL 与 TP 都触发时，只认 SL
        sl_insts = {o.inst for o, _, _ in triggered if o.tag == "sl"}
        filtered: list[tuple[Order, Decimal, str]] = []
        for o, px, liq in triggered:
            if o.tag == "tp" and o.inst in sl_insts:
                self.cancel(o.coid)
                continue
            filtered.append((o, px, liq))

        for order, px, liquidity in filtered:
            # 较早一笔的成交回调可以撤掉后续候选单。
            if order.status not in (OrderStatus.PENDING, OrderStatus.PARTIALLY_FILLED):
                continue
            for fill in self._execute(order, bar, px, liquidity):
                stamp, used = self._bar_volume[inst_id]
                quantity = fill.sz if fill.unit == "native" else fill.sz / (fill.px * self.instruments[inst_id].contract_size)
                self._bar_volume[inst_id] = (stamp, used + quantity)
                new_fills.append(fill)
                if on_fill is not None:
                    on_fill(fill)

        return new_fills

    @staticmethod
    def _eligible(order, ts):
        if order.activate_at is not None:
            return order.activate_at <= ts
        return order.created_ts is None or order.created_ts < ts

    def _process_minute(self, inst_id, bar, mark_bar, on_fill):
        """Open first; then an explicit conservative OHLC path, with risk between fills.

        Trade/mark vertices share segment progress, an assumption rather than tick data.
        Children of intrabar fills become eligible next minute in the engine callback.
        """
        if not bar.is_closed or self.liquidated:
            return []
        self._remaining_volume(inst_id, bar)
        mark_bar = mark_bar or bar
        fills = []
        attempted = set()
        self._matching_phase = "open"
        self._event_mark = mark_bar.open
        self._event_trade = bar.open
        self._marks[inst_id] = mark_bar.open

        def candidates():
            return [
                self.orders[c]
                for c in list(self.pending)
                if self.orders[c].inst == inst_id
                and self.orders[c].status in (OrderStatus.PENDING, OrderStatus.PARTIALLY_FILLED)
                and self._eligible(self.orders[c], bar.ts)
                and c not in attempted
            ]

        def execute(o, px, liquidity):
            attempted.add(o.coid)
            if o.type is OrderType.STOP:
                o.triggered = True
            for f in self._execute(o, bar, px, liquidity):
                f2 = replace(f, phase=self._matching_phase)
                self.fills[-1] = f2
                stamp, used = self._bar_volume[inst_id]
                quantity = (
                    f.sz
                    if f.unit == "native"
                    else f.sz / (f.px * self.instruments[inst_id].contract_size)
                )
                self._bar_volume[inst_id] = (stamp, used + quantity)
                fills.append(f2)
                if on_fill:
                    on_fill(f2)
                if o.reduce_only and not self.position(inst_id).sz:
                    for pending in list(self.pending):
                        if (
                            self.orders[pending].inst == inst_id
                            and self.orders[pending].reduce_only
                        ):
                            self.cancel(pending)
            if o.type is OrderType.LIMIT and o.status in (OrderStatus.PENDING,OrderStatus.PARTIALLY_FILLED):
                o.resting = True

        # At an observed open, exchange order is known; no future low/high is consulted.
        for o in candidates():
            if o.status not in (OrderStatus.PENDING, OrderStatus.PARTIALLY_FILLED):
                continue
            source = mark_bar if o.trigger_source == "mark" else bar
            if o.trigger_source == "mark" and mark_bar is bar:
                raise ValueError("mark 条件单需要独立历史标记价格")
            flat = replace(source, high=source.open, low=source.open, close=source.open)
            hit = self._match(o, flat)
            if hit is not None:
                px, liquidity = hit
                if o.trigger_source == "mark":
                    px = self._apply_slippage(bar.open, o.side, self.instruments[inst_id])
                execute(o, px, liquidity)
            elif o.type is OrderType.LIMIT:
                o.resting = True
        # Open-fill callbacks may have just posted a new limit. Only a marketable
        # newly accepted limit is taker; a later path vertex cannot reclassify it.
        for o in candidates():
            if o.type is OrderType.LIMIT:
                flat = replace(bar,high=bar.open,low=bar.open,close=bar.open)
                if self._match(o,flat) is None:
                    o.resting = True
        side = self.position(inst_id).sz
        if not side:
            opening = next((o for o in candidates() if not o.reduce_only), None)
            side = Decimal(opening.side.sign) if opening else ONE
        adverse = "low" if side >= 0 else "high"
        favorable = "high" if side >= 0 else "low"
        vertices = ["open", adverse, favorable, "close"]
        pending = candidates()
        sl_hit = any(
            o.tag == "sl"
            and o.px is not None
            and (mark_bar if o.trigger_source == "mark" else bar).low
            <= o.px
            <= (mark_bar if o.trigger_source == "mark" else bar).high
            for o in pending
        )
        tp_hit = any(
            o.tag == "tp" and o.px is not None and bar.low <= o.px <= bar.high for o in pending
        )
        if sl_hit and tp_hit:
            self.intrabar_ambiguities = getattr(self, "intrabar_ambiguities", 0) + 1
        self._matching_phase = "intrabar"
        for va, vb in zip(vertices, vertices[1:]):
            ta, tb = getattr(bar, va), getattr(bar, vb)
            ma, mb = getattr(mark_bar, va), getattr(mark_bar, vb)
            progress = ZERO
            while progress < ONE:
                trade = ta + (tb - ta) * progress
                mark = ma + (mb - ma) * progress
                self._event_mark = mark
                self._marks[inst_id] = mark
                hits = []
                for o in candidates():
                    if o.trigger_source == "mark" and mark_bar is bar:
                        raise ValueError("mark 条件单需要独立历史标记价格")
                    a, b = (mark, mb) if o.trigger_source == "mark" else (trade, tb)
                    segment = replace(bar, open=a, close=b, low=min(a, b), high=max(a, b))
                    was_triggered = o.triggered
                    hit = self._match(o, segment)
                    o.triggered = was_triggered
                    if hit is not None:
                        at = (
                            ZERO
                            if o.type is OrderType.MARKET
                            or was_triggered
                            or (
                                o.type is OrderType.STOP
                                and (
                                    (o.side is Side.SELL and a <= o.px)
                                    or (o.side is Side.BUY and a >= o.px)
                                )
                            )
                            or (
                                o.type is OrderType.LIMIT
                                and (
                                    (o.side is Side.BUY and a <= o.px)
                                    or (o.side is Side.SELL and a >= o.px)
                                )
                            )
                            else (o.px - a) / (b - a)
                        )
                        hits.append((progress + (ONE - progress) * at, o, hit))

                # Cross-margin risk is evaluated on marks; execution remains on trade prices.
                def unsafe(x):
                    marks = {**self._marks, inst_id: ma + (mb - ma) * x}
                    swaps = [
                        i for i, p in self.positions.items() if p.sz and self.instruments[i].is_swap
                    ]
                    saved = self._marks.copy()
                    usdt_marks = getattr(self, "marks", None)
                    saved_usdt = usdt_marks.copy() if usdt_marks is not None else None
                    try:
                        equity = self.equity(marks)
                        return bool(swaps) and equity <= sum(
                            (self.maintenance_for(i, self.position(i).sz, marks[i]) for i in swaps),
                            ZERO,
                        )
                    finally:
                        self._marks.clear()
                        self._marks.update(saved)
                        if saved_usdt is not None:
                            usdt_marks.clear()
                            usdt_marks.update(saved_usdt)

                risk = None
                if self.allow_liquidation and (unsafe(progress) or unsafe(ONE)):
                    lo, hi = progress, ONE
                    if unsafe(lo):
                        hi = lo
                    else:
                        for _ in range(70):
                            mid = (lo + hi) / 2
                            if unsafe(mid):
                                hi = mid
                            else:
                                lo = mid
                    risk = hi
                hits.sort(key=lambda h: (h[0], h[1].tag != "sl"))
                if risk is not None and (not hits or risk <= hits[0][0]):
                    self._event_mark = ma + (mb - ma) * risk
                    self._event_trade = ta + (tb - ta) * risk
                    self.check_liquidation(
                        {**self._marks, inst_id: self._event_mark},
                        bar.ts,
                        execution_prices={inst_id: ta + (tb - ta) * risk},
                        on_fill=on_fill,
                    )
                if not hits:
                    break
                progress, o, hit = hits[0]
                self._event_mark = ma + (mb - ma) * progress
                self._event_trade = ta + (tb - ta) * progress
                self._marks[inst_id] = self._event_mark
                px, liquidity = hit
                if o.trigger_source == "mark":
                    px = self._apply_slippage(
                        ta + (tb - ta) * progress, o.side, self.instruments[inst_id]
                    )
                execute(o, px, liquidity)
        self._event_mark = mark_bar.close
        self._event_trade = bar.close
        self._marks[inst_id] = mark_bar.close
        return fills

    def _match(self, order: Order, bar: Bar) -> tuple[Decimal, str] | None:
        """判断能否成交，返回 (成交价, 流动性类型)。"""
        if order.type is OrderType.MARKET or (order.type is OrderType.STOP and order.triggered):
            inst = self.instruments[order.inst]
            return self._apply_slippage(bar.open, order.side, inst), "taker"

        px = order.px
        if px is None:
            # LIMIT/STOP 在 submit 阶段已要求价格；这里防御手工构造的 Order。
            return None

        if order.type is OrderType.STOP:
            # 止损/止盈：价格穿越触发价才成交；跳空时按开盘价（更差）
            if order.side is Side.SELL:
                if bar.low <= px:
                    order.triggered = True
                    return (self._apply_slippage(min(px, bar.open), order.side, self.instruments[order.inst]), "taker")
            else:
                if bar.high >= px:
                    order.triggered = True
                    return (self._apply_slippage(max(px, bar.open), order.side, self.instruments[order.inst]), "taker")
            return None

        # 限价单
        if order.side is Side.BUY:
            if bar.low <= px:
                if order.resting:
                    return px, "maker"
                # 开盘就低于限价 → 按开盘（更好）；否则按限价
                return (min(px, bar.open), "taker" if px >= bar.open else "maker")
            return None
        else:
            if bar.high >= px:
                if order.resting:
                    return px, "maker"
                return (max(px, bar.open), "taker" if px <= bar.open else "maker")
            return None

    def _apply_slippage(self, px: Decimal, side: Side, inst: Instrument) -> Decimal:
        if self.slippage_model is not None:
            return self.slippage_model.apply(px, side, inst)
        adj = px * self.slippage_bps / Decimal(10000)
        return px + adj if side is Side.BUY else px - adj

    def _execute(
        self, order: Order, bar: Bar, px: Decimal, liquidity: str
    ) -> list[Fill]:
        inst = self.instruments[order.inst]

        if not px.is_finite() or px <= ZERO:
            return self._reject_order(order, "成交价必须是正的有限数")

        # 无成交量 = 没有对手盘，一分钱都成交不了
        if bar.vol <= ZERO:
            return []

        # 参与率上限：一笔单子不能吃掉超过当根成交量的 X%
        cap_sz = self._remaining_volume(order.inst, bar)
        qty = min(order.remaining, cap_sz)
        # 成交量的颗粒度是 lot_sz：被参与率上限切过之后必须向下取整，
        # 否则会留下 0.013599512 这种 9 位小数，下一次想平仓就因 lot 非法被拒。
        qty = self._round_lot(inst, qty)
        if qty <= ZERO:
            return []

        pos = self.positions.setdefault(order.inst, Position(order.inst))

        # 现货不能做空，也不能卖出超过当前持仓。OKX 会拒绝余额不足的卖单，
        # 不能像旧逻辑那样悄悄截断成部分成交，否则报表会少一笔拒单。
        if not inst.is_swap and order.side is Side.SELL:
            available = max(pos.sz, ZERO)
            if order.remaining > available:
                return self._reject_order(
                    order,
                    f"OKX 现货可卖数量不足：需要 {order.remaining}，可用 {available}",
                )
            qty = min(qty, available)
            if qty <= ZERO:
                return self._reject_order(order, "现货无可卖持仓")

        # reduce_only 只能减仓：不能反向开仓，也不能超过现有持仓。
        # 少了这一条，`SELL 10 reduce_only` 在 1 张多仓上会直接反手做空。
        if order.reduce_only:
            if pos.sz == ZERO or (pos.sz > ZERO and order.side is Side.BUY) or (
                pos.sz < ZERO and order.side is Side.SELL
            ):
                return self._reject_order(order, "reduce_only 但无对应持仓")
            qty = self._round_lot(inst, min(qty, abs(pos.sz)))
            if qty <= ZERO:
                return self._reject_order(order, "reduce_only 可平数量为 0")

        signed_qty = qty * order.side.sign

        fee = abs(px * qty * inst.contract_size) * self.fees.rate(inst, liquidity)
        # 最低手续费按笔收：成交额很小时也不能低于交易所/券商的底线
        if fee < self.fees.min_fee:
            fee = self.fees.min_fee

        # 现货买入不能透支：余额不够就是拒单，不能把现金刷成负数。
        # 少了这一条，手续费能把账户"亏到 -224%"，而现货根本不可能负资产。
        if not inst.is_swap and order.side is Side.BUY:
            cost = px * qty * inst.contract_size + fee
            if cost > self.cash:
                return self._reject_order(
                    order, f"现货余额不足：需要 {cost:.2f}，可用 {self.cash:.2f}"
                )

        # 合约开仓要校验初始保证金（leverage 不能只是摆设）。
        # reduce_only 只会降低持仓，必须无条件放行——否则净值接近 0 时
        # 连止损/平仓单都会被"保证金不足"拒掉，仓位永远出不来。
        opening_risk = pos.sz * signed_qty >= ZERO or abs(signed_qty) > abs(pos.sz)
        if inst.is_swap and not order.reduce_only and opening_risk:
            new_sz = pos.sz + signed_qty
            required = abs(new_sz) * inst.contract_size * px / self.leverage
            required += sum((abs(p.sz) * self.instruments[iid].contract_size
                             * self._marks.get(iid, p.avg_px) / self.leverage
                             for iid, p in self.positions.items()
                             if iid != order.inst and self.instruments[iid].is_swap), ZERO)
            if required + fee > self._equity_at(order.inst, px):
                equity = self._equity_at(order.inst, px)
                return self._reject_order(
                    order,
                    f"保证金不足：需要 {required:.2f} + 手续费，净值 {equity:.2f}",
                )

        realized = self._apply_to_position(pos, signed_qty, px, inst, bar.ts)

        self.cash -= fee
        if inst.is_swap:
            # 合约：开仓不动现金，只有平仓的实现盈亏进现金
            self.cash += realized
        else:
            # 现货：买入付款、卖出收款；实现盈亏只用于统计，不能再加一次
            self.cash -= px * qty * order.side.sign

        self.fees_paid += fee
        self.realized_pnl += realized
        self.turnover += abs(px * qty * inst.contract_size)

        fill = Fill(
            ts=bar.ts,
            inst=order.inst,
            coid=order.coid,
            side=order.side,
            sz=qty,
            px=px,
            fee=fee,
            liquidity=liquidity,
            realized_pnl=realized,
            tag=order.tag,
            contract_size=inst.contract_size,
        )
        self.fills.append(fill)

        previous_value = (order.avg_px or ZERO) * order.filled_sz
        order.filled_sz += qty
        order.avg_px = (previous_value + px * qty) / order.filled_sz
        if order.filled_sz >= order.sz:
            order.status = OrderStatus.FILLED
            self._remove_pending(order.coid)
        elif order.reduce_only and pos.sz == ZERO:
            # 仓位已经平掉，剩余数量没有意义：撤掉，别留一张永远成交不了的挂单
            order.status = OrderStatus.CANCELED
            self._remove_pending(order.coid)
        else:
            order.status = OrderStatus.PARTIALLY_FILLED
        return [fill]

    def _apply_to_position(
        self, pos: Position, signed_qty: Decimal, px: Decimal, inst: Instrument, ts: datetime
    ) -> Decimal:
        """更新持仓，返回本次实现盈亏。"""
        realized = ZERO
        old = pos.sz

        if old == ZERO:
            pos.sz = signed_qty
            pos.avg_px = px
            pos.opened_ts = ts
            return realized

        if (old > ZERO) == (signed_qty > ZERO):
            # 加仓：加权平均
            new_sz = old + signed_qty
            pos.avg_px = (pos.avg_px * abs(old) + px * abs(signed_qty)) / abs(new_sz)
            pos.sz = new_sz
            return realized

        # 减仓或反手
        closed = min(abs(old), abs(signed_qty))
        direction = ONE if old > ZERO else -ONE
        realized = (px - pos.avg_px) * closed * direction * inst.contract_size
        remaining = abs(old) - closed
        if remaining == ZERO:
            new_sz = signed_qty + closed * direction
            if new_sz == ZERO:
                pos.sz = ZERO
                pos.avg_px = ZERO
                pos.opened_ts = None
            else:
                pos.sz = new_sz
                pos.avg_px = px
                pos.opened_ts = ts
        else:
            pos.sz = remaining * direction
        return realized

    # ------------------------------------------------------------- 资金费率

    def apply_funding(self, inst_id: str, rate: Decimal, mark_px: Decimal) -> Decimal:
        """结算资金费率。正费率时多头付、空头收。返回本次现金流（正=付出）。"""
        if not isinstance(rate, Decimal) or not rate.is_finite():
            raise ValueError("资金费率必须是有限 Decimal")
        if not isinstance(mark_px, Decimal) or not mark_px.is_finite() or mark_px <= ZERO:
            raise ValueError("资金费标记价格必须是正的有限 Decimal")
        inst = self.instruments[inst_id]
        if not inst.is_swap:
            raise ValueError(f"{inst_id} 是现货，没有资金费率")
        pos = self.positions.get(inst_id)
        if pos is None or pos.sz == ZERO:
            return ZERO
        notional = pos.sz * inst.contract_size * mark_px
        payment = notional * rate
        self.cash -= payment
        self.funding_paid += payment
        return payment

    # ---------------------------------------------------------------- 强平

    @staticmethod
    def _round_lot(inst, qty: Decimal) -> Decimal:
        """把数量向下对齐到 lot_sz。成交颗粒度不是连续的。"""
        lot = inst.lot_sz
        if not lot or lot <= ZERO:
            return qty
        return (qty / lot).to_integral_value(rounding=ROUND_DOWN) * lot

    def mmr_for(self, inst_id: str, sz: Decimal) -> Decimal:
        """按持仓**张数**查所在阶梯的维持保证金率。

        没有阶梯数据时退回 `maintenance_margin_ratio`——但那只是个近似值，
        真实强平价差得远（BTC 第一档 0.4%，第三档就到 0.75%）。
        真正算维持保证金请用 `maintenance_for()`，它还包含阶梯累计折扣。
        """
        tiers = self.tiers.get(inst_id)
        if not tiers:
            return self.mmr
        size = abs(sz)
        selected = tiers[0][2]
        for min_sz, max_sz, mmr in tiers:
            if size < min_sz:
                break
            selected = mmr
        return selected

    def maintenance_for(self, inst_id: str, sz: Decimal, mark_px: Decimal) -> Decimal:
        """按 OKX 阶梯计算维持保证金（报价币，例如 USDT）。

        OKX 不是简单 `名义价值 × 当前档 MMR`，而是::

            维持保证金 = 名义价值 × 当前档 MMR - 累计维持保证金额

        累计额在每档下边界按 ``边界名义价值 × (本档 MMR - 上档 MMR)``
        累加，使跨档时维持保证金连续。只乘 MMR 会在高档位**高估**保证金，
        从而提前强平；这里把折扣算进去。
        """
        inst = self.instruments[inst_id]
        if not isinstance(mark_px, Decimal) or not mark_px.is_finite() or mark_px <= ZERO:
            raise ValueError("标记价格必须是正的有限 Decimal")
        notional = abs(sz) * inst.contract_size * mark_px
        if notional <= ZERO:
            return ZERO

        tiers = self.tiers.get(inst_id)
        if not tiers:
            # 没有阶梯数据时只能退回固定 MMR；这仍是一个近似。
            return notional * self.mmr

        ordered = sorted(tiers, key=lambda row: row[0])
        size = abs(sz)
        if size < ordered[0][0]:
            return notional * ordered[0][2]

        amount = ZERO
        prev_mmr = ordered[0][2]
        selected_mmr = ordered[0][2]
        selected_amount = ZERO
        for idx, (min_sz, max_sz, mmr) in enumerate(ordered):
            if size < min_sz:
                break
            if idx:
                boundary = min_sz
                if boundary > ZERO:
                    amount += boundary * inst.contract_size * mark_px * (mmr - prev_mmr)
            selected_mmr = mmr
            selected_amount = amount
            prev_mmr = mmr

        maintenance = notional * selected_mmr - selected_amount
        return max(maintenance, ZERO)

    def _record_liquidation(
        self, inst_id: str, side: Side, qty: Decimal, px: Decimal,
        realized: Decimal, ts: datetime, *, unit: str = "native",
    ) -> Fill:
        inst = self.instruments[inst_id]
        notional = qty if unit == "USDT" else qty * px * inst.contract_size
        fee = max(notional * self.fees.rate(inst, "taker"), self.fees.min_fee)
        self.cash += realized - fee
        self.fees_paid += fee
        self.realized_pnl += realized
        self.turnover += notional
        index = len(self.orders) + 1
        coid = f"liquidation-{index:08d}"
        while coid in self.orders:
            index += 1
            coid = f"liquidation-{index:08d}"
        self.orders[coid] = Order(coid, inst_id, side, qty, OrderType.MARKET,
                                  reduce_only=True, tag="liquidation", status=OrderStatus.FILLED,
                                  filled_sz=qty, avg_px=px, created_ts=ts)
        fill = Fill(ts, inst_id, coid, side, qty, px, fee, "taker", realized,
                    "liquidation", unit=unit, contract_size=inst.contract_size,
                    phase=getattr(self,"_matching_phase","bar"))
        self.fills.append(fill)
        return fill

    def _liquidate_position(self, inst_id: str, mark: Decimal, ts: datetime) -> Fill:
        pos = self.positions[inst_id]
        qty = abs(pos.sz)
        side = Side.SELL if pos.sz > ZERO else Side.BUY
        inst = self.instruments[inst_id]
        px = self._apply_slippage(mark, side, inst)
        realized = self._apply_to_position(pos, qty * side.sign, px, inst, ts)
        return self._record_liquidation(inst_id, side, qty, px, realized, ts)

    def check_liquidation(
        self, marks: dict[str, Decimal], ts: datetime, *, on_fill: Callable[[Fill], None] | None = None,
        execution_prices: dict[str, Decimal] | None = None,
    ) -> None:
        if not self.allow_liquidation:
            return
        equity = self.equity(marks)
        open_swaps = [i for i, p in self.positions.items() if p.sz and self.instruments[i].is_swap]
        maintenance = sum((self.maintenance_for(i, self.position(i).sz, marks[i]) for i in open_swaps), ZERO)
        if open_swaps and equity <= maintenance:
            self.liquidated = True
            for coid in list(self.pending):
                self.cancel(coid)
            for inst_id in open_swaps:
                price = (execution_prices or {}).get(inst_id,marks[inst_id])
                fill = self._liquidate_position(inst_id, price, ts)
                if on_fill is not None:
                    on_fill(fill)
            raise Liquidation(ts, open_swaps[0], equity)
