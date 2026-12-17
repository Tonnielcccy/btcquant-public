-- =====================================================================
-- BTCQuant 初始 schema (PostgreSQL 17)
-- 设计取向：单用户、BTC 单品种，1m K 线直接进 PostgreSQL 分区表，
--           不再为 Parquet 单独造一套文件管理子系统。
--           数据量测算见 infra/README.md。
-- 幂等：所有对象 IF NOT EXISTS / DO 块，可重复执行。
-- =====================================================================

SET TIME ZONE 'UTC';

CREATE SCHEMA IF NOT EXISTS market;   -- 行情与数据资产
CREATE SCHEMA IF NOT EXISTS trading;  -- 账户、策略、订单、成交、风控
CREATE SCHEMA IF NOT EXISTS audit;    -- 审计

-- ---------------------------------------------------------------------
-- market.instrument：产品属性，必须来自 /api/v5/public/instruments 动态同步
-- 禁止在业务代码里写死 ct_val / lot_sz / tick_sz
-- ---------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS market.instrument (
    inst_id        text PRIMARY KEY,                          -- BTC-USDT / BTC-USDT-SWAP
    inst_type      text NOT NULL CHECK (inst_type IN ('SPOT','SWAP','FUTURES')),
    base_ccy       text NOT NULL,
    quote_ccy      text NOT NULL,
    settle_ccy     text,
    ct_val         numeric(38,18),                            -- 合约面值，SPOT 为 NULL
    lot_sz         numeric(38,18) NOT NULL,                   -- 下单数量步长
    min_sz         numeric(38,18) NOT NULL,                   -- 最小下单数量(张或币)
    tick_sz        numeric(38,18) NOT NULL,                   -- 价格最小变动
    max_lever      numeric(10,4),
    ct_type        text,
    trade_status   text NOT NULL DEFAULT 'unknown',           -- live/suspend/...
    listed_at      timestamptz,
    raw            jsonb NOT NULL DEFAULT '{}'::jsonb,        -- 原始响应，留证
    synced_at      timestamptz NOT NULL DEFAULT now()
);

-- 产品属性会变（如最小下单量调整），保留变更历史，便于复现历史回测
CREATE TABLE IF NOT EXISTS market.instrument_history (
    LIKE market.instrument INCLUDING DEFAULTS,
    valid_from timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (inst_id, valid_from)
);

-- ---------------------------------------------------------------------
-- market.candle_1m：1m K 线主存储，按月 RANGE 分区
-- 为什么放 PG 而不是 Parquet：见 README 的数据量测算。
-- 高周期（5m/15m/1H/4H/1D）一律由 1m 聚合，不单独存储，避免多份数据漂移。
-- ---------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS market.candle_1m (
    inst_id  text        NOT NULL REFERENCES market.instrument(inst_id),
    ts       timestamptz NOT NULL,              -- K 线开盘时间(UTC)，OKX 返回的 ts
    open     numeric(38,18) NOT NULL,
    high     numeric(38,18) NOT NULL,
    low      numeric(38,18) NOT NULL,
    close    numeric(38,18) NOT NULL,
    vol      numeric(38,18) NOT NULL,           -- 成交量，SWAP 单位为张
    vol_ccy  numeric(38,18),                    -- 成交额(计价币)
    vol_quote numeric(38,18),
    trades   integer,
    is_closed boolean NOT NULL DEFAULT true,    -- false = 尚未收盘的活跃 K 线
    source   text NOT NULL DEFAULT 'ws',        -- ws / rest / rest_repair
    ingested_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (inst_id, ts)
) PARTITION BY RANGE (ts);

CREATE INDEX IF NOT EXISTS candle_1m_ts_brin ON market.candle_1m USING brin (ts);

-- 建立某月的分区；幂等
CREATE OR REPLACE FUNCTION market.ensure_candle_partition(p_month date)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE
    v_start date := date_trunc('month', p_month)::date;
    v_end   date := (date_trunc('month', p_month) + interval '1 month')::date;
    v_name  text := format('candle_1m_%s', to_char(v_start, 'YYYYMM'));
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_class c
                   JOIN pg_namespace n ON n.oid = c.relnamespace
                   WHERE n.nspname = 'market' AND c.relname = v_name) THEN
        EXECUTE format(
            'CREATE TABLE market.%I PARTITION OF market.candle_1m FOR VALUES FROM (%L) TO (%L)',
            v_name, v_start, v_end);
    END IF;
END;
$$;

-- 预建 2017-01 起的全部分区（OKX BTC 行情起点），并顺延到 12 个月后。
-- 注意：没有 DEFAULT 分区，插入超出范围会报错 —— 这是有意的，
-- 逼你显式建分区。生产环境建议让 market-svc 启动时调用
-- market.ensure_candle_partition() 保证未来 3 个月的分区存在。
DO $$
DECLARE m date := '2017-01-01';
BEGIN
    WHILE m <= (date_trunc('month', now()) + interval '12 months')::date LOOP
        PERFORM market.ensure_candle_partition(m);
        m := (m + interval '1 month')::date;
    END LOOP;
