# WebAssembly Core 3.0 合规矩阵

规范基线为 `WebAssembly/spec@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`。`spec/baseline.json` 同时锁定 258 个 WAST 文件的路径和内容摘要。

| 规范领域 | 主要实现 | 主要验收 | 状态 |
|---|---|---|---|
| 二进制格式与类型 | `wasmd-binary`, `wasmd-types` | binary/types/core WAST，decoder fuzz | 通过 |
| 静态验证 | `wasmd-validation` | invalid/malformed WAST，validator fuzz | 通过 |
| 实例化与标量执行 | `wasmd-runtime` | linking、start、numeric、memory、table | 通过 |
| Bulk memory、多值、引用 | runtime/validation | bulk、multi-value、reference-types | 通过 |
| SIMD 与 Relaxed SIMD | runtime portable scalar backend | SIMD/relaxed-SIMD 全操作码矩阵 | 通过 |
| memory64、多内存、尾调用、异常 | binary/validation/runtime | proposal Core suites | 通过 |
| GC、递归类型、函数引用 | types/validation/runtime | GC/function-references Core suites | 通过 |
| WAT 与 WAST directives | `wasmd-text`, `wasmd-spec-test` | 258 文件、65,294 directives | 通过：0 失败、0 跳过 |

WASI Preview 1 与规划中的 Wasm 原生生态规范不计入 Core 合规百分比。Core 3.0 的发布判定必须以锁定 suite 的完整运行报告为准，不能用抽样单测替代。

M19.5 在 Windows x86_64 上分别通过解释器和可选 Cranelift 混合后端运行完整 Core suite，
两者均为 65,294 passed、0 failed/skip。原生后端的编译事件覆盖率为 2,442 整函数原生、
269 混合、6,127 纯解释；这不是动态执行覆盖率，也不表示所有 Core 指令已原生 lowering。
跨平台 CI 尚待远端结果，详见 [M19 验收](M19_CRANELIFT_BACKEND.md)。

## Component Model 与 WASI 0.2 发布矩阵

| 领域 | 锁定基线 | 主要验收 | 状态 |
|---|---|---|---|
| Component Model 同步 profile | `WebAssembly/component-model@d98a0c4553fba25d707810777a589bf17a068db6` | 29 files、1,118 passed、0 deferred/failed/skip；async 文件独立运行 | 通过（所选 profile） |
| WASI 0.2 接口面 | `spec/wasi-02-inventory.json` | Rust constants 与 JSON contract 精确一致 | 通过 |
| WASI HTTP proxy | incoming-handler 0.2.0/0.2.4/0.2.9/0.2.12 | Registry、正向资源注入、缺失 response 负向 fixture | 通过 |
| Capability 安全 | deny-by-default context | filesystem escape、outgoing authority confusion、socket denial | 通过 |
| HTTP 安全限制 | CLI 配置与 context limits | request/response headers/body、fuel、deadline、cancellation | 通过 |
| 发布供应链 | Cargo.lock、cargo-deny、SPDX 2.3 | gated platform archives、SHA-256、双构建复现 | 通过 |

M16 的发布兼容面以 inventory 为准。新增或移除版本、interface family、默认能力或
服务限制类别必须同步更新 inventory、Rust 常量、测试和变更日志；不能只修改 linker。

## M17 asynchronous execution matrix

| 领域 | M17.1 contract | 主要验收 | 状态 |
|---|---|---|---|
| Async Store ownership | Store moves into `AsyncCall` and returns in `AsyncOutcome` | Core export and Store recovery | 通过 |
| Executor fairness | fixed worker pool and configurable yield interval | serialized one-worker queue and deterministic yield count | 通过 |
| Cancellation | explicit handle and cancel-on-drop | stable `Trap::Cancelled` | 通过 |
| Runtime interoperability | standard Rust `Future`/`Waker` only | runtime-neutral block-on test | 通过 |
| Async Core host imports | M17.2 typed futures | suspend/resume, Caller, cancellation, epoch, sync rejection | 通过 |
| Async Component exports | M17.3 explicit async API | reentry, post-return, cancellation, trap/panic cleanup | 通过 |
| Canonical `future<T>` | M17.4 paired endpoints | typed rendezvous, status/event, cancel/drop, dynamic payload | 通过 |
| Canonical `stream<T>` + waitable sets | M17.5 | typed batch rendezvous, backpressure, cancel/drop, join/poll/wait events | 通过 |
| WASI 0.3 base interfaces | M17.6 | pinned 0.3.0 inventory, CLI/clocks/random/filesystem capabilities | 通过 |
| WASI 0.3 HTTP | M17.7 | standard types/client/handler, stream bodies, future trailers, bounded transport | 通过 |
| Cross-task async transfer | M17.8 | CLI/filesystem streams and upstream async profile | 通过：async 259 passed、0 failed、55 normative disputes、0 deferred/skip |
| Stackless callback subtasks | M17.8 checkpoint | STARTING/STARTED/RETURNED, deferred lifting, backpressure admission, cancellation before start, task contexts and bounded cleanup | 已实现受限子集；不代表完整调度合规 |
| Waitable lifecycle guards | M17.8 checkpoint | active-waiter/nonempty-set drop rejection, flat/nested endpoint transfer guards | 已实现；完整端点所有权仍待收口 |
| Explicit Core continuations | M17.8 checkpoint | 10,000 nested calls across suspension, retained exception handlers, Store identity, fuel and cancellation cleanup | 已实现 Core 栈保存/恢复；非 resumable 宿主闭包不能保存其 Rust 栈 |
| Sync lower → async lift | M17.8 checkpoint | callback/stackful/synchronous lift bodies, result-before-EXIT, sibling progress, trap/interruption cleanup | 已接入续体；完整 guest thread 调度仍待验收 |
| Stream progress lifecycle | M17.8 checkpoint | zero-length handshake, coalesced progress, synchronous suspension, buffer reclamation, busy/done guards | 已实现受限调度下的同步复制 |
| Component-local handles | M17.8 checkpoint | shared resource/endpoint/set/subtask guest indices, LIFO reuse, nominal resource substitution and lazy payload moves | 已实现；异常路径完整清理仍需审计 |
| Cooperative guest threads | M17.8 checkpoint | deep-stack switch/resume, isolated contexts, shared outcomes, rotating ready queue | 已实现受限调度；一般准入与 implicit-thread promote 边界待补齐 |
| Resource loans and poisoning | M17.8 checkpoint | cross-task borrow/drop, loan retention through post-return, trap poisoning | 已通过对应回归；不代表所有取消/部分失败路径已验收 |
| WASI 0.3 stdio/filesystem streams | M17.8 | canonical stream/future tuples, multi-batch output, retained descriptors, denied/quota cases | 通过；读取采用有界快照，append 使用 OS append handle |
| WASI 0.3 sockets | M17.8 capability profile | TCP/UDP constructors and DNS return typed access-denied errors | 通过：当前 host profile 明确不授予网络 capability |
