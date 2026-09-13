# M28.8 最终验收记录

日期：2026-09-11。状态：Windows/Linux x86_64 本地验收完成，M28.8 尚未闭环；不声明完整 WASI 0.3.1 兼容。

## 本轮修复

完整稳定 `wasi:cli/command@0.3.1` / `wasi:http/service@0.3.1` 世界的链接检查发现并修复：

- 0.3.x 只注册了 terminal 命名空间，缺少三个查询回调。现在捕获流/有限输入快照返回 `none`。
- 补上 `wasi:clocks/types@0.3.x` 类型命名空间。
- HTTP request-options 的三个稳定 0.3.x getter 使用规范要求的 `get-` 前缀；0.2 名称保持兼容。

新增完整世界二进制链接夹具，以及 0.3.0/0.3.1 terminal 和 guest Canonical ABI 超时选项读写测试。
完整世界夹具由固定 `wasm-tools 1.259.0` 从官方稳定 WIT 生成，dummy 函数体不执行，
不代替 M28.6 的真实 Rust 应用互操作。复现命令见
[夹具说明](../examples/interop/m28-8/README.md)。

Component Model 规范运行器新增显式后端参数，分别执行 interpreter / Cranelift。
原默认 API 仍使用 interpreter。Cranelift 报告允许解释器回退，不把编译配置当成所有指令原生执行证明。

Linux Preview 1 初轮另外发现 8 项文件系统失败，已修复：`path_open` 校验 lookup flags，
并在实际打开时禁止跟随最终链接（不只依赖 metadata 预检查）；目录打开遵守目录标志和 Unix 写权限；
绝对路径符号链接目标被拒绝；补齐目录非空、目录误作文件和链接循环的 WASI errno 映射。
修复使用现有固定 cap-primitives 的扩展桥接，无依赖升级。Linux 官方 72 模块复测全部通过。

## 固定身份与本地环境

- Core：`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`，258 WAST、65294 directives。
- Component Model：`d98a0c4553fba25d707810777a589bf17a068db6`。
- WASI 0.3.1：`59e48bfe3fae9bf2480eb15abd8f55999eb3b395`，48 份官方 WIT 快照复核通过。
- Preview 1：`9f80ca35444cfd9e63100725615140a346652e6c`，72 个模块；从该固定提交重新下载官方归档，
  与现有测试集逐字节比较，629 个归档文件全部一致。
- 主仓 Rust 1.85.1、现有 Cargo.lock、串行 `--locked -j 1`。
- Windows x86_64；Docker Linux x86_64 快照 `/work/m28-8`。Linux Core 副本 299 个文件逐项 SHA-256 相同。

本阶段没有升级依赖、提交、推送或触发 Actions。

## 验证结果

- Windows 最终全工作区：721 passed，0 failed，2 个既有 ignored，93 个测试目标；
  `cargo test --workspace --all-features --locked -j 1` 通过。
- 全工作区 `cargo clippy --workspace --all-targets --all-features --locked -j 1 -- -D warnings`、
  `cargo fmt --all -- --check`、`git diff --check` 均通过。
- Windows 全工作区初轮：718 passed，0 failed，2 个既有 ignored，91 个测试目标。
- Windows 最终相关四 crate：136 passed，0 failed，1 个既有 ignored，21 个测试目标。
  此轮覆盖初轮后修改的 WASI 0.2/0.3、规范运行器和 CLI。
- Windows 版本化专项：13 passed；完整世界链接专项：1 passed。
- Linux 初轮运行时/WASI/CLI 回归：440 passed、1 ignored；最终相关四 crate：136 passed、1 ignored。
- Preview 1 修复后的宿主单元：Windows/Linux 各 18 passed、0 failed/ignored；官方全集另见下表。

| 本地正式矩阵 | Windows x86_64 | Linux x86_64 |
|---|---|---|
| Core interpreter / Cranelift（各自） | 258 文件，65294 passed，0 failed | 同左 |
| Component sync interpreter / Cranelift（各自） | 29 文件，1118 passed，0 failed，0 disputed/deferred | 同左 |
| Component async interpreter / Cranelift（各自） | 35 文件，259 passed，0 failed，55 既有 disputed，0 deferred | 同左 |
| Preview 1 默认 interpreter | 67 passed，5 host-limited，0 failed/unsupported/skipped | 72 passed，0 host-limited/failed/unsupported/skipped |
| 完整稳定 command/service 世界 | 链接通过，dummy 函数不执行 | 同左 |
| 真实 Rust command、HTTP、多实例及负例 | 与固定 Wasmtime 对照通过 | 同一批二进制 SHA-256 核对后 wasmd 执行通过 |

