# Wasmd 1.x 顶级运行时优化路线图

> 状态：执行中
> 建立日期：2026-08-27
> 当前版本：Wasmd 1.0.0
> Core 基线：`WebAssembly/spec@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`

## 1. 目标

Wasmd 1.0 已完成锁定 WebAssembly Core 3.0 基线的解析、验证、实例化和解释执行，
并具备 WASI Preview 1、稳定 Rust API、CLI、资源限制、规范测试、模糊测试和发布
加固。1.x 阶段的目标不再只是扩大指令覆盖率，而是把 Wasmd 建设成同时满足以下
条件的顶级 WebAssembly 运行时：

1. **标准优先**：实现 Component Model、WIT、Canonical ABI 与版本化 WASI，
   不创建私有 guest ABI。
2. **正确性可证明**：解释器始终保留为语义真值后端；所有优化后端持续差分。
3. **默认安全**：无环境权限、无网络权限、资源有界，所有外部输入均不可信。
4. **性能可量化**：编译、实例化、调用、内存和并发均有固定基准与回归预算。
5. **生产可运营**：具备异步、池化、诊断、回溯、指标、跟踪和稳定嵌入接口。
6. **生态可移植**：组件可以跨语言组合，并通过标准 `wasi:http` 运行服务。

## 2. 当前基线与已确认差距

本节的 2026-08-27 表格是历史启动快照，不是当前完整支持清单。WASI 0.3.0 的后续验收见
[M17](M17_ASYNC_WASI_03.md)；2026-09-07 新增 [M28：WASI 0.3.1](M28_WASI_031.md)，
按用户优先级开始执行，不免除 M25.5 和跨平台待验收条件。

2026-08-27 对当前工作树执行：

```text
cargo test --workspace --all-features --locked
```

结果为 **105 个测试通过、0 失败**。1.0 发布证据仍为 258 个 Core WAST 文件、
65,294 条 directives、0 失败、0 跳过。

| 领域 | 当前状态 | 目标状态 | 优先级 |
|---|---|---|---|
| Core 3.0 | 锁定基线完整通过 | 持续升级、特性可配置、提案独立启用 | P0 |
| WASI 0.1 | 常用 command/filesystem API | 完整兼容面、rights 语义与官方测试 | P0 |
| Component Model | Registry 能分析，运行时不能执行 | 组件解析、验证、链接、组合与 Canonical ABI | P0 |
| WASI 0.2 | 未实现 | `wasi:cli`、`wasi:io`、filesystem、clocks、random | P0 |
| 标准 HTTP | Preview 1 文件交换 service profile | `wasi:http/proxy` / `incoming-handler` | P0 |
| WASI 0.3 | M17.7 HTTP 已完成 | 原生 async func、future、stream、取消与背压；跨 task 收口在 M17.8 | P1 |
| 执行后端 | 无 unsafe 的 AST 解释器 | 优化字节码解释器 + 可选 JIT/AOT | P1 |
| 实例管理 | 每次独立实例化 | 预实例化、池化、快照/COW、并发配额 | P1 |
| Core 新提案 | shared/custom page size 被拒绝 | threads/atomics 等按成熟度 feature-gate | P1 |
| GC | 正确性优先的 cycle-aware tracing | 分代/增量候选、写屏障、暂停时间指标 | P1 |
| 异步嵌入 | 同步 host function | async Store、async host function、协作式 yield | P1 |
| 调试诊断 | 结构化阶段错误 | name/DWARF、Wasm backtrace、core dump、source map | P2 |
| 可观测性 | WASI audit events | runtime hooks、低基数 metrics、tracing/OpenTelemetry | P2 |
| 多语言嵌入 | Rust API | 稳定 C ABI，作为其他语言 binding 基础 | P2 |

## 3. 待优化功能总表

状态使用 `[ ]`、`[~]`、`[x]`。

### P0：标准、兼容性与基础边界

- [x] **M13：Engine 能力模型与后端边界**
  - 定义公开 `WasmFeatures`，每个 Core 提案可查询、可显式启停。
  - 定义 `ExecutionBackend`，保留 interpreter 真值后端并为后续后端留出稳定边界。
  - 模块缓存键纳入 feature profile、后端版本和资源计量版本。
  - `wasmd inspect --json` 输出所需/启用特性，禁用特性返回稳定错误。
- [x] **M14：WASI 0.1 完整性与 filesystem 加固**
  - 补齐 fd/path 元数据、rights、目录遍历、链接、时间与分配接口。
  - 使用基于目录 handle 的解析减少检查与使用之间的竞态窗口。
  - 引入官方/互操作 WASI 0.1 测试矩阵；所有 errno 映射跨平台一致。
- [x] **M15：Component Model MVP、WIT 与 Canonical ABI**
  - 新建独立 component crates，解析和验证 component binary。
  - 实现 records、variants、flags、enums、options、results、lists、strings、resources。
  - 实现 lift/lower、realloc、post-return、resource handle 和组件链接器。
  - 支持 WIT world 绑定、组件组合和结构化 imports/exports 查询。
  - M15.1 已完成独立 component types/binary crates、锁定 binary version/layer、
    bounds-checked section envelope、嵌入 Core Module、递归 Component 与公开 Engine API。
  - M15.2 已完成完整 Component 类型验证、独立索引空间、resource identity/subtyping、
    alias/instance/canonical/start 校验、typed import/export API 与 CLI typed inspect；
  - M15.3 已完成 WIT package/interface/world、use/include、SemVer、本地 deps 依赖图、
    共享类型 arena、稳定诊断以及 Engine/CLI validate/inspect 集成。
  - M15.4 已完成 Canonical ABI memory32/memory64 布局、alignment/padding、flat
    signature 与 variant join、16 参数/1 结果间接传递、字符串编码、memory/realloc/
    post-return 计划以及类型安全的 host value 校验。
  - M15.5 已完成 component linker、Core instance wiring、同步 lift/lower trampoline、
    indirect memory/realloc、generational resource handle、borrow scope、destructor、
    post-return 状态机以及 Engine/CLI 组件执行入口。
  - M15.6 已完成 WIT world 绑定、嵌套 component/instance 组合、outer alias 词法捕获、
    component cache/CLI 契约、上游锁定套件 runner、对齐/realloc 加固和聚合资源限制；
    runner 保留跨组件 resource transfer 与 M17 async 用例的显式失败作为后续兼容性基线。
  - M15.7 已完成跨组件 own/borrow 资源转移、名义类型与析构器来源、instance `eq`
    别名和 outer defined-type 投影，并通过锁定同步套件全部 1,043 条指令；389 条
    async/GC 指令明确归档到 M17，零失败、零隐藏跳过。
