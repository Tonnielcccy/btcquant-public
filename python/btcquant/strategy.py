"""策略基类与上下文。

契约见 `docs/backtest_event_model.md` §1：**策略只依赖事件的全序，不依赖墙钟。**

这条不变量靠两件事保证：
  1. 上下文只暴露 `ctx.now`（= 当前事件的 `ts`），不暴露真实时钟；
  2. 加载策略时扫描源码，出现 `datetime.now` / `time.time` / `random` / 网络库
     直接拒绝启动（`StrategyViolation`）。

第 2 条看起来粗暴，但这是唯一能防止"回测里偷看未来"的可靠办法——
只要允许策略自己取时间，它就能按真实时间做决策，而回测里真实时间是"现在"，
等于给了它一根未来的时间轴。
"""

from __future__ import annotations

import ast
import inspect
import textwrap
from dataclasses import dataclass, replace
from datetime import datetime
from decimal import Decimal
from functools import wraps
from typing import TYPE_CHECKING

from .broker import Fill, OrderType, Position, Request, Side

if TYPE_CHECKING:
    from .broker import BacktestBroker
    from .data import Bar


class StrategyViolation(Exception):
    """策略违反确定性约束。"""


#: 禁止出现的联网/底层模块。命中即拒绝启动。
FORBIDDEN_MODULES: dict[str, str] = {
    "requests": "策略不允许联网",
    "urllib": "策略不允许联网",
    "http": "策略不允许联网",
    "http.client": "策略不允许联网",
    "socket": "策略不允许联网",
    "aiohttp": "策略不允许联网",
    "httpx": "策略不允许联网",
    "secrets": "secrets 使用系统熵源，回测不可复现",
}

#: 禁止出现的确定性破坏调用。命中即拒绝启动。
FORBIDDEN_CALLS: dict[str, str] = {
    "datetime.now": "用 ctx.now（当前事件的 ts）代替",
    "datetime.utcnow": "用 ctx.now 代替",
    "datetime.today": "用 ctx.now 代替",
    "time.time": "用 ctx.now 代替",
    "time.monotonic": "用 ctx.now 代替",
    "time.perf_counter": "用 ctx.now 代替",
}

#: `random` 的这些函数读写全局 RNG，状态不可复现（还会被其它库悄悄改动）。
#: 需要随机请用 `random.Random(<字面量种子>)`：种子是常量，结果逐位可复现。
FORBIDDEN_RANDOM_FUNCS: frozenset[str] = frozenset(
    {
        "random",
        "randint",
        "randrange",
        "choice",
        "choices",
        "shuffle",
        "sample",
        "uniform",
        "gauss",
        "normalvariate",
        "lognormvariate",
        "expovariate",
        "betavariate",
        "gammavariate",
        "triangular",
        "getrandbits",
        "getstate",
        "setstate",
        "seed",
    }
)

#: 只要出现这些**方法名**就视为读时钟，不管挂在哪个对象上。
CLOCK_CALLS: frozenset[str] = frozenset(
    {
        "now",
        "utcnow",
        "today",
        "time",
        "time_ns",
        "monotonic",
        "monotonic_ns",
        "perf_counter",
        "perf_counter_ns",
        "process_time",
        "process_time_ns",
        "thread_time",
        "thread_time_ns",
    }
)


def _forbidden_module(name: str) -> str | None:
    """`urllib.request` / `requests.adapters` 也要被 `urllib` / `requests` 规则拦住。"""
    for module in FORBIDDEN_MODULES:
        if name == module or name.startswith(module + "."):
            return module
    return None


