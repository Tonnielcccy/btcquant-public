"""用真实本地 Jupyter 内核运行研究 Notebook，不覆盖用户文件。"""

import json
import os
from pathlib import Path

import nbformat
from nbclient import NotebookClient

ROOT = Path(__file__).resolve().parents[2]
os.environ["JUPYTER_DATA_DIR"] = str(ROOT / "runtime/jupyter/data")
os.environ["PYTHONPATH"] = str(ROOT / "python")
os.environ["PYTHONNOUSERSITE"] = "1"
os.environ["BTCQUANT_REPORTS"] = str(ROOT / "runtime/backtests")

output = ROOT / "runtime/backtest-smoke"
output.mkdir(parents=True, exist_ok=True)
evidence = []
for name in ("Research",):
    nb = nbformat.read(ROOT / f"python/notebooks/{name}.ipynb", as_version=4)
    nbformat.validate(nb)
    NotebookClient(nb, timeout=120, kernel_name="btcquant-python",
                   resources={"metadata": {"path": str(ROOT / "runtime/workspace/notebooks")}}).execute()
    nbformat.write(nb, output / f"{name}.executed.ipynb")
    errors = [o for c in nb.cells if c.cell_type == "code" for o in c.outputs if o.output_type == "error"]
    images = sum("image/png" in o.get("data", {}) for c in nb.cells if c.cell_type == "code" for o in c.outputs)
    evidence.append({"notebook": name, "code_cells": sum(c.cell_type == "code" for c in nb.cells),
                     "errors": len(errors), "figures": images})
    if errors or not images:
        raise RuntimeError(f"{name} Notebook 验证失败")
(output / "notebook-validation.json").write_text(json.dumps(evidence, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps(evidence, ensure_ascii=False))