- [x] **M16：WASI 0.2 与标准 `wasi:http`**
  - 实现 `wasi:cli/command` 以及 io、filesystem、clocks、random 等稳定接口。
  - 实现 `wasi:http/proxy` / incoming-handler，不再以交换目录作为长期 HTTP ABI。
  - 让 `registry.wasm` 迁移到标准组件服务模型。
  - M16.1 已完成 imported-instance host function 链接、deny-by-default `Wasi02Ctx`、
    `wasi:cli/environment`、`wasi:cli/exit`、稳定/非安全 random 基础接口，以及
    `wasmd run --wasi-02` 的真实组件运行链路。
  - M16.2 已完成 `wasi:io/error`、pollable、input/output stream 全部同步操作、
    splice、写许可/容量限制、显式 stdio/terminal 投影，以及随 guest owned handle
    析构的通用宿主资源载荷。
  - M16.3 已完成 capability-based `wasi:filesystem` preopen/descriptor、文件与目录
    操作、元数据和时间戳、显式 wall/monotonic clocks、timer pollable、确定性时钟，
    并让 component CLI `--dir` 直接投影为标准 WASI 0.2 文件系统能力。
  - M16.4 已完成 `wasi:cli/command` 自动识别、嵌套 `run` 接口调用、result 到进程
    状态的映射、跨 canonical lower/Core 调用的 typed process-exit 传播，以及退出前
    stdout/stderr 转发。
  - M16.5 已完成 `wasi:http/types` 全部同步资源、deny-by-default outgoing-handler、
    authority 白名单，以及 `wasmd serve` 对标准 proxy incoming-handler 的自动托管；
    请求/响应 header、body、fuel 和 deadline 均有界，Preview 1 profile 仅为迁移兼容。
  - M16.6 已将完整 Registry 编译为 `wasm32-wasip2` 组件并导出标准
    `wasi:http/incoming-handler@0.2.4`；UI、包 API、持久化和 Component/WIT 自动分析均
    经标准资源链路端到端验证，不再依赖 Preview 1 交换目录。
  - M16.7 已锁定可机器校验的 WASI 0.2 接口清单、正反 HTTP fixture、资源/能力/
    cancellation/limit 攻击面回归，并将 1,043 条 Component Model 套件、依赖策略、
    SPDX SBOM、接口契约和可复现归档纳入 release gate。

### P1：异步、性能与并发

- [ ] **M17：异步 Store 与 WASI 0.3**
  - async host function、异步导入/导出调用和协作式 yield。
  - 实现 WASI 0.3 的 async func、`future<T>`、`stream<T>`、取消与背压。
  - 同步 API 不被隐式异步化；同步/异步调用约束由类型和错误明确表达。
  - M17.1 已完成 runtime-neutral Future、固定 worker pool、Store 独占移交与完成归还、
    显式取消/cancel-on-drop、panic 隔离，以及按解释器检查点配置的协作式 yield；同步
    API 默认不启用 yield，async host function 与可暂停 Core frame 从 M17.2 开始。
  - M17.2 已完成 typed async host function/linker import、owned Caller/arguments、Waker
    驱动的 Core frame 挂起/恢复、cancellation/epoch wake-up 与同步 `AsyncRequired` 边界；
    Component async canonical continuation 从 M17.3 开始。
  - M17.3 已完成 Component `call_async`/`invoke_async`、调度前 call reservation、跨挂起
    重入排除、typed outcome、自动 post-return，以及 cancellation/trap/panic 安全的
    activation/pending/resource-scope 清理；canonical `future<T>` 从 M17.4 开始。
  - M17.4 已完成全部 canonical future intrinsic、有界代际 readable/writable endpoint
    table、单值 rendezvous、完成事件和四类状态码，并复用 Canonical ABI memory/realloc
    传递 scalar 与动态载荷。
  - M17.5 已完成全部 canonical stream intrinsic、批量 typed rendezvous、显式进度与背压、
    取消/drop 生命周期、代际句柄，以及 waitable-set join/poll/wait 和 future/stream 事件投递；
    跨 component task 传递、subtask 事件与上游 async proposal 收口留在 M17.8。
  - M17.6 已新增锁定 WASI 0.3.0 的独立 host crate 与机器可读接口清单，完成 CLI
    environment/exit、system/monotonic clocks、random、filesystem capability surface、async
    timer wait、`--wasi-03` 和 command discovery；HTTP 与 stream-bearing 跨 component 传递
    分别由 M17.7、M17.8 完成。
  - M17.7 已实现标准 `wasi:http@0.3.0` types/client/handler、stream body、future
    transmission/trailers、出站权限与限额，以及入站 service 托管；通用跨 component task
    传递仍由 M17.8 收口。
  - M17.8 已完成：独立 async conformance profile、类型安全的结构化 future/stream
    注册、native task.return、callback subtask 暂停/恢复、STARTING/STARTED/RETURNED
    事件、背压准入与延迟参数解码、启动前取消、等待集合生命周期/端点传递检查、
    同步 lower 在 callback task.return 后恢复 caller、零长度 stream 握手、部分复制
    进度累计与缓冲区回收、28 位句柄打包和 cancellation/epoch 等待中断已落地。
    显式 Core 调用栈续体、stackful/同步 lift 的 subtask 调度、同步 future/stream 复制挂起、
    callback 非空栈的独占准入和组件本地端点/set/subtask 句柄空间已接入。
    协作式显式线程、资源 nominal identity/类型替换、资源载荷惰性复制、跨任务借用、
    trap poisoning、post-return 守卫及 WASI 0.3 stdio/文件流已实现并补充测试。
    同步 Component profile 已达到 1,118 passed、0 failed/deferred；异步按下述规范正文基准验收。
    资源复合传输采用事务回滚，Component export 按 section 顺序加入 index space，
    文件 append 使用 OS append handle。锁定 async profile 为 259 passed、0 failed、
    55 normative-prose disputes、0 deferred/skip；精确冲突清单见
    `docs/M17_8_SPEC_DISCREPANCIES.md`。当前 host profile 明确不授予网络 capability。
- [x] **M18：紧凑字节码与优化解释器**
  - 验证后 lowering 到紧凑、预解析分支目标和类型信息的 Wasmd IR。
  - 合并 fuel 检查、减少 Value 装箱和 dispatch 开销，保持逐指令精确 trap。
  - 与 AST 解释器运行规范、随机和应用级向量的持续差分测试。
