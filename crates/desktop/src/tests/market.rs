//! 行情异步刷新、断线恢复与键盘交互的回归用例。
use super::*;

fn market_response(app: &App, bars: Vec<client::BarDto>) -> CandlesResp {
    CandlesResp {
        inst: app.inst.id().into(),
        tf: app.tf.code(),
        bars,
        collected: Some(true),
        has_more: Some(false),
        tick_sz: None,
        counterpart_available: None,
    }
}

#[test]
fn market_live_price_survives_a_slow_initial_history_response() {
    let (mut app, _) = App::new();
    app.tf = Timeframe::M1;
    let _ = app.update_inner(Message::ServiceReady(Ok(())));
    let mut open = test_bar(120);
    open.closed = false;
    let mut update = open.clone();
    update.c = "1.4".into();
    let _ = app.live_event(LiveEvent::Bar(update));
    let _ = app.live_event(LiveEvent::Bar(test_bar(180)));
    let _ = app.bars_loaded(market_response(&app, vec![test_bar(60), open]));
    assert_eq!(
        app.bars.iter().map(|b| b.ts).collect::<Vec<_>>(),
        [60, 120, 180]
    );
    assert_eq!(app.bars[1].close, 1.4);
}

#[test]
fn market_live_data_clears_loading_or_failure_in_either_arrival_order() {
    for live_first in [true, false] {
        let (mut app, _) = App::new();
        app.tf = Timeframe::M1;
        let _ = app.update_inner(Message::ServiceReady(Ok(())));
        if live_first {
            let _ = app.live_event(LiveEvent::Bar(test_bar(120)));
        }
        let _ = app.update_inner(Message::BarsLoaded(
            app.market.chart_epoch,
            app.inst.clone(),
            app.tf,
            Err("data delayed".into()),
        ));
        if !live_first {
            assert!(matches!(app.load, LoadState::Failed(_)));
            let _ = app.live_event(LiveEvent::Bar(test_bar(120)));
        }
        assert!(matches!(app.load, LoadState::Ready));
        assert!(!app.market.refresh_loading);
        assert_eq!(app.bars.len(), 1);
    }
}

#[test]
fn market_refresh_fills_internal_gaps_without_moving_the_anchored_candle() {
    let (mut app, _) = App::new();
    app.bars = [60, 180, 240, 360]
        .map(|ts| Bar::from_dto(&test_bar(ts)))
        .to_vec();
    app.view.anchor = Some(3);
    app.view.pan_acc = 0.25;
    let _ = app.tail_loaded(Ok(market_response(
        &app,
        vec![test_bar(120), test_bar(300)],
    )));
    assert_eq!(app.view.anchor, Some(4));
    assert_eq!(app.view.pan_acc, 0.25);
}

#[test]
fn market_reconnect_repairs_missing_minutes_and_preserves_the_view() {
    let (mut app, _) = App::new();
    app.tf = Timeframe::M1;
    app.market.service_starting = false;
    let _ = app.bars_loaded(market_response(&app, vec![test_bar(60)]));
    app.view.anchor = Some(1);
    let _ = app.live_event(LiveEvent::Disconnected);
    let before = app.market.chart_epoch;
    let _ = app.live_event(LiveEvent::Connected);
    let _ = app.live_event(LiveEvent::Connected);
    assert_eq!(app.market.chart_epoch, before + 1);
    assert!(app.market.refresh_loading);
    let _ = app.bars_loaded(market_response(&app, vec![test_bar(120), test_bar(180)]));
    assert_eq!(app.bars.len(), 3);
    assert_eq!(app.view.anchor, Some(1));
}

#[test]
fn market_shortcuts_respect_the_active_page_and_symbol_picker() {
    let (mut app, _) = App::new();
    app.view.zoom_price(3.0);
    let view = app.view;
    app.page = Page::Settings;
    let _ = app.update_inner(Message::ResetPrice);
    assert_eq!(app.view, view);
    app.page = Page::Market;
    app.symbol.open = true;
    let _ = app.update_inner(Message::ToggleChartMax);
    let _ = app.update_inner(Message::KeyPan(5.0));
    let _ = app.update_inner(Message::ResetPrice);
    assert!(!app.chart_max);
    assert_eq!(app.view, view);
}

