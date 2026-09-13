# M25.5：C ABI 边界成本实测

日期：2026-09-07。真实 Windows x86_64 Release DLL + C11 消费者；不是 Rust rlib
基准，也不是 Python wrapper 成本。原始 CSV/JSON 与构建日志见 [验收归档](M25_5_ACCEPTANCE.md)。

## 方法与环境

- Intel Core i5-13500H（12 核 / 16 逻辑处理器），Windows 11 Pro 10.0.26200。
- Rust 1.85.1，`cargo build -p wasmd-c-api --release --all-features --locked -j 1`；
  VS 2022 MSVC C11 `/O2 /MD /W4 /WX`；dumpbin 确认动态依赖 `wasmd_c_api.dll`。
- [C 消费者](../crates/wasmd-c-api/examples/benchmark.c) 使用 QPC，逐项 3 批预热 + 30 批记录。
  每批 20,000 次操作；Store/Instance 创建销毁为每批 200 次。每批外重设有限 fuel。
- 最终 `isolated/backend-{0,1}.csv` 在本轮编译、完整回归及 fuzz 全部退出之后顺序测量。
  早先与构建重叠的校准数据不纳入结果。未固定 CPU 亲和性、频率或电源模式。
- 每个数值为一批耗时除以该批操作数；median 为 30 个批均值的中位数，p95 为排序后
  第 29 个批均值。**不是单次调用延迟 p95**，不能代表服务请求尾延迟。
- 包含循环、switch、结果/状态检查和 volatile checksum。`version_floor` 仅作为计时框架
  参考，不做相减，不将下表声称为“纯 FFI 开销”。没有跨版本前后对照或 Wasmtime 比较。

## 结果

单位：ns/op；保留两位小数，原始精度见 JSON。

| 操作 | 解释器 median | 解释器 p95 批均值 | Cranelift median | Cranelift p95 批均值 |
|---|---:|---:|---:|---:|
| ABI version 查询 | 3.22 | 4.90 | 5.96 | 8.72 |
| i64 签名查询 | 114.63 | 123.24 | 112.81 | 119.07 |
| i64 identity 调用 | 551.00 | 608.97 | 419.58 | 435.43 |
| guest → host i64 callback 调用 | 870.04 | 1,034.50 | 856.01 | 887.59 |
| memory read 64 B | 95.40 | 181.52 | 96.30 | 108.76 |
| memory write 64 B | 108.86 | 125.59 | 106.35 | 124.18 |
| memory read 4,096 B | 165.65 | 230.82 | 158.78 | 173.50 |
| memory write 4,096 B | 152.26 | 221.83 | 150.57 | 162.53 |
| Store + Instance 创建/释放 | 3,254.25 | 20,865.00 | 3,369.00 | 25,143.00 |

生命周期案例复用已编译 Module，**不包括模块编译**。该案例批均值有明显波动，不能用
median 隐藏它，也不能仅凭本次数据判断原因。内存案例访问固定小缓冲区，不能外推大数据
吞吐量。两组 version 查询执行相同逻辑却有差异，也说明这只是单机短微基准。
本轮建立可复测基线，不据此设置跨机器硬阈值或宣称性能提升。

## 复现与数据质量

```powershell
powershell -NoProfile -File scripts/benchmark-c-api.ps1 -PythonExecutable C:\path\to\python.exe
```

关闭本轮其他构建/测试后执行。脚本生成新的 GUID 输出目录，不覆盖旧报告。
[检查器](../scripts/check-c-api-benchmark.py) 校验 9 × 30 完整格子、重复/缺失、后端、schema、
迭代次数、正计时与 uint64 checksum；9 种损坏报告拒绝自测通过。校验 checksum 范围
不等于独立证明每项语义，语义由 C 消费者内的状态/结果检查及功能测试共同约束。

本轮测量 DLL SHA-256：`a2deea9b36889876cf737ba1639ee3ed8526d483771f6a475e71a894837d393c`。
消费者 EXE SHA-256：`40cea961f00cf8c6882c329fb37e68f53810ca47da66377310cf06f4be45ce4d`。