- [ ] **M19：可选 Cranelift JIT/AOT 后端**
  - JIT/AOT 作为独立 feature/crate，不改变默认可移植解释器的安全声明。
  - 机器码缓存签名、目标三元组、CPU feature、版本和完整性全部校验。
  - fuel、epoch、trap、GC roots 和 host boundary 与解释器语义等价。
  - 如必须使用 unsafe，仅隔离在最小执行内存边界并记录安全不变量。
  - M19.1 已完成：独立可选 `wasmd-cranelift` crate、Cranelift 0.116.1、真实 JIT 调用、
    PIC AOT object、目标/version/SHA-256 元数据及单文件 unsafe 边界。尚未宣称任意 Wasm
    已使用 Cranelift；后续 lowering、Store 语义桥接、签名缓存与差分门禁见 M19 文档。
  - M19.2 已完成：严格纯整数直线函数的 Wasm lowering、可选 Cranelift backend、逐函数
    M18 解释器回退、真实模块覆盖率，以及精确 fuel/协作让出保护。
  - M19.3 已完成混合运行时桥接：函数内部原生整数算术与调用/内存/表/global/GC/续体
    共用 Store 和逐指令检查；Component 预编译并共享嵌套 Core 模块。覆盖率区分整函数
    原生、混合、纯解释三类，并修复整函数 JIT 值栈上限和 trap 优先级。状态指令继续由
    解释器执行。
  - M19.4 已完成整函数原生代码内的逐指令检查点，以及显式可信公钥授权的 Core 模块
    Ed25519 签名机器码缓存；校验源码、IR、代码、CPU/目标和版本后直接加载缓存函数。
    Component 整体原生缓存尚未提供；全面差分、跨平台和性能验收留在 M19.5，M19 仍未完成。
  - M19.5 已补齐三后端语义差分、实际系统链接 AOT 执行、带覆盖率的后端可选 Core
    测试工具和 release 基准。Windows x86_64 上解释器/混合 Cranelift 均达到 65,294 passed、
    0 failed；Linux/macOS/x86_64/ARM64 CI 已配置但尚未远端运行，发布验收仍保持未勾选。
- [ ] **M20：实例池、预初始化与快照恢复**
  - 分离 module pre-instantiation、linking plan 和每实例可变状态。
  - 池化 memory/table/stack/GC heap；设置并发实例和总预留内存上限。
  - 支持只读初始化快照和安全的 copy-on-write 恢复路径。
  - 针对 server workload 建立冷启动、热启动和高并发基准。
  - M20 分为预链接、池准入/租约、分配复用、初始化快照和服务验收五个阶段，见
    `docs/M20_INSTANCE_LIFECYCLE.md`。M20.1 已完成，提供 `Engine::preinstantiate` / `InstancePre`，
    复用导入绑定及不可变类型元数据；模块自有状态和 start 仍按每个 Store 独立初始化。
    336 项工作区测试及解释器/混合 Cranelift 的两轮完整 Core suite 通过。尚不复用活实例、
    不执行快照恢复，M20 总项保持未勾选。
  - M20.2 已完成，提供 `InstancePool` / `InstanceLease`、原子名额/逻辑内存表容量预算及指标；
    预留跟随模块自有资源、导出句柄、续体和失败实例生命周期，初始化期间不持有池锁。
    346 项工作区测试及两种后端的完整 Core 回归通过。不复用活实例，不将宿主导入、
    GC/栈或进程 RSS 混入当前容量承诺。
  - M20.3 已完成显式有界的 memory/table/locals/operand、GC payload 与 Store 追踪槽位复用；释放时
    清零字节、清除所有引用，导出句柄和续体继续阻止过早回收。池化 Store 使用全新的
    identity/fuel/取消状态/deadline，并在销毁时取消等待、清理失败实例和不可达 GC 环。
    活实例及 GC 对象本身不复用。
  - M20.4 提供绑定原计划/后端的进程内初始化快照；显式排除导入、start 和 GC 构造型初始化，
    检查 payload 预算与目标 Store 策略。内存采用整缓冲区 COW，函数引用按索引重新绑定，
    globals/tables/passive segments 独立恢复。
  - M20.5 已接入显式 `serve --lifecycle fresh|pool|snapshot`、跨请求/嵌套 Component 的共享
    准入预算和有界镜像缓存；WASI context、导入、Store 和活实例仍逐请求创建。
    服务支持有界执行并发/请求队列、容量 503、初始化至 handler 的取消计时和 JSON 指标；
    提供真实 HTTP 回归、冷/热/并发/p95/p99/首写 COW 基准。平台 CI 已配置但未远端运行，
    M20 发布验收总项继续保持未勾选；本地证据见 `docs/M20_INSTANCE_LIFECYCLE.md`。
  - M20.5 收尾已跑通最终代码的标准 ThinLTO release CLI、15,600 次热请求的 Core 基准及
    Registry 306 次真实 HTTP 验证，另有 50 项 release 回归全部通过。HTTP 修复改为精确依赖
    `wasmd-tiny-http 0.12.0-wasmd.1`，包清单/许可证/调度回归及实际归档解包编译均通过；
    不再依赖仅在工作区生效的 Cargo patch。尚未发布 crate，
    跨平台远端 CI 仍需提交、推送后的实际结果。