Windows 五项 host-limited 为 `nofollow_errors`、`path_exists`、`readlink`、`symlink_create`、
`symlink_filestat`，均记录符号链接创建权限错误；不计作通过或跳过。
应用均使用默认 interpreter：HTTP 三种 body（21/0/65536 字节）逐字节一致，status 202，
`X-M28-Rust: 0.3.1`；缺参数和错误实例绑定均产生预期 guest trap。
Core/Component 正式报告在 Preview 1 host 修复前生成；后续修改局限于该 host，
Preview 1 全集、宿主单元和应用另行复测，不将旧失败日志覆盖为成功。

## 复测入口

先用 `scripts/check-spec.ps1` 和 `scripts/check-wasi-031-baseline.py` 校验规范源码身份，
再构建 `cargo build -p wasmd-spec-test --features cranelift --bins --release --locked -j 1`
以及 `cargo build -p wasmd-cli --locked -j 1`。

Windows 使用 `scripts/check-m28-8-matrix.ps1`，Unix 使用 `scripts/check-m28-8-matrix.sh`。
Core 参数指向 `spec/test/core`；Component 参数指向固定 checkout 根目录，保持既有完整基线
（不能传入 `test` 子目录，否则其 `nyi.txt` 会排除基线内文件）；
Preview 1 参数指向固定测试集的 `tests` 目录。每次使用全新输出目录。
脚本严格检查基线总数，不把失败归入 skip，不改变已有争议清单。
首轮误传 `test` 子目录时，总数检查拒绝 28 文件/1110 条的缩减集合；正式结果恢复完整根目录，
继续覆盖上游标记 NYI 的文件，与 M28.1–M28.7 的 29/35 文件基线相同。

真实应用对照使用 `scripts/interop_031.py`；其他平台可用
`scripts/check-m28-8-application.py --wasmd PATH --artifacts INTEROP_DIR --output FRESH_DIR`
复测该对照报告中的同一批二进制。跨平台 replay 不声称执行了另一平台的参考实现。

## 保留的退出条件与能力边界

声明平台包括 Windows x86_64、Linux x86_64、Linux ARM64、macOS x86_64、macOS ARM64。
当前没有后三个平台的原生执行证据，因此本阶段保留未勾选；容器 x86_64 结果不能代替它们。
M28.7 的两小时 ASan 长周期任务仍未运行，短程结果另见其验收记录。

宿主保持显式权限、有限输入快照、输出和 HTTP 预算、默认 sockets 拒绝、external-id 不自动解析或授权。
支持清单见 [wasi-031-support.json](../spec/wasi-031-support.json)。
既有 `WASI_03_VERSION` 仍为兼容 API 保留 0.3.0，实际注册版本为 0.3.0 和 0.3.1。

## 证据归档

[Windows/Linux x86_64 归档](acceptance/m28-8-windows-linux-x86_64.zip)，1,407,829 字节；
SHA-256：`f37f8b8e4ba021f4eb43288521f7cde952d18c20081a480728a2e03c22e5338f`。
ZIP 完整性和 505 项文件哈希逐一验证通过。

入口 `evidence-index.json` 指向各项最终报告；`archive-files.json` 保存归档文件哈希。
`final-source/` 与 `final-source-hashes.json` 保留源码、夹具和门禁脚本；
`linux/linux-source-hashes.json` 记录 213 个与最终 Windows 工作区一致的 Rust/Cargo 源文件。
初轮错误和 Linux 8 项 Preview 1 失败保留在原日志中，最终通过结果明确指向
`preview1-windows-final.md` 与 `linux/linux-preview1-final.md`。
官方 Preview 1 的 61 MB 源码压缩包不重复纳入 ZIP，归档保留其 SHA-256 与 629 项成员身份。
本地完整工作目录为 `target/m28-8-local`。
