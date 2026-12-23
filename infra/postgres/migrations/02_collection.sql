-- Only explicit changes override INSTRUMENTS. Stopping never deletes stored history.
CREATE TABLE market.collection_preference (
    inst_id text PRIMARY KEY,
    enabled boolean NOT NULL,
    ws_since timestamptz
);

-- Older clients persisted some temporary WebSocket quotes. They must not become
-- backtest data when a previously untracked instrument is first enabled.
CREATE VIEW market.saved_candle_1m AS
SELECT c.* FROM market.candle_1m c
LEFT JOIN market.collection_preference p USING (inst_id)
WHERE c.source <> 'ws' OR p.ws_since IS NULL OR c.ingested_at >= p.ws_since;
