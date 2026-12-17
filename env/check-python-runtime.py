"""自检 BTCq 实际研究解释器，缺库或功能失败时返回非零。"""

import argparse
import importlib
import io
import json
import sys
from pathlib import Path

MODULES = (
    "numpy",
    "pandas",
    "scipy",
    "statsmodels",
    "sklearn",
    "openpyxl",
    "matplotlib",
    "polars",
    "pyarrow",
    "jupyterlab",
    "ipykernel",
    "websocket",
)


def check(smoke=False):
    result = {
        "executable": sys.executable,
        "prefix": sys.prefix,
        "libraries": {},
        "checks": {},
    }
    for name in MODULES:
        module = importlib.import_module(name)
        path = Path(module.__file__).resolve()
        if not path.is_relative_to(Path(sys.prefix).resolve()):
            raise RuntimeError(f"{name} 来源不属于当前解释器：{path}")
        result["libraries"][name] = {
            "version": getattr(module, "__version__", "?"),
            "file": str(path),
        }
    if smoke:
        import matplotlib
        import numpy as np
        import pandas as pd
        import polars as pl
        import pyarrow as pa
        import statsmodels.api as sm
        from scipy.stats import norm
        from sklearn.linear_model import LinearRegression

        frame = pd.DataFrame(
            {"price": np.arange(120, dtype=float)},
            index=pd.date_range("2026-12-01", periods=120, freq="min", tz="UTC"),
        )
        assert len(frame.resample("5min").last()) == 24
        assert (
            pa.Table.from_pandas(frame).num_rows
            == pl.from_pandas(frame.reset_index()).height
            == 120
        )
        assert np.isclose(norm.cdf(0), 0.5)
        x = np.arange(10, dtype=float)
        y = 1 + 2 * x
        assert np.allclose(sm.OLS(y, sm.add_constant(x)).fit().params, [1, 2])
        assert np.allclose(LinearRegression().fit(x.reshape(-1, 1), y).coef_, [2])
        excel = io.BytesIO()
        pd.DataFrame({"price": [1, 2, 3]}).to_excel(
            excel, index=False, engine="openpyxl"
        )
        excel.seek(0)
        assert pd.read_excel(excel, engine="openpyxl")["price"].tolist() == [1, 2, 3]
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt

        figure, axis = plt.subplots()
        axis.plot(x, y)
        png = io.BytesIO()
        figure.savefig(png, format="png")
        plt.close(figure)
        assert png.getvalue().startswith(b"\x89PNG")
        result["checks"] = {
            "pandas_resample": True,
            "arrow_polars": True,
            "scipy": True,
            "statsmodels_ols": True,
            "sklearn_regression": True,
            "excel_roundtrip": True,
            "matplotlib_render": True,
        }
    result["passed"] = True
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    try:
        report = check(args.smoke)
    except Exception as exc:  # noqa: BLE001 -- CLI 将任意自检失败写入报告并以非零退出
        report = {
            "passed": False,
            "executable": sys.executable,
            "error": f"{type(exc).__name__}: {exc}",
        }
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(
            json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    print(json.dumps(report, ensure_ascii=False, indent=2))
    raise SystemExit(0 if report["passed"] else 1)
