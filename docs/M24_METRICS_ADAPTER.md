# M24.4：有界指标适配器

`wasmd-observability` 是独立、显式启用的适配 crate。`wasmd-runtime` / `wasmd` 不反向依赖
它，既有默认配置不变。默认 features 为空，正常依赖仅为 `wasmd-runtime`；可选导出依赖
不进入默认 normal dependency graph。

## 使用

仓库内可运行的示例：

```powershell
cargo run -p wasmd-observability --example metrics --locked -j 1
cargo run -p wasmd-observability --example metrics --all-features --locked -j 1
```

预期业务结果 `[I32(42)]`、观测结果 `calls=1 samples=1 suppressed=0 dropped=0`。
这里的业务结果是应用主动打印，并非指标采集参数或 guest 返回值。

```rust
use wasmd::{Config, Engine};
use wasmd_observability::Metrics;

let metrics = Metrics::new(100_000); // 整个生命周期的 callback 预算，不是每秒额度
let engine = Engine::new(&Config::new().with_observer(Some(metrics.observer())));
engine.compile_text("(module)")?;
let snapshot = metrics.snapshot(); // 应用控制/导出路径，不在 guest/host callback 中调用
snapshot.visit(|point| { /* 将固定标签与数值交给应用自有的输出目标 */ });
```

已有 Store 可以 `store.set_observer(Some(metrics.observer()))`。持有 `Metrics` 以便取快照；
`Metrics` / handle 的 clone 共享数据和预算。新建 `Metrics` 才有新生命周期，没有隐式清零、
无限事件队列或自动轮换。停止采集后可读最后快照；已发出的 handle 可继续存活，但不保留
Engine、Store、Module、Instance、guest 引用或导出器。

## 聚合与内存边界

- 11 operation × 3 artifact × 2 outcome = **66 个固定行**，包括未使用的零行。
  没有用户标签、hash map、路径、模块名、WIT 名、参数、环境或错误正文。
- 每行有饱和事件计数和 10 桶延迟分布。桶上界依次为 **1µs、10µs、100µs、1ms、10ms、
  100ms、1s、10s、60s、+∞**。边界闭区间，0 属于首桶；内存中是互斥桶。
- `count`、`sum_ns` 和桶独立饱和；任何聚合溢出都会设置相应及全局 `saturated`。
  不能再据此声称精确的平均值、百分位或完整总量。丢失计数各自饱和，达到 MAX 也应告警。
- `Trap` / `Fuel` / `PoolState` 是瞬时事件/采样，不录入延迟直方图；不能当作零耗时调用。
  其余是 inclusive wall-clock duration，包括 Pending 等待和嵌套工作，不是 CPU 时间，
  不应将 Call、HostCall、Instantiate 等直接相加当作互斥耗时。
- `Snapshot` 只有固定数组及有界 Copy 数值报告；当前 x86_64 测试断言小于 16 KiB。
  callback 不分配事件/标签存储、不调用导出器，不执行外部 I/O。
- callback 只尝试 `try_lock`：读取快照造成竞争或锁已 poison 时丢弃，并递增 `dropped`；
  不等待导出线程。`snapshot()` 可在应用线程上等待短锁，复制完成后立即释放，再做导出。
  这不是硬实时耗时保证；OS 调度和原子操作仍有成本。成本测量属于 M24.5。

## 有损与资源语义

必须一起展示 `delivery.attempted/suppressed/panicked`、`dropped`、`rejected` 和 `saturated`。
`suppressed` 来自内核预算/并发/重入门闩，`dropped` 来自适配锁竞争/poison，`rejected` 表示
无法映射的标签或不一致的 fuel/resource 载荷；丢弃整条事件，不部分更新。这是轻量遥测，
不是精确审计或计费来源。未知未来 operation/artifact/trap/resource 类型不会扩展数组。
任意第三方构造的语义矛盾事件不保证被全面验证；标准 runtime 事件契约才是输入基准。

行和资源字段在一个锁下更新，因此快照内的行/资源一致；投递与丢失原子计数另行读取，
并发时不能要求多个统计字段的瞬时等式。快照之间可能有样本丢失，预算耗尽后会停止更新。

- `traps(reason)` 仅计独立的逃逸 `Trap` 事件，不再次累计 Call/HostCall 上的相同错误字段。
  原事件按逃逸 continuation 计数，不等于不同底层故障的去重数量。
- `fuel_remaining` 是最近收到的终结 fuel 值，非 consumed delta。允许补充后增加；没有新
  Fuel 事件不清零，因此停用 fuel、预算耗尽或事件丢失后，快照可能保留旧值。
- `gc` 保存最近一次 GC 报告，包含完整 `GcStepReport` / status；不是 live 值的累加。
  `InvalidBudget` / `Deferred` 等 `Ok(report)` 保持成功事件语义，不意味着回收成功。
