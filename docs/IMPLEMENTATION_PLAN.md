# Wasmd 实现计划

> 状态：Wasmd 1.0 已完成  
> 规范基线：`D:\code\spec`，WebAssembly Core 3.0 / `main@fc209c5ed8afc4dfeb9252024d217da3376c7a6f`  
> 最后更新：2026-08-26

## 1. 目标与完成定义

Wasmd 是一个使用 Rust 编写的 WebAssembly 原生运行时。目标是形成可嵌入、可测试、资源可控且不依赖特定容器或编排平台的生产级运行时，并在稳定 Core 基础上推进开放的 Wasm 原生生态规范。

“完整实现 WebAssembly 规范”在本项目中定义为：

1. 完整实现上述基线中的 Core 3.0 二进制格式、验证规则、实例化和执行语义。
2. 官方 `D:\code\spec\test\core` 下 258 个 `.wast` 测试文件全部通过；规范升级后测试数量以锁定的基线清单为准。
3. 对非确定语义（NaN、Relaxed SIMD 等）按规范允许的结果集合验收。
4. 所有可选特性有显式 feature/profile 开关，默认配置能够准确报告支持范围，不能静默接受未实现语义。
5. 对错误模块始终返回结构化错误，不 panic、不越界读取、不产生未定义行为。

WASI、Component Model、Native Package、Native Registry 与 Native Orchestration 均不属于 Core 规范，必须独立定义范围、版本和合规套件。Wasmd 不定义私有运行时 ABI。

## 2. 范围

### 2.1 Core 3.0 规范特性

| 领域 | 特性 | 验收依据 |
|---|---|---|
| 模块格式 | 魔数/版本、全部标准段、自定义段、规范顺序、UTF-8 名称、LEB128 | Binary 章节、`binary*.wast` |
| 类型系统 | 数值/向量/引用类型、递归类型、子类型、final/supertype、复合类型 | Validation 章节、type/GC 测试 |
| 控制流 | block/loop/if、分支、调用、间接调用、引用调用、尾调用 | 控制流与 tail-call 测试 |
| 数值 | i32/i64/f32/f64 全部运算、转换、符号扩展、饱和转换 | 数值测试 |
| SIMD | v128、lane、整型/浮点向量、Relaxed SIMD | SIMD 测试及允许结果集合 |
| 存储 | globals、tables、memories、data/elem、bulk memory、多内存、memory64 | 对应 Core 测试 |
| 引用与 GC | typed funcref、struct、array、i31、cast/test、extern/any/eq 引用 | GC 与 function-references 测试 |
| 异常 | tags、throw、throw_ref、try_table、catch clauses | exception-handling 测试 |
| 模块生命周期 | imports、allocation、initialization、start、exports | Modules 章节与测试套件 |
| 文本与脚本 | `.wat` 解析、`.wast` 命令与断言 harness | Text 章节及 258 个 `.wast` 文件 |

### 2.2 产品能力

- Rust 嵌入 API：编译、实例化、调用、宿主函数、导入导出、结构化 trap。
- CLI：`validate`、`run`、`inspect`、`compile`、`test-spec`。
- WASI Preview 1 兼容层；后续增加 Preview 2/Component Model，二者不混入 Core 语义层。
- 解释器作为规范正确性基线；优化执行器作为独立后端演进。
- 确定性资源计量：fuel、epoch/截止时间、最大栈深、内存/表/实例配额。
- 后续标准 WASI、Native Package、Native Registry 与 Native Orchestration 先规范化、再实现，不复用已删除的 Kubernetes 产品接口或私有运行时 ABI。

### 2.3 暂不纳入首个 Core 完成标准

- JavaScript/DOM API 测试（属于 Web API，不属于 Rust Core runtime）。
- 浏览器 JIT、调试器 GUI、特定云厂商控制面。
- Component Model 与 WASI Preview 2 不阻塞 Core 3.0 合规，但在后续产品里程碑中实现。

## 3. 架构

