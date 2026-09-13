# M24：可观测性与 runtime hooks

M23 已完成 Core 诊断链。M24 在不暴露 guest 数据、不引入默认观测开销和不改变执行语义
的原则下增加可选运行时事件。这里的“默认无观测开销”目标指关闭时不创建事件、读取时钟、
排队或调用 observer；配置分支的成本不能宣称为零，最终需实测。

## 分阶段计划

| 阶段 | 交付与退出条件 | 状态 |
| --- | --- | --- |
| M24.1 | 无第三方依赖 observer、Engine 编译/实例化完成事件；预算、并发、重入、panic、隐私及双后端测试 | 已完成 |
| M24.2 | Store/Core 调用、host call、trap、fuel；同步/异步/Pending/取消与嵌套边界，禁止每条指令回调 | 已完成 |
| M24.3 | GC step/collection 与实例池 admission/reuse/release 状态；锁外通知、固定标签、生命周期回归 | 已完成 |
| M24.4 | 独立指标适配 crate：固定桶直方图、计数器、有界快照；tracing/OpenTelemetry 仅在适配层按需启用 | 已完成 |
| M24.5 | embedding/CLI 显式集成、关闭/开启成本证据、负向与压力测试、规范回归、最终边界审计 | 已完成 |

不在本 milestone 加回 Kubernetes/WARI，不默认上传遥测，不启用外部 collector；涉及新增
适配依赖时先核对 MSRV、锁文件与兼容性，不随意升级运行时依赖。

## M24.1 公共契约

本节描述 M24.1 的初始覆盖与历史验收；M24.2/M24.3 的新增覆盖、Store 所有权和事件字段
以各自小节为准。预算、隐私、同步有损投递与 panic 隔离原则继续适用。

`wasmd-runtime` 定义 `Observer: Send + Sync`、`ObserverHandle`、`RuntimeEvent` 和
`ObserverStats`，`wasmd` 重导出。全部只使用 Rust 标准库。
使用 `Config::with_observer(Some(handle))` 显式启用，默认 `None`。

每次正常返回的被观测操作最多交付一个 **完成事件**，不是 start/end 配对 span。
事件仅包含以下字段：

- `operation`: `Compile` / `Instantiate`。
- `artifact`: `Core` / `Component`。
- `outcome`: `Success` / `Failure`；不提取错误正文。
- `elapsed_ns`: 单调时钟测得的纳秒数，饱和为 `u64::MAX`，不含当前回调耗时。

当前标签组合上限为 2 × 2 × 2 = **8**。时间只能作为数值，不能作为标签。
没有名称、模块 hash、路径、WIT/import/export 名、参数、环境、源码、内存、异常值，
也没有 Store/Instance/Module 引用。事件 `Copy`；内核不保留事件、不创建队列/线程。
嵌套操作的时间为 inclusive duration，不应求和当作互斥 CPU 时间；不保证跨线程时间顺序。

### 入口覆盖矩阵

| 入口 | M24.1 行为 |
| --- | --- |
| `Engine::compile` | 一个 Core Compile，含解码/校验/后端准备失败 |
| `Engine::compile_text` | 一个 Core Compile，含文本解析失败；不重复计数 binary compile |
| `Engine::compile_component` | 一个 Component Compile，内嵌 Core/嵌套 component 不另计 |
| `Engine::instantiate` | 一个 Core Instantiate，含链接、资源和 start 失败 |
| `Engine::instantiate_component` | 一个 Component Instantiate，含内部 Core 初始化 |
| portable `deserialize*` | 缓存检查通过后，底层重新编译产生 Compile；缓存检查失败本身无事件 |
| native deserialize、直接 `Module::new` / `Component::new` | 未覆盖，不声称已有编译/实例化全路径 hooks |
| `preinstantiate` / `InstancePre::instantiate` / low-level Instance API / snapshot restore | 未覆盖，后续扩展需单独定义，不能从 Engine 入口覆盖推断 |
| Store 调用、host、trap/fuel、GC、池、CLI | 未接入，后续阶段处理 |

普通 Rust 运行时 unwind 不伪造完成事件、不被 observer 层吞掉。
Wasm trap 等正常 `Err` 返回只映射为 Failure，原错误和 fuel/执行结果不变。

