# M5 SIMD 与 Relaxed SIMD 设计

M5 将 Core 3.0 的 `v128`、SIMD 和 Relaxed SIMD 接入 Wasmd 的类型、二进制、验证、实例化与执行全链路。当前实现是安全 Rust 的可移植标量真值后端，不依赖宿主 SIMD 指令集，也不使用 `unsafe`。

## 指令与立即数

- `Instruction::Vector` 保存 `0xfd` 后的无符号操作码和强类型 `VectorImmediate`。
- 立即数分为无立即数、16 字节常量、16-lane shuffle、lane、memory argument 和 memory+lane 六类。
- 解码器接受规范基线定义的 `0x00..0x113` 合法集合，拒绝其中全部保留洞；内存索引当前仍为 Core 单内存的零索引。
- 验证器检查操作数/结果栈、lane 上界、shuffle lane `< 32`、自然对齐、内存存在性及 32 位内存 offset。
- `v128.const` 可用于全局、元素/数据 offset 之外所有类型适用的常量表达式位置，并保持精确 128 位 bit pattern。

## 标量真值后端

- `Value::V128([u8; 16])` 以规范内存顺序保存精确位模式；所有 16/32/64 位 lane 都显式按 little-endian 装拆，因此宿主端序不改变语义。
- 覆盖向量 load/store、扩展/复制/zero load、lane load/store、shuffle/swizzle、splat、extract/replace、比较、bitselect、整数饱和与扩展运算、浮点运算及转换。
- 浮点 `abs`/`neg` 直接修改符号位；min/max 保留 WebAssembly 的 NaN 与 signed-zero 规则；其他浮点结果按规范允许的 NaN 集合验收。
- Relaxed SIMD 当前选择确定性且规范允许的结果：swizzle 使用普通 swizzle，madd/nmadd 使用非融合计算，lane select 使用逐位选择，relaxed min/max 使用 WebAssembly min/max，relaxed trunc 使用饱和结果。
- M11 profile 后决定 1.0 不引入架构专用后端；标量后端永久保留为跨平台真值实现和未来优化后端的差分测试基线。

## 测试边界

M5 测试逐一覆盖全部合法操作码的解码和执行，逐一拒绝保留编码，并覆盖错误立即数、lane、对齐、`v128.const`、内存、shuffle、整数、浮点与 Relaxed SIMD 代表性结果。完整官方 `.wast` 运行依赖 M8 文本格式与 WAST harness，届时对锁定的 Core 3.0 基线执行无跳过回归。
