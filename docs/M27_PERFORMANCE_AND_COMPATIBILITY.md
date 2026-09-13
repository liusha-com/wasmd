# M27：持续性能与兼容性治理

M27 的目标是让每次 PR 的性能变化和跨运行时行为差异都有可复现证据。它不改变
WebAssembly/WASI ABI，也不豁免 M25/M26 尚未完成的外部验收。

## 性能门禁

`.github/workflows/governance.yml` 在同一个 Linux runner 中检出精确的 PR base/head
SHA，各自保留 Cargo.lock，使用同一 Rust 1.85.1、release/default features 构建。
`build_performance.py` 在独立源码副本中把 **同一份候选 probe** 放入两个 bench crate，
因此比较的是库实现，不是两个版本不同的 benchmark 代码。构建失败即失败；不能回退到
旧机器的历史绝对值或假造 baseline。协议/API 变化须单独审核；本流程只提供本机证据，
不是不可伪造的构建 attestation。

采集器 `performance_run.py` 默认采集 21 对独立进程样本，按 AB/BA 交替顺序执行，
先完成两边构建，测量时不同时运行两个样本。probe 验证 add=42、每批 256 个循环 GC
对象完整回收；HTTP 用标准 Preview1 文件交换的既有 CLI serve 接口，验证每次响应
HTTP 200 和精确 body `m27`。所有操作均在本机，无外部 HTTP 服务。

| 指标 | 含义 |
| --- | --- |
| compile_ns | 固定 Wasm 二进制编译，每批 500 次，ns/op；不含 WAT 解析 |
| instantiate_ns | 新 Store + 单页 memory 实例构建，2,000 次预热后每批 20,000 次，ns/op（v2） |
| invoke_ns | 2,000 次预热后执行 20,000 次 add，ns/op |
| gc_collect_ns | 16 批 × 256 个无根循环对象的完整 collect_gc，ns/批；分配不计时 |
| rss_bytes | probe 整个生命周期的峰值 resident working set，包含编译和 GC |
| http_ns | 1 worker、fresh lifecycle、40 次串行 POST，前 8 次预热后延迟中位数 |
| http_rss_bytes | HTTP server 进程的峰值 resident working set |

RSS 在 Linux 读取活进程 `/proc/PID/status` VmHWM，在 Windows 使用
GetProcessMemoryInfo 的 PeakWorkingSetSize；probe 输出后等待父进程读取，不依赖
轮询恰好赶上峰值。RSS 不包含所有子进程总和，不是堆分配量。HTTP 是闭环、本机、
单并发的小负载，不代表开放到达流量或生产吞吐。两种 RSS 不能跨 OS 直接比较。

原始报告包含 session UUID、机器、平台、CPU、工具链、固定 workload/probe hash、
配置、两边 executable/lock hash 和 source 标识，以及有序成对样本；结束时再校验
文件未改变。采集前还必须验证两边构建清单中的工具链、harness、probe、CLI、lock
hash 与待测文件一致，旧可执行文件不能冒充新构建。CI 的 source 标识是 commit SHA，
本地可以显式标识 dirty 工作区。
日志、样本、结果与 Markdown 摘要作为 PR job artifact 保留；本实现不自动发布 PR 评论。

### 统计规则

每个指标均为越小越好，默认可接受变化 15%。检查配对 candidate/base ratio 的
中位数，并对“ratio 超过 1.15”的样本数执行精确单侧 sign test；family alpha=0.05，
7 指标使用 Bonferroni 校正。只有中位数超过 1.15 且 sign test 达标才判断 regression。
sign test 的解释依赖样本相对独立、测试环境稳定；AB/BA 与独立进程不能消除全部系统噪声。

任一侧 MAD/median >15%，或中位数退化但统计证据不足，标为 inconclusive，要求检查
环境并重跑。缺失、负数、零、NaN、无穷、字段变化、少于 15 对、身份不匹配和顺序错误
均拒绝。退出码：pass=0、regression=1、inconclusive=2、invalid=3。pass 表示此样本下
未触发门禁，不等于证明所有负载没有退化。

