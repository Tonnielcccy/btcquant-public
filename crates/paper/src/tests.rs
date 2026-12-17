use super::*;

#[test]
fn shared_python_rust_accounting_contract() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../contracts/acceptance.json")).unwrap();
    for case in fixture["usdt_round_trips"].as_array().unwrap() {
        let value = |key: &str| d(case[key].as_str().unwrap());
        let mut e = Engine::new(
            "contract".into(),
            Config {
                capital: value("capital"),
                fee_bps: value("fee_bps"),
                latency_ms: 0,
                ..Config::default()
            },
            Product {
                inst: "BTC-USDT".into(),
                swap: case["swap"].as_bool().unwrap(),
                maintenance_rate: d(".005"),
                max_position_usdt: d("1000000"),
                max_leverage: d("100"),
            },
        )
        .unwrap();
        let quote = |seq, ms, tick, bid, ask| Book {
            exchange_ms: ms,
            received_ms: ms,
            received_tick: tick,
            sequence: seq,
            bids: vec![Level {
                price: bid,
                size: d("10000"),
            }],
            asks: vec![Level {
                price: ask,
                size: d("10000"),
            }],
        };
        e.on_book(quote(1, 1000, 0, value("entry") - D::ONE, value("entry")));
        e.on_mark(1000, value("entry"));
        e.on_funding_time(100000);
        e.submit(
            OrderRequest {
                client_order_id: "entry".into(),
                side: Side::Buy,
                size: value("amount"),
                limit: None,
                reduce_only: false,
                signal_ms: None,
                close_all: false,
            },
            1000,
            0,
        )
        .unwrap();
        e.due(1000, 0);
        assert_eq!(e.fills.len(), 1);
        if e.product.swap {
            e.funding(value("funding_rate"), value("entry"));
        }
        e.on_book(quote(2, 2000, 1000, value("exit"), value("exit") + D::ONE));
        e.on_mark(2000, value("exit"));
        e.submit(
            OrderRequest {
                client_order_id: "exit".into(),
                side: Side::Sell,
                size: value("amount"),
                limit: None,
                reduce_only: true,
                signal_ms: None,
                close_all: true,
            },
            2000,
            1000,
        )
        .unwrap();
        e.due(2000, 1000);
        assert_eq!(e.fills.len(), 2);
        assert_eq!(e.position, D::ZERO);
        assert_eq!(e.cash, value("final_cash"));
        assert_eq!(e.fees, value("fees"));
        assert_eq!(e.realized, value("pnl"));
    }
}
fn d(s: &str) -> D {
    s.parse().unwrap()
}
fn engine(swap: bool) -> Engine {
    let mut e = Engine::new(
        "test".into(),
        Config {
            capital: d("1000"),
            ..Config::default()
        },
        Product {
            inst: "BTC-USDT".into(),
            swap,
            maintenance_rate: d("0.005"),
            max_position_usdt: d("1000000"),
            max_leverage: d("100"),
        },
    )
    .unwrap();
    e.on_book(book(1, 1000, 0));
    e.on_mark(1000, d("100"));
    e.on_funding_time(100000);
    e
}
fn book(seq: i64, ms: i64, tick: u64) -> Book {
    Book {
        exchange_ms: ms,
        received_ms: ms + 10,
        received_tick: tick,
        sequence: seq,
        bids: vec![
            Level {
                price: d("99"),
                size: d("200"),
            },
            Level {
                price: d("98"),
                size: d("300"),
            },
        ],
        asks: vec![
            Level {
                price: d("101"),
                size: d("100"),
            },
            Level {
                price: d("102"),
                size: d("200"),
            },
        ],
    }
}
fn req(id: &str, side: Side, amount: &str) -> OrderRequest {
    OrderRequest {
        client_order_id: id.into(),
        side,
        size: d(amount),
        limit: None,
        reduce_only: false,
        signal_ms: None,
        close_all: false,
    }
}
#[test]
fn uncertain_clock_allows_fresh_quotes_but_cannot_extend_their_lifetime() {
    let mut e = engine(false);
    e.clock_uncertainty_ms = Some(300);
    // The true UTC interval is [1000,1600], fully inside the book's window.
    assert!(e.reason(1300, 300).is_none());
    let mut request = req("bounded", Side::Buy, "10");
    request.signal_ms = Some(1000);
    assert_eq!(e.submit(request, 1300, 300).unwrap().status, "pending");
    e.due(1350, 350);
    assert_eq!(e.orders[0].status, "filled");
    assert!(e.reason(1800, 800).unwrap().contains("新鲜度"));
    e.clock_uncertainty_ms = Some(501);
    assert!(e.reason(1300, 300).unwrap().contains("校时误差"));
}
#[test]
fn signal_deadline_is_checked_again_with_clock_uncertainty_before_execution() {
    let mut e = engine(false);
    e.clock_uncertainty_ms = Some(300);
    let mut request = req("late", Side::Buy, "10");
    request.signal_ms = Some(1000);
    // This signal can already be 1100ms old despite its midpoint age of 800ms.
    assert_eq!(
        e.submit(request.clone(), 1800, 800).unwrap().status,
        "rejected"
    );
    request.client_order_id = "due".into();
    assert_eq!(e.submit(request, 1690, 690).unwrap().status, "pending");
    // Refresh the book so only the signal deadline is responsible for rejection.
    e.on_book(book(2, 1440, 740));
    e.due(1740, 740);
    assert_eq!(e.orders[1].status, "rejected");
    assert!(e.orders[1].reason.contains("策略信号"));
    assert!(e.fills.is_empty());
}
#[test]
fn freshness_certification_covers_both_future_and_stale_time_bounds() {
    assert!(timestamp_is_fresh(1000, 1300, 1000, 300));
    assert!(!timestamp_is_fresh(1000, 1800, 1000, 300));
    assert!(!timestamp_is_fresh(1700, 1300, 1000, 300));
    assert!(!timestamp_is_fresh(i64::MIN, i64::MAX, 1000, 500));
    assert!(!timestamp_is_fresh(1000, 1300, 1000, u64::MAX));
}
#[test]
fn uncertain_funding_cutoff_blocks_new_trades_until_settlement() {
    let mut e = engine(true);
    e.clock_uncertainty_ms = Some(300);
    e.funding_time = Some(1700);
    assert!(e.reason(1300, 300).is_none());
    assert!(e.reason(1500, 500).unwrap().contains("资金费"));
}
#[test]
fn clock_pause_also_blocks_risk_fills_until_clock_recovers() {
    let mut e = engine(true);
    e.position = d("1000");
    e.average_entry = d("100");
    e.cash = d("1");
    e.blocked = Some("交易所时钟尚未校准".into());
    e.due(1010, 0);
    assert!(e.orders.is_empty());
    assert!(e.fills.is_empty());
    e.blocked = None;
    e.due(1020, 10);
    assert!(!e.fills.is_empty());
}
#[test]
fn fractional_usdt_amount_has_no_contract_lot_or_minimum() {
    let mut e = engine(true);
    e.submit(req("a", Side::Buy, "1.234567"), 1010, 0).unwrap();
    e.due(1060, 50);
    assert_eq!(e.position, d("1.234567"));
    assert_eq!(e.orders[0].filled, d("1.234567"));
}

