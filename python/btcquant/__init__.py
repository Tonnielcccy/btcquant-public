"""btcquant：回测/研究核心。

导入约定：本包**不**在 import 时连数据库、不读全局状态、不启动服务。
`DataClient` / `HttpDataClient` 需要显式构造，方便测试里换成假数据。

模块地图：
    api            本地 Rust 服务的 HTTP 客户端（UI 同源行情）
    http_data      桌面回测用 HTTP 数据源（分页 + Decimal）
    data           数据类型、UTC 聚合、缺口检测、PG 直连
    events         事件类型与全序（回测/模拟盘共用）
    broker         撮合：next-bar、手续费、资金费率、强平
    rules          OKX 现货/永续规则差异
    simple         函数式 API：backtest/ctx.buy/ctx.sell
    strategy       策略基类、上下文、静态确定性检查
    engine         事件循环
    metrics        绩效指标与文本报告
    indicators     技术指标（纯 Python）
    report         报告读取、检索、比较
    sweep          参数网格扫描
    desktop_backtest  桌面任务协议与报告导出
"""

from .api import DEFAULT_BASE, ApiClient, ApiError
from .broker import (
    BacktestBroker,
    Fees,
    Fill,
    Liquidation,
    Order,
    OrderStatus,
    OrderType,
    Position,
    Request,
    Side,
)
from .data import (
    TIMEFRAME_MINUTES,
    Bar,
    BarSeries,
    DataClient,
    FundingRate,
    Instrument,
    MemoryData,
    aggregate,
    timeframe_minutes,
    validate_timeframe,
)
from .desktop_backtest import save_backtest
from .engine import BacktestConfig, BacktestEngine, BacktestResult, EquityPoint
from .events import PRIORITY, Event, EventStream, Kind
from .experiment import load_experiment, replay_backtest, replay_script
from .http_data import HttpDataClient
from .metrics import render_text
from .paper import PaperBroker, PaperQuote, UnknownPaperOrder, run_paper
from .report import (
    ReportError,
    ReportInfo,
    compare_reports,
    default_reports_root,
    equity_curve,
    fills_rows,
    latest_report,
    list_reports,
    load_report,
    summary,
)
from .rules import MarketRules, rules_for, validate_options, validate_size
from .simple import backtest, buy_and_hold, fetch_bars, get_instrument, market_rules
from .simulation import SimulationSettings
from .strategy import Context, Strategy, StrategyViolation, validate_strategy_source
from .sweep import (
    best,
    cost_sensitivity,
    expand_grid,
    run_grid,
    stable_ranges,
    walk_forward,
    write_results_csv,
)


def simulate(strategy_file, **options):
    """将完整回测脚本改为实时模拟模式执行；所有设置仍从脚本读取。"""
    from .paper_script import simulate as run

    return run(strategy_file, **options)


__all__ = [
    "SimulationSettings",
    "simulate",
    "PaperBroker",
    "PaperQuote",
    "UnknownPaperOrder",
    "run_paper",
    "ApiClient",
    "ApiError",
    "DEFAULT_BASE",
    "BacktestBroker",
    "BacktestConfig",
    "BacktestEngine",
    "BacktestResult",
    "Bar",
    "BarSeries",
    "Context",
    "DataClient",
    "EquityPoint",
    "Event",
    "EventStream",
    "Fees",
    "Fill",
    "FundingRate",
    "HttpDataClient",
    "Instrument",
    "Kind",
    "Liquidation",
    "MarketRules",
    "MemoryData",
    "Order",
    "OrderStatus",
    "OrderType",
    "PRIORITY",
    "Position",
    "ReportError",
    "ReportInfo",
    "Request",
    "Side",
    "Strategy",
    "StrategyViolation",
    "TIMEFRAME_MINUTES",
    "aggregate",
    "backtest",
    "best",
    "buy_and_hold",
    "compare_reports",
    "default_reports_root",
    "equity_curve",
    "expand_grid",
    "fetch_bars",
    "fills_rows",
    "get_instrument",
    "latest_report",
    "list_reports",
    "load_report",
    "load_experiment",
    "replay_backtest",
    "replay_script",
    "market_rules",
    "rules_for",
    "run_grid",
    "cost_sensitivity",
    "stable_ranges",
    "walk_forward",
    "save_backtest",
    "summary",
    "render_text",
    "timeframe_minutes",
    "validate_options",
    "validate_size",
    "validate_strategy_source",
    "validate_timeframe",
    "write_results_csv",
]

__version__ = "0.6.1"
