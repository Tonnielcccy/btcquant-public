"""Replay committed paper events in order, without showing future account state."""

from collections import Counter
from decimal import Decimal

from .usdt import apply_trade

D = Decimal
ZERO = D(0)
TOLERANCE = D("1e-16")


def fill_key(raw):
    if raw.get("sequence"):
        return ("sequence", int(raw["sequence"]))
    return (
        raw["order_id"],
        raw["timestamp_ms"],
        raw["price"],
        raw["size"],
        raw["side"],
        raw["fee"],
    )


class PaperEventLedger:
    def __init__(self, snapshot):
        self.cash = D(snapshot["cash"])
        self.cost = D(snapshot.get("position_cost_usdt", snapshot["position"]))
        self.average = D(snapshot["average_entry"])
        self.swap = snapshot["config"]["inst"].endswith("-SWAP")
        self.last_sequence = int(snapshot.get("fill_count", 0))
        self.seen = set()
        self.seen_funding = {r["time_ms"] for r in snapshot.get("fundings", [])}
        self.approximations = 0
        self._new_fills(snapshot.get("fills", []), initial=True)

    def _new_fills(self, rows, *, initial=False):
        occurrences = Counter()
        new = []
        for raw in reversed(rows):
            key = fill_key(raw)
            occurrences[key] += 1
            identity = key + (occurrences[key],)
            sequence = int(raw.get("sequence", 0))
            if initial:
                self.seen.add(identity)
                self.last_sequence = max(self.last_sequence, sequence)
            elif identity not in self.seen:
                # A complete reconciliation response includes older fills that
                # were outside the original 200-row transport window.
                if sequence and sequence <= self.last_sequence:
                    continue
                if sequence and sequence != self.last_sequence + 1:
                    raise RuntimeError("模拟成交序列缺失，停止策略以避免遗漏或重复记账")
                self.seen.add(identity)
                self.last_sequence = max(self.last_sequence, sequence)
                new.append(raw)
        return new

    def events(self, snapshot):
        fills = self._new_fills(snapshot.get("fills", []))
        if int(snapshot.get("fill_count", 0)) > self.last_sequence:
            raise RuntimeError("模拟成交窗口已截断，停止策略以避免遗漏记账")
        events = [(r["timestamp_ms"], 1, i, "fill", r) for i, r in enumerate(fills)]
        for raw in reversed(snapshot.get("fundings", [])):
            if raw["time_ms"] not in self.seen_funding:
                self.seen_funding.add(raw["time_ms"])
                events.append((raw["time_ms"], 0, 0, "funding", raw))
        return [(kind, raw) for _, _, _, kind, raw in sorted(events, key=lambda e: e[:3])]
    def apply(self, kind, raw):
        pnl = ZERO
        if kind == "fill":
            amount, price = D(raw["size"]), D(raw["price"])
            sign = 1 if raw["side"] == "buy" else -1
            self.cost, self.average, pnl = apply_trade(self.cost, self.average, sign, amount, price)
            self.cash += pnl - D(raw["fee"]) if self.swap else -sign * amount - D(raw["fee"])
            if (
                raw.get("realized_pnl") is not None
                and abs(D(raw["realized_pnl"]) - pnl) > TOLERANCE
            ):
                raise RuntimeError("模拟成交实现盈亏与独立重建不一致")
        else:
            self.cash -= D(raw["payment"])
            price = self.average
        observed = raw.get("account_after")
        if observed is not None:
            # A server full-close is exact. Decimal implementations can differ
            # at the final division digit; retain its zero only within the
            # explicit money tolerance, without erasing a real small position.
            if D(observed["position_cost_usdt"]) == ZERO and abs(self.cost) < TOLERANCE:
                self.cost = self.average = ZERO
            price = D(observed["mark_price"])
        else:
            self.approximations += 1
        position = self.cost * price / self.average if self.average else ZERO
        equity = self.cash + position - self.cost if self.swap else self.cash + position
        view = {
            "cash": self.cash,
            "position_cost_usdt": self.cost,
            "position": position,
            "average_entry": self.average,
            "equity": equity,
            "mark_price": price,
        }
        if observed is not None:
            for key, value in view.items():
                if abs(D(observed[key]) - value) > TOLERANCE:
                    raise RuntimeError(f"模拟 {kind} 的 {key} 与独立重建不一致")
            view = {key: D(value) for key, value in observed.items()}
        return view, pnl


