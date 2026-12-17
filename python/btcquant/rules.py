"""OKX 现货与永续的规则差异。

只覆盖本 SDK 的两种产品：

* **SPOT**：现金现货。数量单位是 base（例如 BTC），不能做空，不能加杠杆，
  没有资金费率，也不会被强平。
* **SWAP**：USDT 本位永续。数量单位是“张”，每张对应 `ct_val` 个 base；
  可以双向持仓、使用杠杆、结算资金费率，并按保证金阶梯强平。

这不是 OKX 全部产品（还有币本位、交割、期权、杠杆现货），遇到其它
`inst_type` 会明确拒绝，避免把不同规则混在一起。
"""

from __future__ import annotations

from dataclasses import asdict, dataclass
from decimal import Decimal

from .data import Instrument

ZERO = Decimal(0)
ONE = Decimal(1)


@dataclass(frozen=True, slots=True)
class MarketRules:
    """一个品种参与回测时最重要的规则快照。"""

    inst_id: str
    inst_type: str
    is_swap: bool
    size_unit: str              # "base"（现货）或 "contract"（永续）
    can_short: bool
    supports_leverage: bool
    supports_funding: bool
    supports_liquidation: bool
    supports_position_tiers: bool
    min_size: Decimal
    size_step: Decimal
    tick_size: Decimal
    contract_size: Decimal
    max_leverage: Decimal | None

    def describe(self) -> dict:
        """给命令行/Notebook 打印用的 JSON 友好字典。"""
        data = asdict(self)
        for key in (
            "min_size",
            "size_step",
            "tick_size",
            "contract_size",
            "max_leverage",
        ):
            value = data[key]
            data[key] = None if value is None else str(value)
        return data


def rules_for(inst: Instrument) -> MarketRules:
    """把服务端的产品参数解释成交易规则。"""
    if inst.inst_type == "SPOT":
        return MarketRules(
            inst_id=inst.inst_id,
            inst_type=inst.inst_type,
            is_swap=False,
            size_unit="base",
            can_short=False,
            supports_leverage=False,
            supports_funding=False,
            supports_liquidation=False,
            supports_position_tiers=False,
            min_size=inst.min_sz,
            size_step=inst.lot_sz,
            tick_size=inst.tick_sz,
            contract_size=ONE,
            max_leverage=None,
        )

    if inst.inst_type == "SWAP":
        if not inst.inst_id.endswith("-USDT-SWAP"):
            raise ValueError(f"{inst.inst_id} 不支持回测：当前账户只支持 USDT 本位线性永续")
        if inst.ct_val is None or inst.ct_val <= ZERO:
            raise ValueError(f"{inst.inst_id} 是永续但缺少有效的 ct_val（合约面值）")
        return MarketRules(
            inst_id=inst.inst_id,
            inst_type=inst.inst_type,
            is_swap=True,
            size_unit="contract",
            can_short=True,
            supports_leverage=True,
            supports_funding=True,
            supports_liquidation=True,
            supports_position_tiers=True,
            min_size=inst.min_sz,
            size_step=inst.lot_sz,
            tick_size=inst.tick_sz,
            contract_size=inst.ct_val,
            max_leverage=inst.max_lever,
        )

    raise ValueError(
        f"不支持 {inst.inst_id} 的 inst_type={inst.inst_type!r}；"
        "本 SDK 只处理 OKX 现货（SPOT）与 USDT 永续（SWAP）"
    )


def validate_options(
    inst: Instrument,
    *,
    leverage: Decimal,
    include_funding: bool,
    allow_liquidation: bool,
    use_position_tiers: bool,
) -> MarketRules:
    """在取数/撮合前检查配置是否适用于该产品。

    这里做的是**产品级硬约束**，不是可调参数：

    - 现货加杠杆、算资金费、检查强平、用保证金阶梯 → 直接报错；
    - 永续杠杆超过 `maxLever` → 直接报错；
    - 永续没有 `ct_val` → 直接报错。
    """
    rules = rules_for(inst)
    if not isinstance(leverage, Decimal) or not leverage.is_finite():
        raise ValueError("leverage 必须是有限 Decimal")

    if not rules.is_swap:
        if leverage != ONE:
            raise ValueError(
                f"{inst.inst_id} 是 OKX 现货，现货账户不支持杠杆；"
                "需要杠杆请改用永续合约（SWAP）"
            )
        if include_funding:
            raise ValueError(f"{inst.inst_id} 是现货，没有资金费率")
        if allow_liquidation:
            raise ValueError(f"{inst.inst_id} 是现货，不存在保证金强平")
        if use_position_tiers:
            raise ValueError(f"{inst.inst_id} 是现货，没有保证金阶梯")
        return rules

    if leverage < ONE:
        raise ValueError("leverage 必须至少为 1")
    if rules.max_leverage is not None and leverage > rules.max_leverage:
        raise ValueError(
            f"{inst.inst_id} 的 OKX 最大杠杆是 {rules.max_leverage}，"
            f"配置的 leverage={leverage} 超过上限"
        )
    return rules


def validate_size(inst: Instrument, size: Decimal) -> None:
    """按 OKX 的下单精度检查数量；现货是 base，永续是张。"""
    rules = rules_for(inst)
    if not isinstance(size, Decimal) or not size.is_finite() or size <= ZERO:
        raise ValueError("数量必须是正的有限 Decimal")
    if size < rules.min_size:
        raise ValueError(f"{inst.inst_id} 最小下单量是 {rules.min_size}")
    if rules.size_step > ZERO and size % rules.size_step != ZERO:
        raise ValueError(f"{inst.inst_id} 数量必须是 {rules.size_step} 的整数倍")


__all__ = ["MarketRules", "rules_for", "validate_options", "validate_size"]
