use super::indicators::*;
use crate::model::Bar;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Fixture {
    bars: Vec<[f64; 3]>,
    expected: BTreeMap<String, Vec<Option<f64>>>,
    cases: Vec<ParameterCase>,
}

#[derive(Deserialize)]
struct ParameterCase {
    params: Parameters,
    expected: BTreeMap<String, Vec<Option<f64>>>,
}

fn fixture() -> (Vec<Bar>, Fixture) {
    let fixture: Fixture =
        serde_json::from_str(include_str!("../../tests/fixtures/mytt.json")).unwrap();
    let bars = fixture
        .bars
        .iter()
        .enumerate()
        .map(|(i, &[high, low, close])| Bar {
            ts: i as i64 * 60,
            open: close,
            high,
            low,
            close,
            vol: 1.0,
            closed: true,
        })
        .collect();
    (bars, fixture)
}

fn compare(label: &str, actual: &[Option<f64>], expected: &[Option<f64>]) {
    assert_eq!(actual.len(), expected.len(), "{label}");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        match (a, e) {
            (Some(a), Some(e)) => {
                assert!((a - e).abs() < 1e-8, "{label}[{i}]: actual {a}, MyTT {e}")
            }
            (None, None) => {}
            _ => panic!("{label}[{i}]: actual {a:?}, MyTT {e:?}"),
        }
    }
}

fn layout(kinds: &[Pane]) -> PaneLayout {
    let mut layout = PaneLayout::default();
    for &kind in kinds {
        layout.set_enabled(kind, true);
    }
    layout
}

#[test]
fn all_indicators_match_upstream_mytt_including_warmup_flat_prices_and_gaps() {
    let (bars, fixture) = fixture();
    let mut cases = vec![(Parameters::default(), &fixture.expected)];
    cases.extend(
        fixture
            .cases
            .iter()
            .map(|case| (case.params, &case.expected)),
    );
    // Prefixes also catch calculations that depend on future bars.
    for (params, expected) in cases {
        for len in [0, 1, 8, 14, 20, 21, 79, 100, 125, 160] {
            for mask in 0..32 {
                let mut panes = PaneLayout::default();
                for (i, pane) in Pane::KINDS.into_iter().enumerate() {
                    panes.set_enabled(pane, mask & (1 << i) != 0);
                }
                let series = calculate(
                    &bars[..len],
                    Selection {
                        ma: true,
                        ema: true,
                        boll: true,
                        panes,
                        params,
                    },
                );
                for line in series
                    .overlays
                    .iter()
                    .chain(series.panes.iter().flat_map(|pane| &pane.lines))
                {
                    compare(&line.label, &line.values, &expected[&line.label][..len]);
                }
                for pane in series.panes.iter().filter(|pane| pane.kind == Pane::Macd) {
                    compare("histogram", &pane.histogram, &expected["histogram"][..len]);
                }
            }
        }
    }
}