### 预算与投递策略

`ObserverHandle::new(Arc<dyn Observer>, max_events)` 的预算作用于 **handle 整个生命周期**。
Config/Engine/handle 克隆共享预算；不是每个模块、Store、请求或线程重新计数。0 禁止交付。
预算耗尽不报运行时错误；重建 handle 才开始新预算。M24.1 Engine 配置不可热替换，
需要长期滚动采集的应用应安排显式 Engine/handle 生命周期；热替换留待集成阶段评估。

同步回调只在操作返回且内部锁已释放后调用。同一 handle 以非阻塞原子门闩序列化：
重入/并发遇到活跃回调即丢弃事件，**不会等待 observer 的锁或队列**。普通操作照常执行。
不同 handle 不共享预算或门闩。回调可触发运行时工作，但不得等待回调/执行互相依赖的任务。
本实现是有损诊断通道，不是精确审计日志或绝不丢失的指标流；适配层必须呈现 suppressed。

`attempted` 包含 panic 回调，永不超过预算；`suppressed` 饱和增长。
并发 snapshot 不是多字段原子快照。预算耗尽/隔离后的抑制在操作进入时计数，其他抑制
在返回投递时计数，因此运行时 unwind 情况不能用计数器推算精确完成次数。
关闭时仅配置分支；耗尽/隔离后不读取时钟，但维护 suppressed 原子计数仍有成本。

### Panic、信任与生命周期

observer 是可信宿主扩展，不是安全沙箱。普通 unwind panic 被捕获并永久隔离该 handle，
不替换已完成操作的 `Ok`/`Err`。自定义 panic payload 的析构也受第二层捕获保护；极端情况
会有意遗忘第二次 panic 的 payload，最多一次/handle，大小受宿主控制，不能声称绝对内存上界。
标准 panic hook 仍会执行并可能输出消息；`panic=abort`、abort、OOM、阻塞及回调外部副作用
不在隔离保证内。回调本身及其存储/队列必须由适配层限额，内核无法强制其耗时和内存。

Handle 的 Debug 不调用 observer 的 Debug，也不输出其内容。Module/Store/Instance 在本阶段
不持有 observer；应用自行创建的 observer→Engine→observer Arc 环须自行解除。

## 使用与验收

可运行示例：[observer.rs](../crates/wasmd/examples/observer.rs)。

```powershell
cargo run -p wasmd --example observer --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-1.ps1
```

### M24.1 本地验收记录（2026-09-06）

Windows x86_64 / Rust 1.85.1，本次使用 `--locked -j 1` 串行运行；没有新增或升级依赖。
完整脚本已通过，日志在 `target/m24-1-acceptance/`：

| 门禁 | 结果 |
| --- | --- |
| 工作区 all-features | 568 passed / 0 failed / 2 ignored，63 个测试目标；ignored 为原有测试 |
| facade + runtime no-default-features | 304 passed / 0 failed / 0 ignored，22 个测试目标 |
| observer 专项 | 15 项，重复 20 轮全部通过；编译/实例化测试覆盖 Interpreter 与 Cranelift |
| workspace all-targets/all-features Clippy | `-D warnings` 通过 |
| facade + runtime no-default-features Clippy | `-D warnings` 通过 |
| `cargo fmt --all -- --check` / `git diff --check` | 通过 |
| M23 Rust DWARF fixture | 重新编译并显式启用环境变量后参与上述回归 |
| observer 示例 | `completed operations: 2`；attempted=2 / suppressed=0 / panicked=false |

专项包括默认关闭/显式禁用、Core 文本/二进制错误、Component 编译/链接错误、start trap、
原错误保留、fuel/调用结果不变、缓存入口边界、0/1/7 预算与克隆、普通/析构 panic、
运行时 unwind、同线程重入、跨线程活跃回调、8×100 并发预算，以及 observer 生命周期。

首次完整门禁发现新增 fuel 回归测试把 `set_fuel(u64)` 写成了 Option，修正测试后完整重跑通过。
系统 PowerShell 策略未修改，`-ExecutionPolicy Bypass` 仅作用于验收进程。

