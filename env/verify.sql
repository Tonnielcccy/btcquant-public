\pset pager off
SELECT inst_id,
       count(*)                                   AS bars,
       count(*) FILTER (WHERE is_closed)          AS closed,
       min(ts)                                    AS first_ts,
       max(ts)                                    AS last_ts,
       string_agg(DISTINCT source, ',' ORDER BY source) AS sources
FROM market.candle_1m
GROUP BY inst_id
ORDER BY inst_id;

SELECT ts, open, high, low, close, vol, is_closed, source
FROM market.candle_1m
WHERE inst_id = 'BTC-USDT-SWAP'
ORDER BY ts DESC
LIMIT 5;

SELECT inst_id, inst_type, ct_val, lot_sz, tick_sz, max_lever, trade_status
FROM market.instrument
ORDER BY inst_id;

SELECT kind, count(*) AS gaps, coalesce(sum(missing_bars),0) AS missing_bars
FROM market.data_gap
GROUP BY kind;
