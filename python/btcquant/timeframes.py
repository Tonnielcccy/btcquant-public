"""UTC 周期边界；1m 为分钟，1M 为自然月。"""
from __future__ import annotations

from datetime import datetime, timedelta, timezone

UTC = timezone.utc
TIMEFRAME_MINUTES = {f"{n}m": n for n in range(1, 1441)}
TIMEFRAME_MINUTES.update({f"{n}{u}": n * 60 for n in range(1, 25) for u in ("h", "H")})
TIMEFRAME_MINUTES.update({"1d": 1440, "1D": 1440, "5d": 7200, "5D": 7200,
                          "1w": 10080, "1W": 10080, "1M": 43200, "1y": 525600, "1Y": 525600})


def timeframe_minutes(timeframe: str) -> int:
    """名义分钟数；月/年的准确长度请通过 shift_open 计算。"""
    try:
        return TIMEFRAME_MINUTES[timeframe]
    except (KeyError, TypeError) as exc:
        raise ValueError(f"不支持的周期 {timeframe!r}：支持分钟、小时、1D、5D、1W、1M、1Y") from exc


def calendar_kind(timeframe: str) -> str | None:
    if timeframe == "1M":
        return "month"
    return {"1w": "week", "1y": "year"}.get(timeframe.lower())


def period_start(at: datetime, timeframe: str) -> datetime:
    at = at.astimezone(UTC)
    kind = calendar_kind(timeframe)
    if kind:
        start = at.replace(hour=0, minute=0, second=0, microsecond=0)
        if kind == "week":
            return start - timedelta(days=start.weekday())
        if kind == "month":
            return start.replace(day=1)
        return start.replace(month=1, day=1)
    step = timeframe_minutes(timeframe) * 60
    return datetime.fromtimestamp(int(at.timestamp()) // step * step, UTC)


def shift_open(at: datetime, timeframe: str, count: int = 1) -> datetime:
    at = at.astimezone(UTC)
    kind = calendar_kind(timeframe)
    if kind in ("month", "year"):
        months = at.year * 12 + at.month - 1 + count * (12 if kind == "year" else 1)
        year, month = divmod(months, 12)
        return at.replace(year=year, month=month + 1)
    return at + timedelta(minutes=timeframe_minutes(timeframe) * count)


def period_steps(start: datetime, end: datetime, timeframe: str) -> int:
    start, end = start.astimezone(UTC), end.astimezone(UTC)
    kind = calendar_kind(timeframe)
    if kind == "month":
        return (end.year - start.year) * 12 + end.month - start.month
    if kind == "year":
        return end.year - start.year
    return int((end - start).total_seconds() // (timeframe_minutes(timeframe) * 60))


def periods_per_year(timeframe: str) -> float:
    return {"month": 12.0, "year": 1.0}.get(calendar_kind(timeframe), 365 * 1440 / timeframe_minutes(timeframe))


def can_aggregate(source: str, target: str) -> bool:
    a, b = timeframe_minutes(source), timeframe_minutes(target)
    sk, tk = calendar_kind(source), calendar_kind(target)
    if tk == "year" and sk == "month":
        return True
    if tk:
        return (sk == tk) or (sk is None and a <= 1440 and 1440 % a == 0)
    return sk is None and b % a == 0
