# M26 本地验收（2026-09-07）

实现范围见 [M26_HARDENING.md](M26_HARDENING.md)。M26.1–M26.4 的代码与门禁已经
落地，M26.5 和父 M26 保持未关闭：长期 ASan、原生 ARM64 CI、真实发布签名与维护者
参与演练不能由本地 smoke 替代。没有在用户仓库提交、推送、打 tag 或触发 Actions。

## 已通过

| 实测项目 | 结果 |
| --- | --- |
| Windows x86_64，types/binary/validation/runtime/wasmd tests | 414 passed，0 ignored |
| 最终 Trap 断言版本，本地 M26 gate | fmt、严格 Clippy、4 项属性/故障/压力测试和相关回归通过 |
| i686/QEMU 用户态模拟 | Core 143 + embedding 40 + 最终 hardening 4 = 187 passed |
| s390x/QEMU 大端模拟 | Core 143 + embedding 40 + 最终 hardening 4 = 187 passed |
| ARM64/QEMU 模拟 | Core 143 + embedding 40 + 最终 hardening 4 = 187 passed |
| Linux x86_64，最终 hardening | 4 passed |
| Linux x86_64，256 MiB / 无额外 swap / 断网容器 | 4 passed，exit 0，OOMKilled=false |
| 工作流 | actionlint 1.7.12，4 个修改/新增 workflow 通过 |
| Shell | bash 语法与 ShellCheck 通过 |
| 发布清单 | wasmd-cli / Windows target 的 SPDX 2.3 官方 JSON schema、唯一 ID 和依赖引用检查通过 |
| 本地安全演练 | 身份参数传递、签名服务拒绝、归档篡改和非法 manifest 拒绝通过；签名服务为 mock |

Windows 全量相关测试在将 `is_err` 收紧到精确 Trap 断言前执行；最终测试代码重新通过
本地 gate、Linux、三架构模拟和低内存门禁。运行时实现没有因这次断言收紧改变。
Core 指 wasmd-types、wasmd-binary、wasmd-validation、wasmd-runtime；embedding 指
shared_memory、atomic_waits、instance_pool。此表不声称执行整个 workspace 或官方规范全量套件。

Linux 使用 Docker Desktop 的 Linux x86_64 内核，Rust nightly-2026-08-25
（rustc 1.100.0-nightly e7769602a）、QEMU 7.2.22。ARM64 是模拟器，不是原生 runner；
i686 也通过 QEMU 的 cross sysroot 执行。GitHub workflow 的 i686 原生 multilib 和
ARM64 原生配置仍待实际运行。

低内存容器实际配置 Memory=268435456、MemorySwap=268435456，最终运行约 0.23 秒。
这个测试验证受限容器中的有界负载和拒绝路径，不能证明所有 workload 都满足 256 MiB。

## ASan smoke

最终结构感知驱动的三个独立 seed 都从空 corpus 开始，时间预算各 60 秒，实际各 61 秒：

| Seed | 实际执行次数 | 峰值 RSS | 退出 |
| --- | ---: | ---: | ---: |
| 2601 | 50,160 | 453 MiB | 0 |
| 2602 | 51,326 | 454 MiB | 0 |
| 2603 | 50,872 | 455 MiB | 0 |

共 152,358 次执行，无 sanitizer 故障报告或 crash/timeout artifact。三个 artifact 目录
均为空。独立 fuzz lock 与 root lock 不同，不把此 nightly 结果当成 Rust 1.85 MSRV
或 release 相同依赖图的证明。修改后的随机 runtime target 另通过 ASan 构建和
1,000 次输入 smoke；短输入和空初始 corpus 不能保证有意义的 guest 执行覆盖。

运行采用容器内不再编辑的快照。fuzz 目录中的 `revision.txt` 是隔离快照用于工具运行的
空元数据 commit，不是用户仓库的新 commit，也不是发布身份；实际用户仓库 base commit
单独存档，源码身份以 `sources.sha256`、driver hash 和锁文件为准。最终驱动的三个
campaign 独立记录参数、metadata、锁、构建日志、run.log、exit-code、corpus 与二进制 hash。
初始较弱 `is_err` 断言的探索 smoke 没有计入上表。

## 可复现

Windows：

```powershell
pwsh -NoProfile -File scripts/check-m26.ps1
cargo test --locked -p wasmd-types -p wasmd-binary -p wasmd-validation -p wasmd-runtime -p wasmd --tests
```

Linux 原生/交叉执行参考 `.github/workflows/hardening.yml`；模拟器使用对应 cross gcc、
Rust target，以及 `CARGO_TARGET_<TRIPLE>_LINKER` 和 `CARGO_TARGET_<TRIPLE>_RUNNER`。
i686 本地 runner 为 `qemu-i386 -L /usr/i686-linux-gnu`，s390x 和 ARM64 分别为
`qemu-s390x -L /usr/s390x-linux-gnu`、`qemu-aarch64 -L /usr/aarch64-linux-gnu`。

准备阶段的失败没有计入通过：Linux crates.io TLS 下载失败后，复制本机 Cargo
registry index/cache 并以 `--locked --offline` 构建；i686 初次因容器无原生 loader
无法执行，补充 QEMU/sysroot 后实际运行。fuzz 独立锁首次缺少 ipnet 等包，使用
`cargo fetch --manifest-path fuzz/Cargo.toml --locked` 补齐后重跑，不改变锁版本。

## 剩余验收

- 完整 GitHub 平台矩阵，特别是原生 ARM64；模拟器结果不免除原生验收。
- 7 target × 3 seed × 2 小时的实际长期 campaign 和全部失败处置记录。
- 候选发行在 GitHub 上生成真实 OIDC 签名，独立消费者验证 repo/workflow/tag/commit
  和 provenance/SBOM；本地不能制造这种身份凭据。
- 维护者参与的私密报告、响应时间、修复/撤回/披露演练与签署。
- M25 未完成条件继续独立存在；此里程碑不宣称 SLSA 等级或 ABI 冻结。

## 证据归档

[原始日志与 corpus](acceptance/m26-local-hardening.zip)。
SHA-256：`6e2ebcfbf2fb5c2437d3b85c7b03df3f9c38bdf19727776ed17e36b631daef0b`。
归档保留本地门禁、三架构 Core/embedding/最终测试日志、低内存配置与二进制 hash、
SPDX 验证、本地拒绝演练、三个完整最终 fuzz campaign、代码副本和 source-manifest。
不分发本机测试或 fuzzer 二进制。

最终结构感知 fuzzer 二进制 SHA-256：
`9801870e8217be1bfbd8a0cbdc6901d2cc7f7391d652b89f4555163ce2879e66`。
最终共享驱动 SHA-256：
`5ec25286fa0d08cfd70bf712b71d51491692defbab355fada37efcff9e1b8e2b`。
最终脚本 SHA-256：
`db120d264341379df018f8bcd1088e0a88b0dd878be4dcf931680fedc03d7360`。