本次没有重新运行全量 Core/Threads 规范 runner、跨平台 CI 或性能基准，不能把 M23 的历史
证据当作 M24 新结果；这些属于 M24.5 最终验收。没有提交或推送 GitHub。
**M24.1 已完成。**

## M24.2：Core 执行事件

### 启用与所有权

新增 `Store::set_observer(Option<ObserverHandle>)` / `Store::observer()`。
`Engine::new_store`、`new_pool_store`、`new_allocator_store` 从 Config 继承同一个 handle；
低层 `Store::new` / `Store::default` 仍默认关闭。已有 Store 不因使用其他 Engine 实例化
而自动更换策略。Store 克隆共享预算，不复制 continuation、开始时间或在途 span。

Core call 在 **第一次有效 resume** 采样策略；HostCall 在每次 host dispatch 开始时采样。
已开始的两者独立保留各自的原 handle，包括跨线程移动与 Pending；Store 切换/关闭策略
仅影响以后开始的调用/host dispatch。途中尚未触发的下一个 host 可以使用新策略，
而外层 Call 仍使用旧策略。Store/在途 observation 会保留 observer，但事件本身仍不保留
Store、实例、代码或 guest 引用。更换策略不重置旧 handle 的共享预算。

### 事件与精确边界

| 事件 | 定义 |
| --- | --- |
| `Call` | 一次 `CoreContinuation` 从首次有效 resume 到 Ready/同步等待 abort 的终结结果；普通 Wasm 内部调用、tail call 不另计 |
| `HostCall` | 一次 Core host dispatch 尝试；覆盖普通、Caller、Store-aware、resumable、Future/Caller-Future 六种 host；工厂、所有轮询及结果类型检查合并成一次 |
| `Trap` | 逃出一个 Core continuation 的结构化 Trap；不是每条故障指令或每层 Wasm frame 一个事件 |
| `Fuel` | Core call 结束时 Store 仍启用 metering 才发一次剩余量快照；不修改计量点、不增加逐指令回调 |

`Func::call`、`Instance::invoke`、start 函数和 `AsyncExecutor::call/invoke` 复用同一入口，
不会因多层 wrapper 重复发 Call。Component Model 内部通过 Core continuation 的工作也
在覆盖内，但 **不是完整的组件级 call/资源调度 hooks**；纯 component host 调用不冒充
Core 调用。preinstantiation/池/快照路径上的 start 只要实际进入 Core 就会产生 Call；
这些低层实例化路径仍没有新的 Instantiate 事件。
直接调用 `set_fuel` / `clear_fuel` / `native_checkpoint` / `check_interrupt` 不发事件；
它们的 const/API 和计量语义保持不变，Fuel/Trap 只在上述 Core 边界汇总。

HostCall 是 dispatch 尝试，可能在 fuel/中断检查、async-required 或工厂阶段失败，
不保证宿主 callback 已执行。普通 Wasm 内部多次 host dispatch 每次各有一个 HostCall。
`HostWithStore` 重入形成独立 continuation：内部失败被宿主处理后，内部 Call/Trap 仍是
Failure，外部 HostCall/Call 可以 Success。若错误被向外传播，会在每个逃出的 continuation
各有一个 Trap；不能据此计算“唯一故障次数”。同一 continuation 中被 Wasm handler 捕获
的异常不产生 Trap，host 抛出的异常仍可产生 HostCall Failure。

普通完成顺序是 HostCall（如有）、Call、Trap（有终结错误才有）、Fuel（有 metering 才有）。
这些是独立的、有损的事件，不是原子批次；预算、重入/并发抑制或 observer panic 可能截断
这个序列。回调重入产生的其他事件也可能插入，不能依赖全局连续排序。

### Pending、取消和错误入口

- 任意多次 Pending 不产生重复 Call/HostCall 或 fuel 快照；时间包括暂停与调度等待。
- `Cancelled` / epoch / fuel / 恢复 call-depth 失败正常终结已有观测，不重放 host factory。
- 同步 atomic wait 的阻塞退出路径与正常 Ready 共享终结逻辑；atomic wait 本身不是 host call。
- 已完成 continuation 再 resume 不发事件。参数校验、缺失 export、失效弱实例等创建前错误
  没有开始 continuation；AsyncExecutor admission 拒绝/未执行的排队任务不是 Core call。
