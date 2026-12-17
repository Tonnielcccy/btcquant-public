"""Read-only observation of a real strategy round trip, using a separate money ledger.

No diagnostic orders or parameter overrides are submitted. --watch waits for a
natural open and full close; it leaves the strategy running afterwards.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from collections import defaultdict
from datetime import datetime, timezone
from decimal import Decimal as D
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from btcquant import PaperBroker
from btcquant.run_logging import read_trade_events

ZERO = D(0)
EPS = D("1e-10")


def read_lines(path):
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    if lines and not lines[-1].endswith("\n"):
        lines.pop()  # a writer may currently be appending this last record
    return [json.loads(line) for line in lines if line.strip()]


class IndependentLedger:
    """Reconstruct signed base exposure; never use the SDK's USDT trade helper."""

    def __init__(self, capital, fee_bps):
        self.cash = D(capital)
        self.quantity = self.average = self.realized = self.fees = self.funding = ZERO
        self.fee_rate = D(fee_bps) / 10000
        self.last_sequence = 0
        self.active = None
        self.closed = []
        self.errors = defaultdict(lambda: ZERO)

    def equal(self, name, expected, actual):
        error = abs(D(expected) - D(actual))
        self.errors[name] = max(self.errors[name], error)
        if error > EPS:
            raise AssertionError(f"{name}: expected={expected}, actual={actual}, error={error}")

    def view(self, price):
        position = self.quantity * price
        return {
            "cash": self.cash,
            "position_cost_usdt": self.quantity * self.average,
            "position": position,
            "average_entry": self.average,
            "equity": self.cash + self.quantity * (price - self.average),
            "mark_price": price,
        }

    def event(self, record):
        kind, raw = record["kind"], record["event"]
        observed = raw.get("account_after")
        if observed is None:
            raise AssertionError("Live event has no authoritative account_after")
        price = D(observed["mark_price"])
        if kind == "funding":
            paid = D(raw["payment"])
            self.equal("funding_formula", self.quantity * price * D(raw["rate"]), paid)
            self.cash -= paid
            self.funding += paid
            if self.active is not None:
                self.active["funding"] += paid
        else:
            sequence = int(raw["sequence"])
            if sequence != self.last_sequence + 1:
                raise AssertionError(
                    f"Missing or repeated fill sequence {self.last_sequence}->{sequence}"
                )
            self.last_sequence = sequence
            side = 1 if raw["side"] == "buy" else -1
            amount, fill_price, fee = D(raw["size"]), D(raw["price"]), D(raw["fee"])
            self.equal("fee_formula", amount * self.fee_rate, fee)
            delta = side * amount / fill_price
            before = self.quantity
            realized = ZERO
            if not before:
                self.active = {
                    "entry_ms": raw["timestamp_ms"],
                    "side": "long" if side > 0 else "short",
                    "starting_cash": self.cash,
                    "fees": ZERO,
                    "funding": ZERO,
                    "gross_pnl": ZERO,
                    "entry_orders": [],
                    "exit_orders": [],
                    "fill_sequences": [],
                    "entry_notional": ZERO,
                    "entry_base": ZERO,
                    "exit_notional": ZERO,
                    "exit_base": ZERO,
                }
                self.average = fill_price
            elif before * delta > 0:
                self.average = (self.average * abs(before) + fill_price * abs(delta)) / (
                    abs(before) + abs(delta)
                )
            else:
                if abs(delta) > abs(before) and (abs(delta) - abs(before)) * fill_price > EPS:
                    raise AssertionError(
                        "Strategy unexpectedly reversed rather than reducing its position"
                    )
                realized = (
                    (fill_price - self.average)
                    * min(abs(before), abs(delta))
                    * (1 if before > 0 else -1)
                )
            self.equal("realized_pnl", realized, raw["realized_pnl"])
            self.cash += realized - fee
            self.realized += realized
            self.fees += fee
            self.quantity += delta
            if D(observed["position_cost_usdt"]) == 0 and abs(self.quantity * fill_price) < EPS:
                self.quantity = self.average = ZERO
            if self.active is not None:
                self.active["fees"] += fee
                self.active["gross_pnl"] += realized
                self.active["fill_sequences"].append(sequence)
                prefix = "exit" if before * delta < 0 else "entry"
                self.active[prefix + "_notional"] += amount
                self.active[prefix + "_base"] += abs(delta)
                orders = (
                    self.active["exit_orders"]
                    if before * delta < 0
                    else self.active["entry_orders"]
                )
                if raw["order_id"] not in orders:
                    orders.append(raw["order_id"])
                if not self.quantity:
                    self.active.update(
                        exit_ms=raw["timestamp_ms"],
                        ending_cash=self.cash,
                        net_pnl=self.cash - self.active["starting_cash"],
                    )
                    self.active["entry_average"] = (
                        self.active["entry_notional"] / self.active["entry_base"]
                    )
                    self.active["exit_average"] = (
                        self.active["exit_notional"] / self.active["exit_base"]
                    )
                    self.equal(
                        "round_trip_net",
                        self.active["gross_pnl"] - self.active["fees"] - self.active["funding"],
                        self.active["net_pnl"],
                    )
                    self.closed.append(self.active)
                    self.active = None
        expected = self.view(price)
        for key, value in expected.items():
            self.equal("event_" + key, value, observed[key])
        callback = record.get("callback_account")
        if callback is None:
            raise AssertionError("Missing callback account journal")
        for key, value in observed.items():
            self.equal("callback_" + key, value, callback[key])


