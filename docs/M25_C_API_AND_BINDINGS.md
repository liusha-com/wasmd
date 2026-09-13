# M25：稳定 C API 与多语言 bindings 基础

> 建立日期：2026-09-06。更新：2026-09-07。当前 ABI 1.1；M25.1/M25.2 已完成本地验收。
> M25.3 实现与 Windows/Linux x86_64 验证已完成；macOS 实测待补齐，尚未通过三平台退出条件。
> M25.4 Python binding 与 Go/.NET 接入契约已完成本地验收；用户确认不运行 CI。
> M25.5 本地审计/压力/成本与有界 ASan 已验证；长期 fuzz、macOS 与最终冻结签署仍待补齐。
> 本接口用于 **host embedding**，不是新的 Wasm guest ABI，也不是 wasm-c-api 标准的实现。
> 既有 WASI/Component Model 能力不受影响；尚未全部暴露给 C。

## 阶段与退出条件

| 阶段 | 范围 | 验收条件 |
|---|---|---|
| M25.1 | 独立 C ABI 基础、Core 数值调用、所有权及错误边界 | C/C++ 真实动态链接、失效/跨线程句柄、panic 隔离、有限 fuel、负例及双后端回归 |
| M25.2 | 显式配置、函数签名查询、受控 host imports 与内存复制接口 | callback/user-data 生命周期、重入/异常规则、内存增长与越界测试；不返回长期借用指针 |
| M25.3 | 头文件生成、ABI inventory、库分发与跨平台门禁 | C/C++ 布局与符号漂移检测、Windows/Linux/macOS 动态和静态链接；明确支持架构 |
| M25.4 | 首个语言 binding（Python），补充 Go/.NET 接入契约 | 基于版本化 C ABI 的所有权封装、错误转换、线程限制、安装与端到端用例 |
| M25.5 | ABI 冻结审计、生命周期压力、成本和最终验收 | 固定 ABI/版本策略、长期 fuzz 与跨平台证据、边界调用成本；明确剩余能力 |

M25.4 实现入口：[Python README](../bindings/python/README.md)、
[语言接入契约](M25_4_LANGUAGE_BINDINGS.md)、[本地验收](M25_4_ACCEPTANCE.md)。
用户允许 macOS 验收待补期间继续本地 binding 开发；不等于取消 M25.3 的三平台退出条件。

当前的 v1 命名和数据布局是后续兼容基线；M25.1 不等于父 M25 完成，
不宣称完整语言生态、跨平台发布验收或最终生产 ABI 冻结。
后续兼容扩展增加符号；不更改已有符号参数、状态码、字段布局或所有权语义。
破坏性变化必须使用新的 ABI major/符号前缀。

## M25.1 使用方法

