"""程序目录与持久数据目录分离。"""

import os
from pathlib import Path


def data_root():
    configured = os.environ.get("BTCQ_DATA_DIR")
    return (
        Path(configured).resolve()
        if configured
        else Path(__file__).resolve().parents[3] / "BTCqdata"
    )


def simulation_logs():
    return data_root() / "logs" / "simulations"
