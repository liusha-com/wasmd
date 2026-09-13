# M6 多内存、memory64、尾调用与异常设计

M6 扩展了 Wasmd 的地址模型和非局部控制流，同时保持验证后执行、无 `unsafe` 和显式资源上限三项约束。

## 多内存与 memory64

- Core 3.0 memarg 的低 6 位保存对齐指数，bit 6 表示显式 memory index；未设置时仍默认 memory 0。offset 使用完整 `u64` LEB128。
- 每条标量和 SIMD 内存指令根据目标 `MemoryType::index_type` 使用 `i32` 或 `i64` 地址。`memory.size`、`memory.grow` 和 `memory.fill` 同样使用目标内存的地址宽度。
- `memory.copy` 的目标、源地址分别采用各自内存宽度；length 仅在两侧都是 memory64 时使用 `i64`，否则使用 `i32`。`memory.init` 的 data offset/length 保持 `i32`。
- 规范级 memory64 limits 最多允许 `2^48` 页；实际分配仍受 `RuntimeConfig::max_memory_pages`、宿主 `usize` 和分配器约束。无法承载的最小容量导致实例化资源错误，动态越界导致 `MemoryOutOfBounds`。

## 尾调用

- AST 和二进制层覆盖 `return_call`、`return_call_indirect` 与 `return_call_ref`。
- 验证器要求被调用结果可匹配当前函数结果，并在尾调用后将当前控制栈标记为不可达。
- 解释器用 `Flow::TailCall` 返回目标与实参，最外层 invocation trampoline 原地创建下一函数的 locals/operand stack；不会调用 `Store::enter_call`，因此尾递归保持恒定 activation 深度。
- M7 已将 `return_call_ref` 收紧为 concrete typed function reference，并保留运行时签名防御检查。

## 异常

- tag 使用参数型、无结果的 `FunctionType` 描述 payload；`TagHandle` 以引用身份区分签名相同但来源不同的 tag，并支持链接器导入导出。
- `ExceptionReference` 保存 tag 身份和不可变 payload；`Value::ExnRef` 支持 nullable exnref、catch_ref/catch_all_ref 与 throw_ref。
- `try_table` 在受保护块外匹配有序 catch clauses。匹配 tag 的 handler 将 payload（以及可选 exnref）作为分支值发送到目标 label；未匹配异常继续展开，普通 trap 不会被 catch。
- 逃逸到公开调用边界的异常表示为 `Trap::UncaughtException`，与执行 trap 保持可区分。

## 测试边界

当前测试覆盖 M6 编码、tag section/export、memory64 类型检查、多内存读写、三类尾调用、恒定深度尾递归、tag payload 捕获、catch-all exception reference 和重抛。完整官方 `.wast` 测试依赖 M8 文本格式与 WAST harness。
