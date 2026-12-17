"""HTTP 客户端：分页、重试、公开接口与错误语义。"""

import json
import threading
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

import pytest

from btcquant import ApiClient, ApiError, HttpDataClient

ROWS = [
    {
        "ts": 1_000 + 60 * i,
        "o": "100",
        "h": "101",
        "l": "99",
        "c": "100",
        "v": "10",
        "closed": True,
    }
    for i in range(10)
]


@pytest.fixture
def server():
    calls = {"instruments": 0}

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            parsed = urlparse(self.path)
            query = parse_qs(parsed.query)
            status = 200
            if parsed.path == "/api/health":
                payload = {"ok": True, "db": True, "live_clients": 0, "now": 1_700_000_000}
            elif parsed.path == "/api/candles":
                cursor = int(query.get("end", [10**18])[0])
                limit = int(query["limit"][0])
                payload = {"bars": [row for row in ROWS if row["ts"] < cursor][-limit:]}
                calls["last_candle_query"] = query
                if query.get("inst") == ["ETH-USDT"]:
                    payload["collected"] = False
                    if query.get("require_collected") == ["true"]:
                        status, payload = 400, {"error": "ETH-USDT 当前仅提供临时行情，暂不支持回测"}
            elif parsed.path == "/api/instruments":
                calls["instruments"] += 1
                payload = [
                    {
                        "inst_id": "BTC-USDT-SWAP",
                        "inst_type": "SWAP",
                        "ct_val": "0.01",
                        "lot_sz": "0.01",
                        "min_sz": "0.01",
                        "tick_sz": "0.1",
                        "max_lever": "100",
                    }
                ]
            elif parsed.path == "/api/funding":
                payload = [{"ts": 1_500, "rate": "0.0000123"}]
            elif parsed.path == "/api/position-tiers":
                payload = [{"min_sz": "0", "max_sz": None, "mmr": "0.004"}]
            elif parsed.path == "/api/ticker":
                payload = {"inst": query.get("inst", [""])[0], "last": "100"}
            elif parsed.path == "/api/status":
                payload = {
                    "server": {"ok": True, "uptime_secs": 10, "now": 1_700_000_000},
                    "db": {"ok": True, "latency_ms": 1},
                    "okx": {"ws_connected": True},
                    "live_clients": 0,
                    "instruments": [{"inst": "BTC-USDT", "gaps_open": 0}],
                }
            elif parsed.path == "/api/coverage":
                payload = {
                    "inst": query.get("inst", [""])[0],
                    "tf": query.get("tf", ["1m"])[0],
                    "bars": 10,
                    "missing": 0,
                    "gaps": [],
                }
            elif parsed.path == "/api/derivs":
                payload = {"inst": query.get("inst", [""])[0], "oi": "100", "funding_rate": "0.0001"}
            else:
                status, payload = 404, {"error": "not found"}
            body = json.dumps(payload).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{httpd.server_port}", calls
    finally:
        httpd.shutdown()
        httpd.server_close()
        thread.join(timeout=3)


def test_server_time_and_is_up(server):
    base, _ = server
    client = ApiClient(base, retries=0)
    assert client.is_up()
    assert client.server_time() == 1_700_000_000
    assert client.health()["db"] is True


def test_is_up_is_false_when_service_is_down():
    # 端口 9（discard）在本机通常没有监听；短超时 + 不重试，失败要快
    client = ApiClient("http://127.0.0.1:9", timeout=0.3, retries=0)
    assert client.is_up() is False


def test_iter_candles_pages_backwards_without_duplicates(server):
    base, _ = server
    rows = list(ApiClient(base, retries=0).iter_candles("BTC-USDT", limit=3, max_bars=5))
    assert [row["ts"] for row in rows] == [1420, 1480, 1540, 1240, 1300]
    assert len({row["ts"] for row in rows}) == 5


