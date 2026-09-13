# M3 MVP 运行时设计

M3 提供 `wasmd-runtime` 参考解释器。实例化入口只接受 `ValidatedModule`，使解码、验证和执行状态在类型层面保持分离。

## 公开模型

- `Store` 保存资源策略、fuel 和当前调用深度。
- `Linker` 按 `(module, name)` 解析函数、表、内存和 global 导入，并验证外部类型兼容性。
- `Instance` 分配定义项、初始化 active element/data segment、执行 start，随后公开导出和函数调用。
- `Value` 使用整数或 IEEE 754 原始位表示，避免浮点跨 API 时丢失 NaN payload 和 signed zero。
- `Trap` 区分规范 trap、资源耗尽和宿主错误；`InstantiationError` 区分链接、资源、初始化与 start 失败。

## 执行与资源边界

解释器直接执行已验证的 MVP AST，包含结构化 label、函数 frame、操作数 stack、直接/间接调用以及全部 Core 1.0 标量数值和内存指令。每个函数入口和指令消耗 fuel；调用深度、单 frame 值栈、内存页数和表元素数均由 `RuntimeConfig` 限制。

宿主函数接收经过类型检查的不可变参数切片并返回结果值。回调不会获得当前 `Store` 的可变借用，因此同一 Store 不可在回调中重入；需要嵌套执行时应显式使用另一个 Store。宿主 panic 会在边界捕获并转换成 `Trap::Host`。

## M3 之外

M3 限定 Core 1.0。bulk memory、多值、引用类型指令属于 M4；WAT/WAST 与官方规范测试 harness 属于 M8；WASI 在 M10 推进。
