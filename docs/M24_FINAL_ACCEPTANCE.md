# M24.5 / M24：显式集成与最终边界审计

本阶段在 M24.1–M24.4 的事件与有界适配器上接入 `wasmd run`，增加应用自主管理采集窗口的
示例、可复跑成本基准与最终门禁。完整事件契约沿用
[M24 分阶段说明](M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md) 和
[指标适配器](M24_METRICS_ADAPTER.md)，不扩大为精确审计或默认遥测服务。

## CLI 使用与输出契约

```powershell
cargo build -p wasmd-cli --locked -j 1
.\target\debug\wasmd.exe run examples\hello.wasm --metrics target\hello-metrics.json --metrics-events 100000
```

示例需要本地存在 `examples/hello.wasm`；也可以对任意现有 Core/Component `.wasm` / `.wat`
运行。报告路径必须不存在，父目录必须已存在且可写。`--metrics` 也支持模块路径简写入口，
但不支持 stdout 的 `-`。`--metrics-events` 只能与 `--metrics` 一起使用，范围为
**0..=10,000,000**，默认 **100,000**；重复选项、非法额度在执行前拒绝。
运行选项解析停止后的 PROGRAM_ARGS 中 `--metrics` 是 guest 参数，不会开启采集。

- 默认没有 collector、快照或报告文件；CLI 的成功/错误 JSON、human stdout/stderr 与退出码
  在正常导出时保持原样，报告只写到指定的新文件。CLI 依赖基础适配 crate，但不启用其
  tracing / OpenTelemetry features，不安装 provider、SDK、collector 或后台服务。
- 原子 `create_new` 在执行前预留文件，再检查普通文件类型；拒绝 Windows NUL 等设备、
  已有输出、输入本身以及已有链接，不会覆盖或
  自动删除任何文件。Unix 创建模式为 0600，Windows 继承父目录 ACL。应用负责父目录安全，
  不应将指标目录同时作为 guest 可写的 WASI preopen；本库不防御拥有目录写权限的宿主。
- 返回成功、compile/link 错误、trap、超时、非零 WASI `proc_exit` 后显式导出；后者仍保持
  原 guest 退出码和 streams。输入读取/文本编码等 Engine 观测边界外的错误可能只有零行。
  `--backtrace` 可以一起使用，既有诊断输出不被指标替代。
- `wasmd.metrics.v1` 是 **run-terminal 的有损累计/最近值快照**，不是 Prometheus scrape
  endpoint 或 OpenTelemetry wire 格式。最多 683 个固定点、256 KiB 编码上限，所有数值
  标签由固定 schema 产生；没有路径、函数名、环境、guest 内存或返回值。
- `complete: true` 只表示本次终结快照被完整编码，**不表示事件无丢失或 guest 成功**。
  必须同时读取 `wasmd.snapshot.delivery.*` / `adapter.*`，预算为 0 仍会累计 suppressed。
- 终结导出的编码/写盘/sync 失败只尽力向 stderr 发出固定 JSON 告警
  `WASMD_METRICS_WRITE_FAILED`，不替换已得到的 guest 结果/退出码。启用者需同时处理这个
  额外告警行；不能仅以 guest 的退出码判断遥测是否成功。文件可能为空或部分写入，必须
  完整解析并校验 schema。不会按路径删除失败文件，因为它可能已被其他主体替换。
- 不在 Drop 或 panic 路径导出；worker unwind、abort、强杀、OOM、断电等没有报告保证，
  预留的空文件可能保留。重复运行需指定另一个新路径，或由用户检查后自行清理。

### 覆盖边界

| 入口/能力 | M24 最终覆盖 |
| --- | --- |
| Engine Core/Component compile/instantiate | 原有完成边界，不含任意底层 constructor/cache 拒绝路径 |
| Core continuation / host dispatch | 一次终结事件，包含 Pending 墙钟等待；不发逐指令事件 |
| Component CLI run | compile/instantiate 与实际触发的既有 Core/host hooks，不声称 component-wide 调用 span |
| GC / pool | 原事件报告与显式累计采样；没有每次 allocation/Drop/release 推送 |
| CLI run / 模块路径简写 | 显式单次终结 JSON 文件 |
| CLI serve / validate / inspect / registry 命令 | 未接入指标选项，不提供周期导出或 HTTP scrape；不应从 run 覆盖推断 |
| tracing / OpenTelemetry | 应用路径快照桥接，不默认安装 subscriber/provider；OTel 为 Gauge bridge，非原生 Histogram |
| 调用方计费/审计 | 不支持：预算、竞争、重入、隔离、溢出都可能导致不完整数据 |

`serve` 的长生命周期窗口轮换、最后释放快照、传输权限、采集频率与优雅停机需要独立的
服务观测设计，不在本阶段自动添加。没有重新引入 Kubernetes、WARI 或默认遥测上传。

## Embedding 窗口与所有权

```powershell
cargo run -p wasmd-observability --example metrics_windows --locked -j 1
```

