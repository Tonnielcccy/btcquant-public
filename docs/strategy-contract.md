# 通用策略参数、显示与源码归档

SDK 0.5.5 的机制不区分策略名称或指标。类策略自动记录构造实参、默认值、继承参数与 `**kwargs`；可变列表/字典在构造时复制，不从交易过程中的实例状态反推配置。数据类采用声明的初始化字段。模块级 `PARAMETERS` 可声明默认配置；需要展示归一化后的参数或函数策略配置时，可显式提供 `parameters` 字典。

中文名称和显示格式使用可选的 `PARAMETER_SCHEMA`。未知变量名仍可使用，SDK 不会依据变量名猜测单位或把值自动乘以 100。未声明标签时，界面显示“参数（代码标识）”。`PARAMETER_LABELS` 字典也可提供简单标签。

```python
from btcquant import Strategy

class CustomStrategy(Strategy):
    PARAMETER_SCHEMA = {
        "lookback_length": {"label": "观察窗口（根）"},
        "allocation_rate": {"label": "配置比例", "format": "percentage"},
    }

    def __init__(self, lookback_length=40, allocation_rate=0.3):
        self.window = lookback_length
        self.ratio = allocation_rate
        self.buffer = []  # 运行状态，不是配置项

    def on_bar(self, ctx, bar):
        pass
```

该例展示 40 与 30%，不会把 `buffer` 当成参数；将字段改为其他名称不需要修改 SDK。`display=False` 可隐藏不适合展示的对象配置。元数据可由父类继承，子类覆盖；数据类字段也可通过 `field(metadata=...)` 声明。

模拟清单和设置预览同时保存 `strategy_parameters`、`parameter_schema` 和兼容的 `parameter_labels`。旧版 `strategy_variables` 只保留为初始状态诊断，不用字段黑名单猜测配置。旧记录可以用 `btcquant.inspect_script.upgrade_run_settings` 从已保存的完整工作区生成独立显示元数据；只有原脚本配置与该次记录一致时才接受。新标签来源也必须与原记录的构造参数完全一致，原始记录、资金和成交不改写。

## 任意完整脚本的报告重开

`save_backtest` 统一负责保存工作区。正常完整脚本可根据引擎记录的策略文件发现入口，保存本地 Python 文件及包依赖。桌面任务已有完整工作区时沿用该份快照，避免复制当前编辑中的另一版代码。复杂驱动应显式指定入口；有 JSON、CSV 等本地输入时指定完整策略包目录：

```python
save_backtest(
    result,
    strategy_name="任意名称",
    strategy_entry="strategies/main.py",
    strategy_root="strategies",  # 包含本地依赖、配置与必要输入
)
```

SDK 生成统一的 `run.json`、`workspace/` 和逐文件 SHA-256 元数据，不需要按策略单独实现加载器。包限定在选定目录内，跳过符号链接、虚拟环境和构建缓存，并限制为 10,000 个文件、512 MB；不会覆盖不同内容的既有工作区。Notebook 只有类/函数源码、没有完整入口时，仍可保存和查看报告；不会把不完整源码伪装成可重放脚本。

此前四类验证记录缺少工作区的问题已从冻结源码补齐，报告、成交和权益保持原样。兼容修复与 SDK 的通用归档机制分开，后续其他策略直接使用上述统一接口。

## 研究环境

应用和研究内核共用 `runtime/python312/python.exe`。固定依赖见 `env/python-runtime-requirements.txt`，包含 NumPy、pandas、SciPy、statsmodels、scikit-learn、openpyxl、Matplotlib、Polars、PyArrow、JupyterLab 和 ipykernel。`env/check-python-runtime.py --smoke` 校验实际导入路径，并执行重采样、统计回归、Excel 往返及绘图；缺库或功能失败返回非零，安装脚本不会继续报告成功。