- [x] **M21：Threads、atomics 与后续 Core 提案的独立门控边界（本地验收）**
  - M21 分阶段计划与线程/共享内存契约见 [M21_THREADS_AND_ATOMICS.md](M21_THREADS_AND_ATOMICS.md)。
    M21.1 已完成本地验收：默认关闭的 `shared-memory`、memory32/64 声明与校验、同步读写/扩容、
    导入类型匹配和线程/资源所有权契约。387 项工作区测试通过，12 项专项测试连续通过 20 轮；
    解释器/混合 Cranelift 各通过 65,294 条 Core 指令，0 failed/skip。该检查点不含原子指令
    与 wait/notify，不代表完整 Threads 支持；未提交或触发 CI。
  - M21.2 已实现默认关闭的 `atomics`：63 个原子内存 opcode 与 fence、严格自然对齐、
    窄位宽 CAS 截断、65 位有效地址检查，以及跨 Engine/内存的 SC 排序域。
    Cranelift 混合路径复用同一原子事务，不宣称直接原生原子指令 lowering。本地验收完成：
    400 项工作区测试通过，11 项原子专项测试连续通过 20 轮，双后端各通过 65,294 条 Core 指令。
    8 线程原子计数器输出 8,000，严格 Clippy 通过；未提交或触发 CI。
  - M21.3 已完成本地验收：默认关闭的 `atomic-wait-notify`、wait32/wait64/notify、
    原子比较与入队、同内存地址通知、单调时钟超时、取消/epoch 唤醒、队列限额与 RAII 清理。
    CoreContinuation 等待时返回 Pending、保留嵌套调用栈且不重复扣 fuel；同步调用在锁外休眠。
    418 项工作区测试通过，15 项专项测试连续通过 20 轮；比较/入队/通知与超时/通知竞态
    分别通过 4,000 次，双后端各通过 65,294 条 Core 指令，严格 Clippy/格式检查通过。
    示例输出 `atomic-wait-notify: pending -> notified=1 -> result=0`；现有 AsyncExecutor 仍是
    有界同步工作线程模型，不宣称无阻塞线程池或完整 Threads；未提交或触发 CI。
  - M21.4 已完成本地验收：新增 `runtime_atomic_sites` 后端/CLI 静态覆盖统计，公开
    `wasmd::CoreContinuation`，修复原子专项测试的可选 Cranelift feature 条件。
    63 个原子内存 opcode 的 23,940 组逐 fuel 差分用例、调用/值栈限制、中断副作用、
    wait/notify 恢复轨迹及签名缓存恢复测试通过；不宣称直接原生原子指令 lowering。
    430 项工作区测试、156 项纯解释器构建测试通过；混合后端并发与签名缓存测试分别
    连续通过 20 轮，含 40,000 次 RMW 和 10,000 轮跨内存排序测试。
    双后端各通过 65,294 条 Core 指令，两种配置严格 Clippy/格式检查通过；
    未提交或触发 CI；M21.5 收尾结果见下。
  - M21.5 已完成本地验收：新增显式 Threads WAST profile、真实 OS 子线程与独立 Store、
    子线程断言汇总、严格 trap/取消判定、有界线程准入与退出清理。
    上游 Threads 固定到 `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`，完整 13 文件逐字节
    SHA-256 校验，解释器/Cranelift 各连续通过 20 轮、每轮 551 条指令，零失败/争议/延期/跳过。
    439 项工作区测试、172 项纯解释器配置测试、严格 Clippy 与格式检查通过；
    双后端各通过 65,294 条默认 Core 指令，锁定规范与默认 feature 不变。
    可复验脚本为 `scripts/check-m21-5.ps1`，来源与边界见
    [THREADS_BASELINE.md](../spec/THREADS_BASELINE.md)。M21 的 Threads 执行范围已本地完成；
    不宣称 CLI/WASI thread-spawn、直接原生原子 lowering 或跨平台 CI 已完成，未提交/推送。
    下一步 **M22：GC 性能与延迟治理**。
  - shared memory、atomic load/store/RMW/wait/notify/fence。
  - 明确 Store/Instance/Memory 的 Send/Sync 和 agent cluster 语义。
  - custom page sizes、wide arithmetic 等尚未实现，后续独立立项并按规范单独 feature-gate，
    不纳入本轮 Threads 完成声明。
  - 新提案不得影响锁定 Core 3.0 默认 profile。
- [x] **M22：GC 性能与延迟治理**
  - [M22 分阶段计划](M22_GC_PERFORMANCE_AND_LATENCY.md) 已按选定的非移动候选批次方案完成，
    [M22.5 最终验收与限制](M22_FINAL_ACCEPTANCE.md) 记录当前完成范围；以下保留各阶段历史结果。
    **M22.1 已完成本地验收**：分配前检查 GC 对象/逻辑字节预算，新增默认 256 MiB 的
    `RuntimeConfig::max_gc_bytes`；统一普通指令与常量初始化的构造入口，支持失败/异常回滚。
    对象生命期自动归还额度，Store 克隆共享账本以防超额准入；公开 `GcStats` / `Store::gc_stats()`，
    记录分配、释放、压力回收、扫描工作量和 last/max/total pause，池化构造直接复用载荷。
    451 项工作区测试、213 项纯解释器配置测试通过，9 项 GC 策略测试连续通过 20 轮；
    双后端各通过 65,294 条 Core 和 551 条 Threads 指令，严格 Clippy/格式检查通过。
    验收脚本 `scripts/check-m22-1.ps1`，示例 `gc_telemetry`；未提交、推送或触发远端 CI。
    M22.1 不宣称有界 GC 暂停或写屏障已实现；M22.2 结果如下。
  - **M22.2 已完成本地验收**：修正 GC 入边统计、根判断、追踪和清理之间释放对象锁导致
    图视图不一致的问题；改为候选集内一致图事务，竞争/毒化锁整轮保守延期并记录
    `deferred_collections`，不访问外部注册表对象，释放所有图锁后才执行析构/载荷回收。
    新增 8 项私有图测试、9 项根/写入测试；468 项工作区、230 项纯解释器配置测试通过，
    三组 GC 专项各连续通过 20 轮，双后端 Core/Threads 与严格 Clippy/格式检查通过。
    [图与根审计/设计决策](M22_GC_GRAPH_AND_INCREMENTAL_DESIGN.md) 明确跨 Store/opaque
    引用环的保守保留边界；后续 M22.3 结果如下。
    分代 nursery、写屏障、remembered set 及有界暂停尚未实现；未提交/推送或触发 CI。
  - **M22.3 已完成本地验收**：[有界候选批次与显式释放](M22_BOUNDED_GC_STEPS.md)。
    新增 `GcWorkBudget` / `GcStepReport` / `collect_gc_step`，限制弱槽、候选对象和 Value
    访问量；可恢复枚举、预算不足/锁竞争延期、入口取消/epoch 检查，不消耗 fuel。
    每个 Store 最多保留一个待释放批次；`release_gc_pending` 在所有图锁释放后执行
    显式无界析构，不在有界步骤中隐藏全堆回收或跨 Store Arc 级联。
    482 项工作区、244 项纯解释器配置测试通过，5 组 GC 专项各通过 20 轮，
    双后端各通过 65,294 条 Core 和 551 条 Threads，严格 Clippy/格式检查通过。
    提供 `gc_steps` 示例及 `scripts/check-m22-3.ps1`；普通分配压力、全量回收与销毁
    仍可能无界，不宣称硬实时暂停。未提交/推送或触发 CI；后续 M22.4 结果如下。
  - **M22.4 已完成本地测量验收**：[性能测量方法与证据](M22_GC_PERFORMANCE_EVIDENCE.md)。
    新增 `wasmd-gc-bench` 和复现/报告检查脚本，覆盖 7 类确定性负载、双后端、池化/非池化、
    全量/16 对象批次/64 对象批次；分别记录扫描、显式释放、补充全量清理和销毁阶段。
    3 轮 Release 共 252 个测量格、7,560 个样本，跨配置逻辑工作量一致；两后端各通过
    4,096 对象规模的 42 格检查。归档原始 JSON、CSV 和源码/二进制 SHA-256。
    485 项工作区、244 项纯解释器测试、严格 Clippy 与 6 类损坏报告拒绝检查通过。
    数据不支持通用池化加速或硬实时承诺，未调整运行时默认策略，未提交/推送或触发 CI。
    后续 M22.5 最终验收结果如下。
  - **M22.5 与 M22 父里程碑已完成本地验收**：487 项工作区、246 项纯解释器测试通过；
    5 组 GC 专项各通过 20 轮（840 个重复用例），新增零 Value 预算、硬上限边界与分批并发根测试。
    双后端各通过 65,294 条 Core / 551 条 Threads，均无失败/争议/延期/跳过；新一轮 Release
    252 格 / 7,560 样本与 6 类损坏报告检查通过。统一脚本 `scripts/check-m22-5.ps1`，
    最终日志和测量证据已归档。分代 GC、跨步骤标记写屏障与 remembered set 明确延期，
    不宣称硬实时暂停；跨平台 CI 尚未执行。未提交/推送；下一步 **M23：调试信息与回溯**。
  - 引入可测量的分配字节/对象预算和 collector telemetry。
  - 已评估分代或跨步骤增量 tracing，记录写屏障/remembered set 前置条件；当前方案使用
    候选集一致图事务，并以根/写入/并发测试验收，不将未实现的屏障宣称为已交付能力。
  - 限制单次 GC work，记录最大暂停时间，并保持宿主 handle 根语义。