def audit(folder):
    state = json.loads((folder / "strategy-state.json").read_text(encoding="utf-8"))
    broker = PaperBroker(state["session"])
    snapshot = broker._snapshot
    if snapshot.get("mark_price") is None:
        if not snapshot["running"]:
            raise RuntimeError("Strategy stopped before market initialization")
        return {"pending": True, "reason": "waiting for the first mark price"}
    rows = [r for r in read_trade_events(folder) if r["kind"] in ("fill", "funding")]
    seen = [int(r["event"]["sequence"]) for r in rows if r["kind"] == "fill"]
    if len(seen) != int(snapshot["fill_count"]):
        return {
            "pending": True,
            "reason": "waiting for strategy event journal",
            "server_fills": snapshot["fill_count"],
            "journal_fills": len(seen),
        }
    ledger = IndependentLedger(snapshot["config"]["capital"], snapshot["config"]["fee_bps"])
    for record in rows:
        ledger.event(record)
    for key, value in ledger.view(D(snapshot["mark_price"])).items():
        actual = snapshot["mark_price"] if key == "mark_price" else snapshot[key]
        ledger.equal("latest_" + key, value, actual)
    ledger.equal("total_fees", ledger.fees, snapshot["fees"])
    ledger.equal("total_realized", ledger.realized, snapshot["realized"])
    ledger.equal("total_funding", ledger.funding, snapshot["settled_funding"])
    orders = {o["request"]["client_order_id"]: o for o in snapshot["orders"]}
    fills = defaultdict(list)
    for record in rows:
        if record["kind"] == "fill":
            fills[record["event"]["order_id"]].append(record["event"])
    archive = folder.parents[2] / "paper" / snapshot["id"] / "events.jsonl"
    match_books = {r["event"]["sequence"]: r["event"]["execution_book"]
                   for r in rows if r["kind"] == "fill" and r["event"].get("execution_book")}
    if archive.exists():
        for frame in read_lines(archive):
            book = frame.get("book")
            if book is None:
                continue
            for f in frame.get("fills", []):
                if f.get("sequence") and f["quote_ms"] == book["exchange_ms"]:
                    match_books.setdefault(f["sequence"], book)
    order_checks = []
    for coid, group in fills.items():
        order = orders[coid]
        notional = sum((D(f["size"]) for f in group), ZERO)
        equivalent = sum((D(f["size"]) / D(f["price"]) for f in group), ZERO)
        ledger.equal("order_notional", notional, order["filled"])
        ledger.equal("order_average", notional / equivalent, order["average"])
        ledger.equal("order_fee", sum((D(f["fee"]) for f in group), ZERO), order["fee"])
        latency = snapshot["config"]["latency_ms"]
        assert order["due_tick"] == order["submitted_tick"] + latency
        assert order["completion_ms"] >= latency
        for f in group:
            assert -250 <= f["timestamp_ms"] - f["quote_ms"] <= snapshot["config"]["max_age_ms"]
            signal = order["request"].get("signal_ms")
            if signal is not None:
                assert -250 <= f["timestamp_ms"] - signal <= snapshot["config"]["max_age_ms"]
            book = match_books.get(f["sequence"])
            if book is None:
                return {
                    "pending": True,
                    "reason": "waiting for matched book archive",
                    "sequence": f["sequence"],
                }
            levels = book["asks"] if f["side"] == "buy" else book["bids"]
            assert any(D(v["price"]) == D(f["price"]) for v in levels), (
                "Fill price outside matched five-level book"
            )
            assert all(D(v["size"]) >= 0 for v in levels), "Negative remaining book liquidity"
        order_checks.append(
            {
                "coid": coid,
                "side": order["request"]["side"],
                "reduce_only": order["request"]["reduce_only"],
                "close_all": order["request"]["close_all"],
                "filled_usdt": notional,
                "average": order["average"],
                "fee": order["fee"],
                "status": order["status"],
                "completion_ms": order["completion_ms"],
                "matched_book_checked": True,
            }
        )
    error = state.get("error")
    if error:
        raise AssertionError("Strategy error: " + error)
    result = {
        "passed": True,
        "pending": False,
        "session": snapshot["id"],
        "observed_ms": snapshot["now_ms"],
        "observed_utc": datetime.fromtimestamp(snapshot["now_ms"] / 1000, timezone.utc).isoformat(),
        "running": snapshot["running"],
        "tradable": snapshot["tradable"],
        "market_reason": snapshot["reason"],
        "callbacks": state["callbacks"],
        "signals": state["signals"],
        "fills": snapshot["fill_count"],
        "cash": snapshot["cash"],
        "equity": snapshot["equity"],
        "position": snapshot["position"],
        "fees": snapshot["fees"],
        "funding": snapshot["settled_funding"],
        "realized_pnl": snapshot["realized"],
        "closed_round_trips": ledger.closed,
        "open_round_trip": ledger.active,
        "orders": order_checks,
        "max_money_error": max(
            (
                v
                for k, v in ledger.errors.items()
                if not k.endswith(("average_entry", "mark_price")) and k != "order_average"
            ),
            default=ZERO,
        ),
        "max_price_error": max(
            (
                v
                for k, v in ledger.errors.items()
                if k.endswith(("average_entry", "mark_price")) or k == "order_average"
            ),
            default=ZERO,
        ),
        "errors_by_field": dict(ledger.errors),
        "state_callbacks_caught_up": state.get("last_fill_sequence", 0) == snapshot["fill_count"],
        "source": "natural strategy orders; no probe orders or parameter changes",
    }
    return result