```text
       wasmd-cli / wasmd API
                    |
              wasmd-runtime
                    |
          wasmd-validation
                    |
       wasmd-binary + wasmd-types
                    |
              wasmd-text

独立边界：wasmd-spec-test（规范测试）、wasmd-wasi、benchmark、可观测性与资源策略
```

计划中的 crate：

| Crate | 职责 |
|---|---|
| `wasmd-types` | 规范类型、索引、模块 AST、值与错误位置；不依赖执行后端 |
| `wasmd-binary` | 有界读取、LEB128、段和指令解码；保留字节偏移 |
| `wasmd-validation` | 类型上下文、子类型、栈多态、模块验证 |
| `wasmd-runtime` | Store、Linker、Instance、宿主函数、资源限制和可移植解释器 |
| `wasmd-text` | WAT 文本格式前端 |
| `wasmd-spec-test` | 官方 WAST 规范测试脚本执行器 |
| `wasmd-wasi` | 能力受限的 WASI 实现 |
| `wasmd` | 稳定嵌入 API 与可移植缓存 |
| `wasmd-cli` | 命令行入口 |
| `wasmd-bench` | M11 可重复微基准工具 |

依赖只能向下流动；类型/解析/验证层不得依赖运行时或 OS 能力。Core 层默认 `forbid(unsafe_code)`。确有性能必要的 unsafe 必须隔离到小型 crate，附安全不变量说明、Miri 测试和独立评审。

## 4. 分阶段路线图

每个里程碑必须同时满足：实现、单元测试、负向测试、文档、格式化、Clippy、相关官方规范测试。状态使用 `[ ]`、`[~]`、`[x]` 标记。

### M0：工程基线与规范锁定 `[x]`

- 建立 Cargo workspace、Rust toolchain、许可证、README、CI 基线。
- 记录规范 commit、规范版本和测试清单，提供同步/差异检查脚本。
- 建立错误策略、代码风格、无 unsafe 策略和 crate 依赖规则。
- 首个交付：`wasmd-types` 与 `wasmd-binary` 骨架。

退出条件：工作区可格式化、构建、测试；最小合法模块可读取；坏魔数、坏版本、截断输入和非法 LEB128 被正确拒绝。

### M1：Core 1.0 二进制模块解码 `[x]`

- `[x]` 实现整数/浮点/名称/向量解码和全部 MVP 段。
- `[x]` 解码 MVP 指令、嵌套表达式与 block type。
- `[x]` 强制段顺序、唯一性、长度边界、保留字节和资源上限。
- `[x]` 增加带合法模块头的确定性任意字节无 panic 回归语料；持续 fuzz 基础设施在 M11 扩展。

退出条件：MVP 二进制正负测试通过；任意字节输入不 panic，且解析不会超出声明段边界。

### M2：Core 1.0 验证器 `[x]`

- `[x]` 实现索引空间、限制、常量表达式、函数/表/内存/global 验证。
- `[x]` 实现操作数栈、控制栈、不可达栈多态与 block typing。
- `[x]` 错误包含稳定类别、模块上下文和嵌套指令路径；二进制字节偏移映射随 M8 诊断/source-map 层补齐。
- `[x]` 提供 `ValidatedModule` 证明包装，后续执行层无需接受未验证 AST。

退出条件：MVP validation 代表性正负测试通过；跨 crate 测试证明解码成功不等于验证成功，API 中状态不可混淆。完整官方 WAST validation 矩阵在 M8 harness 完成后回归。

### M3：MVP 解释器与实例化 `[x]`

- `[x]` 实现 Store/Instance/Frame/Label/Stack/Trap；执行入口只接受 `ValidatedModule`。
- `[x]` 实现全部 MVP 标量数值指令、控制流、直接/间接调用、内存、表、global、active data/element 和 start。
- `[x]` 实现整数除零/溢出/转换 trap、浮点 bit-pattern、NaN、signed zero 和 ties-to-even 舍入语义。
- `[x]` 实现类型安全的宿主函数与 Linker；宿主 panic 转为 trap，回调不借出当前 Store，避免同一 Store 重入。
- `[x]` 实现 fuel、调用深度、值栈、内存页数和表元素数限制，并覆盖增长失败语义。

