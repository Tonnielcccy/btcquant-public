CREATE TABLE IF NOT EXISTS market.mark_candle_1m (
    inst_id text NOT NULL REFERENCES market.instrument(inst_id),
    ts timestamptz NOT NULL,
    open numeric NOT NULL CHECK (open > 0),
    high numeric NOT NULL CHECK (high >= open AND high >= close),
    low numeric NOT NULL CHECK (low > 0 AND low <= open AND low <= close),
    close numeric NOT NULL CHECK (close > 0),
    is_closed boolean NOT NULL,
    source text NOT NULL DEFAULT 'okx_history_mark',
    synced_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (inst_id, ts),
    CHECK (extract(epoch FROM ts)::bigint % 60 = 0)
);
