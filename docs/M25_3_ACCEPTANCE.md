# M25.3 验收：ABI guard 与原生 SDK 候选包

> 日期：2026-09-07。状态：实现与 Windows/Linux x86_64 本地验收完成；**macOS 待实测**。
> 未提交、推送、触发远端 CI 或发布 SDK。M25.3 尚未满足 Windows/Linux/macOS 全部退出条件。
> 后续决策：用户确认 Actions 额度用完，保留 macOS 待验收，允许继续 M25.4 本地开发。

## 实现范围

新增独立开发工具 `wasmd-c-api-tools`：从 Rust AST 与公共契约模板生成头文件，
对照独立提交的 ABI 1.1 基线，检测参数/回调/状态/布局/版本漂移；生成命令不能自动重设基线。
ABI 仍为 1.1、18 个入口，没有修改 C API 执行代码或默认权限。
新增的 `syn`/`sha2` 开发工具依赖均复用已有锁定版本，不加入运行库依赖图。

新增 Rust 布局测试、C11/C++17 静态断言、Windows/Unix 动态和静态消费者门禁，
检查消费者实际依赖和共享库导出集合。SDK 工具拒绝覆盖现有目录，生成逐文件 SHA-256
清单，并拒绝损坏、缺项、重复、不安全路径及额外文件。
详细边界及使用方法见 [M25.3 生成与分发契约](M25_3_ABI_AND_DISTRIBUTION.md)。

## Windows 完整门禁

环境：x86_64-pc-windows-msvc、Rust 1.85.1、VS 2022 MSVC x64。
复现命令（Cargo 串行 `--locked -j 1`）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-3.ps1
```

| 检查 | 实测结果 |
|---|---|
| 工作区 all-features | **647 passed / 0 failed / 2 existing ignored**，76 test/doc targets |
| wasmd/runtime/observability/c-api no-default-features | **365 passed / 0 failed / 0 ignored**，32 targets |
| C API 解释器压力 | **20 × 19 passed**：17 unit + 1 ABI layout + 1 corpus replay |
| C API all-features 压力 | **20 × 19 passed**，相关 unit 场景覆盖解释器与 Cranelift |
| 工具测试 | **6 passed**，已包含于工作区总数 |
| 工作区 all-targets/all-features Clippy | `-D warnings` 通过 |
| C API no-default-features/all-targets Clippy | `-D warnings` 通过 |
| rustdoc、fmt、git diff --check | 通过 |
| 头文件与独立 inventory | ABI 1.1 / 18 exports 一致 |
| 默认/Cranelift 原生库 | 各 2 示例 × C11/C++17 × 动态/静态，共 **16 次进程验证** |
| Core 解释器 / Cranelift | 各 **258 文件 / 65,294 passed directives** |
| Threads 解释器 / Cranelift | 各 **13 文件 / 551 passed directives** |

四份规范报告 failed/disputed/deferred/skipped 均为 0。
Core revision：`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`，manifest SHA-256：
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`。
Threads revision：`cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`，工作树 clean。
门禁编译真实 Rust DWARF fixture；规范回归通过既有 Rust runner 执行，
不是把全部规范用例重新经由 C ABI 执行。

两个 ignored 仍为 `diagnostic_encoding_cost_evidence` 和 `native_release_benchmark`；
未新增 ignored，也不把本次没有重跑的 release 成本测试计入通过数量。

## Linux 原生门禁

环境：本机 Docker、Linux x86_64 GNU、Debian GCC 12.2，使用已有镜像
`wasmd-fuzz-tool:latest`，镜像 ID：
`sha256:7f8e09425b54b30bb72b07ac58624a133865088b7f6bd2833efa4b7f02a2938b`。
实际工具链为 `nightly-2026-08-25`，rustc `1.100.0-nightly (e7769602a 2026-08-24)`，
不是仓库默认 Rust 1.85.1。本项不证明 Linux MSRV、Linux 全工作区或 release 性能。

解释器、Cranelift 两种配置各通过 **19 项 C API + 6 项工具测试**、构建和 ABI check，
各完成 8 次原生消费者验证，共 **16 次**。`readelf` 确认动态消费者依赖 SO、静态消费者
不依赖 wasmd SO；`nm` 确认 18 个导出与基线一致。静态消费者仍使用系统动态库。

较新 nightly 对现有 `Atomic::fetch_update` 给出弃用警告；测试/构建成功。
为保留 Rust 1.85.1 兼容性没有改成较新 API，也不宣称 Linux `-D warnings` 已通过。