退出条件：MVP 执行代表性测试通过；递归深度、内存增长和 fuel 可限制。完整官方 Core 1.0 执行矩阵在 M8 WAST harness 完成后回归。

### M4：批量内存、多值与引用类型 `[x]`

- `[x]` 实现 bulk memory、DataCount、active/passive/declarative data/element 生命周期、多值 block/function 和 typed select。
- `[x]` 实现 nullable externref/funcref、ref.null/ref.is_null/ref.func 及 table get/set/init/drop/copy/fill/grow/size。
- `[x]` 实现 i32/i64 符号扩展和八种非陷阱饱和浮点到整数转换。
- `[x]` 实现整数加减乘、previous immutable global、ref.null/ref.func 的 extended constant expressions。
- `[x]` 公开身份语义明确的 `ExternReference`，并使宿主函数、global、table 和多值 API 支持引用值。

退出条件：相关提案的二进制、验证和执行代表性正负测试通过。完整官方提案 WAST 矩阵在 M8 harness 完成后回归。

### M5：SIMD 与 Relaxed SIMD `[x]`

- `[x]` 完成全部 `0xfd` 操作码的二进制解码、保留编码拒绝、立即数建模与验证。
- `[x]` 完成所有 v128 load/store、lane、shuffle、位操作、算术、比较和转换。
- `[x]` 使用无 `unsafe`、显式小端 lane 转换的可移植标量实现作为真值基线；架构专用优化延至 M11 评估，并必须与该基线差分测试。
- `[x]` 实现全部 20 条 Relaxed SIMD 指令，选择规范允许的确定性结果用于当前基线。
- `[x]` 增加全部合法/保留操作码矩阵、立即数负例、常量表达式、代表性语义和每操作码端到端执行测试。

退出条件：全部 SIMD/Relaxed SIMD 操作码通过二进制、验证和执行覆盖。完整官方 WAST 矩阵在 M8 harness 完成后回归；若增加优化后端，必须与标量真值后端差分通过。

### M6：多内存、memory64、尾调用与异常 `[x]`

- `[x]` 支持多个 memory/table 实例、memarg 显式 memory index、64 位 offset 和 memory64 地址类型。
- `[x]` bulk memory 按源/目标地址宽度验证并执行；宿主 `usize` 和 Store page policy 无法承载的容量返回明确资源错误或越界 trap。
- `[x]` 实现 return_call、return_call_indirect、return_call_ref，并用 trampoline 真正复用当前 activation。
- `[x]` 实现 tag 定义/导入/导出、身份语义、throw、throw_ref、try_table、catch/catch_ref/catch_all/catch_all_ref。
- `[x]` 增加多内存/memory64、10,000 层恒定调用深度尾递归、间接/引用尾调用、异常 payload/catch/ref/rethrow 的验证和执行测试。

退出条件：上述特性通过二进制、验证和执行代表性正负测试；完整官方 WAST 矩阵在 M8 harness 完成后回归。32 位宿主或 Store policy 无法承载的容量以明确错误处理。

### M7：递归类型、函数引用与 GC `[x]`

- `[x]` 类型区解码 rec/sub/final/supertype、function/struct/array、field/storage/packed type，并保留递归组边界和扁平 canonical type graph。
- `[x]` 验证名义超类型闭包、final 约束、函数协变/逆变、struct width subtyping、可变字段不变性和不可变字段协变。
- `[x]` 实现 concrete typed function reference、call_ref/return_call_ref、ref.eq/as_non_null、br_on_null/non_null、ref.test/cast 和 cast branch。
- `[x]` 实现 struct/array/i31、打包 i8/i16、默认构造、data/elem 初始化、数组 fill/copy/init、any/extern 转换和 GC 扩展常量表达式。
- `[x]` 实现 Store `max_gc_objects` 限制和循环感知 tracing collector；栈、locals、globals、tables、异常 payload 与宿主 `Value` handle 通过强引用自动成为根。
- `[x]` 增加递归类型/GC 编码、final subtype 负例、struct/array/i31/call_ref/cast、GC 常量表达式和自循环回收测试。