### P2：生产运维与生态接入

- [x] **M23：调试信息、回溯与 core dump**
  - 已制定 [M23 六阶段计划](M23_DEBUGGING_AND_DIAGNOSTICS.md)：有界元数据 → 执行位置 →
    Wasm 回溯 → DWARF 源码映射 → CLI/core dump → 整体验收；已完成文档约定的 Core 范围。
  - **M23.1 已完成本地验收**：`Module::debug_metadata` 与有界配置/结构化诊断 API，解析
    Core module/function/local/type/field/tag 名称和 producers；`inspect` 增加安全 JSON 展示。
    元数据错误不影响合法 Core 执行或缓存往返，不用于优化/权限判断；未知扩展保守跳过或保留。
    496 项工作区、254 项纯解释器测试通过，解析/API 专项各通过 20 轮；双后端各通过
    65,294 条 Core 与 551 条 Threads，严格 Clippy/格式检查通过。补充 WAT fuzz 入口与种子，
    未宣称长期 fuzz 或跨平台 CI；未提交/推送。
  - **M23.2 已完成本地验收**：默认关闭、可配置预算的 Core 函数/指令绝对字节偏移；
    `CoreContinuation::location()` 保留暂停调用/原子等待的精确便携指令位置，按编译代码身份
    区分跨模块调用；支持嵌套控制、异常、间接/引用/尾调用和原生混合回退，整函数原生 PC 不猜测。
    位置超限只返回独立诊断，缓存重载按接收 Engine 策略重新采集，不改变执行、fuel 或缓存格式。
    508 项工作区、261 项纯解释器测试通过，解码/位置专项各通过 20 轮；双后端各通过
    65,294 条 Core 与 551 条 Threads，严格 Clippy/格式检查通过。详见 `scripts/check-m23-2.ps1`
    和 M23 文档；未提交/推送或运行远端 CI。
  - **M23.3 已完成本地验收**：默认关闭的 Store 级 Trap 捕获、continuation 活跃/终止回溯 API；
    有界帧/字节预算与 1,024 帧硬上限，区分 Wasm、原生函数和 opaque host 边界，保留 typed Trap。
    验证跨模块、间接/引用/尾调用、异常展开、暂停/取消、host 重入与异步 Future；成功/无效恢复清除
    旧诊断，返回值传递失败不保留已返回 callee，保存回溯不持有 guest 值或 GC 根。
    525 项工作区、277 项纯解释器测试通过，回溯专项通过 20 × 14 项；双后端各通过
    65,294 条 Core 与 551 条 Threads，严格 Clippy/格式检查通过。详见 `scripts/check-m23-3.ps1`
    和 M23 文档；未提交/推送或运行远端 CI。
  - **M23.4 已完成本地验收**：显式 `Module::source_map` 与有界 DWARF 2–5 文件/行/列/函数名映射；
    复用 M23.2 指令偏移与 M23.3 回溯身份，不猜测原生 PC，不加载源码或外部调试 URL。
    解析预算在 reader 克隆/切片间共享；超限、坏数据、循环引用、重叠区间及不支持格式返回独立诊断。
    真实 Rust `.wasm` 在双后端准确解析调用方 `dwarf_trap.rs:9`；536 项工作区、288 项纯解释器
    测试通过，源码映射专项通过 20 × 9 项；双后端各通过 65,294 条 Core 与 551 条 Threads。
    严格 Clippy/格式检查通过，新增既有 `gimli 0.31.1` 的直接 reader 依赖，不升级包版本。
    详见 `scripts/check-m23-4.ps1` 和 M23 文档；未提交/推送或运行远端 CI。
  - **M23.5 已完成本地验收**：Core `run --backtrace`、显式名称/源码标签与有界 `--coredump PATH`；
    默认数字坐标、无 guest 值的部分 Wasm dump，采用工具约定格式并以独立 wasmparser 验证。
    文件 create-new、不覆盖；预算/写盘失败保留原错误及退出码，未知 PC 不伪装成 0。
    正常调用及调用阶段 WASI 退出不生成 dump；组件/serve 的诊断未在本阶段开放。
    549 项工作区、288 项纯解释器测试通过；CLI 专项 20 × 11、源码映射 20 × 9 项通过；
    双后端各通过 65,294 条 Core 与 551 条 Threads，三套严格 Clippy/格式检查通过。
    详见 `scripts/check-m23-5.ps1` 和 M23 文档；仅新增既有 wasmparser 的 CLI dev 依赖边，
    未提交/推送或运行远端 CI。
  - **M23.6 已完成本地验收，父 M23 收尾**：553 项工作区、289 项纯解释器测试；整链 20 × 33、
    CLI 20 × 11、解码 20 × 4 项回归通过；双后端各通过 65,294 条 Core 与 551 条 Threads。
    保存 map/metadata/trace 的组合取消测试确认 guest GC 对象及 host 闭包可释放；四套严格 Clippy
    和格式检查通过。提供本地 release 的 156 单元 / 4,680 批次成本证据、原始样本与来源哈希，
    10 类坏报告拒绝测试通过；不宣称零开销、完整进程 dump 或跨平台验收。
    见 [M23 最终验收](M23_FINAL_ACCEPTANCE.md) 和 [成本证据](M23_DIAGNOSTIC_COST_EVIDENCE.md)。
    未提交/推送或运行远端 CI；下一步 **M24：可观测性与 runtime hooks**。
  - 解析 name section、producers 和 DWARF，trap 映射到函数/文件/行。
  - 提供稳定 Wasm backtrace API、CLI backtrace 和可选 core dump。
  - 调试数据同样受解码大小、深度和字符串上限约束。