END;
$$;

-- ---------------------------------------------------------------------
-- market.data_gap：缺口/异常登记，回测前必须为空或已确认忽略
-- 重复、乱序、缺口、未收盘，都在这一张表里闭环
-- ---------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS market.data_gap (
    id          bigserial PRIMARY KEY,
    inst_id     text NOT NULL,
    timeframe   text NOT NULL,
    gap_start   timestamptz NOT NULL,
    gap_end     timestamptz NOT NULL,
    missing_bars integer,
    kind        text NOT NULL CHECK (kind IN ('missing','duplicate','out_of_order','stale','unclosed')),
    detected_at timestamptz NOT NULL DEFAULT now(),
    repaired_at timestamptz,
    repaired_by text,
    note        text,
    UNIQUE (inst_id, timeframe, gap_start, gap_end, kind)
);

-- ---------------------------------------------------------------------
-- market.dataset：数据资产清单(版本、覆盖范围、校验值)
-- Parquet 导出文件也在这里登记，作为"归档/共享"通道，而非主存储
-- ---------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS market.dataset (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    inst_id      text NOT NULL,
    timeframe    text NOT NULL,
    kind         text NOT NULL,                    -- candle / trade / funding / mark / index / oi
    range_start  timestamptz NOT NULL,
    range_end    timestamptz NOT NULL,
    row_count    bigint,
    data_version text NOT NULL DEFAULT 'v1',
    checksum     text,                             -- 例如 sha256 of sorted rows
    storage_uri  text,                             -- parquet 路径(可选)
    status       text NOT NULL DEFAULT 'ready' CHECK (status IN ('building','ready','invalid','superseded')),
    created_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (inst_id, timeframe, kind, range_start, range_end, data_version)
);

-- 资金费率 (永续，8h 一次结算，但必须按接口动态取周期)
CREATE TABLE IF NOT EXISTS market.funding_rate (
    inst_id     text NOT NULL,
    funding_ts  timestamptz NOT NULL,
    funding_rate numeric(20,12) NOT NULL,
    realized_rate numeric(20,12),
    next_funding_ts timestamptz,
    PRIMARY KEY (inst_id, funding_ts)
);

-- 标记价格 / 指数价格 日线快照足够回测使用，1m 级别按需再加
CREATE TABLE IF NOT EXISTS market.mark_index_daily (
    inst_id   text NOT NULL,
    ts        timestamptz NOT NULL,
    mark_open numeric(38,18), mark_high numeric(38,18),
    mark_low  numeric(38,18), mark_close numeric(38,18),
    idx_open  numeric(38,18), idx_high  numeric(38,18),
    idx_low   numeric(38,18), idx_close numeric(38,18),
    PRIMARY KEY (inst_id, ts)
);

-- 维持保证金阶梯快照：强平模拟必须依赖它，且它会被交易所调整
CREATE TABLE IF NOT EXISTS market.position_tier (
    inst_id      text NOT NULL,
    tier         int  NOT NULL,
    min_sz       numeric(38,18) NOT NULL,
    max_sz       numeric(38,18),
    mmr          numeric(10,6) NOT NULL,          -- 维持保证金率
    imr          numeric(10,6) NOT NULL,
    max_lever    numeric(10,4),
    synced_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (inst_id, tier, synced_at)
);

