# Wasmd

Wasmd 是一个使用 Rust 开发的 WebAssembly 原生运行时，完整实现锁定基线的 WebAssembly Core 3.0 规范。项目不集成 Kubernetes，也不把任何现有容器编排接口作为未来 Wasm 原生生态的事实标准。

- 官网：<https://wasmd.com>
- 当前稳定版本：1.0.0
- 规范基线：`WebAssembly/spec@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`
- 合规结果：258 个 Core WAST 文件、65,294 条 directives，0 失败、0 跳过

## Linux 一行安装

```bash
curl -fsSL https://wasmd.com/install | bash
```

安装器从公开仓库 `liusha-com/wasmd` 的 GitHub Release 下载静态 musl CLI，
自动识别 Linux x86_64 / ARM64，核对 `SHA256SUMS` 后安装到 `~/.wasmd/bin/wasmd`。
无需 sudo 或 Rust；依赖 Bash、curl、tar、gzip 和 sha256sum。支持常见 glibc 与 musl
发行版。Bash / Zsh 的 PATH 配置会自动追加且不会重复；安装结束后按提示刷新当前终端，
或重新打开终端执行 `wasmd --version`。其他 shell 请按提示手动加入 PATH。

```bash
# 固定版本；重复运行即可重新安装或升级
curl -fsSL https://wasmd.com/install | bash -s -- v1.0.0
# 自定义安装目录，不修改 shell 配置
curl -fsSL https://wasmd.com/install | WASMD_INSTALL="$HOME/.local/wasmd" WASMD_NO_MODIFY_PATH=1 bash
```