本文件记录 1.0 基础设计；当前版本增加了显式 imports、配置、签名和内存复制。
ABI 当前为 `0x00010001`，共 18 个符号；原 1.0 符号和默认权限不变。
新增行为、回调生命周期和限制见 [M25.2 契约](M25_2_CONTROLLED_EMBEDDING.md)。
下文的“无 callback/空 Linker”描述指 1.0 原入口，不排除 1.1 显式 opt-in 入口。

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1
```

需要可选 Cranelift 时显式添加 `--features cranelift`，调用 `engine_new(1, ...)`；
默认库只接受后端 0（解释器），不回退或自动启用 JIT。

产物为 `target/debug/wasmd_c_api.dll`、MSVC import library
`wasmd_c_api.dll.lib` 和 Rust `staticlib`；M25.1 原生门禁仅验证 Windows MSVC x64
的 DLL。M25.3 新门禁已实测 Windows/Linux x86_64 动态和静态链接，macOS 待验收，
不以静态库能生成代替静态链接/其他平台验收。
示例 `crates/wasmd-c-api/examples/hello.c` 既以 C11 也以 C++17 编译，
从 DLL 调用嵌入的 Core Wasm 二进制，预期输出：

```text
wasmd C ABI v1: answer=42
```

头文件：`crates/wasmd-c-api/include/wasmd.h`。M25.1/M25.2 使用手写 canonical header；
M25.3 改为 Rust AST 与公共契约模板生成，并对照独立 ABI 1.1 基线，仍为 18 个 v1 符号。
生成物、负向漂移测试、Rust/C/C++ 布局与真实库符号检查共同验证 ABI，
不将符号集合相等当作所有签名一致的证明。详见
[M25.3 生成与分发契约](M25_3_ABI_AND_DISTRIBUTION.md) 和 [验收记录](M25_3_ACCEPTANCE.md)。

## ABI 与所有权

- `wasmd_v1_abi_version()` 当前返回 `0x00010001`（major 1/minor 1；M25.1 为 minor 0），与运行时
  Cargo 包版本分开。客户端应先检查兼容 major 和其依赖的最低 minor。
- 句柄为不可解引用的 `uint64_t` ID，0 是空句柄；类型与所有者在内部表校验。
  每个线程最多 256 个活跃表项；同一次库加载内 ID 单调分配、不复用、不回绕。
- 必须在创建句柄的 **OS 线程** 使用及释放。不能在线程间转交；跨线程或
  stale/wrong-kind 访问返回 HANDLE。不同线程可各自创建独立对象。
- 不能混用不同 DLL/静态副本的句柄，也不能在卸载/重新加载后复用旧 ID；
  不同库实例的数字可能碰撞，不能依靠 HANDLE 错误自动识别这种调用方违规。
- Engine → Module、Engine → Store、Store → Instance。Module 与 Store 必须来自
  同一个 Engine ID，调用必须传入 Instance 所属的仍存活 Store。
  子对象保留必要 Rust 所有权，释放 Engine/Module 的 C 句柄不会使既有子对象悬垂。
  释放 Store 后不能再调用其 Instance，但 Instance 句柄仍可释放。
- `handle_delete(0)` 成功；非零句柄只释放一次，重复释放返回 HANDLE。
  不能用 C `free` 或跨 allocator 释放。所有 C 缓冲区归调用方，不返回 Rust 借用内存。
- 显式释放所有句柄，线程退出会销毁线程表。M25.1 要求库保持加载到进程结束，
  不支持进程中的提前卸载/重载，也未验收 TLS 析构与卸载的顺序。
  不把线程析构、进程退出或卸载回调算作调用内 panic 隔离。

`wasmd_val_t` 为 `tag:u32, reserved:u32, bits:u64`，本地 x64 验证大小 16、bits 偏移 8。
标签 1/2/3/4 分别为 i32/i64/f32/f64，reserved 必须为 0；bits 是整数/IEEE-754 位模式，
i32/f32 的高 32 位必须为 0。负数传补码，浮点通过 memcpy 等取位模式，不能数值强转为整数。
支持多数值结果和零结果；ref、SIMD 参数/结果不在该 ABI 子集中。

## 裸指针契约与执行边界

`ffi.rs` 是唯一允许生产 unsafe 的模块；注册表和运行时内核仍禁止 unsafe。
只检查 null、对齐和数量上限，**不能检查任意非空地址的可访问性**。
调用方必须保证所有使用到的缓冲区在调用期间有效、按声明容量分配、输入初始化、
输出可写、相互不重叠且无并发访问。NULL 仅允许零长度数组，标量输出指针不能为空。
悬空指针、错误容量或违反别名约定属于调用方 UB，不是库承诺返回错误的输入。

输入在调用内复制、不保留指针。名称是 UTF-8 字节及显式长度，**不含** C 终止 NUL。
调用先校验函数、Store 身份、数值签名和结果容量；容量不足时返回 BUFFER，
写入所需结果数量、不修改结果数组、**不执行 guest**。零结果函数在容量 0 时会真正执行，
因此不能把所有容量 0 的调用视作纯查询。执行后的 trap/fuel 错误不回滚 guest 既有副作用。
初始化失败（包括 start trap/fuel）本阶段统一返回 LINK。

所有输出由调用方预先初始化；错误返回后忽略输出，只有约定的 BUFFER 所需长度可以读取。
不要依赖每种错误都会清零输出（如重入或 quarantine 在访问输出之前拒绝）。

## 错误与 panic

固定状态码 0–13：OK、ARGUMENT、HANDLE、OWNER、LIMIT、COMPILE、LINK、TRAP、
FUEL、UNSUPPORTED、BUFFER、BUSY、PANIC、POISONED，精确定义见头文件/Rust `Status`。
本阶段采用线程局部 last-error，而非需要分配/释放的错误对象：普通成功调用清除错误；
`abi_version` 和两种错误查询不改变错误状态。错误文本为固定静态诊断，
无 guest 名称/数据；复制到调用方缓冲区（最大 256 字节，长度包含 NUL）。
`message(NULL,0,&written)` 返回 BUFFER 并报告所需字节数。

普通操作在 `catch_unwind` 内执行，使用非阻塞 `try_borrow_mut` 拒绝同线程重入。
Rust unwind 返回 PANIC，并隔离该线程注册表；以后普通操作返回 POISONED，
仅允许清理句柄，不提供 reset。panic payload 析构再次 panic 也有第二道捕获。
不宣称能捕获 `panic=abort`、OOM、栈溢出、进程信号/SEH、无效指针、panic hook abort、
C++ exception 或 `longjmp`；本阶段没有外部 callback。

## 默认权限和资源策略

仅编译 Core 二进制，空 Linker，不隐式授予 WASI、环境、目录、网络、host imports。
所有 Store 启用有限 fuel（允许 0），`set_fuel` 替换剩余额度，不能关闭计量。
输入模块上限 16 MiB、名称 4096 字节、参数/结果各 256。
固定 runtime policy：调用深度 128、值栈 65536、每 memory 最多 256 页、waiters 64、
table 元素 65536、GC 对象 65536、GC 16 MiB；decoder 嵌套深度 64。
这些是局部策略，**不是进程 RSS、模块总数乘积或编译峰值内存硬上限**。
fuel 不是 wall-clock timeout，子对象保留的分配也不由句柄表项数精确表示。

## 测试与复现

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-1.ps1
```