def validate_strategy_source(strategy_cls: type) -> None:
    """静态扫描策略源码，命中禁止项直接抛错。

    判据：
      * 出现禁止的**模块**：`requests` / `urllib` / `socket` / `aiohttp` / `httpx`；
      * 出现 `now()` / `utcnow()` / `today()` / `time()` / `monotonic()` 这类
        **时钟调用**，不管挂在哪个对象上——`import datetime as _dt; _dt.now()`
        这种绕过必须也拦住；
      * 调用模块级随机函数（`random.random()` / `random.randint()` …）或
        构造无种子/非常量种子的 `Random`——回测必须逐位可复现。

    允许 `random.Random(<字面量种子>)`：种子写成常量时结果确定，可以用于
    需要随机化的策略（例如随机抽样建仓），但同一份数据重跑必须得到同一笔成交。
    """
    try:
        src = inspect.getsource(strategy_cls)
    except (OSError, TypeError):
        # IPython 中类可能位于 __main__，类源码不可取，但方法仍在单元的
        # linecache 中；不能因此跳过 Notebook 策略的确定性检查。
        parts = []
        for method in vars(strategy_cls).values():
            if inspect.isfunction(method):
                try:
                    parts.append(textwrap.dedent(inspect.getsource(method)))
                except (OSError, TypeError) as exc:
                    raise StrategyViolation(
                        "无法读取策略方法源码，请将策略保存为 .py 文件后导入"
                    ) from exc
        if not parts:
            raise StrategyViolation("无法读取策略源码，请将策略保存为 .py 文件后导入")
        src = "\n".join(parts)

    src = textwrap.dedent(src)  # 类可能定义在函数内部，带缩进
    _scan_source(src, strategy_cls.__name__)


def validate_callable_source(func: object) -> None:
    """扫描函数式策略/回调的源码，规则与 `validate_strategy_source` 相同。

    函数式 API 不要求用户写类，所以不能只扫描适配器类；用户函数本身也要
    经过同样的确定性检查。内置函数（例如 C 实现的 `len`）没有源码，直接跳过。
    """
    if inspect.isbuiltin(func):
        return
    try:
        src = inspect.getsource(func)  # type: ignore[arg-type]
    except (OSError, TypeError) as exc:
        raise StrategyViolation("无法读取策略/回调源码，请将函数保存为 .py 文件后导入") from exc
    _scan_source(textwrap.dedent(src), getattr(func, "__name__", "strategy"))


