import datetime as dt
import os
from pathlib import Path

import psycopg


def database_settings():
    # 显式传入的 DSN 优先。默认使用与开发栈一致的 POSTGRES_* 设置。
    if os.environ.get("DATABASE_URL"):
        return {"conninfo": os.environ["DATABASE_URL"]}
    cfg = {}
    path = Path(__file__).resolve().parents[1] / "infra" / ".env"
    if path.is_file():
        for raw in path.read_text(encoding="utf-8-sig").splitlines():
            name, sep, value = raw.partition("=")
            if sep and name.strip().startswith("POSTGRES_"):
                cfg[name.strip()] = value.strip().strip("'\"")
    cfg.update({k: v for k, v in os.environ.items() if k.startswith("POSTGRES_")})
    if not cfg.get("POSTGRES_PASSWORD"):
        raise SystemExit("请先配置 infra/.env 或设置 DATABASE_URL")
    return {
        "host": "127.0.0.1",
        "port": int(cfg.get("POSTGRES_PORT", "5432")),
        "user": cfg.get("POSTGRES_USER", "btcquant"),
        "dbname": cfg.get("POSTGRES_DB", "btcquant"),
        "password": cfg["POSTGRES_PASSWORD"],
    }


with psycopg.connect(**database_settings(), connect_timeout=10) as conn, conn.cursor() as cur:
    cur.execute("select version()")
    print("server:", cur.fetchone()[0].split(",")[0])
    cur.execute("select count(*) from pg_class c join pg_namespace n on n.oid=c.relnamespace "
                "where n.nspname='market' and c.relkind='r' and c.relname like 'candle_1m_2%'")
    print("1m 分区数:", cur.fetchone()[0])
    # 端到端写读，用 Decimal 走 numeric 路径
    from decimal import Decimal as D
    cur.execute("""insert into market.instrument
        (inst_id, inst_type, base_ccy, quote_ccy, settle_ccy, ct_val, lot_sz, min_sz, tick_sz, trade_status)
        values ('BTC-USDT','SPOT','BTC','USDT',null,null,0.00001,0.00001,0.1,'live')
        on conflict (inst_id) do nothing""")
    cur.execute("""insert into market.candle_1m (inst_id, ts, open,high,low,close,vol,is_closed,source)
        values ('BTC-USDT', %s, %s,%s,%s,%s,%s,true,'rest')
        on conflict (inst_id,ts) do update set close=excluded.close""",
        (dt.datetime(2026,11,10,0,0,tzinfo=dt.timezone.utc), D("68000.1"), D("68123.5"), D("67950.0"), D("68100.05"), D("12.34567")))
    cur.execute("select tableoid::regclass::text, ts, close, vol from market.candle_1m where inst_id='BTC-USDT' and ts=%s", (dt.datetime(2026,11,10,0,0,tzinfo=dt.timezone.utc),))
    print("row:", cur.fetchone())
    conn.rollback()          # 不留下测试数据
    print("rolled back, db clean")
