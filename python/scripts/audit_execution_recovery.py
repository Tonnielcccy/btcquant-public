"""Read-only independent audit of complete paper ledgers from real market runs.

Does not submit orders, tune a strategy, restart a service, or rewrite archives.
Use --archive-root for checkpoint and journal files; the live API's 200-fill
window is deliberately not accepted as a complete ledger.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from decimal import Decimal as D
from pathlib import Path

ZERO = D(0)
EPS = D("1e-10")


def check_snapshot(snapshot):
    if snapshot.get("unit") != "USDT" or snapshot.get("legacy_units"):
        return {"status": "unverified", "reason": "legacy units require their original contract parameters"}
    errors, maxima = [], {}

    def equal(name, expected, actual):
        delta = abs(D(expected) - D(actual))
        maxima[name] = max(maxima.get(name, ZERO), delta)
        if delta > EPS:
            errors.append({"field": name, "expected": str(expected), "actual": str(actual), "error": str(delta)})

    config = snapshot["config"]
    swap = snapshot["product"]["swap"]
    cash, quantity, average, fees, realized, funding = D(config["capital"]), ZERO, ZERO, ZERO, ZERO, ZERO
    fills = sorted(snapshot.get("fills", []), key=lambda f: f.get("sequence", 0))
    expected_count = int(snapshot.get("fill_count", len(fills)))
    if expected_count != len(fills):
        return {"status": "unverified", "reason": "truncated fill window", "expected": expected_count, "actual": len(fills)}
    if any(int(f.get("sequence", 0)) != i + 1 for i, f in enumerate(fills)):
        return {"status": "unverified", "reason": "missing or duplicate sequence numbers"}
    events = [(f["timestamp_ms"], 1, f["sequence"], "fill", f) for f in fills]
    events.extend((f["time_ms"], 0, 0, "funding", f) for f in snapshot.get("fundings", []))
    seen_funding = set()
    for _, _, _, kind, raw in sorted(events):
        observed = raw.get("account_after")
        if kind == "funding":
            if raw["time_ms"] in seen_funding:
                errors.append({"field": "duplicate_funding", "time_ms": raw["time_ms"]})
            seen_funding.add(raw["time_ms"])
            payment = D(raw["payment"])
            if observed:
                equal("funding_formula", quantity * D(observed["mark_price"]) * D(raw["rate"]), payment)
            cash -= payment
            funding += payment
        else:
            sign = 1 if raw["side"] == "buy" else -1
            amount, price, fee = D(raw["size"]), D(raw["price"]), D(raw["fee"])
            equal("fee_formula", amount * D(config["fee_bps"]) / 10000, fee)
            delta = sign * amount / price
            before = quantity
            pnl = ZERO
            if before * delta < 0:
                pnl = min(abs(before), abs(delta)) * (price - average) * (1 if before > 0 else -1)
            if not before or before * delta < 0 and abs(delta) > abs(before):
                average = price
            elif before * delta > 0:
                average = (average * abs(before) + amount) / (abs(before) + abs(delta))
            quantity += delta
            if observed and D(observed["position_cost_usdt"]) == 0 and abs(quantity * price) <= EPS:
                quantity = average = ZERO
            if not quantity:
                average = ZERO
            cash += pnl - fee if swap else -sign * amount - fee
            fees += fee
            realized += pnl
            if raw.get("realized_pnl") is not None:
                equal("fill_realized_pnl", pnl, raw["realized_pnl"])
            book = raw.get("execution_book")
            if book:
                side = "asks" if sign > 0 else "bids"
                if price not in [D(level["price"]) for level in book[side]]:
                    errors.append({"field": "fill_price_not_in_execution_book", "sequence": raw["sequence"]})
        if observed:
            mark = D(observed["mark_price"])
            for key, expected in {
                "cash": cash, "position_cost_usdt": quantity * average,
                "position": quantity * mark, "average_entry": average,
                "equity": cash + quantity * (mark - average) if swap else cash + quantity * mark,
            }.items():
                equal("event_" + key, expected, observed[key])
    for key, expected in {"cash": cash, "fees": fees, "realized": realized,
                          "settled_funding": funding, "average_entry": average,
                          "position_cost_usdt": quantity * average}.items():
        equal("snapshot_" + key, expected, snapshot.get(key, "0"))
    if snapshot.get("mark_price") is not None:
        position = quantity * D(snapshot["mark_price"])
        equal("snapshot_position", position, snapshot["position"])
    else:
        position = D(snapshot["position"])
    equal("snapshot_equity", cash + position - quantity * average if swap else cash + position, snapshot["equity"])
    orders = {o["request"]["client_order_id"]: o for o in snapshot.get("orders", [])}
    for coid, order in orders.items():
        own = [f for f in fills if f["order_id"] == coid]
        equal("order_filled", sum((D(f["size"]) for f in own), ZERO), order["filled"])
        equal("order_fee", sum((D(f["fee"]) for f in own), ZERO), order["fee"])
    return {"status": "mismatch" if errors else "matched", "fills": len(fills),
            "orders": len(orders), "fundings": len(seen_funding), "running": snapshot["running"],
            "open_position": str(snapshot["position"]), "max_errors": {k: str(v) for k, v in maxima.items()},
            "errors": errors[:30]}


def read_journal(path):
    """Reconstruct all events, including updates newer than the latest checkpoint."""
    orders, fills, fundings = [], [], []
    session = None
    state = None
    with path.open("rb") as stream:
        for sequence, line in enumerate(stream, 1):
            checksum, payload = json.loads(line)
            if not line.endswith(b"\n") or hashlib.sha256(payload.encode()).hexdigest() != checksum:
                raise ValueError(f"invalid journal checksum or truncated event {sequence}")
            event = json.loads(payload)
            state = event["state"]
            if event["sequence"] != sequence or session not in (None, state["id"]):
                raise ValueError(f"invalid session or sequence {sequence}")
            session = state["id"]
            for i, order in event["orders"]:
                if i == len(orders):
                    orders.append(order)
                elif 0 <= i < len(orders) and orders[i]["request"] == order["request"]:
                    orders[i] = order
                else:
                    raise ValueError(f"invalid order index {i}")
            fills.extend(event["fills"])
            fundings.extend(event["fundings"])
            if len(fills) != state["fill_count"]:
                raise ValueError(f"incomplete fills at {sequence}")
    if state is None:
        raise ValueError("empty journal")
    state.update(orders=orders[::-1], fills=fills[::-1], fundings=fundings[::-1])
    return state


def audit_archives(root):
    results = []
    for folder in sorted(Path(root).glob("*")):
        journal = folder / "journal.jsonl"
        path = journal if journal.is_file() else folder / "snapshot.json"
        if not path.is_file():
            continue
        with path.open("rb") as stream:
            original = hashlib.file_digest(stream, "sha256").hexdigest()
        try:
            snapshot = read_journal(path) if path == journal else json.loads(path.read_bytes())
            if path != journal and snapshot.get("archive"):
                raise ValueError("missing journal")
            result = check_snapshot(snapshot)
        except Exception as error:
            result = {"status": "unverified", "reason": f"{type(error).__name__}: {error}"}
        with path.open("rb") as stream:
            unchanged = hashlib.file_digest(stream, "sha256").hexdigest() == original
        result.update(path=str(path), sha256=original, unchanged=unchanged)
        results.append(result)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive-root", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    results = audit_archives(args.archive_root)
    output = {"method": "independent signed base quantity ledger; Decimal; tolerance 1e-10 USDT",
              "sessions": results, "counts": {status: sum(r["status"] == status for r in results)
                                                for status in ("matched", "mismatch", "unverified")}}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(output, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(output["counts"], ensure_ascii=False))
    return int(any(r["status"] == "mismatch" or not r["unchanged"] for r in results))


if __name__ == "__main__":
    raise SystemExit(main())
