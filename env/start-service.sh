#!/bin/bash
set -eu
exec "$CARGO_TARGET_DIR/release/btcq-server" > "$BTCQ_DATA_DIR/logs/system/server.log" 2>&1