- [x] **M24：可观测性与运行时 hooks**
  - 分阶段计划与边界：[M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md](M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md)。
  - [x] M24.1：无依赖、有预算 observer 与 Engine Core/Component 编译/实例化完成事件；
    工作区 568 passed / 2 ignored、解释器 304 passed、15 项专项 × 20 轮、双配置 Clippy、
    格式和示例全部通过。固定标签、并发/重入有损投递、panic 隔离；不记录 guest 数据。
  - [x] M24.2：Store/Core 调用、host dispatch、终结 trap/fuel 已接入；Pending 不重复计数，
    不发逐指令事件、不在 Drop 内回调。工作区 584 passed / 2 ignored、解释器 320 passed、
    46 项专项 × 20 轮、双配置 Clippy、格式、示例通过；双后端 Core 各 65,294、Threads 各 551
    directives 通过，failed/disputed/deferred/skipped 均 0。下一步 M24.3。
  - [x] M24.3：GC collect/step/release 与 pool admission/累计状态快照已接入；
    资源最终退款计数独立于租约 Drop，不在析构或内部锁下调用 observer。工作区 597 passed /
    2 ignored、解释器 333 passed、(91 项 embedding + 2 项锁探针) × 20 轮、Clippy/格式/示例通过；
    双后端 Core 各 65,294、Threads 各 551 directives 通过，failed/disputed/deferred/skipped 均 0。
  - [x] M24.4：独立 `wasmd-observability`，66 组固定标签与 10 桶延迟、有界有损快照、
    显式 tracing 日志 / OpenTelemetry Gauge bridge；不默认上传，不将累计资源值重复相加。
    最终锁文件下工作区 612 passed / 2 ignored、最小配置 346 passed、单导出 feature 各 14 passed、
    (15 项 adapter + 91 项 embedding + 2 项锁探针) × 20 轮、Clippy/格式/rustdoc/示例通过；
    双后端 Core 各 65,294、Threads 各 551 directives 通过，既有依赖版本及关系保持不变。
    详见 [指标适配器](M24_METRICS_ADAPTER.md)。
  - [x] M24.5：run/Core/Component 显式有界 JSON 快照、预算窗口 embedding 示例与最终审计。
    工作区 622 passed / 2 ignored、最小配置 346 passed、每轮 (91 embedding + 15 adapter +
    7 CLI + 2 锁探针) × 20 轮、严格 Clippy/格式/文档/示例通过；双后端 Core 各 65,294、
    Threads 各 551 directives 全通过；release 180 单元与校验器 10 负向通过。
    不默认上传、没有 serve 周期采集或网络 SDK 管线，不声称零开销。
    [最终验收](M24_FINAL_ACCEPTANCE.md) / [成本证据](M24_OBSERVABILITY_COST_EVIDENCE.md)。
    M24 完成；未提交/推送或运行远端 CI，下一步 M25。
  - 编译、实例化、调用、host call、trap、fuel、GC 和池状态 hooks。
  - 提供无第三方依赖的 observer trait；tracing/OpenTelemetry 放在适配 crate。
  - 指标标签必须有界，默认不记录参数、环境、路径内容或 guest 数据。