串行 `--locked -j 1`；工作区全功能、纯解释器、严格 Clippy、rustdoc、格式、
C API 每种 feature 配置各 20 轮、两种 DLL 配置分别 C/C++ 原生调用及符号检查、
固定 Core/Threads 双后端规范。完整报告写入 `target/m25-1-acceptance`。
规范回归验证原运行时没有回退，不表示 65,294 条都经由新 C ABI 执行。

`fuzz/fuzz_targets/c_api.rs` 复用 `c_api_driver.rs`，只让数据控制 owned buffer 的
内容和有效容量，不伪造地址；有界编译、数值位模式、容量查询及生命周期序列。
`fuzz/seeds/c_api` 种子在常规 integration test 中回放。长期 libFuzzer/ASan
需专门工具链与独立验收；本次不把种子回放称为长期 fuzz 或内存安全证明。
新 C ABI 的批次计时基线已在 M25.5 实测，见 [成本证据](M25_5_C_API_COST_EVIDENCE.md)。
这是批量重复单次调用的计时方式，不是新增批量调用 ABI；未改变既有执行热路径。
ABI 候选冻结、生命周期/ASan 与剩余条件见 [审计](M25_5_ABI_AUDIT.md) 和
[M25.5 验收](M25_5_ACCEPTANCE.md)。父 M25 仍未完成最终退出条件。

最终本地结果见 [M25.1 验收记录](M25_1_ACCEPTANCE.md)。