- 不同 Store resume 是 API 误用：维持原来的终结和资源清理行为，放弃原观测，不给任一
  Store 伪造执行 Trap。直接 Drop 未开始/挂起的 continuation 同样没有回调或虚构 Cancelled。
- `AsyncCall` Drop 只发起协作取消；如果工作线程继续执行并观察到取消，它会正常发终结事件。
  单纯 Rust unwind 不在 observation 的 Drop 内发事件；外层 executor 将其转成的任务错误
  不追补一个虚构的 Core 完成。原有 host panic 转换成 Trap 的路径则正常观测。

### 固定标签与数值

`RuntimeEvent` 新增 `trap: Option<ObservedTrap>` 与 `fuel_remaining: Option<u64>`。
`ObservedTrap` 为 10 个固定类别：Fault、ResourceLimit、FuelExhausted、Cancelled、
EpochDeadline、ProcessExit、ProcessSignal、Exception、Host、AsyncRequired。
进程退出/信号是明确区分的控制类别，不当作普通 guest fault；不记录 status/signal 数字。
错误文本、异常 tag/payload、函数名、参数等均不读取或格式化。

保守标签上限为 6 个 operation × 2 个 artifact × 2 个 outcome × 11 个可选 trap 值 =
**264**，实际有效组合更少。`elapsed_ns` / `fuel_remaining` 必须作为测量，不能作为标签。
Compile/Instantiate 的新增字段均为 None；Call/HostCall/Trap 的错误类别只在失败时存在。

Call/HostCall duration 从开始采样到本边界终结，不包含该边界自己的 observer 回调；它是
inclusive wall duration，不是 CPU 时间，可能包含嵌套回调。Trap/Fuel duration 固定为 0，
不能把它们累加到 Call duration。Fuel 的 outcome 仅在返回 `Trap::OutOfFuel` 时为 Failure，
其他终结错误的 fuel 快照为 Success。宿主也可以主动返回某种 Trap，标签分类不是根因证明。

Fuel 是 **终结剩余量 gauge**，不是消耗 delta：宿主或暂停期间可充值/清除/启用 fuel，
所以不得将初值减末值当作本次消耗，嵌套调用也不适合相加。关闭观测时不读取时钟；
预算已耗尽/隔离的 observation 也不读取时钟，终结时仍维护饱和 suppressed 计数。
默认 continuation 增加两个可选观测状态字段，结构尺寸不是零成本；性能证据留至 M24.5。

### 回调安全边界

完成通知点不额外持有 observer 队列/互斥锁，不在 GC/pool 锁或 frame 析构内调回调。
但是 Core 调用可能本来就位于宿主、组件或 embedding 的临界区内；不能保证调用者外层
没有持锁。observer 必须短小，优先只更新原子计数或尝试写入有界非阻塞队列，不能等待
同一 Store/组件或依赖当前调用完成的工作。直接/跨线程 observer 重入仍可能丢事件。
异步、耗时 I/O 和导出器由后续独立适配层实现，不在 runtime 内启动。

### 示例与验收

[execution_observer.rs](../crates/wasmd/examples/execution_observer.rs) 使用固定计数器，
只在 main 的调用结束后打印 guest 示例结果，observer 本身不输出 guest 值。

```powershell
cargo run -p wasmd --example execution_observer --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-2.ps1
```

示例预期：`result: [I32(42)]`，`call=1 host=1 trap=0 fuel=1`。

### M24.2 本地验收记录（2026-09-06）

Windows x86_64 / Rust 1.85.1；完整 `check-m24-2.ps1` 最终重跑通过。
所有 Cargo 命令使用 `--locked -j 1` 串行执行，没有新增或升级依赖。
日志和规范报告：`target/m24-2-acceptance/`。