- [ ] **M25：稳定 C API 与多语言 bindings 基础**
  - 分阶段计划与安全契约：[M25_C_API_AND_BINDINGS.md](M25_C_API_AND_BINDINGS.md)。
  - [x] **M25.1：版本化 C ABI 基础**。独立 `wasmd-c-api`、10 个 v1 入口、线程绑定
    整数句柄、显式所有权、固定状态/有界错误拷贝、Core 数值调用与 panic quarantine。
    默认空 Linker/有限 fuel；Windows C11/C++17 真实 DLL 调用输出 `answer=42`。
    工作区 634 passed / 2 existing ignored，纯解释器组合 358 passed，C API 两种配置
    各 20 × 12，严格 Clippy/格式检查通过；双后端各 Core 65,294 / Threads 551，
    failed/disputed/deferred/skipped 均 0。见 [M25.1 验收](M25_1_ACCEPTANCE.md)。
    未提交/推送或运行远端 CI；由 M25.2 接续，父 M25 尚未完成。
  - [x] **M25.2：显式配置、签名查询、受控 host imports/内存复制接口**。
    ABI 1.1 共 18 个符号，保留旧入口默认拒绝；Store 级 callback/context 生命周期、
    BUSY 重入拒绝、范围复制/增长策略和双后端预算测试通过。
    工作区 640 passed / 2 existing ignored，纯解释器组合 364 passed，两种配置各
    20 × 18 C API 测试；C/C++ 实际 DLL 输出 `host=42 memory=ok`。
    双后端各 Core 65,294 / Threads 551，failed/disputed/deferred/skipped 均 0。
    [安全契约](M25_2_CONTROLLED_EMBEDDING.md) / [验收](M25_2_ACCEPTANCE.md)。
    未提交/推送或运行远端 CI；由 M25.3 接续。
  - [ ] **M25.3：生成头文件、ABI guard 与跨平台动态/静态库验收**。
    - [x] Rust AST 生成头文件、独立 ABI 1.1 inventory、签名/状态/版本漂移拒绝与布局断言。
    - [x] Windows x86_64：工作区 647 passed / 2 existing ignored，纯解释器组合 365 passed；
      C API 两配置各 20 × 19、严格 Clippy/文档/格式通过；双后端 Core 各 65,294 / Threads 各 551，
      failed/disputed/deferred/skipped 均为 0。
    - [x] Windows/Linux x86_64 两种库配置的 C11/C++17 动态/静态链接与 18 符号检查通过；
      Linux 另通过每配置 19 C API + 6 工具测试，不代表 Linux 全工作区或 MSRV 验收。
    - [x] 原生 SDK 候选包与逐文件 SHA-256 校验、三平台六配置 CI 工作流已实现。
      候选包未签名/未发布，正式发行的第三方许可集合、SBOM 和来源证明仍需后续审核。
    - [ ] macOS 实机/runner 验收。CI 仅配置，未提交/推送/触发；不能据此宣称三平台通过。
    - 用户确认 Actions 额度用完，本地继续 M25.4，不提交/推送/运行 CI；macOS 验收保留待补。
      不阻塞 binding 开发，但补齐真实证据前不关闭 M25.3；父 M25 未完成。
      [实现契约](M25_3_ABI_AND_DISTRIBUTION.md) / [本地证据与剩余项](M25_3_ACCEPTANCE.md)。
  - [x] **M25.4：基于 C ABI 的首个 Python binding 与 Go/.NET 接入契约**。
    `bindings/python` 提供独立纯 Python 开发包，无运行时第三方依赖；明确加载可信原生库，
    版本/布局/18 入口检查、确定性 close/with、线程/进程限制、数值位模式、host callback
    存活及异常隔离、memory copy/grow。没有 GC 原生 finalizer，不授予隐式 WASI 权限。
    Windows CPython 3.12 / Linux CPython 3.11，各 3 组配置 × 20 轮 × 26 项通过；
    Windows 离线 wheel 构建安装、两平台示例和 Rust C API 双配置专项通过。
    Go/.NET 仅设计契约；macOS、free-threaded Python、长期 fuzz/成本不在本阶段完成声明内。
    [使用说明](../bindings/python/README.md) / [接入契约](M25_4_LANGUAGE_BINDINGS.md) /
    [验收](M25_4_ACCEPTANCE.md)。未提交/推送/运行远端 CI；下一步 M25.5。
    M25.4 追加补强：启动布局/缺失符号诊断、六项 loader 负例与真实进程隔离探针；
    Windows/Linux 各 3 组 × 20 轮 × 32 项通过，两平台 spawn 与 Linux fork 拒绝通过。
    [追加验收](M25_4_FOLLOWUP_ACCEPTANCE.md) 单独存档，不覆盖首轮 26 项测试证据。
  - [ ] M25.5：ABI 冻结、长期 fuzz/生命周期/成本与最终验收。
    - [x] ABI 1.1 / 18 入口候选审计，版本/所有权/错误兼容策略。
    - [x] 生命周期/host 错误回放、4 线程独立 churn、失败编译后容量恢复。
    - [x] Windows 全量 649 passed / 2 既有 ignored；C API 两配置各 20 轮 × 21 项。
    - [x] Linux x86_64 有界 ASan：601 秒 / 76,746 次执行，无报告故障；不冒充长期证据。
    - [x] 真实 Release C DLL 消费者 9 案例 × 30 批 × 2 后端成本基线与损坏报告拒绝。
    - [ ] 多 seed 小时级/过夜 fuzz、macOS 实测与最终 ABI 冻结签署。
    见 [审计](M25_5_ABI_AUDIT.md)、[成本](M25_5_C_API_COST_EVIDENCE.md)、
    [本地验收与剩余项](M25_5_ACCEPTANCE.md)。未提交/推送/运行 Actions；父 M25 保持未关闭。
  - opaque handles、显式所有权、稳定错误对象和 ABI 版本协商。
  - C header 生成、线程安全规则、panic 隔离和跨平台动态库测试。
  - Python/Go/.NET 等 bindings 必须建立在 C API 或稳定组件接口上。
- [ ] **M26：多平台与纵深安全加固**
  - [x] M26.1：i686 / ARM64 / s390x-QEMU 平台矩阵与 256 MiB 低内存门禁实现。
  - [x] M26.2：有界生成属性、little-endian/缓存/越界原子性、资源故障恢复与并发压力测试。
  - [x] M26.3：结构感知 fuzz、7 target × 3 seed 长时 ASan workflow 与证据保留脚本。
  - [x] M26.4：最终发行归档的 provenance/SBOM 签名、固定 Action SHA、消费端身份校验与本地拒绝演练。
  - [ ] M26.5：完整平台 CI、实际长期 fuzz、真实发行签名验证及维护者安全响应演练签署。
    见 [设计与边界](M26_HARDENING.md)、[本地验收](M26_ACCEPTANCE.md)、
    [响应演练](M26_SECURITY_DRILL.md)。实现就绪不替代外部验收，父 M26 保持未关闭。
- [ ] **M27：持续性能与兼容性治理**
  - [x] M27.1：固定 probe 和真实 HTTP/RSS 采集，PR base/head 使用相同工作负载与工具链。
  - [x] M27.2：AB/BA 配对统计、15% 实用阈值、sign test 多指标校正及噪声/非法数据拒绝。
  - [x] M27.3：Wasmd/Wasmtime/WAMR/Wasmer 固定版本与摘要、11 项行为向量和逐例原始证据。
  - [x] M27.4：每 PR 工作流、构建身份与摘要、差异处置和不覆盖失败证据的规则。
  - [ ] M27.5：实际 PR CI、连续样本下阈值校准及已知跨运行时差异的后续处置。
    已完成 v2 固定 6 轮校准、无 WASI 最小复现及 Windows CI 配置；仍有 inconclusive、真实 CI 和维护者处置待关闭，见 [M27.5 记录](M27_5_CALIBRATION.md)。
    见 [治理规则](M27_PERFORMANCE_AND_COMPATIBILITY.md)、[本地验收](M27_ACCEPTANCE.md)、
    [已知差异](M27_KNOWN_DIFFERENCES.md)。比较只用于发现变化，不做跨机器或跨引擎性能排名。

## 4. 依赖顺序

新增优先执行分支：**M28：WASI 0.3.1 兼容升级**，不重排 M26/M27 编号。

- [x] M28.1：基线锁定与差距门禁；5 个探针、61 项相关回归与严格检查通过，
  [验收证据](M28_1_BASELINE.md)。该阶段 host 为 0.3.0。
- [x] M28.2：Map 类型与 WIT 契约。
- [x] M28.3：Map Canonical ABI 与实际调用。
- [x] M28.4：implements / external-id 标注与链接语义。
- [x] M28.5：WASI 0.3.0 / 0.3.1 并存及 CLI/HTTP 接入。
- [x] M28.6：真实应用与工具链互操作。
- [x] M28.7：安全、生命周期与同机成本回归；长期 fuzz 与本地有界证据分列。
- [ ] M28.8：Windows/Linux x86_64 本地矩阵通过，macOS / 原生 ARM64 证据待补；
  [最终验收记录](M28_8_FINAL_ACCEPTANCE.md)，不作完整兼容声明。