def verify_complete_snapshot(snapshot):
    """Rebuild a full USDT ledger before allowing callbacks after reconnect."""
    if snapshot.get("config", {}).get("execution") in ("okx_demo", "okx_live"):
        verify_exchange_snapshot(snapshot)
        return
    if snapshot.get("unit") != "USDT" or snapshot.get("legacy_units"):
        raise RuntimeError("账本单位不明确，无法完成重连核对")
    fills = sorted(snapshot.get("fills", []), key=lambda f: int(f.get("sequence", 0)))
    if len(fills) != int(snapshot.get("fill_count", len(fills))) or any(
        int(row.get("sequence", 0)) != i + 1 for i, row in enumerate(fills)
    ):
        raise RuntimeError("完整成交账本缺失或序列重复，保持暂停")
    initial = {**snapshot, "cash": snapshot["config"]["capital"], "position": "0",
               "position_cost_usdt": "0", "average_entry": "0", "fills": [], "fundings": [], "fill_count": 0}
    ledger = PaperEventLedger(initial)
    funding_times = [r["time_ms"] for r in snapshot.get("fundings", [])]
    if len(set(funding_times)) != len(funding_times):
        raise RuntimeError("资金费结算重复，保持暂停")
    realized = ZERO
    for kind, raw in ledger.events(snapshot):
        _, pnl = ledger.apply(kind, raw)
        realized += pnl
    fees = sum((D(row["fee"]) for row in fills), ZERO)
    funding = sum((D(row["payment"]) for row in snapshot.get("fundings", [])), ZERO)
    for name, expected in (("cash", ledger.cash), ("position_cost_usdt", ledger.cost),
                           ("average_entry", ledger.average), ("fees", fees),
                           ("realized", realized), ("settled_funding", funding)):
        if abs(D(snapshot[name]) - expected) > TOLERANCE:
            raise RuntimeError(f"{name}与完整成交账本不一致，保持暂停")
    price = snapshot.get("mark_price") if ledger.swap else None
    if not ledger.swap and snapshot.get("book"):
        price = snapshot["book"]["bids"][0]["price"]
    position = D(snapshot["position"])
    if price is not None:
        expected_position = ledger.cost * D(price) / ledger.average if ledger.average else ZERO
        if abs(position - expected_position) > TOLERANCE:
            raise RuntimeError("持仓现值与估值价格不一致，保持暂停")
    equity = ledger.cash + position - ledger.cost if ledger.swap else ledger.cash + position
    if abs(D(snapshot["equity"]) - equity) > TOLERANCE:
        raise RuntimeError("权益与资金、持仓不一致，保持暂停")


def verify_exchange_snapshot(snapshot):
    """Verify transport completeness; OKX account data is the accounting authority."""
    exchange = snapshot.get("exchange") or {}
    if snapshot.get("unit") != "USDT" or exchange.get("source") not in ("okx_demo", "okx_live") or exchange.get("source") != snapshot.get("config", {}).get("execution", exchange.get("source")):
        raise RuntimeError("OKX 账户来源或单位无效，保持暂停")
    config = snapshot.get("config", {})
    if config.get("profile_id") and exchange.get("profile_id") != config["profile_id"]:
        raise RuntimeError("OKX 账户标识发生变化，保持暂停")
    if exchange.get("source") == "okx_live" and not (config.get("live_confirmed") and config.get("profile_id")):
        raise RuntimeError("实盘账户未经确认，保持暂停")
    fills = snapshot.get("fills", [])
    if sorted(int(row.get("sequence", 0)) for row in fills) != list(
        range(1, int(snapshot.get("fill_count", 0)) + 1)
    ):
        raise RuntimeError("OKX 成交序列缺失或重复，保持暂停")
    for key in ("cash", "equity", "position", "position_cost_usdt", "average_entry", "unrealized"):
        if not D(snapshot[key]).is_finite():
            raise RuntimeError(f"OKX {key} 无效，保持暂停")
    if abs(D(snapshot["cash"]) + D(snapshot["unrealized"]) - D(snapshot["equity"])) > D("1e-8"):
        raise RuntimeError("OKX 账户权益不一致，保持暂停")
    if snapshot.get("running") and not 0 <= snapshot["now_ms"] - exchange.get("synced_ms", 0) <= 5000:
        raise RuntimeError("OKX 账户同步已过期，保持暂停")


class ExchangeEventLedger(PaperEventLedger):
    """Deliver exchange fills once with the latest synchronized account view.

    REST polling cannot reconstruct account state at each historical fill.
    Callback balances explicitly represent the synchronized batch, not a
    fabricated local replay. Realized PnL comes directly from OKX fillPnl.
    """
    def events(self, snapshot):
        self.snapshot = snapshot
        return super().events(snapshot)

    def apply(self, kind, raw):
        if kind != "fill":
            raise RuntimeError("OKX 模式不接受本地生成的资金费事件")
        snapshot = self.snapshot
        view = {key: D(snapshot[key]) for key in (
            "cash", "position_cost_usdt", "position", "average_entry", "equity"
        )}
        view["mark_price"] = D(snapshot.get("mark_price") or "0")
        return view, D(raw.get("realized_pnl") or "0")