#[test]
fn cache_reuses_hover_data_and_refreshes_on_selection_or_bar_revision() {
    let (mut bars, _) = fixture();
    let mut cache = Cache::default();
    let selection = Selection {
        ma: true,
        ..Default::default()
    };
    cache.update(1, &bars, selection);
    let address = cache.series.overlays[0].values.as_ptr();
    cache.update(1, &bars, selection);
    assert_eq!(address, cache.series.overlays[0].values.as_ptr());
    bars.last_mut().unwrap().close += 20.0;
    cache.update(2, &bars, selection);
    let expected = calculate(&bars, selection);
    assert_eq!(cache.series.overlays[0].values, expected.overlays[0].values);
    let mut custom = selection;
    custom.params.ma[0] = 3;
    cache.update(2, &bars, custom);
    assert_eq!(cache.series.overlays[0].label, "MA3");
    let mean = bars[bars.len() - 3..].iter().map(|b| b.close).sum::<f64>() / 3.0;
    assert!((cache.series.overlays[0].values.last().unwrap().unwrap() - mean).abs() < 1e-8);
    cache.update(2, &bars, Selection::default());
    assert!(cache.series.overlays.is_empty() && cache.series.panes.is_empty());
    cache.update(
        2,
        &bars,
        Selection {
            panes: layout(&[Pane::Macd]),
            ..Default::default()
        },
    );
    assert_eq!(cache.series.panes[0].lines.len(), 2);
    let mut multi = Selection {
        panes: layout(&[Pane::Macd, Pane::Rsi]),
        ..Default::default()
    };
    cache.update(2, &bars, multi);
    let pointers: Vec<_> = cache
        .series
        .panes
        .iter()
        .map(|p| p.lines[0].values.as_ptr())
        .collect();
    multi.panes.set_height(Pane::Macd, 180.0);
    multi.panes.set_height(Pane::Rsi, 96.0);
    cache.update(2, &bars, multi);
    assert_eq!(
        pointers,
        cache
            .series
            .panes
            .iter()
            .map(|p| p.lines[0].values.as_ptr())
            .collect::<Vec<_>>()
    );
    multi.panes.move_to(Pane::Macd, Pane::Rsi);
    cache.update(2, &bars, multi);
    assert_eq!(
        pointers,
        cache
            .series
            .panes
            .iter()
            .map(|p| p.lines[0].values.as_ptr())
            .collect::<Vec<_>>(),
        "reordering must reuse calculated values"
    );
    multi.panes.set_enabled(Pane::Macd, false);
    cache.update(2, &bars, multi);
    assert_eq!(cache.series.panes.len(), 1);
    assert_eq!(cache.series.panes[0].kind, Pane::Rsi);
}

