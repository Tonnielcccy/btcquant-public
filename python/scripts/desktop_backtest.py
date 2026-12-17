"""内置 Python 的文件任务入口；表单内容只作为 JSON 数据，不拼接成代码。"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from btcquant.desktop_backtest import run_request, write_report
from btcquant.run_logging import execution_logging, trade_recording


def main() -> int:
    parser = argparse.ArgumentParser(description="BTCQuant 桌面回测")
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        with trade_recording(args.output), execution_logging(args.output):
            request = json.loads(args.config.read_text(encoding="utf-8"))
            report = run_request(request)
            write_report(report, args.output)
    except Exception as exc:
        print(f"回测失败：{exc}", file=sys.stderr)
        return 1
    print(f"回测完成，{len(report['fills'])} 笔成交；报告位于 {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
