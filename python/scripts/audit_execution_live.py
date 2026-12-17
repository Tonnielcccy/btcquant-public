"""Verify new real-book paper fills in a dedicated account, without editing strategies.

Creates one isolated virtual account, sends diagnostic IOC intents, closes its
position, and checks the complete ledger independently. No exchange orders are sent.
"""
from __future__ import annotations

import argparse
import json
import sys
import time
from decimal import Decimal as D
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from audit_execution_recovery import check_snapshot

from btcquant import ApiError, PaperBroker, UnknownPaperOrder


def probe(base_url, inst, output):
    output = Path(output)
    output.parent.mkdir(parents=True, exist_ok=True)
    broker = PaperBroker.create(inst, base_url=base_url, execution="local", strategy={
        "name": "SDK execution audit", "timeframe": "1m", "event_mode": "quote", "parameters": {},
    })
    result = {"session": broker.session_id, "inst": inst, "mode": "real_order_book_virtual_account",
              "strategy_parameters_changed": False, "account_config": broker._snapshot["config"], "checks": {}}
    checks = result["checks"]

    def save():
        output.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")

    def fresh():
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            snapshot = broker.refresh()
            if snapshot["tradable"]:
                return snapshot
            time.sleep(0.1)
        raise RuntimeError("Real market unavailable: " + snapshot["reason"])

    def completed(coid):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            order = broker.query_order(coid)
            if order["status"] != "pending":
                broker.refresh()
                return order
            time.sleep(0.03)
        raise RuntimeError("Order completion not confirmed: " + coid)

    def place(side, size, coid, **kwargs):
        fresh()
        broker.place(side, size, client_order_id=coid, **kwargs)
        order = completed(coid)
        print(coid, order["status"], order["filled"], flush=True)
        return order

    def accepted(order):
        if order["status"] != "filled" or D(order["filled"]) <= 0:
            raise RuntimeError("Expected a new real-book fill: " + order["reason"])
        ledger = broker.reconcile()
        audit = check_snapshot(ledger)
        if audit["status"] != "matched":
            raise AssertionError(audit)
        return order

    save()
    try:
        initial = fresh()
        result["clock_at_start"] = {k: initial.get(k) for k in ("clock_rate", "clock_uncertainty_ms", "clock_offset_ms")}
        accepted(place("buy", "40", "audit-open"))
        initial_count = broker._snapshot["fill_count"]
        broker._request("/orders", broker._intents["audit-open"])
        checks["idempotent_no_extra_fill"] = broker.reconcile()["fill_count"] == initial_count
        original_request = broker._request

        def lost_ack(path, payload=None):
            reply = original_request(path, payload)
            if path == "/orders":
                raise TimeoutError("Injected loss after an actual service acknowledgement")
            return reply

        fresh()
        broker._request = lost_ack
        try:
            broker.buy("20", client_order_id="audit-lost-ack")
        except UnknownPaperOrder:
            checks["unknown_ack_pending"] = broker.pending
            try:
                broker.buy("1", client_order_id="must-not-open")
            except ApiError:
                checks["unknown_ack_blocks_new_opening"] = True
        finally:
            broker._request = original_request
        accepted(completed("audit-lost-ack"))
        before = broker.reconcile()["fill_count"]
        rejected = place("buy", "1", "audit-stale", signal_ms=broker.current_time_ms() - 10000)
        checks["stale_signal_rejected_without_fill"] = rejected["status"] == "rejected" and broker.reconcile()["fill_count"] == before
        if inst.endswith("-SWAP"):
            accepted(place("sell", "100", "audit-reverse"))
            checks["reversed_short"] = broker.position < 0
            accepted(place("buy", "10", "audit-reduce", reduce_only=True))
            accepted(place("buy", "100", "audit-close", reduce_only=True, close_all=True))
        else:
            accepted(place("sell", "10", "audit-reduce", reduce_only=True))
            accepted(place("sell", "100", "audit-close", reduce_only=True, close_all=True))
        flat = broker.reconcile()
        checks["full_close_zero_cost_and_position"] = all(D(flat[k]) == 0 for k in ("position", "position_cost_usdt", "average_entry"))
        count = flat["fill_count"]
        no_open = place("buy", "1", "audit-reduce-flat", reduce_only=True)
        checks["reduce_only_cannot_open"] = D(no_open["filled"]) == 0 and broker.reconcile()["fill_count"] == count
        broker.stop()
        snapshot = broker.reconcile()
        result["ledger"] = check_snapshot(snapshot)
        result["balances"] = {k: snapshot[k] for k in ("cash", "equity", "position", "position_cost_usdt", "average_entry", "fees", "realized", "settled_funding")}
        result["order_timing"] = [{"id": o["request"]["client_order_id"], "status": o["status"],
                                   "completion_ms": o["completion_ms"], "quote_age_ms": o["quote_age_ms"]} for o in snapshot["orders"]]
        result["fill_count"] = snapshot["fill_count"]
        result["passed"] = bool(checks) and all(checks.values()) and result["ledger"]["status"] == "matched"
        output.with_suffix(".snapshot.json").write_text(json.dumps(snapshot, ensure_ascii=False, indent=2), encoding="utf-8")
        if not result["passed"]:
            raise AssertionError("Live execution checks did not all pass")
        return result
    except BaseException as error:
        result["passed"] = False
        result["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        # A failed probe cannot silently leave an account opening new exposure.
        if broker._snapshot.get("running", False):
            try:
                if broker.position:
                    fresh()
                    closing = broker.close()
                    if closing:
                        completed(closing["request"]["client_order_id"])
                broker.stop()
                remaining = broker.reconcile()
                result["cleanup_position"] = remaining["position"]
            except Exception as error:
                result["cleanup_error"] = f"{type(error).__name__}: {error}"
        save()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-url", default="http://127.0.0.1:8788")
    parser.add_argument("--inst", default="BTC-USDT-SWAP", choices=["BTC-USDT", "BTC-USDT-SWAP"])
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    result = probe(args.base_url, args.inst, args.output)
    print(json.dumps({"session": result["session"], "passed": result["passed"], "fills": result["fill_count"], "balances": result["balances"]}), flush=True)


if __name__ == "__main__":
    main()