#[test]
fn market_switching_back_rejects_the_first_subscription_and_quote_responses() {
    let (mut app, _) = App::new();
    let original = Inst::new("BTC-USDT-SWAP");
    app.inst = original.clone();
    let first = app.market.instrument_epoch;
    let _ = app.switch_inst(Inst::new("ETH-USDT"));
    let _ = app.switch_inst(original.clone());
    let _ = app.update_inner(Message::Live(first, original.clone(), LiveEvent::Connected));
    let _ = app.update_inner(Message::TickerLoaded(
        first,
        original.clone(),
        Ok(TickerDto {
            inst: original.id().to_string(),
            last: Some("7".into()),
            ..Default::default()
        }),
    ));
    let _ = app.update_inner(Message::DerivsLoaded(
        first,
        original.clone(),
        Err("old".into()),
    ));
    assert!(!app.ws_online && app.ticker.is_none());
    assert!(app.market.ticker_loading && app.market.derivs_loading);
    let _ = app.update_inner(Message::Live(
        app.market.instrument_epoch,
        original,
        LiveEvent::Connected,
    ));
    assert!(app.ws_online);
}

#[test]
fn market_focused_escape_dismisses_search_once_without_leaving_fullscreen() {
    let (mut app, _) = App::new();
    app.page = Page::Market;
    app.chart_max = true;
    let _ = app.update_inner(Message::Symbol(symbol::Msg::Open));
    assert!(app.symbol.open);
    let _ = app.update_inner(Message::CapturedEscape);
    assert!(!app.symbol.open && app.chart_max);
    let _ = app.update_inner(Message::Escape);
    assert!(!app.chart_max);
}

#[test]
fn market_late_open_tick_cannot_reopen_a_closed_minute() {
    let (mut app, _) = App::new();
    app.tf = Timeframe::M1;
    let closed = test_bar(120);
    let _ = app.bars_loaded(market_response(&app, vec![closed.clone()]));
    let mut stale = closed.clone();
    stale.closed = false;
    stale.c = "1.1".into();
    let revision = app.chart_revision;
    let _ = app.live_event(LiveEvent::Bar(stale));
    assert_eq!(app.bars[0], Bar::from_dto(&closed));
    assert_eq!(app.chart_revision, revision);
}

fn status_with_db(ok: bool) -> StatusDto {
    serde_json::from_value(serde_json::json!({
        "server":{"ok":true,"uptime_secs":10,"now":0},
        "db":{"ok":ok,"latency_ms":0},
        "okx":{"ws_connected":true,"last_tick_age_secs":1,"bars_written":1,"last_write_age_secs":0},
        "live_clients":1,"instruments":[],
    }))
    .unwrap()
}

#[test]
fn retrying_an_empty_chart_reuses_a_healthy_service_and_coalesces_clicks() {
    let (mut app, _) = App::new();
    app.market.service_starting = false;
    app.paper.service_waiting = false;
    app.status = Some(status_with_db(true));
    let _ = app.bars_loaded(market_response(&app, vec![]));
    let epoch = app.market.chart_epoch;
    let _ = app.update_inner(Message::RetryBars);
    let _ = app.update_inner(Message::RetryBars);
    assert_eq!(app.market.chart_epoch, epoch + 1);
    assert!(app.market.refresh_loading && matches!(app.load, LoadState::Loading));
    assert!(!app.market.service_starting && !app.paper.service_waiting);
}

#[test]
fn database_recovery_refreshes_a_failed_chart_exactly_once() {
    let (mut app, _) = App::new();
    app.status = Some(status_with_db(false));
    app.load = LoadState::Failed("database offline".into());
    let epoch = app.market.chart_epoch;
    let _ = app.status_updated(status_with_db(true));
    assert!(matches!(app.load, LoadState::Loading));
    let _ = app.status_updated(status_with_db(true));
    assert_eq!(app.market.chart_epoch, epoch + 1);
}