| 门禁 | 结果 |
| --- | --- |
| 工作区 all-features | 584 passed / 0 failed / 2 原有 ignored，64 个测试目标 |
| facade + runtime no-default-features | 320 passed / 0 failed / 0 ignored，23 个测试目标 |
| 20 轮专项 | 每轮 15 项 observer 基础 + 16 项执行 observer + 15 项 Core backtrace，全部通过 |
| workspace all-targets/all-features Clippy | `-D warnings` 通过 |
| facade + runtime no-default-features Clippy | `-D warnings` 通过 |
| format / git diff check | 通过 |
| Rust DWARF fixture | 重新编译并显式开启后参与 embedding 回归 |
| 执行观测示例 | `[I32(42)]`；call=1 / host=1 / trap=0 / fuel=1 |
| Interpreter Core | 258 文件，65,294 directives 通过 |
| Cranelift Core | 258 文件，65,294 directives 通过 |
| Interpreter / Cranelift Threads | 各 13 文件、551 directives 通过 |

四份规范报告 failed/disputed/deferred/skipped 全为 0。Core 基准正文与内容 manifest 检查
通过；Threads 固定 revision 为 `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`，本地 checkout
无变更。全量规范 runner 使用默认关闭观测；开启观测的双后端对比由执行专项覆盖，不能
把默认配置的全量规范报告宣称为 observer-on 全量规范结果。

开发过程中先更新了 M24.1 的三项断言，以反映 Store 继承和 start Call/Trap 的新增契约；
专项池测试改用已有 PoolConfig 的显式字段，修正了数字常量的 Clippy 格式。
首次完整门禁在示例命令注释缺少 Markdown 反引号处停止，修正文档注释后完整重跑通过。
本次没有修改燃料计量点、取消/异常优先级、GC/pool 算法或执行调度，也没有运行远端 CI、
性能基准、提交或推送 GitHub。性能/最终综合验收仍留在 M24.5。

**M24.2 已完成。**

## M24.3：GC 与池状态

### 覆盖与事件

新增 `ObservedArtifact::Runtime`，用于不属于某个 Core/Component 文件的 Store GC 域或
共享池状态。`RuntimeEvent.resources` 是 `Option<ResourceObservation>`，GC/Pool 两种
互斥、固定大小、Copy 的快照，不保留模块、Store、实例、内存、tag 或 guest Value。
原有事件的 `resources` 均为 None。

| 入口 | 事件与采样时机 |
| --- | --- |
| `Store::collect_gc` | `GcCollect`，完整回收、弱注册表整理和记账结束后 |
| GC 分配压力触发的 full collection | 同一个 `GcCollect`，`pressure=true`；不是每次分配一个事件 |
| `Store::collect_gc_step` | `GcStep`，包括 Idle、Progress、PassComplete、Deferred、BudgetTooSmall、ReleaseRequired、InvalidBudget，以及入口中断 |
| `Store::release_gc_pending` | `GcRelease`，显式释放完成后；0 个 pins 也可观测 |
| `InstancePool::instantiate` / allocator 自动 admission | `PoolAdmission`，admission + initialization 正常返回后，覆盖成功、过大、池满和初始化失败 |
| `InstancePool::observe_state(&handle)` / `InstanceAllocator::observe_state(&handle)` | `PoolState`，显式投递同一记账锁下的累计状态快照 |

完整 collect 内部的 pending release **并入 GcCollect 的 released_pins**，不会再发
GcRelease。read-only `gc_stats` / `metrics` / `snapshot_metrics` 不回调；重置 GC pass、
分配/单对象 Arc 释放、trim idle 本身也不发事件。快照缓存统计仍通过原 API 读取，
没有新增 image-cache 事件。自动 allocator 的内部绑定与显式 pool 都只走一次 admission
观测入口；Component 内的 Core admission 复用此入口，不声称是完整 component-level 池事件。

### GC 数值与状态语义

`GcObservation` 包含共享分配域的 live_objects/live_bytes、当前 Store 的 pending pins，
full collection 的 scanned_objects/scanned_values/deferred、可选原始 `GcStepReport`、
本次 released_pins 与 pressure 原因。所有计数、字节数和时间都是数值测量，不能作标签。

`released_pins` 是卸下的 candidate pin 数量，**不是 reclaimed object 数量**；live 数值
也可能受共享分配域中其他 Store/外部根释放影响，不能用相邻快照差冒充单次精确回收量。
每个 GC ledger 快照在锁下拷贝后立即解锁，但 ledger、Store 注册表和 step 状态之间没有
新的跨线程原子事务。`GcObservation.deferred` 仅描述 full collection；step 的 Deferred
以 `step.status` 为准。