退出条件：上述特性通过二进制、验证和执行代表性正负测试，GC roots 覆盖栈、locals、globals、tables、宿主 handles 和异常。完整 Core 3.0 GC/function-reference `.wast` 矩阵在 M8 harness 接入后回归。

### M8：文本格式与官方 WAST Harness `[x]`

- `[x]` 实现完整 `.wat` lexer/parser、缩写展开、名称解析和二进制字面量。
- `[x]` 实现 `.wast` module/register/invoke/get 与全部 Core assert 命令。
- `[x]` 支持 malformed/invalid/unlinkable/uninstantiable/trap/exhaustion/exception。
- `[x]` 生成按文件、特性、断言类型划分的合规报告。

退出条件：已满足。锁定基线的 258 个 Core `.wast` 文件、65,294 条 directives 全部通过；0 失败、0 跳过。实现与复现方式见 [M8 文本格式与 WAST Harness](M8_TEXT_AND_WAST.md)。

### M9：公开 API、CLI 与兼容性稳定 `[x]`

- `[x]` 完成 Engine/Config/Module/Store/Linker/Instance/Func/Memory/Table/Global API。
- `[x]` CLI 支持 validate/run/inspect/test-spec，稳定退出码和 JSON 错误输出。
- `[x]` 明确 Send/Sync、生命周期、宿主 panic、并发与取消语义。
- `[x]` 序列化缓存带版本、目标平台、特性和 SHA-256 完整性校验；不反序列化不可信本机代码。

退出条件：已满足。API 示例、语义版本策略、缓存/取消兼容测试和 CLI 真实子进程端到端测试齐全；新 `test-spec` CLI 对锁定基线复测结果为 258 文件、65,294 directives、0 失败、0 跳过。详见 [M9 公开 API 与 CLI](M9_PUBLIC_API_AND_CLI.md)。

### M10：WASI 与安全沙箱 `[x]`

- `[x]` WASI Preview 1：args/env、clock、random、fd/path、poll、proc_exit。
- `[x]` capability-based 目录预打开；默认不继承网络、环境或宿主文件系统。
- `[x]` 资源限制、fuel/epoch、取消、确定性模式、审计事件。
- `[x]` Preview 2/Component Model 作为独立子项目推进。

退出条件：已满足。WASI Preview 1 测试与 CLI 子进程端到端测试通过；目录穿越、越界 guest pointer、超长路径、未授权网络导入等逃逸/模糊审计用例均已锁定。能力模型、威胁边界和剩余限制见 [M10 WASI 与安全沙箱](M10_WASI_SANDBOX.md)。

### M11：性能、加固与 1.0 发布 `[x]`

- `[x]` benchmark：启动、编译、实例化、调用、吞吐和峰值 RSS。
- `[x]` profile-guided 优化函数调用热路径；保留解释器真值后端，JIT/AOT 在等价资源计量和持续差分覆盖就绪前不进入 1.0。
- `[x]` decoder/validator/WAT/WAST/runtime 五个 libFuzzer target；与 WABT 参考解释器及 Wasmtime 差分。
- `[x]` Miri、AddressSanitizer、RustSec/cargo-deny、SPDX SBOM、可复现构建。
- `[x]` 发布合规矩阵、性能报告、安全策略、CI/release workflow 和长期规范升级流程。

退出条件：已满足。Core 3.0 为 258 文件、65,294 directives、0 失败、0 跳过；关键 fuzz target、Miri、ASan、依赖安全策略和可复现构建通过。证据见 [M11 性能、加固与 1.0](M11_RELEASE.md)及[合规矩阵](COMPLIANCE_MATRIX.md)。