#[test]
fn selections_round_trip_and_old_settings_keep_indicators_off() {
    let old: crate::settings::Settings = serde_json::from_str(r#"{"count":300}"#).unwrap();
    assert_eq!(old.indicators, Selection::default());
    let selected = Selection {
        ma: true,
        ema: true,
        boll: true,
        panes: layout(&[Pane::Macd, Pane::Cci]),
        params: Parameters {
            ma: [3, 7, 30],
            boll_multiplier: 2.5,
            macd: [8, 21, 5],
            ..Default::default()
        },
    };
    let settings = crate::settings::Settings {
        indicators: selected,
        ..Default::default()
    };
    let restored: crate::settings::Settings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    assert_eq!(restored.indicators, selected);
    let unknown: crate::settings::Settings =
        serde_json::from_str(r#"{"count":300,"indicators":{"ma":true,"pane":"future"}}"#).unwrap();
    assert_eq!(unknown.count, 300);
    assert!(unknown.indicators.ma);
    assert_eq!(unknown.indicators.panes.active().count(), 0);
}

#[test]
fn turning_everything_off_preserves_custom_parameters() {
    let mut selection = Selection {
        ma: true,
        ema: true,
        boll: true,
        panes: layout(&[Pane::Macd, Pane::Rsi]),
        params: Parameters {
            ma: [3, 7, 30],
            boll_multiplier: 2.5,
            ..Default::default()
        },
    };
    let params = selection.params;
    selection.panes.set_height(Pane::Rsi, 180.0);
    selection.clear();
    assert_eq!(selection.count(), 0);
    assert_eq!(selection.params, params);
    assert_eq!(selection.panes.rsi.height, 180.0);
    let settings = crate::settings::Settings {
        indicators: selection,
        show_volume: false,
        ..Default::default()
    };
    let restored: crate::settings::Settings =
        serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
    assert!(!restored.show_volume);
    assert_eq!(restored.indicators.params, params);
}

#[test]
fn parameter_validation_rejects_invalid_edits_and_sanitizes_manual_config_values() {
    use crate::indicator_picker::Editor;
    for field in Parameter::ALL {
        for invalid in ["", "0", "-3", "abc", "NaN", "inf", "2001"] {
            let mut editor = Editor::default();
            editor.edit(field, invalid.into());
            assert!(editor.parse().is_err(), "accepted {field:?} = {invalid}");
        }
    }
    let mut editor = Editor::default();
    editor.edit(Parameter::Ma1, "7.5".into());
    assert!(editor.parse().is_err());
    editor.edit(Parameter::Ma1, " 7 ".into());
    editor.edit(Parameter::BollMultiplier, "2.5".into());
    editor.edit(Parameter::MacdFast, "30".into());
    assert!(editor.parse().unwrap_err().contains("MACD"));
    editor.edit(Parameter::MacdSlow, "50".into());
    let params = editor.parse().unwrap();
    assert_eq!(params.ma[0], 7);
    assert_eq!(params.boll_multiplier, 2.5);
    assert_eq!(params.macd, [30, 50, 9]);
    let repaired = Parameters {
        ma: [0, 5000, 20],
        boll_multiplier: f64::NAN,
        macd: [26, 12, 0],
        ..Default::default()
    }
    .sanitized();
    assert_eq!(repaired.ma, [1, 2000, 20]);
    assert_eq!(repaired.macd, [12, 26, 1]);
    assert_eq!(repaired.boll_multiplier, 2.0);
    assert!(repaired.validate().is_ok());
    assert_eq!(params.pane_label(Pane::Macd), "MACD (30,50,9)");
}

#[test]
fn indicator_panes_share_time_axis_without_overlapping_at_any_window_size() {
    use super::view::Geometry;
    use iced::{Point, Rectangle, Size};
    for height in [240.0, 650.0, 1200.0] {
        for volume in [0.0, 0.22, 0.5] {
            let bounds = Rectangle::new(Point::ORIGIN, Size::new(1100.0, height));
            for mask in 1..32 {
                let mut panes = PaneLayout::default();
                for (i, pane) in Pane::KINDS.into_iter().enumerate() {
                    panes.set_enabled(pane, mask & (1 << i) != 0);
                    panes.set_height(pane, 64.0 + i as f32 * 80.0);
                }
                let geom = Geometry::with_panes(bounds, 70.0, 24.0, volume, panes);
                assert!(geom.plot.height > 0.0);
                let mut bottom = geom.volume.y + geom.volume.height;
                for pane in panes.active() {
                    let area = geom.pane(pane);
                    assert!(area.height > 0.0 && area.height.is_finite());
                    assert!((area.y - bottom).abs() < 0.01);
                    assert_eq!(area.x, geom.plot.x);
                    assert_eq!(area.width, geom.plot.width);
                    bottom = area.y + area.height;
                }
                assert!((bottom - geom.time_axis.y).abs() < 0.01);
                let plain = Geometry::new(bounds, 70.0, 24.0, volume);
                assert!(plain.plot.height > geom.plot.height);
                assert_eq!(
                    panes.get(Pane::Cci).height,
                    384.0,
                    "fitting must not change saved heights"
                );
            }
        }
    }
}

#[test]
fn legacy_single_pane_migrates_and_multi_layout_round_trips_independently() {
    let legacy: Selection =
        serde_json::from_str(r#"{"ma":true,"pane":"macd","params":{"ma":[3,7,30]}}"#).unwrap();
    assert!(legacy.ma && legacy.panes.macd.enabled);
    assert_eq!(legacy.panes.active().count(), 1);
    assert_eq!(legacy.params.ma, [3, 7, 30]);
    let mut modern = legacy;
    modern.panes.rsi = PaneConfig {
        enabled: true,
        height: 172.0,
    };
    modern.panes.macd.height = 100.0;
    let encoded = serde_json::to_value(modern).unwrap();
    assert!(encoded.get("pane").is_none());
    let restored: Selection = serde_json::from_value(encoded).unwrap();
    assert_eq!(restored, modern);
    let mut closed = restored;
    closed.panes.set_enabled(Pane::Macd, false);
    assert!(closed.panes.rsi.enabled && !closed.panes.macd.enabled);
    assert_eq!(closed.panes.rsi.height, 172.0);
    closed.panes.set_enabled(Pane::Macd, true);
    assert_eq!(closed.panes.macd.height, 100.0);
    let overridden: Selection = serde_json::from_str(
        r#"{"pane":"macd","panes":{"rsi":{"enabled":true,"height":9999},"atr":{"height":0}}}"#,
    )
    .unwrap();
    assert!(!overridden.panes.macd.enabled);
    assert!(overridden.panes.rsi.enabled);
    assert_eq!(overridden.panes.rsi.height, MAX_PANE_HEIGHT);
    assert_eq!(overridden.panes.atr.height, MIN_PANE_HEIGHT);
}

#[test]
fn resizing_one_pane_keeps_the_other_height_when_there_is_room() {
    use super::view::Geometry;
    use iced::{Point, Rectangle, Size};
    let bounds = Rectangle::new(Point::ORIGIN, Size::new(1100.0, 720.0));
    let mut panes = layout(&[Pane::Macd, Pane::Rsi]);
    panes.set_height(Pane::Macd, 100.0);
    panes.set_height(Pane::Rsi, 140.0);
    let before = Geometry::with_panes(bounds, 70.0, 24.0, 0.22, panes);
    panes.set_height(Pane::Rsi, 180.0);
    let after = Geometry::with_panes(bounds, 70.0, 24.0, 0.22, panes);
    assert_eq!(
        before.pane(Pane::Macd).height,
        after.pane(Pane::Macd).height
    );
    assert_eq!(after.pane(Pane::Rsi).height, 180.0);
    assert!(after.plot.height < before.plot.height);
}

#[test]
fn chart_panel_buttons_and_dividers_do_not_pan_or_close_other_panels() {
    use iced::widget::canvas::{self, Program};
    use iced::{mouse, Point, Rectangle, Size};
    let (bars, _) = fixture();
    let chart = super::Chart {
        appearance: super::Appearance::default(),
        inst: "BTC-USDT",
        tf: "1m".into(),
        bars: &bars,
        revision: 1,
        view: super::ViewState::default(),
        vol_ratio: 0.22,
        tz: 28800,
        tick: 0.1,
        show_volume: true,
        indicators: Selection {
            panes: layout(&[Pane::Macd, Pane::Rsi]),
            ..Default::default()
        },
        load: &crate::model::LoadState::Ready,
        loading_more: false,
        selection: None,
        shift: false,
        nav_w: 56.0,
        win: Size::new(1200.0, 800.0),
        chrome: (72.0, 24.0),
    };
    let bounds = Rectangle::new(Point::new(56.0, 72.0), Size::new(1144.0, 704.0));
    let geom = chart.geom(bounds);
    let mut state = super::ChartState::default();
    let cursor = |p: Point| mouse::Cursor::Available(Point::new(bounds.x + p.x, bounds.y + p.y));
    let close = geom.pane_close(Pane::Macd).center();
    let (_, message) = chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        bounds,
        cursor(close),
    );
    assert!(matches!(
        message,
        Some(crate::Message::IndicatorPane(Pane::Macd, false))
    ));
    assert_eq!(state.drag, super::Drag::None);
    let start = Point::new(300.0, geom.pane(Pane::Rsi).y);
    chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        bounds,
        cursor(start),
    );
    assert_eq!(state.drag, super::Drag::IndicatorSplit(Pane::Rsi));
    let end = Point::new(start.x, start.y - 20.0);
    let (_, message) = chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::CursorMoved { position: end }),
        bounds,
        cursor(end),
    );
    assert!(
        matches!(message, Some(crate::Message::ResizeIndicatorPane(Pane::Rsi, delta)) if (delta - 20.0).abs() < 0.001)
    );
    let (_, message) = chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        bounds,
        cursor(end),
    );
    assert!(matches!(message, Some(crate::Message::SaveIndicatorLayout)));
    let start = Point::new(300.0, geom.pane(Pane::Rsi).y + 40.0);
    chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        bounds,
        cursor(start),
    );
    let end = Point::new(start.x + 5.0, start.y + 20.0);
    let (_, message) = chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::CursorMoved { position: end }),
        bounds,
        cursor(end),
    );
    assert!(matches!(
        message,
        Some(crate::Message::ChartPanXY { vfrac: 0.0, .. })
    ));
}