范围、依赖、逐阶段退出条件见 [M28 计划](M28_WASI_031.md)。当前 host 注册 0.3.0 / 0.3.1；
跨平台最终矩阵未齐，不构成完整 0.3.1 支持声明。

```text
M13 Engine/feature/backend boundary
 ├─> M14 WASI 0.1 completeness
 ├─> M15 Component Model ─> M16 WASI 0.2 + wasi:http ─> M17 WASI 0.3 async
 ├─> M18 optimized interpreter ─> M19 JIT/AOT ─> M20 pooling/snapshots
 └─> M21 threads/proposals ────────┘

M15 ─> M22 GC evolution
M13 ─> M23 diagnostics ─> M24 observability
M13 ─> M25 C API
all milestones ─> M26 hardening + M27 continuous governance
```

Component Model 与优化执行后端可以并行设计，但任何新执行后端必须在 M13 的统一
feature/backend/cache 边界之后进入。WASI 0.3 依赖 Component Model 和 WASI 0.2
基础，不直接在 Preview 1 import 层模拟。

## 5. 每个里程碑的统一退出条件

每个里程碑必须同时满足：

1. 公开 API、实现、正向测试、负向测试和安全边界文档齐全。
2. `cargo fmt --all -- --check` 通过。
3. `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` 通过。
4. `cargo test --workspace --all-features --locked` 通过。
5. 锁定 Core 3.0 全量合规保持 65,294/65,294，0 失败、0 跳过。
6. 新标准层使用其官方测试或锁定测试向量，不以自写 smoke test 代替合规套件。
7. 涉及热路径时提交前后 benchmark；涉及解析/内存边界时增加 fuzz corpus。
8. 新能力默认拒绝或显式 feature-gate，不能静默扩大 guest 权限。

## 6. M13 首批执行项

按以下小步提交，任何一步都保持工作区可构建：

1. `[x]` 新增公开 `WasmFeatures` 与稳定 feature ID/名称。
2. `[x]` 让 `Config` 持有 feature profile，默认值精确代表 Core 3.0 基线，并开放显式 profile 配置。
3. `[x]` decoder/validator 对被禁用的提案返回 `FeatureDisabled`，并保留 offset/path。设计与安全边界见 [M13 Feature Profiles](M13_FEATURE_PROFILES.md)。
4. `[x]` 新增 `ExecutionBackend::Interpreter` 和可查询 backend metadata；`Config`、`Engine` 与 `Module` 共享稳定后端 ID 和兼容版本边界。
5. `[x]` 将 feature profile、backend ID/version 和 metering version 纳入 portable cache v2 header，并在解码 Wasm 前完成完整性与兼容性检查。
6. `[x]` 扩展 `inspect --json` 与人类可读输出，区分 module required features 与 Engine enabled features，并展示 backend/metering metadata。
7. `[x]` 为全部 14 个稳定 feature 建立独立最小 WAT：默认 profile 下编译、实例化并执行 `probe`，关闭目标 feature 后验证稳定负例。
8. `[x]` 更新嵌入 API、CLI、缓存兼容和升级文档；兼容矩阵与 cache v1→v2 路径见 [M13 Engine Compatibility and Upgrade Guide](M13_ENGINE_COMPATIBILITY.md)。

## 7. M14 首批执行项

1. `[x]` 为每个 descriptor 保存精确 base/inheriting rights 与 flags；现有 fd/path 操作强制校验 rights，新增只允许单向降权的 `fd_fdstat_set_rights`。
2. `[x]` 增加公开 `WasiDirPerms`/`WasiFilePerms`、只读快捷授权与显式权限 preopen，并在构建阶段拒绝重复、非法、父子重叠、超长和超限 guest mount。
3. `[x]` 使用 `cap_std::fs::Dir` capability handle 替换 canonicalize-then-use；所有现有 open/metadata/create/rename/remove/unlink 均相对已打开目录执行，并锁定目录换名与 symlink 逃逸回归。
4. `[x]` 补齐 fd allocation/datasync/flags/size/times/pread/pwrite/readdir/renumber；
   positional I/O 保持 offset，目录 cookie/短缓冲、标准流重编号与非法 flags 均有端到端回归。
5. `[x]` 补齐 path link/symlink/readlink/times 与 lookup flags 语义；所有操作保持
   directory-handle-relative，覆盖短缓冲、nofollow/follow、双端 rights 与 symlink 逃逸负例。
6. `[x]` 完善 poll/event 与 `proc_raise`：支持 clock/fd 混合订阅、精确 event 布局、
   有界等待、每订阅 errno、确定性计时，并以 `ProcessSignal` trap 隔离宿主原生信号。
7. `[x]` 锁定上游/互操作 WASI Preview 1 测试矩阵；Rust 原生 runner 执行官方 72 个
   预编译模块并生成 46-import 证据矩阵，所有声明支持的 import 零跳过。
8. `[x]` 以宿主预创建并注入 TCP descriptor 的方式实现 socket 显式 opt-in capability；
   四个 Preview 1 socket import 已完整注册，默认网络权限仍为空。

设计、ABI inventory、已知 TOCTOU 边界与验收条件见 [M14 WASI Preview 1](M14_WASI_PREVIEW1.md)。

## 8. 明确不进入运行时 Core 的事项

- Native Package、Registry 和 Orchestration 的控制面协议。
- Kubernetes、OCI、特定云厂商 API 或私有 HTTP guest ABI。
- Registry 的账号、搜索、计费和 UI。
- 为营销数字关闭验证、边界检查、fuel 或安全策略的“快速模式”。

## 9. 上游依据

- WebAssembly proposals：<https://github.com/WebAssembly/proposals>
- WebAssembly Component Model：<https://github.com/WebAssembly/component-model>
- Component Model 文档与 Canonical ABI：<https://component-model.bytecodealliance.org/>
- WASI releases：<https://wasi.dev/releases>
- WASI 0.3 release：<https://github.com/WebAssembly/WASI/releases>
- Wasmtime 公开能力参考：<https://docs.wasmtime.dev/api/wasmtime/>

这些链接用于跟踪标准与工程能力，不表示 Wasmd 复制其他运行时的内部设计。所有实现
仍以锁定规范、可复现测试和 Wasmd 的安全边界为验收依据。