## 5. 横向设计要求

### 5.1 安全与资源控制

- 所有长度在分配前检查：输入剩余字节、规范上限、配置上限和 `usize` 转换。
- LEB128 同时检查位宽、终止和未使用位；接受规范允许的定长范围内非最短编码。
- 解析器采用段内子读取器，禁止跨越声明长度消费数据。
- Runtime 统一预算对象控制 memory/table/GC heap/stack/instances/fuel/deadline。
- host call 明确 capability；宿主 panic 被捕获并转为 host error，绝不跨 FFI unwinding。

### 5.2 正确性策略

- 规范条款与实现模块、官方 `.wast` 文件建立可追踪矩阵。
- 先实现解释器真值后端，再做优化；优化后端持续差分。
- 对浮点使用 bit-pattern 测试；区分 canonical NaN、arithmetic NaN 和允许的非确定结果。
- parser、validator、runtime 错误类型分层，调用方可稳定分类。

### 5.3 性能策略

- 解码时尽量借用输入并避免无界分配；验证后生成紧凑 IR。
- 热路径测量后再优化，禁止以规避验证或资源检查换性能。
- 实例池、编译缓存和 copy-on-write 内存作为后期、可选优化。

### 5.4 可观测性

- 指标不使用 module/function 名称等无界标签，避免基数爆炸。
- trace 记录编译、实例化、host call、trap 与资源耗尽，不记录敏感参数。
- 结构化错误包含阶段、规范类别、offset、module context 和可选 source span。

## 6. 验证门禁

每次提交至少执行：

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo run --locked -p wasmd-spec-test --bin wasmd-spec-test -- D:\code\spec\test\core target\core-conformance.md
```

按风险追加：fuzz、Miri、sanitizers、差分测试和 benchmark。CI 使用 Linux/Windows/macOS，至少覆盖 stable 与锁定 MSRV；规范全量测试可分片运行，但合并前不得跳过失败。

## 7. 近期执行队列

1. `[x]` 创建 workspace、`wasmd-types`、`wasmd-binary`。
2. `[x]` 实现 Reader、offset、子读取器和结构化 DecodeError。
3. `[x]` 实现 u32/u64/i32/i64/s33 LEB128，检查位宽/未使用位并接受规范允许的 padding。
4. `[x]` 实现 magic/version 和 section envelope，拒绝重复/乱序/未知标准段。
5. `[x]` 实现 Core value/reference/composite types 和 limits 解码。
6. `[x]` 逐段实现 Core 1.0 Module AST 解码及全部 MVP 表达式指令解码。
7. `[x]` 接入 decoder/validator/WAT/WAST/runtime libFuzzer 与完整官方 WAST harness。

## 8. 风险与应对

| 风险 | 应对 |
|---|---|
| Core 3.0 的 GC/子类型复杂度高 | 类型 canonicalization 独立 crate/module；先对照 Spectec 与参考解释器做属性/差分测试 |
| 浮点和 Relaxed SIMD 跨平台差异 | bit-level 语义；可移植真值实现；按允许结果集合验收 |
| 恶意模块导致 OOM/DoS | 解码、验证、实例化、执行各阶段独立配额；默认保守上限 |
| 新生态接口过早固化 | WASI、Package、Registry、Orchestration 分层；标准与测试先行，不创建私有 runtime ABI |
| 规范持续变化 | 锁定 commit；升级走差异报告、feature gate、测试矩阵和迁移说明 |
| 优化破坏语义 | 解释器始终作为真值后端，随机模块和规范测试持续差分 |

## 9. 当前环境注意事项

2026-08-26 项目统一更名为 Wasmd，并移除 Kubernetes 产品层。Rust 1.85.1 仍为锁定 MSRV；Miri、Fuzz 和 sanitizer 使用 nightly 工具链。Wasmd 1.0 发布门禁见 M11 文档，后续规范工作见 [Wasm 原生生态路线图](NATIVE_ECOSYSTEM_ROADMAP.md)。
