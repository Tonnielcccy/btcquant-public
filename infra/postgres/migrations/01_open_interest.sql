-- 持仓量快照（永续专用）
--
-- 为什么单独建表而不是塞进 candle_1m：
--   * 持仓量不是 K 线属性，时间粒度也不同（30s 轮询 vs 1m 收盘）；
--   * 回测要看"持仓量变化率"这个因子，必须能独立查一段历史；
--   * 现货没有这个字段，混进 candle 表会出现大量 NULL 行。
--
-- 两个量都存：oi 是张数（配合 ctVal 算名义价值），oi_ccy 是折算后的币数
-- （可以直接和成交量对比，看持仓/成交比）。

CREATE TABLE IF NOT EXISTS market.open_interest (
    inst_id  text          NOT NULL,
    ts       timestamptz   NOT NULL,
    oi       numeric(24,8) NOT NULL,
    oi_ccy   numeric(24,8) NOT NULL,
    PRIMARY KEY (inst_id, ts)
);

-- 查最近一次快照、查一段历史，都是 (inst_id, ts DESC) 的形状
CREATE INDEX IF NOT EXISTS idx_open_interest_inst_ts
    ON market.open_interest (inst_id, ts DESC);