def test_iter_candles_rejects_bad_bounds(server):
    base, _ = server
    with pytest.raises(ValueError):
        list(ApiClient(base).iter_candles("BTC-USDT", max_bars=0))
    with pytest.raises(ValueError):
        ApiClient(base).candles("BTC-USDT", limit=0)


def test_iter_candles_continues_when_temporary_page_is_shorter_than_requested(monkeypatch):
    api = ApiClient()
    calls = []

    def short_page(inst, tf, limit, end):
        calls.append(end)
        return [row for row in ROWS[:4] if end is None or row["ts"] < end][-2:]

    monkeypatch.setattr(api, "candles", short_page)
    got = list(api.iter_candles("ETH-USDT", limit=500))
    assert {row["ts"] for row in got} == {row["ts"] for row in ROWS[:4]}
    assert len(got) == 4 and len(calls) == 3


def test_funding_and_position_tiers_are_public(server):
    base, _ = server
    client = ApiClient(base, retries=0)
    assert client.funding("BTC-USDT-SWAP")[0]["rate"] == "0.0000123"
    assert client.position_tiers("BTC-USDT-SWAP")[0]["mmr"] == "0.004"
    assert client.ticker("BTC-USDT")["last"] == "100"


def test_status_coverage_and_derivs(server):
    base, _ = server
    client = ApiClient(base, retries=0)
    status = client.status()
    assert status["server"]["ok"] is True
    assert status["instruments"][0]["gaps_open"] == 0
    coverage = client.coverage("BTC-USDT", tf="5m")
    assert coverage["tf"] == "5m" and coverage["bars"] == 10
    assert client.derivs("BTC-USDT-SWAP")["oi"] == "100"

    data = HttpDataClient(base)
    assert data.status()["server"]["ok"] is True
    assert data.coverage("BTC-USDT")["bars"] == 10
    assert data.derivs("BTC-USDT-SWAP")["oi"] == "100"


def test_http_data_client_caches_instruments_and_exposes_service(server):
    base, calls = server
    data = HttpDataClient(base)
    assert data.health()["ok"] is True
    assert data.check()["instruments"] == 1
    assert data.instrument("BTC-USDT-SWAP").ct_val is not None
    assert data.candles("BTC-USDT", limit=2)[-1]["ts"] == ROWS[-1]["ts"]
    assert data.ticker("BTC-USDT")["last"] == "100"
    first = calls["instruments"]
    data.instrument("BTC-USDT-SWAP")
    assert calls["instruments"] == first, "品种参数应当缓存"
    data.refresh_instruments()
    assert calls["instruments"] == first + 1


def test_missing_instrument_is_an_api_error(server):
    base, _ = server
    with pytest.raises(ApiError, match="没有产品"):
        HttpDataClient(base).instrument("ETH-USDT")


def test_temporary_quotes_remain_viewable_but_http_backtests_are_rejected(server):
    base, calls = server
    data = HttpDataClient(base, retries=0)
    assert data.candles("ETH-USDT", limit=2), "临时行情仍然可用于查看"
    assert "require_collected" not in calls["last_candle_query"]
    with pytest.raises(ApiError, match="临时行情.*暂不支持回测"):
        data.bars("ETH-USDT", datetime.fromtimestamp(1000, timezone.utc),
                  datetime.fromtimestamp(1600, timezone.utc))
    assert calls["last_candle_query"]["require_collected"] == ["true"]


def test_backtest_client_rejects_temporary_source_metadata_from_older_services(monkeypatch):
    api = ApiClient()
    monkeypatch.setattr(api, "_get", lambda *args, **kwargs: {"collected": False, "bars": ROWS})
    with pytest.raises(ApiError, match="暂不支持回测"):
        api.candles("ETH-USDT", require_collected=True)
    assert api.candles("ETH-USDT") == ROWS


def test_connection_failure_mentions_how_to_start(server):
    client = ApiClient("http://127.0.0.1:9", timeout=0.3, retries=0)
    with pytest.raises(ApiError, match="quant.ps1"):
        client.health()