安装前可查看 [脚本](https://wasmd.com/install) 或下载到文件后审阅。
SHA-256 校验防止损坏，不独立证明发布者身份；高保证环境还应按
`scripts/verify-release.sh` 验证 GitHub 构建证明、来源 tag 与 commit。
只删除 `~/.wasmd/bin/wasmd` 并移除相应 PATH 行即可卸载 CLI，
不要误删同目录下的 Registry 配置、镜像缓存和持久卷。

## 已实现能力

WASI 0.3.0 / 0.3.1 host 已并存，M28.1–M28.7 的本地有界验收已完成。
[M28.8 最终验收](docs/M28_8_FINAL_ACCEPTANCE.md) 已通过 Windows/Linux x86_64 本地矩阵，
macOS / 原生 ARM64 证据待补；目前不作完整 0.3.1
兼容声明。版本、默认拒绝权限与能力边界见 [支持清单](spec/wasi-031-support.json)。

- WebAssembly Core 3.0 二进制格式、验证、实例化与解释执行。
- Bulk memory、多值、引用类型、SIMD/Relaxed SIMD、memory64、多内存、尾调用、异常、GC 与函数引用。
- WAT 前端和完整 WAST 规范测试 harness。
- 稳定 Rust 嵌入 API、`wasmd` CLI、显式 Core feature profile、可查询执行后端与 portable cache v2。
- `wasmd inspect` 展示模块所需/Engine 启用特性、backend/metering 元数据；fuel/epoch/内存/表/栈/GC 资源限制保持强制执行。
- 完整 46-import 的 capability-based WASI Preview 1；目录和宿主预创建的 TCP socket
  均需显式授权，默认不继承网络、环境或宿主文件系统。
- Component Model M15.2 类型验证：支持 component binary 识别、有界递归解码、
  独立索引空间、resource/subtyping、alias/instance/canonical/start 验证，以及 typed
  import/export API 和 CLI `validate/inspect`。
- Component Model M15.3 WIT：支持 package/interface/world、`use`/`include`、SemVer、
  `deps/` 本地依赖、拓扑依赖图、共享类型 arena、稳定诊断和 CLI 浏览。
- Component Model M15.5 执行：支持 component linker、Core instance wiring、真实
  `canon lift/lower` trampoline、memory32/memory64 值布局、字段与 variant
  payload 偏移、flat Core signature、间接参数/结果、UTF-8/UTF-16/compact UTF-16 策略、
  memory/realloc、资源所有权/动态借用、generational handle table、destructor 与
  post-return 状态机；`wasmd run` 可直接执行同步组件导出。
- Component Model M15.6 组合：支持嵌套 component/instance、词法 outer alias 捕获、
  WIT world 结构绑定、独立 component cache、`bind`/`test-component` CLI，以及锁定
  上游 Component Model 套件的零跳过兼容性报告。
- Component Model M15.7 同步闭环：支持跨组件资源所有权/借用转移、名义类型等价与
  generativity、outer defined-type 投影、kebab/最大值尺寸校验；当前锁定套件同步
  1,118 条通过、异步 259 条通过，55 条既有争议单列，0 failed/deferred/skipped。
- WASI 0.2 M16.7：支持标准 imported-instance 宿主函数、deny-by-default component
  capability context、`wasi:cli` environment/exit/stdio、random，以及 `wasi:io`
  error/poll/streams 资源；新增 capability-based `wasi:filesystem` preopen/descriptor、
  文件与目录操作、显式 wall/monotonic clocks、timer pollable，以及 component CLI `--dir`。
  CLI 可自动识别并运行 `wasi:cli/command`，将 `run` result 和 `exit-with-code`
  精确映射为进程状态，并在退出前转发组件 stdout/stderr。
  `wasi:http/types`、`outgoing-handler` 与 `proxy` incoming-handler 使用标准资源接口，
  完整 `registry.wasm` 已迁移为 `wasm32-wasip2` 标准 HTTP 组件；
  出站网络默认拒绝，只有显式授权的 HTTP(S) authority 可访问。
- M16.7 生产闭环：锁定 WASI 0.2 接口 inventory、恶意 HTTP/resource/cancellation
  fixtures、独立 Component Model CI、release dependency gate 和携带 SBOM/接口契约的
  可复现平台归档。
- M17.1 异步 Store 基础：提供 runtime-neutral `Future`、固定大小 worker pool、Store
  独占所有权移交/归还、显式取消与 cancel-on-drop，以及不改变同步 API 语义的协作式
  interpreter yield。
- M17.2 异步宿主导入：支持 typed async host function、owned arguments/Caller、Waker
  驱动的 Core frame 挂起与恢复，以及 cancellation/epoch 唤醒；同步入口对异步函数稳定
  返回 `AsyncRequired`，不会隐式阻塞。
- M17.3 异步 Component 导出：提供 `call_async`/`invoke_async`、typed async outcome、
  调度前重入锁定、自动 post-return，以及 cancellation/trap/panic 下的 activation、
  pending 和 resource scope RAII 清理。
- M17.4 canonical `future<T>`：执行 future.new/read/write/cancel/drop 全部七个 intrinsic，
  提供有界代际端点表、BLOCKED/completed/dropped/cancelled 状态、单值 rendezvous、
  typed memory/realloc 动态载荷传递与严格端点生命周期；waitable-set/stream 背压已由
  M17.5 完成。
- M17.5 canonical `stream<T>` 与 waitable-set：执行全部 stream new/read/write/cancel/drop
  intrinsic，提供 typed batch rendezvous、packed progress 背压、代际句柄、drop/cancel 事件，
  并实现 waitable join/poll/wait 与 cancellation wake-up。
- M17.6 WASI 0.3 基础接口：独立 `wasmd-wasi-03` crate 锁定官方 `0.3.0`，实现 CLI
  environment/exit、system/monotonic clocks、async timer waits、random、filesystem capability
  surface，以及独立 `--wasi-03` 与 `wasi:cli/run@0.3.0` discovery。
- M17.7 标准 WASI HTTP 0.3：实现 `types`、异步 `client.send`、`handler.handle` 服务托管、
  canonical `stream<u8>` body、future transmission/trailers，并保持 deny-by-default authority、
  header/body 上限与超时策略。
- benchmark、五类 libFuzzer target、Miri、AddressSanitizer、差分测试、依赖审计、SPDX SBOM 和可复现发布制品。

M17.8 已完成：已接入独立 `test-component --async --filter PATTERN`、native
`task.return`、显式 Core 调用栈续体、callback/stackful subtask 暂停与恢复、
STARTING/STARTED/RETURNED 事件、背压准入、启动前取消及同步 lower 等待。
future/stream 的同步复制可挂起，组件本地句柄与内部端点身份分离，并检查
等待集合成员、busy/done 状态、跨组件转移与复制缓冲区边界。
现已补充协作式显式线程、资源 nominal identity 与跨任务借用生命周期、
资源型 future/stream 载荷、trap 后实例隔离，以及 WASI 0.3 stdio/文件流。
输入和文件读取目前为有上限的快照；输出支持持续多批次写入与完成 future。
锁定 async profile 为 259 passed、0 failed、55 个精确审计的 normative-prose
disputes、0 deferred/skipped。Wasmd 以同版本规范正文为兼容性基准；dispute
必须同时匹配文件、SHA-256、行号和观察到的行为，否则重新计为失败。当前 WASI host profile
不授予 sockets 权限并返回标准 `access-denied`；详见 [M17 验收](docs/M17_ASYNC_WASI_03.md)。

M17.9 已完成生产与性能收口：异步执行器提供默认和自定义有界准入、过载时稳定 Trap 与
Store 归还、低基数无锁运行指标，以及 2,000 调用并发压力回归。Release benchmark 新增
异步调度延迟/吞吐；`check-benchmark.ps1` 用同机基线执行可配置的性能回归门禁。

M18 已完成紧凑字节码解释器：验证后的函数会提前 lowering 为八字节 dispatch cell、扁平
控制区间以及预解析 block arity/catch metadata。执行热路径不再重建 AST 路径或逐指令克隆，
编译模块和 IR 通过 `Arc` 在实例间共享；AST/IR 随机差分同时核对返回值、Trap 和 fuel。
解释器 backend compatibility version 已升级为 2，旧缓存需要从原始 Wasm 重新生成。

M19.3 已完成可选 Cranelift 混合执行桥接：启用 `wasmd/cranelift` 并选择
`ExecutionBackend::Cranelift` 后，纯整数短函数可整函数 JIT，带状态函数中的整数加减乘也能
进入原生机器码。调用、内存、表、全局变量及 GC 由同一 Store/续体管理；原生算术前逐指令
检查 fuel、epoch、取消和协作让出。Component 的嵌套 Core 模块会提前编译并共享。
模块和组件 `backend_coverage()` 区分整函数原生、混合和纯解释执行。默认仍为解释器；
M19.4 已为整函数 JIT 注入逐指令检查点，并提供 Core 模块的 Ed25519 签名机器码缓存。
缓存加载要求应用显式信任编译器公钥，并严格匹配原始 Wasm、CPU/目标和版本；普通
`serialize` 缓存仍是源码缓存，Component 整体签名机器码缓存尚未提供。
原生性能及跨平台验收见 [M19](docs/M19_CRANELIFT_BACKEND.md)。

M19.5 已补齐解释器/JIT/签名缓存差分，以及经系统链接器执行的 AOT 向量测试。
Windows x86_64 上两种后端均通过完整 Core suite：65,294 passed、0 failed。
后端覆盖率会单独报告，不把混合执行当成全原生执行；五平台 CI 已配置，远端结果待验收。
已发布 [Windows 性能基线](docs/M19_5_NATIVE_BENCHMARK.md)：纯加法短函数稳态有收益，
混合状态函数仍有额外开销，小模块的签名缓存也尚未体现加载优势，因此默认保持解释器。

## 嵌入示例

M20.1 新增 `Engine::preinstantiate(&module, &linker)`：预先解析并检查导入后，可通过
`InstancePre::instantiate(&mut store)` 重复创建实例。每次分配独立的模块自有状态并执行
初始化/start；导入的宿主资源保持共享，不是状态快照。详见 [M20 生命周期计划](docs/M20_INSTANCE_LIFECYCLE.md)。

M20.2 新增 `InstancePool` / `InstanceLease`：显式限制在用实例名额和模块自有内存/表的
逻辑增长容量。释放租约后，仍被导出句柄、续体或失败实例持有的预算不会提前归还。
这是有界准入，不是活实例复用，也不是进程总内存限制。

M20.3 新增显式 `PoolReuseConfig`：在独立空闲预算内复用已清零的 memory、已清空的 table、
解释器 locals/operand 和 GC payload 缓冲区。`Engine::new_pool_store` 还可复用空的 GC 追踪槽位，同时为
每个请求创建新的 Store identity、fuel、取消状态和 deadline。`PoolMetrics` 报告各类空闲
容量及命中/未命中/淘汰，`trim_idle` 可立即释放缓存。活实例和 GC 对象本身从不复用。

M20.4 新增 `InstancePre::snapshot` / `InstanceSnapshot::restore`：符合条件的 Core 模块可生成
进程内初始化快照，恢复时共享内存并在首次写入时复制，重新绑定函数引用，独立恢复全局变量、
表和被动段状态。初版要求无导入、无 start、无 GC 构造型初始化；按显式快照预算和目标 Store
策略检查。使用方式及范围见 [M20.4](docs/M20_INSTANCE_LIFECYCLE.md#m204-initialization-snapshots)。

M20.5 为 `serve` 接入显式 `--lifecycle fresh|pool|snapshot`（默认 fresh），通过
`--workers` / `--queue-capacity` 控制执行并发和待处理请求；队列或实例预算不足返回 503。
`snapshot` 仅缓存符合条件的 Core 初始化镜像，Component 内不符合条件的模块自动走池化初始化；
每个请求仍创建独立的 Store、WASI context 和导入绑定。使用 `--lifecycle-metrics on` 查看
准入/复用/快照计数，详见 [M20.5 服务验收](docs/M20_INSTANCE_LIFECYCLE.md#m205-serving-and-local-acceptance)。

M22 已完成 GC 资源与延迟治理：分配前检查对象/逻辑字节预算，公开 `GcStats`，
以一致候选图事务保护宿主 roots；`collect_gc_step` 支持显式工作预算和可恢复枚举，
`release_gc_pending` 单独执行可能无界的析构。默认逻辑 GC 字节上限为 256 MiB。
这不是分代或硬实时 GC；普通分配压力/全量回收/销毁仍可能无界，跨批次或 opaque 引用环
可能保守保留。双后端规范回归、预算/根/池化压力测试和可复现性能证据见
[M22 最终验收](docs/M22_FINAL_ACCEPTANCE.md)。

M23.1 新增 `Module::debug_metadata` 与 `inspect` 的结构化调试元数据：有界解析 Core 名称和
producers，元数据损坏只报告独立诊断，不影响合法模块执行。M23.2 新增默认关闭、有预算的
Core 函数/指令字节位置采集，以及 `CoreContinuation::location()` 活跃调用位置查询；
支持暂停调用、原子等待和原生混合回退，按编译代码身份解析，超限不影响执行或缓存兼容性。
M23.3 新增默认关闭的有界 Wasm 回溯与 Trap 捕获：通过 `Store::set_backtrace_config`
开启，使用 `Store::last_backtrace()` 或 `CoreContinuation::trap_backtrace()` 查询；
保留 typed Trap，区分 host 边界与原生函数级位置，不持有 guest 值或 GC 根。
M23.4 新增显式 `Module::source_map(SourceMapConfig)`：有界解析内嵌 DWARF 2–5，
将匹配模块身份的指令/回溯位置映射到文件、行、列及函数名；坏数据或超限仅返回独立诊断，
不加载源码文件、不访问外部调试 URL。原生函数级帧缺少指令位置时保持未知，不猜测源码行。
M23.5 新增 Core `run --backtrace` 和 `--coredump PATH`：默认仅记录数字坐标，
`--debug-names` 显式开启函数名/源码标签；有界部分 Wasm dump 不包含 guest 状态或路径，
不覆盖已有文件，写盘失败不替换原始错误。组件级/服务端诊断尚不提供，边界与验收见
[M23 计划与验收](docs/M23_DEBUGGING_AND_DIAGNOSTICS.md)。

M23.6 已完成 Core 诊断链收尾：553 项工作区测试、双后端 Core/Threads 规范和 20 轮专项回归
通过；提供 156 个 release 测量单元的原始样本、来源哈希与诊断成本分析，不宣称零开销。
见 [最终验收](docs/M23_FINAL_ACCEPTANCE.md) 与 [成本证据](docs/M23_DIAGNOSTIC_COST_EVIDENCE.md)。

M24.1 新增默认关闭的 `Observer` / `ObserverHandle`：显式观测 Engine Core/Component
编译和实例化完成事件，固定标签、有共享生命周期预算，重入/并发有损投递与 panic 隔离。
不记录 guest 数据。M24.2 增加 `Store::set_observer` 和 Core Call/HostCall/Trap/Fuel 事件，
包含同步、异步、Pending 与取消边界。M24.3 增加 GC collect/step/release 和 pool admission
事件，并以 `observe_state` 呈现 reuse/release 累计状态；不在析构中调用 observer。详见
[M24 分阶段计划与边界](docs/M24_OBSERVABILITY_AND_RUNTIME_HOOKS.md)，可运行
`cargo run -p wasmd --example observer --locked -j 1`。

执行观测示例：`cargo run -p wasmd --example execution_observer --locked -j 1`，
输出 `[I32(42)]` 与 `call=1 host=1 trap=0 fuel=1`；observer 不记录 guest 返回值。

资源观测示例：`cargo run -p wasmd --example resource_observer --locked -j 1`，
输出 `gc=1 admission=1 snapshot=1 released=1`。

M24.4 新增独立 `wasmd-observability`：66 组固定指标、10 桶延迟直方图、有损投递健康统计、
GC/pool/fuel 最近观测快照；tracing 和 OpenTelemetry Gauge bridge 按 feature 显式启用，
不自动上传或安装 SDK。见 [指标适配器说明](docs/M24_METRICS_ADAPTER.md)，运行
`cargo run -p wasmd-observability --example metrics --locked -j 1`。

M24.5/M24 已完成：`wasmd run app.wasm --metrics report.json --metrics-events 100000`
显式写入新的有界终结快照文件，正常导出不改变业务输出或退出码，不自动上传遥测；
已有文件不会覆盖，serve 周期采集尚未接入。工作区 622 passed / 2 existing ignored、
20 轮压力与双后端规范通过，保留 180 个 release 成本单元；观测有成本，不宣称零开销。
见 [最终验收与使用边界](docs/M24_FINAL_ACCEPTANCE.md) 和
[成本证据](docs/M24_OBSERVABILITY_COST_EVIDENCE.md)。

M25.1 已完成 C 嵌入基础：独立 `wasmd-c-api`、版本化头文件与 Core 数值调用，
线程绑定句柄、显式释放、有限 fuel 和 panic 隔离；默认不授予 WASI/host imports。
运行 `cargo build -p wasmd-c-api --locked -j 1` 后执行
`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1`，
C/C++ 均通过 DLL 输出 `wasmd C ABI v1: answer=42`。
该阶段工作区 634 passed / 2 existing ignored；后续由 M25.2 接续。
见 [C ABI 计划与安全契约](docs/M25_C_API_AND_BINDINGS.md) 和
[M25.1 验收](docs/M25_1_ACCEPTANCE.md)。

M25.2 已完成：ABI 1.1 增加显式 limits、签名查询、Store 级 host 函数与内存复制/增长，
保留旧入口默认无权限；C/C++ 真实 DLL 输出 `wasmd C ABI v1.1: host=42 memory=ok`。
工作区 640 passed / 2 existing ignored，两种配置各 20 × 18 C API 测试和双后端规范通过。
见 [回调/内存安全契约](docs/M25_2_CONTROLLED_EMBEDDING.md) 与
[M25.2 验收](docs/M25_2_ACCEPTANCE.md)。

M25.3 已实现 Rust 源码驱动的头文件生成、独立 ABI 1.1 基线检查、C11/C++17 布局断言、
动态/静态链接门禁和带 SHA-256 清单的开发 SDK 候选包。Windows 完整回归通过
（647 passed / 2 existing ignored），Windows/Linux x86_64 两种库配置的原生链接均通过。
三平台 CI 已配置但未运行，**macOS 实测仍待补齐，M25.3 尚未完成三平台验收**。
SDK 候选包未签名、未发布，不等同于正式发行包；父 M25 尚未整体完成。
见 [生成/分发契约](docs/M25_3_ABI_AND_DISTRIBUTION.md) 与
[M25.3 验收记录](docs/M25_3_ACCEPTANCE.md)。

M25.4 已完成 Python binding 开发预览：基于 C ABI 1.1 的 Engine/Module/Store/Instance、
确定性作用域释放、数值调用、受控 host callbacks 和复制式内存接口；不自动下载原生库。
Windows/Linux 各通过 3 组配置 × 20 轮 × 26 项测试，离线 wheel 构建/安装与示例通过。
Go/.NET 本轮提供接入契约，不宣称已交付其 SDK。未提交/推送/运行 Actions；M25.3 macOS
验收仍待补。见 [Python 使用说明](bindings/python/README.md)、
[语言接入契约](docs/M25_4_LANGUAGE_BINDINGS.md) 和 [M25.4 验收](docs/M25_4_ACCEPTANCE.md)。
M25.4 后续已补齐加载失败诊断、完整布局启动检查和真实 spawn/fork 拒绝探针；
最新 Windows/Linux 各通过 3 组 × 20 轮 × 32 项测试，见
[追加验收（保留首轮记录）](docs/M25_4_FOLLOWUP_ACCEPTANCE.md)。

M25.5 已补充 ABI 1.1 候选冻结审计、生命周期压力、真实 C DLL 成本基线和本地验收：
Windows workspace 649 passed / 2 既有 ignored；Linux ASan 601 秒 / 76,746 次执行无报告故障。
这不是长期稳定证明；多 seed 长周期 fuzz、macOS 与最终冻结签署仍待补齐，M25 尚未关闭。
见 [ABI 审计](docs/M25_5_ABI_AUDIT.md)、[成本基线](docs/M25_5_C_API_COST_EVIDENCE.md)、
[M25.5 验收及剩余项](docs/M25_5_ACCEPTANCE.md)。未提交、推送或运行 Actions。

```rust
use wasmd::{Engine, Linker, Value};

let engine = Engine::default();
let module = engine.compile_text(
    "(module (func (export \"answer\") (result i32) i32.const 42))",
)?;
let mut store = engine.new_store();
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
assert_eq!(instance.invoke(&mut store, "answer", &[])?, vec![Value::from_i32(42)]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

需要锁定 guest 可用的 Core 提案时，可显式配置 Engine：

```rust
use wasmd::{Config, Engine, WasmFeature, WasmFeatures};

let features = WasmFeatures::CORE_3.without(WasmFeature::RelaxedSimd);
let engine = Engine::new(&Config::new().with_wasm_features(features));
let module = engine.compile_text("(module)")?;
assert_eq!(module.enabled_features(), features);
# Ok::<(), wasmd::Error>(())
```

完整示例可运行 `cargo run -p wasmd --example feature_profile`。cache v1→v2、
CLI JSON 和稳定标识升级规则见 [M13 兼容与升级指南](docs/M13_ENGINE_COMPATIBILITY.md)。

## Wasm 原生生态方向

下一阶段先制定规范，再实现产品层：

1. WASI：只实现和扩展标准 WASI 接口，不定义 Wasmd 私有运行时 ABI。
2. Wasm Native Package：可移植包格式、manifest、依赖、完整性、签名和兼容性声明。
3. Wasm Native Registry：包寻址、发布、解析、信任、镜像与联合协议。
4. Wasm Native Orchestration：基于 WASI、Package 和 Registry 定义部署、调度、伸缩、升级和恢复。

WASI 能力跟随上游标准演进；其余三条产品规范目前均为规划方向，不构成稳定接口。边界、依赖顺序与标准化流程见 [Wasm 原生生态路线图](docs/NATIVE_ECOSYSTEM_ROADMAP.md)。

## 运行 WASI HTTP 服务

`wasmd run` 统一运行本地文件和 registry 包，自动识别 HTTP Component。Component 通过标准
`wasi:http/incoming-handler@0.2.x` 接收请求并返回响应，不使用交换目录 ABI；Core
Preview 1 服务通过 `-p` 显式启用交换目录兼容 profile；普通 Core/CLI 程序保持原来的执行方式。

```powershell
$env:WASMD_REGISTRY_URL = "https://registry.onebitbank.workers.dev"
wasmd run -p 8080:8080 -v registry-data:/data liusha/registry:0.1.0 `
  --env WASMD_REGISTRY_PUBLIC_URL=http://127.0.0.1:8080 `
  --fuel 100000000000 `
  --timeout-ms 180000
```

也可直接 `wasmd run liusha/registry:0.1.0`，HTTP 服务默认监听 `0.0.0.0:8080`。
`--registry URL` 覆盖环境变量和登录配置。每次运行先查询 manifest，下载的 Wasm
按 SHA-256 缓存在 `%USERPROFILE%\.wasmd\images`，已缓存文件通过摘要和大小校验后复用。
本地文件同样支持：`wasmd run -p 8080:8080 ./registry.wasm`。

`-p` / `--publish` 接受 `[HOST_IP:]HOST_PORT:GUEST_PORT`（可附 `/tcp`），默认绑定
`0.0.0.0`，例如 `-p 127.0.0.1:9090:8080`。WASI HTTP 导出请求处理函数，宿主机端口
直接分发给该函数，guest 端口是映射标识，不创建容器网络或 guest socket；当前仅支持一个 TCP 映射。

`-v` / `--volume` 接受 `NAME:/guest/path` 或 `HOST_PATH:/guest/path`，可以重复提供。
命名卷自动创建在 `%USERPROFILE%\.wasmd\volumes\NAME\_data`，退出后保留。
HTTP 服务未挂载 `/data` 时，按 registry 地址和包名（本地文件按绝对路径）生成稳定的默认卷，
重启和同一包升级时复用；显式命名卷便于管理及在不同版本之间共享数据。
`WASMD_CONFIG` 可覆盖 `.wasmd` 根目录。可用 `wasmd volume create NAME`、
`wasmd volume ls`、`wasmd volume inspect NAME` 管理和查看卷。

迁移：`serve` 改为 `run`，`--listen 127.0.0.1:8080` 改为 `-p 127.0.0.1:8080:8080`，
`--data D:\state` 改为 `-v D:\state:/data`。其余 HTTP 参数及默认预算保持不变。

Component 每个请求使用独立 Store、fuel 和 wall-clock deadline。请求/响应 body 与
header 均有界；出站 HTTP 默认关闭，`--allow-http AUTHORITY` 可重复提供精确授权。

## 本地验证

```powershell
.\scripts\check-spec.ps1 -SpecRoot D:\code\spec
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo run --locked -p wasmd-spec-test --bin wasmd-spec-test -- D:\code\spec\test\core target\core-conformance.md
cargo run --locked -p wasmd-cli -- validate examples\add.wat --json
cargo run --locked -p wasmd-cli -- inspect examples\add.wat --json
cargo run --locked -p wasmd-cli -- run examples\add.wat --invoke add --arg i32:19 --arg i32:23
.\scripts\benchmark.ps1
.\scripts\check-benchmark.ps1 -Baseline target\accepted-benchmark.json
.\scripts\differential.ps1
.\scripts\fuzz.ps1 -Runs 10000
.\scripts\miri.ps1
.\scripts\sanitizers.ps1
.\scripts\supply-chain.ps1
.\scripts\reproducible-build.ps1
.\scripts\check-m16-7.ps1
```

## 运行 Rust WASI 程序

Wasmd 会自动识别 `wasi_snapshot_preview1` 导入，因此普通 Rust WASI
程序无需额外传递 `--wasi`。默认模式直接透传 guest stdout/stderr，使用
`--json` 可获得稳定的机器可读结果。

```powershell
rustup target add wasm32-wasip1
rustc --target wasm32-wasip1 -O -C strip=symbols examples\hello.rs -o examples\hello.wasm
cargo build --release -p wasmd-cli
.\target\release\wasmd.exe examples\hello.wasm
```

也可以显式使用 `run`，并在 `--` 后自然传递 guest 参数：

```powershell
wasmd run app.wasm --timeout-ms 5000 --max-memory-pages 4096 -- arg1 arg2
```

## Registry 发布与拉取

`wasmd` 可以直接与 Wasm Native Registry 协作。登录会通过 Registry 验证 token，
凭据保存在 `%USERPROFILE%\.wasmd\config.json`；自动化环境可通过
`WASMD_CONFIG` 指定独立配置目录，并使用 `--token-stdin` 避免 token 进入命令历史。

```powershell
$env:WASMD_REGISTRY_TOKEN | wasmd login http://127.0.0.1:8080 --token-stdin

# namespace 只需创建一次，需要 admin 或 namespace:create scope
wasmd namespace create demo --description "Demo packages"

wasmd push examples\hello.wasm demo/hello:1.0.0 `
  --description "Hello from Wasmd" `
  --license Apache-2.0

wasmd pull demo/hello:1.0.0
wasmd run demo/hello:1.0.0
wasmd logout http://127.0.0.1:8080
```

也支持把 registry 写入引用：

```powershell
wasmd push examples\hello.wasm localhost:8080/demo/hello:1.0.0
wasmd pull localhost:8080/demo/hello:1.0.0
```

push 默认读取 `.wasm` 所在 Git 仓库根目录的 `README.md`，并作为包的 Markdown
Overview 发布；也支持 `readme.md`、`Readme.md` 和 Git worktree。查找从 artifact
所在目录开始，不受当前工作目录影响。非 Git 目录则读取 artifact 同目录的 README。
找不到 README 时不修改已有 Overview。可添加 `--readme ./PACKAGE.md` 指定其他文件，
或使用 `--no-readme` 保留已有内容。这两个选项不能同时使用。README 必须是 UTF-8，
最多 64 KiB；无效文件会在上传 artifact 前报错。支持 Overview 的 Registry 允许所有者
在包首页继续编辑文档，历史版本 manifest 及摘要保持不变。

push 必须使用不可变的 SemVer 版本；pull 省略版本时解析 Registry 中最高的非
yanked 版本。下载先写入同目录临时文件，并同时核验 manifest 声明的 SHA-256
和字节长度。`pull` 和 `run` 共用 `%USERPROFILE%\.wasmd\images` 下按摘要命名的镜像缓存，
也可通过 `WASMD_CONFIG` 改变根目录。重复拉取会校验并复用已有镜像，损坏的缓存会重新下载；
`--force` 强制重新下载。`-o` / `--output` 已移除，不再向当前目录保存镜像文件。

API 与 CLI 见 [M9 文档](docs/M9_PUBLIC_API_AND_CLI.md)，WASI 安全边界见 [M10 文档](docs/M10_WASI_SANDBOX.md)，1.0 发布证据见 [M11 文档](docs/M11_RELEASE.md)。