#[test]
fn panel_order_survives_restart_closing_and_bad_saved_order() {
    let mut selection = Selection {
        panes: layout(&[Pane::Macd, Pane::Rsi, Pane::Cci]),
        ..Default::default()
    };
    selection.panes.set_height(Pane::Macd, 172.0);
    selection.panes.move_to(Pane::Macd, Pane::Rsi);
    assert_eq!(
        selection.panes.active().collect::<Vec<_>>(),
        [Pane::Rsi, Pane::Macd, Pane::Cci]
    );
    let restored: Selection =
        serde_json::from_str(&serde_json::to_string(&selection).unwrap()).unwrap();
    assert_eq!(restored, selection);
    selection.panes.set_enabled(Pane::Macd, false);
    selection.panes.set_enabled(Pane::Macd, true);
    assert_eq!(
        selection.panes.active().collect::<Vec<_>>(),
        [Pane::Rsi, Pane::Macd, Pane::Cci]
    );
    assert_eq!(selection.panes.macd.height, 172.0);
    selection.panes.move_to(Pane::Cci, Pane::Rsi);
    assert_eq!(
        selection.panes.active().collect::<Vec<_>>(),
        [Pane::Cci, Pane::Rsi, Pane::Macd]
    );
    let bad: Selection = serde_json::from_str(
        r#"{"panes":{"macd":{"enabled":true},"order":["none","rsi","rsi","macd","future"]}}"#,
    )
    .unwrap();
    assert_eq!(
        bad.panes.order,
        [Pane::Rsi, Pane::Macd, Pane::Kdj, Pane::Atr, Pane::Cci]
    );
}