#[test]
fn fill_accounts_are_captured_at_each_depth_level_before_later_fills() {
    let mut e = engine(true);
    e.submit(req("depth", Side::Buy, "150"), 1010, 0).unwrap();
    e.due(1060, 50);
    assert_eq!(e.fills.len(), 2);
    let first = e.fills[0].account_after.as_ref().unwrap();
    let second = e.fills[1].account_after.as_ref().unwrap();
    assert_eq!(first.position_cost_usdt, d("100"));
    assert_eq!(second.position_cost_usdt, d("150"));
    assert_eq!(first.cash, d("999.95"));
    assert_eq!(second.cash, d("999.925"));
    assert_eq!(e.fills[0].sequence, 1);
    assert_eq!(e.fills[1].sequence, 2);
    assert_eq!(e.snapshot(1060, 50).fill_count, 2);
}

#[test]
fn spot_fill_account_uses_the_same_bid_valuation_as_snapshot() {
    let mut e = engine(false);
    e.submit(req("spot", Side::Buy, "50"), 1010, 0).unwrap();
    e.due(1060, 50);
    let account = e.fills.last().unwrap().account_after.as_ref().unwrap();
    let snapshot = e.snapshot(1060, 50);
    assert_eq!(account.equity, snapshot.equity);
    assert_eq!(account.position, snapshot.position);
}
#[test]
fn walks_usdt_depth_and_cancels_unavailable_remainder() {
    let mut e = engine(true);
    e.submit(req("a", Side::Buy, "500"), 1010, 0).unwrap();
    e.due(1060, 50);
    assert_eq!(e.position, d("300"));
    assert_eq!(e.fees, d("0.15"));
    assert_eq!(e.orders[0].status, "partially_filled_canceled");
    assert_eq!(e.fills.len(), 2);
}
#[test]
fn no_early_execution_and_execution_uses_current_book() {
    let mut e = engine(true);
    e.submit(req("a", Side::Buy, "100"), 1010, 0).unwrap();
    e.due(1050, 49);
    assert!(e.fills.is_empty());
    let mut b = book(2, 1050, 50);
    b.asks[0].price = d("103");
    b.asks[1].price = d("104");
    e.on_book(b);
    e.due(1060, 50);
    assert_eq!(e.fills[0].price, d("103"));
}
#[test]
fn long_short_pnl_uses_usdt_investment_and_price_ratio() {
    for (side, sign) in [(Side::Buy, D::ONE), (Side::Sell, -D::ONE)] {
        let mut e = engine(true);
        e.submit(req("a", side, "100"), 1010, 0).unwrap();
        e.due(1060, 50);
        let entry = e.average_entry;
        e.on_mark(1100, d("110"));
        let s = e.snapshot(1100, 100);
        assert_eq!(s.position_cost_usdt, sign * d("100"));
        assert_eq!(s.unrealized, sign * d("100") * (d("110") / entry - D::ONE));
        assert_eq!(s.unit, "USDT");
    }
}
#[test]
fn full_close_clears_ledger_even_when_price_changes() {
    let mut e = engine(true);
    e.submit(req("a", Side::Sell, "100"), 1010, 0).unwrap();
    e.due(1060, 50);
    let mut close = req("c", Side::Buy, "100");
    close.reduce_only = true;
    close.close_all = true;
    e.submit(close, 1110, 100).unwrap();
    e.on_book(book(2, 1150, 150));
    e.due(1160, 150);
    assert_eq!(e.position, D::ZERO);
    assert_eq!(e.average_entry, D::ZERO);
    assert!(e.realized < D::ZERO);
}
#[test]
fn spot_cannot_short_and_never_spends_more_than_cash() {
    let mut e = engine(false);
    e.submit(req("sell", Side::Sell, "100"), 1010, 0).unwrap();
    e.due(1060, 50);
    assert_eq!(e.position, D::ZERO);
    e.cash = d("50");
    e.submit(req("buy", Side::Buy, "100"), 1110, 100).unwrap();
    e.due(1160, 150);
    assert!(e.position < d("50"));
    assert!(e.cash >= D::ZERO);
}
#[test]
fn limit_ioc_does_not_use_mid_price() {
    let mut e = engine(true);
    let mut r = req("a", Side::Buy, "100");
    r.limit = Some(d("100"));
    e.submit(r, 1010, 0).unwrap();
    e.due(1060, 50);
    assert!(e.fills.is_empty());
    assert_eq!(e.orders[0].status, "canceled");
}
#[test]
fn duplicate_and_changed_sequence_cannot_replenish_consumed_usdt() {
    let mut e = engine(true);
    e.submit(req("a", Side::Buy, "300"), 1010, 0).unwrap();
    e.due(1060, 50);
    e.on_book(book(2, 1100, 100));
    e.submit(req("b", Side::Buy, "1"), 1110, 100).unwrap();
    e.due(1160, 150);
    assert_eq!(e.orders[1].filled, D::ZERO);
}
#[test]
fn stale_quote_clock_backlog_and_old_signals_are_rejected() {
    for (signal, now, tick) in [
        (None, 2500, 1500),
        (None, 500, 0),
        (Some(i64::MIN), 1010, 0),
        (Some(i64::MAX), 1010, 0),
    ] {
        let mut e = engine(true);
        let mut r = req("a", Side::Buy, "1");
        r.signal_ms = signal;
        assert_eq!(e.submit(r, now, tick).unwrap().status, "rejected");
    }
}
#[test]
fn idempotency_and_conflicting_keys_are_preserved() {
    let mut e = engine(true);
    let r = req("a", Side::Buy, "100");
    e.submit(r.clone(), 1010, 0).unwrap();
    e.submit(r, 1010, 0).unwrap();
    assert_eq!(e.orders.len(), 1);
    assert!(e.submit(req("a", Side::Buy, "200"), 1010, 0).is_err());
}
#[test]
fn stop_cancel_and_disconnect_prevent_future_fills() {
    let mut e = engine(true);
    e.submit(req("a", Side::Buy, "100"), 1010, 0).unwrap();
    e.cancel("a").unwrap();
    e.due(1060, 50);
    assert!(e.fills.is_empty());
    e.submit(req("b", Side::Buy, "100"), 1110, 100).unwrap();
    e.disconnect();
    e.due(1160, 150);
    assert!(e.fills.is_empty());
    e.on_book(book(2, 1200, 200));
    e.stop();
    assert!(e.reason(1210, 200).is_some());
}
#[test]
fn funding_settles_snapshot_usdt_exposure_once() {
    let mut e = engine(true);
    e.position = d("100");
    e.average_entry = d("100");
    e.funding_time = Some(1100);
    e.on_mark(1100, d("110"));
    e.due(1100, 100);
    assert!(e.pending_funding.is_some());
    assert!(e.settle_funding(1100, d("0.001")));
    assert_eq!(e.settled_funding, d("0.11"));
    assert!(!e.settle_funding(1100, d("0.001")));
}
#[test]
fn funding_and_liquidation_switches_are_respected() {
    let mut e = engine(true);
    e.config.include_funding = false;
    e.funding_time = None;
    assert!(e.reason(1010, 0).is_none());
    e.config.allow_liquidation = false;
    e.position = d("1000");
    e.average_entry = d("100");
    e.cash = d("1");
    e.due(1010, 0);
    assert!(e.orders.is_empty());
    e.config.allow_liquidation = true;
    e.due(1020, 10);
    assert!(!e.orders.is_empty());
    assert!(e.position > D::ZERO);
    assert!(e.position < d("1000"));
}
#[test]
fn leverage_affects_money_margin_and_product_limit() {
    let mut one = engine(true);
    one.cash = d("60");
    one.submit(req("a", Side::Buy, "100"), 1010, 0).unwrap();
    one.due(1060, 50);
    let mut two = engine(true);
    two.cash = d("60");
    two.config.leverage = d("2");
    two.submit(req("a", Side::Buy, "100"), 1010, 0).unwrap();
    two.due(1060, 50);
    assert!(two.position > one.position);
    let mut cfg = two.config.clone();
    cfg.leverage = d("101");
    assert!(Engine::new("bad".into(), cfg, two.product).is_err());
}
#[test]
fn invalid_money_and_extreme_inputs_are_rejected() {
    for v in ["0", "-1", "79228162514264337593543950335"] {
        let mut e = engine(true);
        assert_eq!(
            e.submit(req("a", Side::Buy, v), 1010, 0).unwrap().status,
            "rejected"
        );
    }
}
#[test]
fn exact_money_serialization_and_real_timing_metrics() {
    let mut e = engine(true);
    e.submit(req("a", Side::Buy, "100"), 1010, 0).unwrap();
    e.due(1060, 50);
    let s = e.snapshot(1060, 50);
    assert_eq!(s.completion_p95_ms, Some(50));
    assert_eq!(s.transport_p95_ms, Some(10));
    assert!(serde_json::to_value(&s).unwrap()["position_cost_usdt"].is_string());
}