- `pool` 保存最近一次 admission/state 的完整 `PoolObservation`，累计 `released`、
  `reuse_hits` 等 **赋值而不相加**；重复 observe/export 不放大数字。没有 Drop 回调。
- **一个 Metrics 是一个应用指定的采集范围，不自动区分 pool/GC allocation domain。**
  多个来源共享它时，事件计数汇总，资源/fuel 仅为最后到达的值，不是跨来源总和。
  如需逐池/逐域数据，应用创建独立实例并管理有限数量；新池的累计值可小于旧池。

## 可选导出

两个 feature 独立启用，不装 SDK、collector、后台线程、全局 subscriber/provider 或网络
传输。导出在应用线程同步执行；应用负责调度、并发顺序、异常隔离、传输和 flush。
subscriber/provider 可以分配、阻塞或 panic，内核 observer 的 panic 隔离不覆盖显式导出。
导出函数不能从 guest 的 host callback 调用来冒充隔离的后台遥测。

### tracing

启用 `features = ["tracing"]` 后调用 `snapshot.emit_tracing()`。向应用已有 subscriber
发出 INFO 级别、target=`wasmd_observability` 的固定字段快照事件，不伪造开始/结束 span，
不设置全局 subscriber。一次最多 683 条记录，应用应限制导出频率。

### OpenTelemetry

启用 `features = ["opentelemetry"]` 后使用：

```rust
// meter 由应用配置的 provider 提供，不在库中初始化 provider。
let exporter = wasmd_observability::OpenTelemetryExporter::new(&meter);
exporter.publish(&metrics.snapshot());
```

这是 **预聚合快照的 u64 Gauge bridge**，不是原生 OTel Histogram，也不是 Counter.add
增量流。指标为 `wasmd.snapshot.*`，完整的 **36 个静态 name/unit** 见
`METRIC_DEFINITIONS`，包括事件量、延迟 count/sum/bucket、trap 原因、fuel、投递健康、GC
数值和池计数。导出时将互斥桶转换为累计 `le` 桶，并对加法饱和处理；+Inf 对应全部样本。
若应用想转换为原生 Histogram/OTLP 数据点，需要另外明确转换协议和 SDK 管线，不能
直接当作本库已经提供的功能。

标签仅为固定的 `operation/artifact/outcome/le/reason`；不存在的标签使用空字符串。
658 个基础数据点 + 可选 fuel 1 + GC 8 + pool 16 = **最多 683 个点/快照**。
重发相同快照只是 record 相同 gauge，不累加旧计数。按采样顺序串行发布，旧快照后发会
覆盖新值。Gauge 的 SDK 聚合/保留规则由应用的 provider 决定，未配置 provider 时不输出。

GC step/status 和 pool status 可从原始 Snapshot 读取，本版桥接只导出公共数值子集，不
伪造这些枚举为成功回收计数。未观测的 fuel/资源字段不输出；已经输出过的 gauge 可能
在 provider 中保留旧值，省略字段不是删除指标。使用前必须理解其 latest-observed 语义。

不同 Metrics 应使用应用明确管理的不同仪表作用域，或不同采集管线；相同 meter/标签会
别名到同一指标序列。本库不自动制造无限 Store/pool ID 来规避这一问题，也不承诺远端
后端一定保留 instrumentation scope 作为序列身份，应用需要验证自己的 SDK/后端配置。

### 依赖与 MSRV

锁定 `tracing = 0.1.44`（沿用既有 lock，MSRV 1.65）与 `opentelemetry = 0.32.0`
（MSRV 1.75），分别只启用 std / metrics、关闭 default features。项目仍用 Rust 1.85.1
验收，未升级已有包版本。锁文件仅新添 OTel API 包和本地适配 crate；没有 OTel SDK。
API 核对依据：[tracing 文档](https://docs.rs/tracing/0.1.44/tracing/)、
[OpenTelemetry metrics 文档](https://docs.rs/opentelemetry/0.32.0/opentelemetry/metrics/)
以及这两个精确版本的本地下载源码/Cargo.toml。
`cranelift` feature 用于示例/embedding 双后端测试，不使生产适配器依赖 Engine 或后端。

## 验收

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-4.ps1
```

脚本保持 cargo 串行、锁文件固定；运行全工作区、解释器最小特性、两个单独导出 feature、
严格 Clippy、rustdoc、fmt、20 轮并发/资源回归、真实 Rust DWARF、示例及双后端规范集。
默认依赖树另行检查 tracing/OTel 不泄漏。运行日志位于 `target/m24-4-acceptance/`。
最终实测总数和阶段状态见 [M24 分阶段计划](M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md)。
M24.5 已完成 CLI run 显式集成、关闭/开启性能证据与 milestone 最终边界审计；
见 [最终验收](M24_FINAL_ACCEPTANCE.md)。本页继续记录 M24.4 适配器自身的契约。
