# M25.2 本地验收：受控 C 嵌入

> 状态：完成。日期：2026-09-07。下一步 M25.3，父 M25 尚未整体完成。
> 环境：Windows x86_64-pc-windows-msvc，Rust 1.85.1，MSVC C11/C++17。
> 未提交、推送或运行远端 CI。

## 交付范围

ABI 从 1.0 兼容扩展到 **1.1**，保留已有 10 个符号/状态码/数值布局和默认权限，
新增 8 个入口：显式收紧 Engine limits、纯数值签名查询、Store 级 host 注册、
显式 linked 实例化以及 memory size/read/write/grow。
旧 `instance_new` 即使 Store 已注册函数也仍使用空 Linker。

回调 context 为调用方管理的 `uint64_t` 标识，注册成功后持续有效至 Store 成功删除；
不提供 finalizer、注销或回调内重入。名称/类型复制，重复或超过 64 个注册会拒绝；
在构造 host Func 前先检查 Store/重复/容量。回调返回失败或不合法结果转为 trap，
不允许 foreign unwind/longjmp；host 工作不受 guest fuel 或沙箱约束。
内存仅复制，不暴露借用指针；范围失败无部分写入，增长遵守原 policy 且新增区域清零。

详细接口与安全边界：[M25.2 受控嵌入契约](M25_2_CONTROLLED_EMBEDDING.md)。
改动位于 C API crate、示例、测试、fuzz 回放和门禁/文档；没有为本阶段修改运行时内核，
也没有新增第三方依赖或为 guest 默认授予 WASI/网络/文件权限。

## 完整门禁

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-2.ps1
```

Cargo 串行 `--locked -j 1`，最终版本全部通过：

| 检查 | 结果 |
|---|---|
| 工作区 all-features | **640 passed / 0 failed / 2 existing ignored**，74 test/doc targets |
| wasmd/runtime/observability/c-api no-default-features | **364 passed / 0 failed / 0 ignored**，31 targets |
| C API 纯解释器压力 | **20 × 18 passed**（17 unit + 1 corpus replay） |
| C API all-features 压力 | **20 × 18 passed**；相应 unit 场景覆盖解释器/Cranelift |
| 工作区 all-targets/all-features Clippy | `-D warnings` 通过 |
| C API no-default-features/all-targets Clippy | `-D warnings` 通过 |
| rustdoc、fmt、git diff --check | 通过 |
| 默认/全功能 DLL 原生调用 | 每种 DLL 各 2 个示例 × C11/C++17，共 8 次进程验证 |
| 符号集合 | 头文件、Rust、DLL 均匹配 **18** 个 v1 导出 |
| Core 解释器 / Cranelift | 各 **258 文件 / 65,294 passed directives** |
| Threads 解释器 / Cranelift | 各 **13 文件 / 551 passed directives** |

四份规范报告的 failed/disputed/deferred/skipped 均为 0。
Core revision：`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`，manifest SHA-256：
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`。
Threads revision：`cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`，工作树 clean。
门禁编译真实 Rust DWARF fixture 后执行工作区回归。
规范测试使用原 Rust runner，不把规范总量称作全部经由 C ABI 执行。

两个 ignored 沿用 `diagnostic_encoding_cost_evidence`、`native_release_benchmark`，
本次没有新增 ignored，也没有把未重跑的 release 成本测试计入通过数量。

## 新增边界覆盖

六个 unit 场景覆盖显式导入/默认拒绝、重复注册、回调返回错误/非法 reserved 结果、
start 调用及零 fuel、callback 中删除 Store 返回 BUSY、父对象释放和 Store 删除后的
拒绝调用、双数组签名容量与零结果纯查询、ref 拒绝、内存失败输出不变/无部分写入、
增长后的清零和上限/溢出拒绝、零长度边界、配置值与 host 注册数量/类型限制，
以及双后端显式调用深度/值栈预算、导入签名不匹配。

原有 11 个基础测试继续覆盖 thread affinity、stale/wrong-kind/wrong-owner、
数值位模式、panic quarantine、重入和句柄表容量。
fuzz 共用 driver 新增 memory 末尾范围复制与种子；常规 integration test 回放四个
种子、空输入及全字节值序列。只使用真实有效 owned buffers，不伪造指针。

真实 C/C++ 示例输出（原生示例均选择解释器，Cranelift 经 Rust C ABI 测试覆盖）：

```text
wasmd C ABI v1: answer=42
wasmd C ABI v1.1: host=42 memory=ok
```

## 证据与剩余范围

原始日志：`target/m25-2-acceptance`。
[79 份文本日志/规范报告归档](acceptance/m25-2-windows-x86_64.zip)，不含 DLL/可执行文件。
SHA-256：`6046eca010b6a9d9780a712ce5c78eec1666c5755b77162914558ad52bc9b12f`。

未声称 Linux/macOS/静态链接、长期 libFuzzer/ASan/Miri、release C ABI 成本、
Component/WASI C bindings、异步 callbacks、Caller memory、context finalizer、
运行中库卸载或最终 ABI 冻结已经完成。这些不是本地 C/C++ smoke 的推论。
下一阶段为 **M25.3：生成头文件、ABI guard 与跨平台库验收**。