GC 返回 `Ok(report)` 时 outcome 为 Success，即使状态是 InvalidBudget、Deferred 或
ReleaseRequired；这保留原 API 的控制语义，不表示已回收垃圾。GcStep 在入口 Cancelled /
EpochDeadlineReached 时发一个 Failure 事件，trap 只包含固定类别，step=None，不改变
原有 GC steps 计数、进度或 pending ownership，也不额外发 Core Trap 事件。
显式 release 在取消后仍可调用。宿主 destructor 的 Rust unwind 不伪造 GcRelease 完成。

### admission、reuse 与最终 release

`PoolObservation.status` 是五种固定类别：Initialized、Exhausted、ReservationTooLarge、
InitializationFailed、Snapshot。`metrics` 为现有 `PoolMetrics` 的数值快照，新增
`released: u64`：最后一个 Reservation 所有者销毁时恰好增加一次，饱和增长。
该计数属于常规池记账，即使 observer 关闭仍可由 metrics 读取。

租约 Drop 不是退款：克隆 Instance、逃逸 memory/table/function、失败初始化被 Store
保留的状态都可能继续占额度。Reservation 最终 Drop 只在现有锁内更新累计计数和余额，
**不调用 observer、不保留 observer、不排队事件**。reuse hit/miss/eviction 也仍由现有
allocation 缓存路径记账，不逐次同步回调。

因此 release/reuse 的交付形式是 **累计状态快照，不是无损的逐次状态变更流**。应用可在
显式安全边界调用 `observe_state`，或在下一次 PoolAdmission 的共享 metrics 中看到变化。
重复快照的 released=1 仍是累计 1，不能累加成两次 release；并发快照可以包含其他请求的
工作，不可当作本请求的 delta。调用者若要区分多个池，应在有界、应用配置的 adapter
实例中分组，内核不会生成 pool ID、路径、模块 hash 或其他高基数标签。

### 锁、析构和默认成本

GC 通知在 candidate 图锁和 ledger 记账锁释放后；PoolAdmission 通知在 initialization、
Attempt 失败记账以及 image-cache 临界区退出后；PoolState 拷贝 metrics 的 guard 也先
销毁再投递。探针验证 callback 可读取相同 ledger、取得候选对象锁、读取 allocator
snapshot metrics，以及重入 pool metrics/trim。回调造成的同 handle 嵌套投递仍有损抑制。
这些保证只针对被观测边界自身持有的锁，不能保证 embedding/宿主外层没有持锁。

PoolStore Drop 中原有 cleanup 会调用 full GC，故在清理前取走 observer 策略，保持
该 handle 的局部所有权但禁用清理内回调。显式 full collect 仍通知；普通 Store/lease/
memory/Reservation/GC charge 的 Drop 都没有新增 `on_event` 调用。应用 observer 自己的
析构、副作用与 Arc 环仍由应用负责，不能把可信宿主回调当作沙箱。

默认关闭时不构造资源快照，不额外获取 ledger/pool snapshot 锁，不读取 **观测计时器**；
GC 原有 pause 统计仍照常计时。启用但预算耗尽时不读取观测时钟，不过当前实现仍采集
固定大小快照并维护 suppressed，不能声称该路径零成本。RuntimeEvent 增大为固定大小
资源 union，PoolMetrics 多一个累计计数；结构尺寸和开启/关闭成本留到 M24.5 实测。
没有改动 GC 候选/预算/回收算法、池容量/复用算法、fuel 或取消优先级。

标签域是固定 enum/布尔：operation 11、artifact 3、outcome 2、可选 trap 11、resource
kind 3、可选 GC step status 8、pressure/deferred 各 2、可选 pool status 6；只使用对应
事件实际适用的标签，不把计数/字节/时间纳入标签。M24.2 的 264 上限是当时旧事件范围，
不再作为 M24.3 所有事件的总上限。

### 示例与验收

[resource_observer.rs](../crates/wasmd/examples/resource_observer.rs) 展示只更新固定原子
计数器、不在回调内 I/O，并对累计 released 使用赋值而不是累加。

