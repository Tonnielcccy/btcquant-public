-- 由成功绑定端口的行情服务刷新。界面停用的品种仍保留 collection_preference。
CREATE TABLE market.configured_instrument (inst_id text PRIMARY KEY);

-- HTTP 和 Python 直连共用同一份已收盘、允许回测的分钟数据。
CREATE VIEW market.backtest_candle_1m AS
SELECT c.* FROM market.saved_candle_1m c
-- 合并并去重一次，避免在每个月分区重复执行关联子查询。
LEFT JOIN (
    SELECT inst_id FROM market.configured_instrument
    UNION
    SELECT inst_id FROM market.collection_preference
) eligible USING (inst_id)
WHERE c.is_closed AND (c.source = 'download' OR eligible.inst_id IS NOT NULL);

-- 每个真实结算点到下一条记录（末条到本页查询上界）的已核验区间。
-- 独立存储，以便发现本地费率行丢失。旧版未记录分页边界，不能据此宣称完整。
CREATE TABLE market.funding_window (
    inst_id text NOT NULL,
    funding_ts timestamptz NOT NULL,
    checked_until timestamptz NOT NULL,
    PRIMARY KEY (inst_id, funding_ts),
    CHECK (checked_until > funding_ts)
);