容器内最终复现流程（每种配置使用新的 SDK/native 输出目录）：

```sh
# 仓库只读挂载 /workspace，独立可写构建目录挂载 /build。
# 使用 bash -c，并设置 RUSTUP_TOOLCHAIN=nightly-2026-08-25、
# CARGO_TARGET_DIR=/build/target、CARGO_HOME=/build/cargo。
cd /workspace
# 解释器配置使用 --no-default-features；Cranelift 配置改为 --all-features。
cargo test -p wasmd-c-api -p wasmd-c-api-tools --no-default-features --locked -j 1
cargo build -p wasmd-c-api -p wasmd-c-api-tools --no-default-features --locked -j 1
/build/target/debug/wasmd-c-api-tools check
native=$(mktemp -d)
mkdir "$native/libs"
cp /build/target/debug/libwasmd_c_api.a /build/target/debug/libwasmd_c_api.so "$native/libs/"
bash scripts/check-c-api-linkage.sh "$native/libs" "$native/results"
/build/target/debug/wasmd-c-api-tools bundle /build/target/debug /build/sdk-new interpreter
/build/target/debug/wasmd-c-api-tools verify-bundle /build/sdk-new
```

Cranelift 打包参数相应使用 `cranelift`。最终链接在容器临时磁盘完成，再复制原生日志回
`/build/native-*-final`，避免 Windows bind mount 中大型调试静态库的链接 I/O 开销。
早先挂载目录直接链接的中断尝试不计入成功证据，归档只收录最终测试/构建日志和
`fast-*.log`、`native-*-final` 中完成的消费者日志。

原生示例均选择解释器，Cranelift 执行由相应 Rust C ABI 测试覆盖，不能把消费者 smoke
描述成所有组合都执行了 JIT。所有成功示例的实际输出为：

```text
wasmd C ABI v1: answer=42
wasmd C ABI v1.1: host=42 memory=ok
```

## SDK 候选包校验

以下三个本地候选目录都完成 `bundle` 与 `verify-bundle`。表内摘要是
**MANIFEST.sha256 文件本身**的 SHA-256，不是目录或压缩包的摘要：

| 候选目录（相对仓库根） | 清单 SHA-256 |
|---|---|
| `target/m25-3-sdk-windows`（Windows / Cranelift） | `fc94690f02e1d71d25ef18421f197494a628e49429910a90fddd3841a7566740` |
| `target/m25-3-linux/sdk-interpreter`（Linux / interpreter） | `f5f976402a65817787664bb01688493ed8ae2e1ec7ad88fe5f1ac651c72fe4e2` |
| `target/m25-3-linux/sdk-cranelift`（Linux / Cranelift） | `3ee593694e3b138fc9b7594e452d5c1bddecc2bdf1b0fcda08e5d67ed7f11ef5` |

这是 unsigned development SDK，不是正式 release：尚无签名/来源证明、精确构建对应的
第三方许可证集合/NOTICE/SBOM 审核。BUILD.txt 仅记录打包宿主、工具链和调用方声明配置，
不认证二进制来源；SHA-256 只验证完整性，不保证清单本身可信。

## 证据与剩余验收

原始 Windows 日志：`target/m25-3-acceptance`。
原始 Linux 日志：`target/m25-3-linux/final-*.log`、`fast-*.log`、`native-*-final`。
[Windows/Linux 文本证据归档](acceptance/m25-3-windows-linux-x86_64.zip) 含 178 份日志、
规范报告及 SDK BUILD/清单文件，不含大型库/可执行文件。
归档 SHA-256：`161565f07dee799326b8e0c3664278c2179d469971afcaf4141833d3fb2e8f0c`。

`.github/workflows/c-api.yml` 已配置 Windows/Ubuntu/macOS × interpreter/Cranelift 六个 job，
包含 ABI/工具测试、真实动态/静态消费者、SDK 校验与 artifact 上传，**没有运行记录**。
本机无 macOS 执行环境，不能把 Linux 通过或 Darwin 脚本存在当作 macOS 通过。
下一步应在获准提交/推送后执行该工作流，检查实际 runner 架构、六项结果和 SDK artifacts；
补齐 macOS 证据并处理发现的问题，才关闭 M25.3，随后进入 M25.4。

长期 fuzz/ASan/Miri、32 位支持、release ABI 成本、Component/WASI C bindings、
异步 callback、库运行中卸载及最终 ABI 冻结仍不在本次完成声明内。