fn interaction_chart(bars: &[Bar]) -> super::Chart<'_> {
    super::Chart {
        appearance: super::Appearance::default(),
        inst: "BTC-USDT",
        tf: "1m".into(),
        bars,
        revision: 1,
        view: super::ViewState::default(),
        vol_ratio: 0.22,
        tz: 28800,
        tick: 0.1,
        show_volume: true,
        indicators: Selection {
            panes: layout(&[Pane::Macd, Pane::Rsi]),
            ..Default::default()
        },
        load: &crate::model::LoadState::Ready,
        loading_more: false,
        selection: None,
        shift: false,
        nav_w: 56.0,
        win: iced::Size::new(1200.0, 800.0),
        chrome: (72.0, 24.0),
    }
}

#[test]
fn dragging_panel_title_reorders_and_double_click_opens_only_its_parameters() {
    use iced::widget::canvas::{self, Program};
    use iced::{mouse, Point, Rectangle, Size};
    let (bars, _) = fixture();
    let chart = interaction_chart(&bars);
    let bounds = Rectangle::new(Point::new(56.0, 72.0), Size::new(1144.0, 704.0));
    let geom = chart.geom(bounds);
    let cursor = |p: Point| mouse::Cursor::Available(Point::new(bounds.x + p.x, bounds.y + p.y));
    let press = canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    let release = canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
    let mut state = super::ChartState::default();
    let start = Point::new(100.0, geom.pane_header(Pane::Macd).center_y());
    chart.update(&mut state, press.clone(), bounds, cursor(start));
    assert_eq!(state.drag, super::Drag::Reorder(Pane::Macd));
    let end = Point::new(start.x, geom.pane(Pane::Rsi).center_y());
    chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::CursorMoved { position: end }),
        bounds,
        cursor(end),
    );
    let (_, message) = chart.update(&mut state, release.clone(), bounds, cursor(end));
    assert!(matches!(
        message,
        Some(crate::Message::MoveIndicatorPane(Pane::Macd, Pane::Rsi))
    ));
    assert!(state.last_header_click.is_none());
    let mut state = super::ChartState::default();
    chart.update(&mut state, press.clone(), bounds, cursor(start));
    chart.update(&mut state, release, bounds, cursor(start));
    let (_, message) = chart.update(&mut state, press, bounds, cursor(start));
    assert!(matches!(
        message,
        Some(crate::Message::OpenIndicatorParameters(Pane::Macd))
    ));
    assert_eq!(state.drag, super::Drag::None);
    let params = Parameters {
        macd: [8, 21, 5],
        rsi: 14,
        ..Default::default()
    };
    let mut editor = crate::indicator_picker::Editor::for_pane(params, Pane::Macd);
    editor.edit(Parameter::MacdFast, "9".into());
    assert_eq!(editor.parse().unwrap().rsi, 14);
    editor.reset();
    assert_eq!(editor.focus, Some(Pane::Macd));
    assert_eq!(editor.parse().unwrap().macd, Parameters::default().macd);
    assert_eq!(editor.parse().unwrap().rsi, 14);
}

