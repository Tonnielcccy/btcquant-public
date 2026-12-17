"""隔离 PostgreSQL + 本地假交易所的进程级验收，不使用交易账户。"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import socket
import struct
import subprocess
import sys
import threading
import time
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse
from uuid import uuid4

import psycopg
from psycopg import sql


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def request(base, path, body=None):
    from urllib.request import ProxyHandler, Request, build_opener
    req = Request(base + path, data=None if body is None else json.dumps(body).encode(),
                  headers={"Content-Type": "application/json"})
    with build_opener(ProxyHandler({})).open(req, timeout=3) as response:
        return json.load(response)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", required=True, type=Path)
    parser.add_argument("--desktop", type=Path)
    parser.add_argument("--python", type=Path, default=Path(sys.executable))
    parser.add_argument("--artifacts", required=True, type=Path)
    args = parser.parse_args()
    admin_url = os.environ["BTCQ_TEST_DATABASE_URL"]
    artifacts = args.artifacts.resolve()
    artifacts.mkdir(parents=True, exist_ok=False)
    name = "btcq_test_process_" + uuid4().hex
    assert name.startswith("btcq_test_process_")
    with psycopg.connect(admin_url, autocommit=True) as admin:
        admin.execute(sql.SQL("CREATE DATABASE {}").format(sql.Identifier(name)))
    connection = psycopg.conninfo.conninfo_to_dict(admin_url)
    connection["dbname"] = name
    url = urlparse(admin_url)._replace(path="/" + name).geturl()
    gate = threading.Event()
    history_gate = threading.Event()
    base_time = int(time.time()) // 300 * 300 - 600

    class Exchange(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def frame(self):
            header = self.rfile.read(2)
            if len(header) != 2:
                return None
            length = header[1] & 127
            if length == 126:
                length = struct.unpack("!H", self.rfile.read(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self.rfile.read(8))[0]
            mask = self.rfile.read(4) if header[1] & 128 else None
            data = self.rfile.read(length)
            return bytes(b ^ mask[i % 4] for i, b in enumerate(data)) if mask else data

        def send_frame(self, value):
            data = json.dumps(value).encode()
            prefix = bytes([0x81, len(data)]) if len(data) < 126 else b"\x81\x7e" + struct.pack("!H", len(data))
            self.wfile.write(prefix + data)
            self.wfile.flush()

        def do_GET(self):
            if self.headers.get("Upgrade", "").lower() == "websocket":
                key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
                self.send_response(101)
                self.send_header("Upgrade", "websocket")
                self.send_header("Connection", "Upgrade")
                self.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
                self.end_headers()
                try:
                    frame = self.frame()
                    while frame == b"ping":
                        frame = self.frame()
                    subscription = json.loads(frame)
                    for arg in subscription["args"]:
                        self.send_frame({"event": "subscribe", "arg": arg})
                    if not gate.wait(25):
                        return
                    for n in range(10):
                        row = [str((base_time + n * 60) * 1000), str(100+n), str(102+n),
                               str(99+n), str(101+n), "1000", "1000", "100000", "1"]
                        self.send_frame({"arg": {"channel": "candle1m", "instId": "TEST-USDT"}, "data": [row]})
                    while self.frame() is not None:
                        pass
                except (OSError, ValueError, TypeError):
                    pass
                return
            parsed = urlparse(self.path)
            if parsed.path == "/api/v5/market/history-candles":
                history_gate.wait(20)
            if parsed.path == "/api/v5/public/time":
                data = [{"ts": str(int(time.time() * 1000))}]
            elif parsed.path == "/api/v5/public/instruments" and parse_qs(parsed.query).get("instType") == ["SPOT"]:
                data = [{"instId": "TEST-USDT", "instType": "SPOT", "baseCcy": "TEST", "quoteCcy": "USDT",
                         "settleCcy": "", "ctVal": "", "lotSz": "0.00001", "minSz": "0.00001",
                         "tickSz": "0.01", "lever": "", "ctType": "", "state": "live", "listTime": "0"}]
            else:
                data = []
            payload = json.dumps({"code": "0", "msg": "", "data": data}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            try:
                self.wfile.write(payload)
            except ConnectionError:
                # 停服测试会主动取消仍在等待的回补请求。
                self.close_connection = True

    exchange = ThreadingHTTPServer(("127.0.0.1", 0), Exchange)
    exchange.daemon_threads = True
    threading.Thread(target=exchange.serve_forever, daemon=True).start()
    api_port = free_port()
    base = f"http://127.0.0.1:{api_port}"
    upstream = f"127.0.0.1:{exchange.server_port}"
    stop_file = artifacts / "stop.request"
    root = Path(__file__).resolve().parents[1]
    env = {**os.environ, "DATABASE_URL": url, "API_BIND": f"127.0.0.1:{api_port}",
           "OKX_REST_BASE": "http://" + upstream, "OKX_CLOCK_REST_BASE": "http://" + upstream,
           "OKX_WS_BUSINESS": "ws://" + upstream + "/business", "OKX_WS_PUBLIC": "ws://" + upstream + "/public",
           "INSTRUMENTS": "TEST-USDT", "BACKFILL_DAYS": "0", "FUNDING_DAYS": "0", "FLUSH_INTERVAL_MS": "60000",
           "WS_PROXY": "", "HTTPS_PROXY": "", "HTTP_PROXY": "", "ALL_PROXY": "",
           "https_proxy": "", "http_proxy": "", "all_proxy": "",
           "BTCQ_DATA_DIR": str(artifacts / "data"), "BTCQ_STOP_FILE": str(stop_file),
           "PYTHONPATH": str(root / "python"), "PYTHONUTF8": "1", "PYTHONDONTWRITEBYTECODE": "1"}
    process = None
    logs = []

    def start(index):
        log = (artifacts / f"server-{index}.log").open("wb")
        logs.append(log)
        proc = subprocess.Popen([str(args.server.resolve())], cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT)
        for _ in range(150):
            if proc.poll() is not None:
                raise RuntimeError(f"服务启动失败，查看 {log.name}")
            try:
                if request(base, "/api/health")["ok"]:
                    return proc
            except OSError:
                pass
            time.sleep(.2)
        proc.kill()
        proc.wait()
        raise TimeoutError("测试服务启动超时")

    def stop(proc):
        if os.name == "nt":
            stop_file.write_text("stop")
        else:
            proc.terminate()  # 验证 Linux SIGTERM。
        assert proc.wait(timeout=50) == 0, "服务未正常确认最终落库"

    try:
        process = start(1)
        assert request(base, "/api/status")["history"]["TEST-USDT"] == "preparing"
        assert request(base, "/api/candles?inst=TEST-USDT&tf=1m")["bars"] == []
        from urllib.error import HTTPError
        try:
            request(base, "/api/candles?inst=TEST-USDT&tf=1m&require_collected=true")
        except HTTPError as error:
            assert error.code == 503
        else:
            raise AssertionError("历史尚在同步时不应允许回测")
        gate.set()
        for _ in range(100):
            status = request(base, "/api/status")
            if status["okx"]["bars_received"] == 10:
                break
            time.sleep(.05)
        assert status["okx"]["bars_received"] == 10
        assert status["history"]["TEST-USDT"] == "preparing"
        assert status["okx"]["pending_bars"] == 10
        assert status["okx"]["bars_written"] == 0
        config = {"inst": "TEST-USDT", "capital": "10000", "fee_bps": "5",
                  "latency_ms": 50, "max_age_ms": 1000, "execution": "local"}
        session = request(base, "/api/paper/sessions", config)
        assert session["archive"]["processed"] == session["archive"]["persisted"] == 1
        path = "/api/paper/sessions/" + session["id"]
        assert request(base, path + "/stop", {})["ok"]
        ended = request(base, path)
        assert not ended["running"]
        assert ended["archive"]["processed"] == ended["archive"]["persisted"] > 1
        active = request(base, "/api/paper/sessions", config)
        stop(process)
        assert "最终落库已确认" in (artifacts / "server-1.log").read_text(encoding="utf-8")
        with psycopg.connect(**connection) as db:
            assert db.execute("SELECT count(*) FROM market.candle_1m").fetchone()[0] == 10
        gate.clear()
        history_gate.set()
        process = start(2)
        for _ in range(100):
            if request(base, "/api/status")["history"]["TEST-USDT"] == "ready":
                break
            time.sleep(.1)
        else:
            raise AssertionError("重启后测试品种的历史同步未完成")
        restored = request(base, "/api/paper/sessions/" + active["id"] + "/ledger")
        assert not restored["running"] and not restored["recovery_warning"]
        assert restored["archive"]["processed"] == restored["archive"]["persisted"] > 1
        response = request(base, "/api/candles?inst=TEST-USDT&tf=5m&limit=10&require_collected=true")
        assert len(response["bars"]) == 2 and all(row["closed"] for row in response["bars"])
        source = artifacts / "strategy" / "main.py"
        source.parent.mkdir()
        source.write_text(f'''from datetime import datetime, timezone
from btcquant import backtest, save_backtest, HttpDataClient
def strategy(ctx, bar):
    n = ctx.state.get("n", 0)
    ctx.state["n"] = n+1
    if n == 0: ctx.buy(1)
    if n == 6: ctx.close()
if __name__ == "__main__":
    result = backtest("TEST-USDT", datetime.fromtimestamp({base_time}, timezone.utc),
                      datetime.fromtimestamp({base_time+600}, timezone.utc), strategy,
                      data=HttpDataClient({base!r}), timeframe="1m", execution_mode="minute")
    save_backtest(result, strategy_name="进程验收")
''', encoding="utf-8")
        if args.desktop:
            command = [str(args.desktop.resolve()), "--run-script", str(source)]
        else:
            command = [str(args.python.resolve()), "-s", "-m", "btcquant.desktop_runner", str(source), str(artifacts / "report")]
            env["BTCQUANT_REPORT_DIR"] = str(artifacts / "report")
            # 非桌面入口补上与桌面相同的冻结工作区。
            workspace = artifacts / "report/workspace"
            workspace.mkdir(parents=True)
            import shutil
            shutil.copyfile(source, workspace / "main.py")
            (workspace.parent / "run.json").write_text('{"entry":"main.py"}')
            command[-2] = str(workspace / "main.py")
        completed = subprocess.run(command, cwd=root, env=env, capture_output=True, timeout=60, check=False)
        (artifacts / "backtest.stdout.log").write_bytes(completed.stdout)
        (artifacts / "backtest.stderr.log").write_bytes(completed.stderr)
        assert completed.returncode == 0, "桌面/脚本入口失败，请查看 backtest 日志"
        reports = list((artifacts / "data/backtests").glob("*/report.json")) if args.desktop else [artifacts / "report/report.json"]
        assert len(reports) == 1
        report = json.loads(reports[0].read_text(encoding="utf-8"))
        assert len(report["fills"]) == 2 and Decimal(report["equity"][-1]["position"]) == 0
        stop(process)
        output = artifacts / "offline"
        replay = subprocess.run([str(args.python.resolve()), "-s", "-m", "btcquant", "replay",
                                 str(reports[0].parent), "--output", str(output)],
                                cwd=root, env=env, capture_output=True, timeout=60, check=False)
        (artifacts / "replay.stdout.log").write_bytes(replay.stdout)
        (artifacts / "replay.stderr.log").write_bytes(replay.stderr)
        assert replay.returncode == 0, "离线重跑失败，请查看 replay 日志"
        assert json.loads((output / "replay-check.json").read_text())["matched"]
        audit = artifacts / "ledger-audit.json"
        subprocess.run(
            [str(args.python.resolve()), "-B", "python/scripts/audit_execution_recovery.py",
             "--archive-root", str(artifacts / "data/paper"), "--output", str(audit)],
            cwd=root, env=env, check=True, timeout=30, stdout=subprocess.PIPE,
        )
        counts = json.loads(audit.read_text(encoding="utf-8"))["counts"]
        assert counts == {"matched": 2, "mismatch": 0, "unverified": 0}, counts
        result = {"received": 10, "persisted_on_shutdown": 10, "restart_5m_bars": 2,
                  "fills": 2, "offline_matched": True, "ledgers_matched": counts["matched"],
                  "desktop": bool(args.desktop)}
        (artifacts / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        print(json.dumps(result))
    finally:
        if process is not None and process.poll() is None:
            try:
                stop(process)
            except (AssertionError, subprocess.TimeoutExpired):
                process.kill()
                process.wait()
        exchange.shutdown()
        exchange.server_close()
        for log in logs:
            log.close()
        with psycopg.connect(admin_url, autocommit=True) as admin:
            admin.execute(sql.SQL("DROP DATABASE {} WITH (FORCE)").format(sql.Identifier(name)))


if __name__ == "__main__":
    main()