-- ---------------------------------------------------------------------
-- trading.*：账户/策略/订单。注意：没有任何 API 密钥字段。
-- 密钥走 Windows 凭据管理(DPAPI) 或服务器 KMS，不进数据库、不进日志。
-- ---------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS trading.account (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    label       text NOT NULL UNIQUE,
    exchange    text NOT NULL DEFAULT 'okx',
    env         text NOT NULL CHECK (env IN ('demo','live')),
    acct_mode   text,                              -- 单币种/跨币种/组合保证金
    pos_mode    text CHECK (pos_mode IN ('net','long_short')),
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS trading.strategy (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name        text NOT NULL,
    version     text NOT NULL,
    entrypoint  text NOT NULL,                     -- module:Class
    code_sha256 text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (name, version)
);

CREATE TABLE IF NOT EXISTS trading.strategy_session (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    strategy_id  uuid NOT NULL REFERENCES trading.strategy(id),
    account_id   uuid REFERENCES trading.account(id),
    mode         text NOT NULL CHECK (mode IN ('backtest','paper','live')),
    status       text NOT NULL DEFAULT 'starting'
                 CHECK (status IN ('starting','running','stopping','stopped','crashed')),
    params       jsonb NOT NULL DEFAULT '{}'::jsonb,
    data_version text,
    started_at   timestamptz NOT NULL DEFAULT now(),
    stopped_at   timestamptz,
    last_heartbeat timestamptz
);

-- 交易意图：本地策略唯一能提交的东西。幂等键在这里，且必须能压进 OKX clOrdId(≤32)
CREATE TABLE IF NOT EXISTS trading.order_intent (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id   uuid NOT NULL REFERENCES trading.strategy_session(id),
    idem_key     text NOT NULL,
    cl_ord_id    text,                             -- 映射后的交易所客户端单号
    inst_id      text NOT NULL REFERENCES market.instrument(inst_id),
    side         text NOT NULL CHECK (side IN ('buy','sell')),
    pos_side     text CHECK (pos_side IN ('long','short','net')),
    ord_type     text NOT NULL CHECK (ord_type IN ('market','limit','post_only','fok','ioc')),
    px           numeric(38,18),
    sz           numeric(38,18) NOT NULL,
    sz_unit      text NOT NULL DEFAULT 'contract' CHECK (sz_unit IN ('contract','base','quote')),
    reduce_only  boolean NOT NULL DEFAULT false,
    tif          text,
    status       text NOT NULL DEFAULT 'pending'
                 CHECK (status IN ('pending','accepted','rejected','expired','canceled')),
    reject_reason text,
    created_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (session_id, idem_key)
);

-- 交易所侧订单：状态机以交易所为权威
CREATE TABLE IF NOT EXISTS trading.order (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    intent_id       uuid NOT NULL UNIQUE REFERENCES trading.order_intent(id),
    exchange        text NOT NULL DEFAULT 'okx',
    exchange_ord_id text,
    cl_ord_id       text UNIQUE,
    state           text NOT NULL DEFAULT 'live'
                    CHECK (state IN ('live','partially_filled','filled','canceled','mmp_canceled','failed')),
    filled_sz       numeric(38,18) NOT NULL DEFAULT 0,
    avg_px          numeric(38,18),
    fee             numeric(38,18) NOT NULL DEFAULT 0,
    fee_ccy         text,
    updated_at      timestamptz NOT NULL DEFAULT now(),
    raw             jsonb
);

CREATE TABLE IF NOT EXISTS trading.fill (
    id              bigserial PRIMARY KEY,
    order_id        uuid NOT NULL REFERENCES trading.order(id),
    exchange_trade_id text NOT NULL,
    px              numeric(38,18) NOT NULL,
    sz              numeric(38,18) NOT NULL,
    fee             numeric(38,18) NOT NULL DEFAULT 0,
    fee_ccy         text,
    liquidity       text CHECK (liquidity IN ('maker','taker')),
    ts              timestamptz NOT NULL,
    UNIQUE (order_id, exchange_trade_id)
);

-- 风控裁决留痕：每一次拦截/放行都要有记录，事后必须能复盘
CREATE TABLE IF NOT EXISTS trading.risk_event (
    id          bigserial PRIMARY KEY,
    session_id  uuid REFERENCES trading.strategy_session(id),
    intent_id   uuid REFERENCES trading.order_intent(id),
    rule        text NOT NULL,
    decision    text NOT NULL CHECK (decision IN ('allow','deny','throttle','flatten')),
    detail      jsonb NOT NULL DEFAULT '{}'::jsonb,
    ts          timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS risk_event_ts_idx ON trading.risk_event (ts DESC);

-- ---------------------------------------------------------------------
-- audit.event：人工操作 / 状态变更 / 故障
-- ---------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS audit.event (
    id        bigserial PRIMARY KEY,
    actor     text NOT NULL,           -- user / system / strategy:<id>
    action    text NOT NULL,
    subject   text,
    payload   jsonb NOT NULL DEFAULT '{}'::jsonb,
    ts        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS audit_ts_idx ON audit.event (ts DESC);

-- ---------------------------------------------------------------------
-- 便捷视图：策略盈亏归因(按 session)
-- ---------------------------------------------------------------------
CREATE OR REPLACE VIEW trading.session_pnl AS
SELECT
    s.id AS session_id,
    s.mode,
    st.name AS strategy,
    count(DISTINCT o.id)                AS orders,
    count(f.id)                         AS fills,
    coalesce(sum(CASE WHEN f.fee_ccy = 'USDT' THEN f.fee END), 0) AS fee_usdt
FROM trading.strategy_session s
JOIN trading.strategy st ON st.id = s.strategy_id
LEFT JOIN trading.order_intent i ON i.session_id = s.id
LEFT JOIN trading.order o ON o.intent_id = i.id
LEFT JOIN trading.fill f ON f.order_id = o.id
GROUP BY s.id, s.mode, st.name;

-- 持仓量快照 (永续专用；见 migrations/01_open_interest.sql)
CREATE TABLE IF NOT EXISTS market.open_interest (
    inst_id  text          NOT NULL,
    ts       timestamptz   NOT NULL,
    oi       numeric(24,8) NOT NULL,
    oi_ccy   numeric(24,8) NOT NULL,
    PRIMARY KEY (inst_id, ts)
);
CREATE INDEX IF NOT EXISTS idx_open_interest_inst_ts
    ON market.open_interest (inst_id, ts DESC);