```powershell
cargo run -p wasmd --example resource_observer --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-3.ps1
```

预期输出：`gc=1 admission=1 snapshot=1 released=1`。

### M24.3 本地验收记录（2026-09-06）

Windows x86_64 / Rust 1.85.1，`check-m24-3.ps1` 完整通过；Cargo 全程
`--locked -j 1` 串行执行。无新增或升级依赖，日志位于 `target/m24-3-acceptance/`。

| 门禁 | 结果 |
| --- | --- |
| 工作区 all-features | 597 passed / 0 failed / 2 原有 ignored，65 个测试目标 |
| facade + runtime no-default-features | 333 passed / 0 failed / 0 ignored，24 个测试目标 |
| 20 轮 embedding 回归 | 每轮 91 项，包括 observer 基础/执行/资源、backtrace、GC policy/steps、instance pool |
| 20 轮底层 GC 锁探针 | 每轮 2 项，图锁与 ledger 锁外回调、析构 unwind 不伪造完成 |
| Clippy 双配置 | workspace all-targets/all-features 与 facade/runtime no-default，均 `-D warnings` 通过 |
| format / git diff check | 通过 |
| Rust DWARF fixture | 重新编译并显式启用，参与上述回归 |
| 示例 | `gc=1 admission=1 snapshot=1 released=1` |
| Interpreter / Cranelift Core | 各 258 文件、65,294 directives 通过 |
| Interpreter / Cranelift Threads | 各 13 文件、551 directives 通过 |

四份规范报告 failed/disputed/deferred/skipped 均为 0。Core 规范正文基准及 manifest 校验
通过；Threads 固定 revision 校验通过且 checkout 无变更。规范 runner 使用默认关闭
observer 的配置，开启观测由专项覆盖，不宣称 observer-on 的全量规范结果。

新增 11 项资源集成测试和 2 项底层探针，覆盖：完整/分步/显式释放、pressure、空状态和
非法预算、挂起释放要求、中断、保留事件不持有 guest 根、池满/过大/初始化失败、逃逸内存
推迟退款、缓存复用与 trim、PoolStore 析构不回调、image/accounting 锁外读取、并发 160 次
reservation 仅退款 160 次、重复快照、重入抑制，以及预算耗尽/observer panic 不改原结果。
M24.2 的显式 GC 回归已更新为同时检查新增 GcCollect 与原有执行事件顺序。

未运行远端 CI 或性能基准，未提交/推送 GitHub；结构尺寸及开启成本继续留在 M24.5。
**M24.3 已完成，下一阶段为 M24.4（独立指标适配 crate）。M24 整体尚未完成。**

## M24.4：独立有界指标适配器（已完成）

新增 `wasmd-observability`，不反向修改 runtime/facade 的依赖与默认配置。
公共入口为 `Metrics::new(max_events)` / `observer()` / `snapshot()`，快照支持固定行查询、
遍历和固定 schema 数值访问。完整用法与边界见 [指标适配器说明](M24_METRICS_ADAPTER.md)。

- 66 组 operation/artifact/outcome 标签、10 个固定延迟桶、饱和事件/延迟计数和 10 类逃逸
  trap 计数；瞬时 Trap/Fuel/PoolState 不伪造延迟样本。inclusive duration 不等于 CPU 时间。
- 固定大小 Snapshot；最近 fuel/GC/pool 报告只赋值，不累加重复累计快照；跨池/跨域共享
  实例只保留最后到达的资源值，应用显式限定采集范围，不生成无界身份标签。
- callback 不等待快照锁，不分配标签/事件容器，不导出或做网络 I/O；锁竞争/poison 有损
  返回，保留 dropped、rejected 和内核 suppressed/panicked 等健康数据。不是精确审计流。
- `tracing` feature 显式输出快照日志，不伪造执行 spans；`opentelemetry` feature 为固定
  u64 Gauge bridge，累计桶最多 683 点/快照，不冒充原生 OTel Histogram/Counter delta。
  导出在应用路径调用，不在 guest callback；应用负责 provider/SDK、顺序、调度和传输。
