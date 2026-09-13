# M7 递归类型、函数引用与 GC 设计

M7 将 Core 3.0 的复合类型和 GC 引用接入 Wasmd 的解码、验证与执行全链路，同时延续“验证后执行、无 `unsafe`、所有资源有显式上限”的约束。

## 类型表示与验证

- `Module::types` 是统一的扁平 type index space，元素为带 `final_type`、直接 `supertypes` 和 `CompositeType` 的 `SubType`；`RecursiveTypeGroup` 保存原始 rec group 边界。
- `CompositeType` 覆盖 function、struct 和 array；field 支持普通 value、i8/i16 packed storage 和 mutability。
- 验证器计算名义超类型闭包；函数参数逆变、结果协变，struct 支持 width subtyping，不可变字段协变，可变字段保持不变。
- 具体引用贯穿 locals、globals、tables、element、函数签名和控制栈。`ref.func` 产生具体函数引用，`call_ref` 与 `return_call_ref` 静态要求相应 concrete heap type。

## 指令与对象模型

- 实现 `ref.eq`、`ref.as_non_null`、null branch、`ref.test`、`ref.cast`、cast branch 和 any/extern 转换。
- struct 支持显式/默认构造、普通及有符号/无符号 packed get、mutable set。
- array 支持显式/默认/fixed/data/elem 构造，以及 get/set/len/fill/copy/data/elem init。
- i31 保存低 31 位，`i31.get_s` 按第 30 位符号扩展，`i31.get_u` 零扩展。
- GC 构造和 `ref.i31` 可用于 Core 扩展常量表达式，因此 globals 和 element initializers 与函数体共享对象语义。

## Tracing GC 与资源策略

Store 使用弱对象注册表，GC 对象字段使用正常 `Value` 引用。回收时先统计对象图内部入边，再把图外强引用识别为 roots；随后追踪可达对象，并清空不可达循环的字段以打破引用环。

因此执行栈、locals、globals、tables、异常 payload 和宿主持有的 `Value::GcRef` 都自然形成 roots，无需不安全指针或隐藏线程状态。`RuntimeConfig::max_gc_objects` 限制同时存活的对象数量；达到上限时先收集，仍无空间则返回 `GcHeapExhausted`。

后续 [M22.1](M22_GC_PERFORMANCE_AND_LATENCY.md) 已加入分配前字节/对象准入、默认 256 MiB 的
`max_gc_bytes`、对象生命期账本和 `Store::gc_stats()`。字节计量是逻辑运行时存储而非进程 RSS；
Store 克隆共享分配账本，但不合并各自的追踪注册表。后续
[M22.3](M22_BOUNDED_GC_STEPS.md) 已提供候选批次有界工作量与可恢复枚举，显式释放阶段仍可能无界；
分代回收、跨步骤增量标记和写屏障未实现，也不宣称所有跨注册表/opaque 引用环都能回收。

## 验证边界

当前 Rust 层测试覆盖类型/指令编码、subtype 正负例、typed call_ref、cast/test、struct/array/i31、packed field、GC 扩展常量表达式及自循环对象回收。完整官方 Core 3.0 GC/function-references `.wast` 矩阵依赖 M8 的文本格式和 WAST harness，届时不得跳过用例。