既有 `check-benchmark.ps1` 保留历史用途；M27 PR gate 使用新策略，不依赖该脚本的
单次绝对值比较。修改门槛、工作负载、工具链或 runtime pins 必须作为显式源码变更审核，
不能删除失败指标或反复重跑直到偶然通过。当前没有外部报告的自动豁免列表。

## 兼容性向量

`spec/interop/vectors.json` 包含 11 个自校验用例：Preview1 fd_write 输出、i32 wrap、
i64 shift mask、非对齐 little-endian、memory.grow 成功/拒绝、NaN 比较、间接调用、
有符号除法，以及 OOB/div-zero/unreachable trap。成功必须是 exit 0 和精确 `OK\n`；
trap 必须有非信号错误退出和相应语义诊断。CLI usage、unsupported、timeout、崩溃
不作为预期 trap。没有对 NaN payload、不同引擎错误文案全文或性能排名做断言。

四个引擎运行同一个编码后的 `.wasm` 文件，逐例保存字节 hash、命令、退出码和
stdout/stderr。没有安装的引擎不能标为 pass。所有 difference 均保留且返回非零；
模式控制实验另存报告，不覆盖默认模式结果。

参考引擎固定为 Wasmtime 48.0.1、WAMR 2.4.5、Wasmer 7.4.0；Linux x86_64 和
Windows x86_64 发行包的 SHA-256 记录在 `spec/interop/runtimes.json`，来自各项目
release asset 的公开 digest。下载后先核对摘要再解包到独立目录，不执行远端安装脚本，
不修改系统 PATH。版本/功能升级由修改 pins 和重跑矩阵管理。

依据：[Wasmtime CLI](https://docs.wasmtime.dev/cli-options.html)、
[Wasmer CLI](https://docs.wasmer.io/runtime/cli/)、
[WAMR releases](https://github.com/wasm-micro-runtime/wasm-micro-runtime/releases/tag/WAMR-2.4.5)。
向量是 Wasmd 本地治理集，不冒充官方完整规范套件，也不构成引擎排名。

## 差异处置

先保留原始 report 和 wasm digest，再检查参数、配置、功能支持和后端差异；最小化
复现并为本项目的问题添加回归测试。外部引擎差异记录独立控制实验，不能通过削弱规范
期望来抹平。联系外部维护者或公开报告需要独立授权，本地治理不会自动发送消息。
发现退化时记录触发 SHA、受影响 workload、同机复测与修复依据；不得跨机器比绝对值。

本地执行命令、已知差异及最终状态见 [验收报告](M27_ACCEPTANCE.md)。

## M27.5 校准与 CI 补充

v2 延长实例化窗口并增加固定预热；不与 v1 样本混合。`performance_calibrate.py`
预先写入计划，交替执行三轮 A/A 和三轮 base/head，每轮 21 对；不按结果追加重试。
配置 JSON 接收 `performance_run.py` 的全部构建身份、harness 和 fixture 参数名，
不允许覆盖固定轮数或输出路径。A/A 将 base 的五个参数替换为 head 对应值。

```text
python scripts/performance_calibrate.py --config calibration-config.json --output fresh-calibration
```

PR 工作流之外，手动运行必须提供完整 `base_sha` / `head_sha`。互操作覆盖 Linux 和
Windows，分别上传报告，任一差异仍使对应 job 失败；不为已知 WAMR 差异设自动豁免。
Windows job 当前预期会暴露已知差异，不能在处置前宣称全绿。实际 Actions 运行及必需
合并检查的配置仍需 GitHub 仓库访问，源码中的 workflow 不等于远端配置完成。

本轮结果和剩余退出条件见 [M27.5 记录](M27_5_CALIBRATION.md)。
