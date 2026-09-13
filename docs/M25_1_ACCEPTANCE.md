# M25.1 本地验收：C ABI 基础

> 状态：完成。父 M25 仍在进行中；下一步 M25.2。
> 环境：Windows x86_64-pc-windows-msvc，Rust 1.85.1，MSVC C11/C++17。
> 日期：2026-09-06。没有提交、推送或运行远端 CI。

## 本次交付

独立 `wasmd-c-api`（rlib/cdylib/staticlib）、10 个 `wasmd_v1_*` 导出、C/C++ 头文件、
Core 数值编译/实例化/调用闭环、线程局部非复用句柄、显式所有权、固定状态和错误拷贝、
有限 fuel、panic quarantine、有界输入/结果和无 guest 副作用的短结果缓冲区检查。
未给 guest 增加 WASI、目录、网络或 host import 权限。

资源表安全逻辑禁止 unsafe；生产裸指针访问仅在 `ffi.rs`，每处附调用方契约。
“检查 null/对齐”不代表可以判断悬空地址；库不承诺捕获非法内存访问或 abort。
库须保留加载至进程结束，当前不支持运行中卸载/重载。
详见 [阶段计划和安全契约](M25_C_API_AND_BINDINGS.md)。

## 验收结果

执行 `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-1.ps1`，
所有 Cargo 调用串行 `--locked -j 1`：

| 检查 | 结果 |
|---|---|
| 工作区 all-features | 634 passed / 0 failed / 2 existing ignored，74 test/doc targets |
| wasmd/runtime/observability/c-api no-default-features | 358 passed / 0 failed / 0 ignored，31 targets |
| C API 解释器配置压力 | 20 × 12 passed（11 unit + 1 corpus replay） |
| C API all-features 压力 | 20 × 12 passed；数值/多结果/fuel 测试覆盖解释器和 Cranelift |
| 工作区严格 Clippy | all-targets/all-features，`-D warnings` 通过 |
| C API 严格 Clippy | no-default-features/all-targets，`-D warnings` 通过 |
| C API rustdoc、工作区 fmt、git diff --check | 通过 |
| 默认/全功能两种 DLL 构建 | 各自 C11、C++17 `/W4 /WX` 编译和真实动态链接调用通过 |
| 头文件/Rust/DLL 符号集合 | 两种构建均匹配 10 个 v1 导出；数值结构 size=16、bits offset=8 |
| Core 解释器 / Cranelift | 各 258 文件、65,294 passed directives |
| Threads 解释器 / Cranelift | 各 13 文件、551 passed directives |

四份规范报告的 failed/disputed/deferred/skipped 均为 0。
Core revision：`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`，内容 manifest SHA-256：
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`。
Threads revision：`cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`，工作树 clean。
实际编译 Rust DWARF fixture 后执行回归，未跳过真实调试信息路径。
规范测试经既有 Rust runner 运行，不是全套 C ABI 合规证明。

两个既有 ignored 是 `diagnostic_encoding_cost_evidence` 和
`native_release_benchmark`，均需显式 release 成本运行；本次未新增 ignored。

C/C++ 示例在两种 DLL 构建中选择解释器，各自实际输出：

```text
wasmd C ABI v1: answer=42
```

11 个 unit tests 覆盖四数值类型位模式、短缓冲区/错误参数无 guest 副作用、
父句柄释放后子对象保持有效、stale/wrong-kind/foreign-thread/wrong-owner、
零 fuel/耗尽/trap、未支持类型、null/数量上限、线程局部错误拷贝、
双重 panic payload 析构隔离、表容量/重入、无隐式 imports、多个结果、
空结果 NULL 缓冲区、无效 UTF-8 与删除 Store 后拒绝调用。

另有常规 integration test 回放三个固定 fuzz 种子、空输入及全字节值序列；
driver 与 `fuzz/fuzz_targets/c_api.rs` 共用。没有在本机运行 libFuzzer engine、
长期 fuzz、ASan/Miri、其他平台动态/静态链接或 release ABI 成本测量。

## 证据与未交付范围

原始输出目录：`target/m25-1-acceptance`。
[71 份文本日志/规范报告归档](acceptance/m25-1-windows-x86_64.zip)，不含 DLL/可执行文件。
SHA-256：`befd979142a138303b14139f5bd523a096ce038fc6656144f1ec852c9cc78d7b`。

M25.1 是初始 v1 子集，不是父 M25 完成或最终 ABI 冻结。尚无 C host callback、
Component/WASI C 绑定、线性内存访问 API、头文件生成、正式 Python/Go/.NET 包、
跨平台库分发或实时卸载支持。下一步 M25.2，按计划补充受控嵌入能力与对应安全测试。