#[test]
fn bottom_time_axis_supports_drag_and_wheel_zoom_with_a_fixed_anchor() {
    use iced::widget::canvas::{self, Program};
    use iced::{mouse, Point, Rectangle, Size};
    let (bars, _) = fixture();
    let mut chart = interaction_chart(&bars);
    chart.view = super::ViewState {
        count: 100,
        anchor: Some(120),
        ..Default::default()
    };
    let bounds = Rectangle::new(Point::new(56.0, 72.0), Size::new(1144.0, 704.0));
    let geom = chart.geom(bounds);
    let cursor = |p: Point| mouse::Cursor::Available(Point::new(bounds.x + p.x, bounds.y + p.y));
    let mut state = super::ChartState::default();
    let start = Point::new(500.0, geom.time_axis.center_y());
    assert_eq!(
        chart.mouse_interaction(&state, bounds, cursor(start)),
        mouse::Interaction::ResizingHorizontally
    );
    chart.update(
        &mut state,
        canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        bounds,
        cursor(start),
    );
    assert_eq!(state.drag, super::Drag::TimeAxis);
    for dx in [40.0, -40.0] {
        let old_span = chart.view.span();
        let at = state.zoom_at;
        let pivot = chart.view.left_edge(bars.len()) + old_span * f64::from(at);
        let end = Point::new(start.x + dx, start.y);
        let (_, message) = chart.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::CursorMoved { position: end }),
            bounds,
            cursor(end),
        );
        let Some(crate::Message::ChartZoom {
            delta,
            at: received_at,
            width,
        }) = message
        else {
            panic!("time axis must zoom");
        };
        assert_eq!(at, received_at);
        chart.view.last_plot_width = width;
        chart.view.zoom(delta, at, bars.len());
        assert!(
            (chart.view.left_edge(bars.len()) + chart.view.span() * f64::from(at) - pivot).abs()
                < 1e-6
        );
        if dx > 0.0 {
            assert!(chart.view.span() < old_span);
        } else {
            assert!(chart.view.span() > old_span);
        }
    }
    for direction in [-1.0, 1.0] {
        let (_, message) = chart.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines {
                    x: 0.0,
                    y: direction,
                },
            }),
            bounds,
            cursor(start),
        );
        assert!(
            matches!(message, Some(crate::Message::ChartZoom { delta, .. }) if delta == direction)
        );
    }
}
