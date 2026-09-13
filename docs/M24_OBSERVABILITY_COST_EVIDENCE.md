# M24.5：可观测性成本证据

## 结论

观测默认保持关闭，不能声称零成本。最终归档样本中，host/trap 的聚合模式相对关闭模式，
批均值 p50 的三次运行中位数差异约 **41%–46%**；Cranelift 短函数约增加 **82 ns /42.9%**。
解释器短函数却出现 **−4.8%**，说明这种固定次序微基准的系统波动足以影响差值；这不是
开启观测加速的证据，也不据此给出稳健的解释器调用开销估计。保留所有原始样本和负差值，
不挑选有利结果。不能推导为业务请求、真实 GC 或并发池的同比成本，不设性能通过阈值。

## 环境、方法与可复跑性

- Windows x86_64 / Rust 1.85.1 / MSVC，Intel Core i5-13500H。
- 2026-09-06 本地 release 构建；工作树包含未提交代码，git HEAD 本身不是源码版本凭证。
  源码/Cargo 文件 SHA256、完整 dirty status、编译器、CPU 和二进制 hash 都保存在 provenance。
- 解释器与 Cranelift 各 **3 次独立进程运行**，交替后端次序；每进程 **30 个单元**，
  每单元 **30 份原始 batch 样本**、另有 3 轮预热排除，共 **180 个测量单元**。
- compile 每 batch 1 次，其余每 batch 100 次。表格单位 ns/op，是各进程 batch 均值 p50 的
  三次中位数；不是单次 invocation 的尾延迟，原始 p95/p99 也只能解释为 batch 均值分位。
- 每进程内部 phase/mode 次序固定，不是随机配对实验；结果包含频率、缓存、调度和热身噪声。
  任何负差值都不能解释成“开启观测加速”，相近数字也不能证明零开销。
- 四种模式：off（当前二进制的 None observer）、noop（无限额度空回调）、zero（零额度，
  有 suppressed 原子计数但不投递）、metrics（真实固定数组/桶聚合，额度足够且核对无丢失）。
  **off 不是移除全部 hooks 的历史二进制**，不能据此精确估计新增配置分支本身的历史差额。
- 每个 runtime 单元校验返回语义、预热及采样对应的 attempted/suppressed/delivered，以及
  dropped/rejected 为零。compile 排除 WAT 编码；instantiate/call 排除预编译，计时包含
  black_box、结果断言与临时对象 Drop。没有在计时中导出快照或进行文件/网络 I/O。
- GC/pool 是空状态收集与 admission/accounting 小工作负载，不代表真实 payload 回收或
  外部析构耗时。Cranelift 模块中有 1 个 native 成功函数；host 调用回退，trap 路径不应从
  模块级 `native_functions=1` 推断为 native。覆盖字段是模块整体，不是当前调用的指令计数。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/benchmark-observer.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-observer-benchmark.ps1 -Directory target/m24-5-performance
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-observer-benchmark-checker.ps1 -EvidenceDirectory target/m24-5-performance
```

校验器核对闭集/无重复单元、原始样本数量与数值、分位数重算、逻辑事件量、零丢失、后端
与 release 标识。另有 10 个负向测试，覆盖负时间、错误样本数、计数错配、未知/重复单元、
错误 iterations/覆盖信息、debug profile 和非数值分位数，全部拒绝；有效证据重新通过。
脚本末尾再次核对源码 hash，防止测量期间修改源码。

## 实测摘要

| 后端 | 工作负载 | off ns | noop ns | zero ns | metrics ns | metrics/off 差异 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| interpreter | compile | 6,100 | 6,200 | 8,300 | 8,600 | +41.0% |
| interpreter | instantiate | 1,912 | 1,609 | 1,523 | 1,605 | -16.1% |
| interpreter | call | 441 | 427 | 374 | 420 | -4.8% |
| interpreter | host | 366 | 502 | 407 | 526 | +43.7% |
| interpreter | trap | 259 | 345 | 291 | 366 | +41.3% |
| interpreter | gc | 94 | 173 | 125 | 190 | +102.1% |
| interpreter | pool | 171 | 254 | 211 | 266 | +55.6% |
| cranelift | compile | 144,800 | 127,100 | 129,400 | 129,700 | -10.4% |
| cranelift | instantiate | 1,562 | 1,603 | 1,608 | 1,646 | +5.4% |
| cranelift | call | 191 | 259 | 212 | 273 | +42.9% |
| cranelift | host | 360 | 503 | 405 | 525 | +45.8% |
| cranelift | trap | 256 | 345 | 291 | 364 | +42.2% |
| cranelift | gc | 94 | 173 | 161 | 232 | +146.8% |
| cranelift | pool | 204 | 294 | 236 | 296 | +45.1% |

应用控制路径单独测得：固定 Snapshot 复制中位数约 **108/118 ns**，658 个固定点的 visitor
遍历约 **916/981 ns**（解释器/Cranelift 进程组）。这两个单元与后端无直接依赖，组间差异是
进程测量差异；后者 **不包含 JSON、tracing subscriber、OTel SDK、网络或磁盘**。
CLI 预留文件/终结序列化/sync 的成本未做 release 定量，不能把 visitor 数字当作 CLI 导出耗时。

## 留存证据

- [180 行汇总 CSV](benchmarks/m24-5-windows-x86_64-observer.csv)
- [原始 JSON、provenance、门禁日志与规范报告](benchmarks/m24-5-windows-x86_64-observer.zip)
- ZIP SHA256：`91cb8b2d153c12842c37eb3ec41ea9801bb749df6e52c467bbfd1b630b586ecc`。
- 基准二进制 SHA256：`1350f1abfa4e9a4344d54789353682ea4ca06d8628f2c905e55de074e7d3eb63`。

压缩包内还有 Hello World 实际 CLI 指标报告，输出为
`Hello, world from Rust on Wasmd!`，投递 5 次，suppressed/dropped/rejected/panicked/saturated
均为 0。这只是执行与导出示例，不作为性能样本。
验收范围与残余限制见 [M24 最终验收](M24_FINAL_ACCEPTANCE.md)。
