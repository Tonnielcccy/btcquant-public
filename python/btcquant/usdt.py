"""USDT 金额账本。仓位保存投入金额，不保存合约数量或合约数量精度。"""

from dataclasses import replace
from decimal import Decimal

from .broker import BacktestBroker, Fill, Order, OrderStatus, OrderType, Position, Side

ZERO = Decimal(0)


def apply_trade(cost, average, sign, amount, price):
    current = abs(cost) * price / average if average else ZERO
    closing = min(current, amount) if cost * sign < 0 else ZERO
    closed_cost = abs(cost) if closing and closing == current else closing * average / price
    pnl = (closing - closed_cost) * (1 if cost > 0 else -1)
    retained = abs(cost) - closed_cost
    opening = amount - closing
    new_cost = (1 if cost > 0 else -1) * retained if closing else cost
    if opening:
        retained = ZERO if closing else abs(cost)
        average = (retained + opening) / (
            (retained / average if retained else ZERO) + opening / price
        )
        new_cost = sign * (retained + opening)
    elif not new_cost:
        average = ZERO
    return new_cost, average, pnl


class UsdtBacktestBroker(BacktestBroker):
    """复用事件与价格触发规则，订单、持仓、容量和记账全部以 USDT 表达。"""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.marks = {}

    def position(self, inst):
        p = self.positions.get(inst, Position(inst))
        mark = self.marks.get(inst, p.avg_px)
        return replace(p, sz=p.sz * mark / p.avg_px if p.avg_px else ZERO)

    def equity(self, marks):
        self.marks.update(marks)
        total = self.cash
        for inst, p in self.positions.items():
            current = self.position(inst).sz
            total += current - p.sz if self.instruments[inst].is_swap else current
        return total

    def margin_used(self, marks):
        self.marks.update(marks)
        return sum(
            (
                abs(self.position(i).sz) / self.leverage
                for i in self.positions
                if self.instruments[i].is_swap
            ),
            ZERO,
        )

    def submit(self, req, ts):
        if req.activate_at is not None and (req.activate_at.tzinfo is None or req.activate_at < ts):
            return self._reject(req,ts,"订单生效时间不能早于创建时间，且必须带时区")
        if req.trigger_source not in ("last", "mark") or (req.trigger_source == "mark" and req.type is not OrderType.STOP):
            return self._reject(req, ts, "mark 触发只适用于 STOP 条件单")
        if self.liquidated:
            return self._reject(req, ts, "账户已强平，不能继续下单")
        if req.inst not in self.instruments:
            return self._reject(req, ts, "未知产品")
        if not isinstance(req.side, Side) or not isinstance(req.type, OrderType):
            return self._reject(req, ts, "订单方向或类型无效")
        if not isinstance(req.sz, Decimal) or not req.sz.is_finite() or not ZERO < req.sz <= Decimal("1e9"):
            return self._reject(req, ts, "USDT 金额无效")
        if req.type != OrderType.MARKET:
            tick = self.instruments[req.inst].tick_sz
            if (not isinstance(req.px, Decimal) or not req.px.is_finite()
                    or req.px <= 0 or req.px % tick != 0):
                return self._reject(req, ts, "USDT 委托价格无效或未对齐 tick_sz")
        coid = req.coid or f"usdt-{len(self.orders) + 1:08d}"
        if coid in self.orders:
            if req.coid:
                return self._reject(req, ts, "订单编号重复")
            index = len(self.orders) + 1
            while coid in self.orders:
                index += 1
                coid = f"usdt-{index:08d}"
        order = Order(
            coid,
            req.inst,
            req.side,
            req.sz,
            req.type,
            req.px,
            req.reduce_only,
            req.tag,
            created_ts=ts,
            close_all=req.close_all,
            activate_at=req.activate_at,
            trigger_source=req.trigger_source,
        )
        self.orders[coid] = order
        self.pending.append(coid)
        return order

    def _execute(self, order, bar, px, liquidity):
        if not px.is_finite() or px <= ZERO:
            return self._reject_order(order, "成交价必须是正的有限数")
        self.marks[order.inst] = px
        p = self.positions.setdefault(order.inst, Position(order.inst))
        current = self.position(order.inst).sz
        sign = order.side.sign
        reducing = abs(current) if current * sign < 0 else ZERO
        if order.close_all:
            # 全平目标随成交价变化，不能把提交时的 USDT 市值当成固定数量。
            order.sz = order.filled_sz + reducing
        amount = reducing if order.close_all else order.remaining
        instrument = self.instruments[order.inst]
        amount = min(amount, self._remaining_volume(order.inst, bar) * px * instrument.contract_size)
        if order.reduce_only:
            amount = min(amount, reducing)
        rate = self.fees.rate(instrument, liquidity)
        if instrument.is_swap and not order.reduce_only:
            closing = min(amount, reducing)
            opening = amount - closing
            if opening > ZERO:
                available = self.equity(self.marks) - self.margin_used(self.marks) + reducing / self.leverage
                max_opening = min((available - closing * rate) / (1 / self.leverage + rate),
                                  (available - self.fees.min_fee) * self.leverage)
                amount = closing + min(opening, max(max_opening, ZERO))
        elif sign > 0:
            if not instrument.is_swap:
                amount = min(amount, self.cash / (1 + rate), self.cash - self.fees.min_fee)
        elif not instrument.is_swap:
            amount = min(amount, max(current, ZERO))
            if self.cash + amount < max(amount * rate, self.fees.min_fee):
                return self._reject_order(order, "现货卖出所得不足支付最低手续费")
        if amount <= 0:
            self._remove_pending(order.coid)
            order.status = OrderStatus.CANCELED
            return []
        cost, average, pnl = apply_trade(p.sz, p.avg_px, sign, amount, px)
        fee = max(amount * rate, self.fees.min_fee)
        self.cash += (pnl if instrument.is_swap else -sign * amount) - fee
        p.sz, p.avg_px = cost, average
        if cost == ZERO:
            p.opened_ts = None
        elif not current or current * cost < ZERO:
            p.opened_ts = bar.ts
        self.fees_paid += fee
        self.realized_pnl += pnl
        self.turnover += amount
        fill = Fill(
            bar.ts,
            order.inst,
            order.coid,
            order.side,
            amount,
            px,
            fee,
            liquidity,
            pnl,
            order.tag,
            unit="USDT",
        )
        self.fills.append(fill)
        order.filled_sz += amount
        order.avg_px = px
        order.status = (
            OrderStatus.FILLED
            if order.filled_sz >= order.sz or (order.close_all and cost == ZERO)
            else OrderStatus.CANCELED
        )
        # 历史成交容量不足的余款不追认成未来成交，与模拟 IOC 一致。
        self._remove_pending(order.coid)
        return [fill]

    def apply_funding(self, inst_id, rate, mark_px):
        if not isinstance(rate, Decimal) or not rate.is_finite():
            raise ValueError("资金费率必须是有限 Decimal")
        if not isinstance(mark_px, Decimal) or not mark_px.is_finite() or mark_px <= ZERO:
            raise ValueError("资金费标记价格必须是正的有限 Decimal")
        if not self.instruments[inst_id].is_swap:
            raise ValueError(f"{inst_id} 是现货，没有资金费率")
        self.marks[inst_id] = mark_px
        paid = self.position(inst_id).sz * rate
        self.cash -= paid
        self.funding_paid += paid
        return paid

    def maintenance_for(self, inst_id, amount, mark_px):
        if not isinstance(mark_px, Decimal) or not mark_px.is_finite() or mark_px <= ZERO:
            raise ValueError("标记价格必须是正的有限 Decimal")
        contracts = amount / (mark_px * self.instruments[inst_id].contract_size)
        return super().maintenance_for(inst_id, contracts, mark_px)

    def _liquidate_position(self, inst_id, mark, ts):
        p = self.positions[inst_id]
        side = Side.SELL if p.sz > ZERO else Side.BUY
        price = self._apply_slippage(mark, side, self.instruments[inst_id])
        amount = abs(p.sz) * price / p.avg_px
        _, _, pnl = apply_trade(p.sz, p.avg_px, side.sign, amount, price)
        p.sz, p.avg_px, p.opened_ts = ZERO, ZERO, None
        self.marks[inst_id] = price
        return self._record_liquidation(inst_id, side, amount, price, pnl, ts, unit="USDT")
