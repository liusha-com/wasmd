# M25.2：受控 C 嵌入接口

> ABI 1.1（`0x00010001`），新增 8 个符号，共 18 个；运行时包版本仍为 1.0.0。
> 本阶段扩展 Core host embedding，不新增 Wasm guest ABI，也不默认开放 WASI。
> 2026-09-07 已完成本地验收，下一步 M25.3。

## 新能力

| 新增入口 | 语义 |
|---|---|
| `wasmd_v1_engine_new_limits` | 创建不可变 Engine，显式收紧 memory pages、调用深度、值栈预算 |
| `wasmd_v1_instance_signature` | 查询数值参数/结果标签，不执行 guest，支持双数组容量探测 |
| `wasmd_v1_store_define_host` | 显式注册 Store 所有的同步数值 host import |
| `wasmd_v1_instance_new_linked` | 仅使用该 Store 已注册的 imports 实例化，可在 start 中执行回调 |
| `wasmd_v1_memory_size` | 按导出名称查询 memory 页数 |
| `wasmd_v1_memory_read` | 复制到调用方缓冲区，不返回 memory 指针 |
| `wasmd_v1_memory_write` | 从调用方缓冲区复制，越界时不部分写入 |
| `wasmd_v1_memory_grow` | 在原 Store 与模块上限内增长，返回旧页数 |

已有 10 个符号、状态码、数值布局和所有权语义不变。
`WASMD_ABI_V1` 仍是 1.0 最低版本，新增 `WASMD_ABI_CURRENT` 表示当前头文件版本。
客户端检查相同 major 且 minor 至少满足其使用的入口，不应以完整整数相等拒绝兼容的 minor 更新。

## 默认权限与显式配置

`engine_new` 保留原默认策略。`engine_new_limits(backend,pages,depth,stack,out)`
只允许收紧：pages 0–256，depth 1–128，stack 1–65536；无效配置返回 ARGUMENT。
其他 decoder/table/GC/输入预算不变，Store 继承 Engine 策略，有限 fuel 始终启用。
内存 0 页预算可以拒绝要求非零初始内存的模块；实例化失败统一返回 LINK。
这些是局部资源限制，不是进程 RSS、编译峰值或 callback wall-clock 预算。

注册 host import **不改变** `instance_new`：原入口仍使用空 Linker。
只有显式调用 `instance_new_linked` 才使用该 Store 的注册表；不自动发现 WASI、
环境、文件系统、网络或进程函数。模块导入名/类型仍由标准 Core 链接校验。
M25.1 的默认拒绝测试继续保留。

## 回调与 context 生命周期

回调签名见头文件 `wasmd_host_callback_t`：接收 `uint64_t context`、只读数值参数数组、
可写数值结果数组和精确长度。参数/结果限 256 个，只有 i32/i64/f32/f64；名称是
UTF-8 显式长度、每个至多 4096 字节。每 Store 至多 64 个注册，重名返回 ARGUMENT，
不允许替换/注销；容量、Store 身份和重复检查在构造 host 函数对象之前进行。

- 注册复制所有名称和类型，成功后 callback/context 契约持续到 **成功删除 Store**。
  注册失败不获得 callback/context 生命周期；实例化失败不会撤销已有注册。
- context 是调用方管理的整数标识，wasmd 不解引用、不分配、不释放它，也没有隐式
  finalizer。应用可以用自己的映射表查找上下文，在 Store 删除后释放映射资源。
- callback 必须在同一 OS 线程始终可调用，代码所在库不可提前卸载；可能在
  `instance_new_linked` 的 start 函数中被调用。不能只保证它活到第一次 invoke。
- Engine/Module 句柄可以提前释放；Store 保留必要所有权。Store 删除后，残留
  Instance 的调用返回 HANDLE，不会再次调用已失效的 callback/context。
- 函数同步执行，返回 0 才表示成功，必须写满全部精确类型的结果；非零返回、错误标签、
  reserved 非零、非法高位等统一转为 host trap，调用返回 TRAP；start 失败返回 LINK。
- 回调输入/输出都是短期 scratch arrays，不能保留地址、越界写、并发使用或交由异步任务。
  不能让 C++ exception、Rust unwind 或 `longjmp` 穿越回调 ABI；必须在回调内部处理。
- 普通 C API 重入（包括 handle 删除、再次调用、注册、内存访问）返回 BUSY。
  ABI/last-error 查询仍可使用；外层操作的最终状态会替换回调内观察到的临时错误。
  本阶段回调只处理数值，不提供 Caller memory 或可重入调用接口。

原有 Rust unwind 捕获与线程 quarantine 仍存在，但不把 C/C++ 异常或非法地址当作
可恢复输入。外部 host 代码是可信宿主代码，不受 guest 沙箱保护；host 的 I/O、分配、
耗时和无限循环不由 guest fuel 限制，本阶段也没有异步回调/host timeout。

## 签名查询与内存复制

签名入口返回两个标签数组；任何一个容量不足，返回 BUFFER 并写入两个所需长度，
两个数组都不改动。类型不受支持则返回 UNSUPPORTED。该入口始终不执行 guest，
包括 `() -> ()`；与旧 `instance_call` 的“零容量可能真的调用零结果函数”区别明确。

内存入口每次重新按 `instance + store + export name` 查找，检查 Store 仍有效且
属于 Instance，不建立额外 memory 句柄、不暴露底层地址。大小/增长单位是 64 KiB 页，
复制偏移为 `uint64_t` 字节偏移；宿主无法表示的偏移返回 ARGUMENT，越界范围返回 TRAP。
复制最多 16 MiB；空缓冲区可用 NULL，但零长度仍须位于有效边界（允许等于内存末尾）。
失败的范围检查不部分写 guest memory；read 先读入暂存区，失败不修改调用方输出。
grow 超过原 policy、模块 max、算术/分配限制时返回 LIMIT，内存不增长；成功返回旧页数，
新增区域清零。host memory 操作不消耗 guest fuel，不是 guest 指令计量的一部分。

全部裸指针仍要求真实有效、对齐、长度准确、输入已初始化、输出可写、相互不重叠、
无并发访问。null/对齐检查不是任意地址可访问性验证。不得将 memory copy 接口视作
共享内存事务协议；共享内存需要调用方自己的同步和应用协议。

## 示例和复现

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-native.ps1 -OutputDirectory target/m25-2-native
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-2.ps1
```

`examples/hello.c` 验证旧功能；`examples/embedding.c` 验证配置、显式导入、回调/重入、
签名、内存复制/增长。两者分别以 C11/C++17 `/W4 /WX` 编译并链接实际 Windows x64 DLL：

```text
wasmd C ABI v1: answer=42
wasmd C ABI v1.1: host=42 memory=ok
```

本地门禁覆盖默认/全功能 DLL（原生示例选择解释器）；Rust C API 测试覆盖两种后端。
新增 fuzz memory 种子与有效缓冲区回放，检查边界内/越界复制，不伪造指针。
不宣称长期 libFuzzer、ASan/Miri 或 Linux/macOS/静态链接已验收。
验收结果见 [M25.2 验收记录](M25_2_ACCEPTANCE.md)。

下一步 M25.3：生成头文件、ABI inventory/guard 和跨平台库验收。
本阶段未交付 Component/WASI C bindings、回调内 Caller memory、异步 callback、
context finalizer 或独立内存借用；父 M25 仍未最终冻结。