- 沿用 tracing 0.1.44，新添 OTel API 0.32.0（不含 SDK），均关闭默认 features；保持
  Rust 1.85.1。逐块复核后所有既有 lock package/dependency 内容不变，只新增本地 crate
  和 OTel API。Cargo 自动重选的三处 Windows 传递依赖已还原，并在最终锁文件下复跑。

### M24.4 本地验收（2026-09-06，Windows x86_64）

复跑命令：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m24-4.ps1
```

| 检查 | 结果 |
| --- | --- |
| workspace all-features（最终锁文件复跑） | **612 passed / 0 failed / 2 existing ignored**，69 个测试目标 |
| facade + runtime + adapter no-default-features | **346 passed / 0 failed / 0 ignored**，28 个测试目标 |
| tracing-only / opentelemetry-only | 各 14 passed，独立严格 Clippy 通过 |
| adapter all-features | 15 项新增专项：10 聚合/边界 + 3 embedding + 2 导出桥接 |
| 20 轮压力回归 | 每轮 15 项 adapter + 91 项 embedding + 2 项 GC 锁探针，全通过 |
| Clippy / fmt / git diff check / rustdoc | workspace 与最小配置 `-D warnings`、单 feature Clippy、格式和文档构建通过 |
| 默认 normal 依赖树 | 只有 runtime/types/validation，没有 tracing / OTel 或 SDK |
| 真实 Rust DWARF fixture | 重新构建并在回归中显式启用，包括最终锁文件的 workspace 复跑 |
| metrics 示例 | `[I32(42)]`，`calls=1 samples=1 suppressed=0 dropped=0` |
| Interpreter / Cranelift Core | 各 **258 文件 / 65,294 directives** 通过 |
| Interpreter / Cranelift Threads | 各 **13 文件 / 551 directives** 通过 |

规范四份报告 failed/disputed/deferred/skipped 均 0；Core 正文基准与 Threads 固定 revision
保持不变，Threads checkout 无改动。规范 runner 仍为 observer 默认关闭配置；有观测模式
由专项覆盖，不宣称 observer-on 的全规范或性能结果。

日志位于 `target/m24-4-acceptance/`；最终工作区证据为 `workspace-final-lock.log`，脚本
标准运行对应 `workspace.log`。单元测试覆盖精确桶边界/0/MAX/溢出、预算与 clone、busy/
poison 丢失、并发快照一致性、无 guest 标签、GC/pool 极端数值、重复累计快照和导出值、
导出重入/异常与内核隔离边界；未声称对所有任意自定义 RuntimeEvent 做完整语义校验。

未运行远端 CI 或性能基准，未提交/推送 GitHub。
**M24.4 已完成。下一步 M24.5：embedding/CLI 显式集成、关闭/开启成本证据和最终边界审计；
M24 整体仍未完成。**

## M24.5：显式 CLI 集成与最终验收（已完成）

新增 `run --metrics PATH [--metrics-events N]`，包括组件 run 路径；默认关闭、只创建新文件、
终结时在 guest 路径之外写有界 JSON。成功/错误/超时/非零 WASI 退出状态保持，导出失败
仅尽力告警，不从 Drop/panic 导出。serve 周期采集和 HTTP scrape 明确不在本阶段范围。
新增应用自主管理预算窗口的 embedding 示例，以及 off/noop/zero/metrics 四模式成本基准。

Windows x86_64 / Rust 1.85.1：工作区 **622 passed / 2 existing ignored**，最小配置
**346 passed**，每轮 **91 embedding + 15 adapter + 7 CLI + 2 锁探针** × 20 轮通过；
严格 Clippy、格式、文档、DWARF 和示例通过。双后端 Core 各 **65,294**、Threads 各 **551**
directives 全通过，failed/disputed/deferred/skipped 均 0。release **180 个测量单元**与
10 个校验器负向用例通过，原始样本/来源 hash/门禁日志已归档。成本有可测增量，不宣称零开销。

详见 [最终验收与覆盖边界](M24_FINAL_ACCEPTANCE.md) 和
[观测成本证据](M24_OBSERVABILITY_COST_EVIDENCE.md)。没有提交/推送或远端 CI。
**M24.5 与 M24 已完成；下一阶段为 M25：稳定 C API 与多语言 bindings 基础。**