def write_report(path, value):
    temp = path.with_suffix(".tmp")
    temp.write_text(json.dumps(value, ensure_ascii=False, indent=2, default=str), encoding="utf-8")
    temp.replace(path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--run-folder", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--watch", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    signature = None
    while True:
        result = audit(args.run_folder)
        write_report(args.output / "natural_roundtrip_audit.json", result)
        if not result.get("pending"):
            current = (result["callbacks"], result["fills"], len(result["closed_round_trips"]))
            if current != signature:
                print(
                    json.dumps(
                        {
                            k: result[k]
                            for k in (
                                "observed_utc",
                                "callbacks",
                                "signals",
                                "fills",
                                "position",
                                "equity",
                                "market_reason",
                            )
                        },
                        ensure_ascii=False,
                        default=str,
                    ),
                    flush=True,
                )
                signature = current
            if result["closed_round_trips"]:
                print(
                    json.dumps(
                        {
                            "round_trip_verified": result["closed_round_trips"],
                            "max_error": result["max_money_error"],
                        },
                        ensure_ascii=False,
                        default=str,
                    ),
                    flush=True,
                )
                return
            if not result["running"]:
                raise RuntimeError("Strategy stopped before a natural round trip completed")
        if not args.watch:
            return
        time.sleep(5)


if __name__ == "__main__":
    main()