def _scan_source(src: str, label: str) -> None:
    """扫描一段策略源码；`label` 只用于报错。"""
    src = textwrap.dedent(src)
    tree = ast.parse(src)

    # `import random as r` 之后 r.random() 也必须被识别，不能只看字面量 "random."。
    random_aliases = {"random"}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.name == "random" and alias.asname:
                    random_aliases.add(alias.asname)

    hits: list[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            name = _dotted(node.func)
            if name is None:
                continue
            tail = name.rsplit(".", 1)[-1]
            root = name.split(".", 1)[0]
            if tail in CLOCK_CALLS:
                hits.append(f"{name}() @ line {node.lineno}（读真实时间）")
            elif tail == "Random":
                if not _has_literal_seed(node):
                    hits.append(
                        f"{name}() @ line {node.lineno}"
                        "（随机种子必须是字面量，例如 random.Random(42)）"
                    )
            elif tail == "SystemRandom":
                hits.append(
                    f"{name}() @ line {node.lineno}（SystemRandom 读系统熵源，回测不可复现）"
                )
            elif name in ("os.urandom", "os.getrandom", "uuid.uuid1", "uuid.uuid4"):
                hits.append(
                    f"{name}() @ line {node.lineno}"
                    "（系统随机源不可复现，改用 random.Random(固定种子)）"
                )
            elif name in FORBIDDEN_CALLS:
                hits.append(f"{name}() @ line {node.lineno}")
            elif root in random_aliases and tail in FORBIDDEN_RANDOM_FUNCS:
                hits.append(
                    f"{name}() @ line {node.lineno}"
                    "（模块级随机不可复现，改用 random.Random(固定种子)）"
                )
        elif isinstance(node, ast.Import):
            for alias in node.names:
                banned = _forbidden_module(alias.name)
                if banned is not None:
                    hits.append(
                        f"import {alias.name} @ line {node.lineno}（{FORBIDDEN_MODULES[banned]}）"
                    )
        elif isinstance(node, ast.ImportFrom):
            mod = node.module or ""
            banned = _forbidden_module(mod)
            if banned is not None:
                hits.append(
                    f"from {mod} import ... @ line {node.lineno}（{FORBIDDEN_MODULES[banned]}）"
                )
            elif mod == "random":
                for alias in node.names:
                    if alias.name in FORBIDDEN_RANDOM_FUNCS or alias.name == "*":
                        hits.append(
                            f"from random import {alias.name} @ line {node.lineno}"
                            "（模块级随机不可复现，改用 random.Random(固定种子)）"
                        )

    if hits:
        detail = "\n".join(f"  - {h}" for h in hits)
        raise StrategyViolation(
            f"{label} 含非确定性/联网调用：\n{detail}\n"
            "回测必须可复现，且策略不允许联网。用 ctx.now 取当前事件时间，"
            "随机用 random.Random(固定种子)。"
        )


def _has_literal_seed(call: ast.Call) -> bool:
    """`random.Random(42)` / `Random(x="seed")` 才算可复现。"""
    seed: ast.AST | None = call.args[0] if call.args else None
    if seed is None:
        for keyword in call.keywords:
            if keyword.arg == "x":
                seed = keyword.value
                break
    if not isinstance(seed, ast.Constant):
        return False
    return isinstance(seed.value, (int, str, bytes)) and not isinstance(seed.value, bool)


def _dotted(node: ast.AST) -> str | None:
    parts: list[str] = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    if isinstance(node, ast.Name):
        parts.append(node.id)
        return ".".join(reversed(parts))
    return None


@dataclass(slots=True)
class AccountView:
    cash: Decimal
    equity: Decimal
    position_sz: Decimal
    position_avg_px: Decimal


class Context:
    """策略可见的全部能力。刻意做得很窄。"""

    __slots__ = ("_broker", "_now", "_equity", "_eq_curve", "_state", "_activate_at")

    def __init__(self, broker: "BacktestBroker"):
        self._broker = broker
        self._now: datetime | None = None
        self._activate_at: datetime | None = None
        self._equity: Decimal = broker.initial_cash
        self._eq_curve: list[tuple[datetime, Decimal]] = []
        # 函数式策略没有实例属性，用它保存跨 bar 状态；不要用模块全局变量。
        self._state: dict = {}

    # ---------------------------------------------------------------- 只读

    @property
    def now(self) -> datetime:
        if self._now is None:
            raise RuntimeError("ctx.now 在 on_start 之前不可用")
        return self._now

    @property
    def cash(self) -> Decimal:
        return self._broker.cash

    @property
    def equity(self) -> Decimal:
        return self._equity

    @property
    def state(self) -> dict:
        """本次回测专属的可变状态（函数式策略用它代替模块全局变量）。"""
        return self._state

    def position(self, inst: str) -> Position:
        # 返回快照，不能让策略直接改 broker 的持仓对象来伪造账户。
        return replace(self._broker.position(inst))

    def account(self, inst: str) -> AccountView:
        pos = self._broker.position(inst)
        return AccountView(self._broker.cash, self._equity, pos.sz, pos.avg_px)

    # ---------------------------------------------------------------- 交易

    def submit(
        self,
        inst: str,
        side: Side | str,
        sz: Decimal | str | int,
        *,
        type: OrderType | str = OrderType.MARKET,
        px: Decimal | str | None = None,
        reduce_only: bool = False,
        tag: str = "",
        coid: str | None = None,
        close_all: bool = False,
        trigger_source: str = "last",
    ):
        """提交订单。**下一根 K 线才会成交。**"""
        if self._now is None:
            raise RuntimeError("ctx.submit 在 on_start 之前不可用")
        from .run_logging import record, record_order

        position = self._broker.position(inst).sz
        action = ("close" if reduce_only or close_all else
                  "reduce_or_reverse" if position * Side(side).sign < 0 else "open")
        record("signal", self._now, inst=inst, side=side, size=str(sz), type=type,
               price=None if px is None else str(px), reduce_only=reduce_only,
               close_all=close_all, tag=tag, coid=coid, activate_at=self._activate_at,
               signal_ts=self._activate_at or self._now, action=action, position=str(position))
        order = self._broker.submit(
            Request(
                inst=inst,
                side=Side(side),
                sz=Decimal(str(sz)),
                type=OrderType(type),
                px=Decimal(str(px)) if px is not None else None,
                reduce_only=reduce_only,
                tag=tag,
                coid=coid,
                close_all=close_all,
                activate_at=self._activate_at,
                trigger_source=trigger_source,
            ),
            self._now,
        )
        record_order(order, self._now)
        # 返回快照；真正的 Order 由 broker 持有，策略只能通过 coid 撤单。
        return replace(order)

    def cancel(self, coid: str) -> bool:
        from .run_logging import record, record_order

        canceled = self._broker.cancel(coid)
        record("cancel", self._now, coid=coid, accepted=canceled)
        order = getattr(self._broker, "orders", {}).get(coid)
        if order is not None:
            record_order(order, self._now)
        return canceled

    def cancel_tag(self, inst: str, tag: str) -> int:
        from .run_logging import record, record_order

        count = self._broker.cancel_tag(inst, tag)
        if count:
            record("cancel_tag", self._now, inst=inst, tag=tag, count=count)
            for order in getattr(self._broker, "orders", {}).values():
                if order.inst == inst and order.tag == tag:
                    record_order(order, self._now)
        return count

    def close_position(self, inst: str, tag: str = "exit") -> None:
        """平掉某品种的全部持仓（下一根开盘成交）。"""
        pos = self._broker.position(inst)
        if pos.sz == 0:
            return
        self.submit(
            inst,
            Side.SELL if pos.sz > 0 else Side.BUY,
            abs(pos.sz),
            reduce_only=True,
            tag=tag,
            close_all=True,
        )

    # ------------------------------------------------------- 引擎内部使用

    def _set_now(
        self, ts: datetime, equity: Decimal, *, activate_at: datetime | None = None
    ) -> None:
        self._now = ts
        self._equity = equity
        self._activate_at = activate_at
        from .run_logging import event_context

        event_context(ts)


def _parameter_copy(value):
    if isinstance(value, dict):
        return {key: _parameter_copy(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_parameter_copy(item) for item in value]
    if isinstance(value, tuple):
        return tuple(_parameter_copy(item) for item in value)
    return value


class Strategy:
    """策略基类。

    子类只需要实现 `on_bar`；其余钩子按需覆盖。
    注意所有钩子里都**不能**读真实时间，只能用 `ctx.now`。
    """

    #: 策略自己引用的品种；引擎实际读哪个品种由 BacktestConfig.inst 决定
    inst: str = ""

    def __init_subclass__(cls, **kwargs):
        super().__init_subclass__(**kwargs)
        constructor = cls.__dict__.get("__init__")
        if constructor is None:
            return
        signature = inspect.signature(constructor)

        @wraps(constructor)
        def configured(self, *args, **kw):
            bound = signature.bind(self, *args, **kw)
            bound.apply_defaults()
            supplied = {}
            for name, value in bound.arguments.items():
                if name == "self":
                    continue
                kind = signature.parameters[name].kind
                if kind == inspect.Parameter.VAR_KEYWORD:
                    supplied.update(_parameter_copy(value))
                else:
                    supplied[name] = _parameter_copy(value)
            result = constructor(self, *args, **kw)
            # 父类的实际默认参数与子类输入合并，不读取会不断变化的实例状态。
            object.__setattr__(
                self, "_btcq_parameters", {**getattr(self, "_btcq_parameters", {}), **supplied}
            )
            return result

        cls.__init__ = configured

    def on_start(self, ctx: Context) -> None:  # noqa: B027
        """会话开始，此时还没有任何 K 线。"""

    def on_bar(self, ctx: Context, bar: "Bar") -> None:  # noqa: B027
        """一根 K 线收盘。默认什么都不做。"""

    def on_fill(self, ctx: Context, fill: Fill) -> None:  # noqa: B027
        """有成交发生时回调（在 on_bar 之前）。"""

    def on_funding(self, ctx: Context, rate: Decimal, payment: Decimal) -> None:  # noqa: B027
        """资金费率结算。`payment > 0` 表示本策略付出。"""

    def on_data_gap(self, ctx: Context, start: datetime, end: datetime, missing: int) -> None:  # noqa: B027
        """数据出现缺口。默认什么都不做——但**不允许**用假数据填充。"""

    def on_end(self, ctx: Context) -> None:  # noqa: B027
        """会话结束（强平或数据跑完）。适合在这里汇总自定义统计。

        期末持仓**不会**被强制平仓——净值按最后一根收盘价盯市。
        """

    #: 回测框架会在启动时扫描这个类的源码
    forbidden_tokens: tuple[str, ...] = (
        *FORBIDDEN_CALLS,
        *FORBIDDEN_MODULES,
        *sorted(FORBIDDEN_RANDOM_FUNCS),
    )
