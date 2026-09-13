# M8：文本格式与官方 WAST Harness

M8 已完成 WebAssembly Core 3.0 文本入口和官方规范测试执行器。`wasmd-text` 使用锁定版本的 Rust `wast` 前端完成 WAT 词法、语法、缩写展开、名称解析与精确数值编码；生成的 Wasm 二进制仍由 Wasmd 自己的 decoder、validator、linker 和 interpreter 处理。

## 实现范围

- `wasmd-text` 提供 `encode` 与 `parse_module`，支持注释、标识符、折叠指令、inline import/export、type use、文本缩写、UTF-8 名称及整数/浮点/SIMD 字面量。
- `wasmd-spec-test` 递归发现 `.wast` 文件，支持 module definition/instance、register、invoke、get，以及 malformed、invalid、unlinkable、trap、exhaustion、exception 和 return 断言。
- Harness 不包含 skip 状态；每条 directive 必须产生 pass 或 fail。报告按文件、特性目录和 directive 类型汇总，并列出源文件行号与失败阶段。
- 为规范套件补齐递归组 canonical type identity、跨模块函数/全局/tag 类型匹配、失败实例的可观察副作用、旧式 element 编码、table64/memory64 导入以及引用/GC 验证边界。

## 锁定基线结果

- 规范根目录：`D:\code\spec\test\core`
- 基线提交：`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`
- 文件：258
- 通过 directives：65,294
- 失败 directives：0
- 跳过 directives：0

复现命令：

```powershell
cargo run --locked -p wasmd-spec-test --bin wasmd-spec-test -- `
  D:\code\spec\test\core target\m8-core-conformance.md
```

命令在存在失败时返回非零退出码，并将完整 Markdown 报告写到指定路径。

## 质量门

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

M8 的退出条件已满足。后续 M9 可在该 harness 上增加稳定的 `test-spec` CLI 外观和机器可读错误输出，而不改变规范执行语义。