输出两个窗口，每个 `calls=1 suppressed=1`，两个 guest 调用仍都返回 42。示例每轮显式新建
Metrics/Engine，预算覆盖 compile + instantiate + 首次 call；第二次 call 正常运行但被抑制。
关闭/更换 Store observer 可显式控制 Store 侧采集，Engine 编译范围仍由 Config 决定。
没有自动预算重置或无限历史保留。向外部后端发布不同窗口时，应用必须制定 scope/重置和
过期策略，不能用同一 Meter identity 悄悄覆盖另一个采集范围。

## 最终审计结论与残余限制

1. 内核 observer 不依赖第三方导出器；默认关闭时不创建事件、读观测时钟或回调，仍有
   配置分支。零预算是启用后的抑制计数路径，不等于默认关闭。
2. 指标回调无动态事件/标签容器、网络/文件 I/O 或等待锁；导出在复制快照后进行。
   这是有界存储/工作结构，不是 OS 调度、原子操作或任意宿主代码的硬实时保证。
3. 有限 handle 预算与 adapter 锁竞争都可丢失。行/资源快照一致，健康原子计数为并发近似；
   协调计数需停稳后读取。普通 observer panic 隔离不涵盖 abort、panic hook、导出代码。
4. trap 按逃逸 continuation 计数，不是根因去重；fuel 是最后终结剩余值，不是消耗差额。
   GC/pool/fuel 快照可能陈旧；跨来源共享 adapter 只保留最近资源值，不自动聚合多池。
5. fixed-row 延迟为 inclusive wall time，Pending 等待与嵌套时间不能求和当作 CPU 工作量。
   预聚合桶/计数通过 OTel Gauge 传递，应用应串行导出，重复快照不是计数增量。
6. CLI 报告不扩大 guest 权限，不改变执行结果；预留文件和终结 I/O 是显式功能成本。
   报告写盘失败可以保留不完整文件，不能声称原子持久化或崩溃恢复保证。
7. 本地证据仅覆盖 Windows x86_64 / Rust 1.85.1；没有远端 CI、跨平台性能保证、网络
   exporter 压测或默认开启遥测。当前基准不覆盖大规模多域竞争或真实业务请求 p99。

## 可复跑门禁与证据

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-5.ps1
```

串行执行 `cargo --locked -j 1`：工作区与最小配置、独立导出 feature、严格 Clippy、格式、
文档、真实 Rust DWARF、20 轮 observer/GC/池/CLI 回归、双后端规范、窗口示例，以及 release
成本测量和校验器负向测试。日志位于 `target/m24-5-acceptance/` 与 `target/m24-5-performance/`。
规范 runner 默认关闭 observer，observer-on 由专项覆盖，不宣称开启观测的全规范结果。

成本方法及实测结果见 [观测成本证据](M24_OBSERVABILITY_COST_EVIDENCE.md)。
2026-09-06 Windows x86_64 / Rust 1.85.1 完整门禁通过：

| 项目 | 结果 |
| --- | --- |
| workspace all-features | **622 passed / 0 failed / 2 existing ignored**，71 个测试目标 |
| facade + runtime + adapter 最小配置 | **346 passed / 0 failed / 0 ignored**，28 个测试目标 |
| tracing-only / opentelemetry-only | 各 14 passed，独立严格 Clippy 通过 |
| 新增专项 | 7 项 CLI 进程测试 + 2 项编码/I/O 故障单测 + 1 项基准语义自检 |
| 20 轮回归 | 每轮 91 embedding + 15 adapter + 7 CLI + 2 GC 锁探针，全通过 |
| Clippy / fmt / rustdoc / diff check | 全工作区、最小配置、单 feature 均通过；Clippy `-D warnings` |
| Rust DWARF / 两个 metrics 示例 | 实际 fixture 启用，基础及窗口示例输出核对通过 |
| Interpreter / Cranelift Core | 各 **258 文件、65,294 directives** 通过 |
| Interpreter / Cranelift Threads | 各 **13 文件、551 directives** 通过 |
| release 成本证据 | 两后端 × 3 运行 × 30 单元 = **180 单元**，原始数据与来源 hash 留存 |
| 成本校验器 | **10 负向 + 有效证据** 通过，不设置任意性能通过阈值 |

四份规范报告 failed/disputed/deferred/skipped 均 0。规范正文基准与 Threads 固定 revision
保持不变，Threads checkout 无改动。本阶段只给 CLI/bench 添加既有本地适配 crate 依赖，
没有新第三方包或版本升级。日志和原始数据已留存在成本证据压缩包中。

额外运行现有 `examples/hello.wasm`，输出 `Hello, world from Rust on Wasmd!`；报告完整、
投递 5 次、无抑制/丢失/拒绝。未提交/推送 GitHub，未运行远端 CI。

**M24.5 与 M24 已按上述边界完成。下一阶段为 M25：稳定 C API 与多语言 bindings 基础。**
