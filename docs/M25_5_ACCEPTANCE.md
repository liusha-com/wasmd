# M25.5：ABI 审计、生命周期压力、fuzz 与成本验收

日期：2026-09-07。**本轮本地工程交付已验证；M25.5 最终退出条件尚未全部满足。**
保留 M25.3 的 macOS 待验收项；本轮短时 sanitizer campaign 不冒充长期 fuzz。
未提交、推送或运行 GitHub Actions；未覆盖此前 M25.1–M25.4 验收档案。

## 交付

- [ABI 1.1 审计与兼容政策](M25_5_ABI_AUDIT.md)：18 个入口逐族核对、错误/所有权/版本策略；
  发布冻结为待签署候选，不修改 runtime 或 FFI 执行实现。
- [生命周期测试](../crates/wasmd-c-api/tests/lifecycle.rs)：4 个独立 OS 线程各 128 次回放；
  1,024 次失败编译后验证 256 句柄容量仍可全部使用，释放后恢复。
- [共享 fuzz driver](../fuzz/fuzz_targets/c_api_driver.rs)：数值位模式、内存边界/增长、
  三种释放次序、显式 host 导入成功/失败/坏结果/重入拒绝、Store 提前释放。
- [Linux ASan 运行器](../scripts/fuzz-c-api.sh)：有限时长/输入/RSS/单例超时、隔离 corpus、
  保存 toolchain/lock/binary hash；fuzz workspace 加入 Cranelift feature 与独立锁文件。
- [真实 C DLL 成本基线](M25_5_C_API_COST_EVIDENCE.md)：9 案例 × 30 批 × 2 后端，完整格子
  校验和 9 种损坏报告拒绝测试。
- [Windows 全量门禁](../scripts/check-m25-5.ps1)：独立 M25.5 输出目录，不改写旧阶段日志。

## Windows x86_64 实测

Rust 1.85.1 / MSVC，Cargo 全部 `--locked -j 1` 串行执行。

| 验证项 | 结果 |
|---|---|
| workspace all-features | 649 passed / 0 failed / 2 既有 ignored，77 targets |
| interpreter-only facade/runtime/observer/C API | 367 passed / 0 failed，33 targets |
| C API all-features 压力 | 20 轮，每轮 21 passed |
| C API interpreter-only 压力 | 20 轮，每轮 21 passed |
| C11/C++17 动态/静态消费者 | 两配置共 16 个原生探针通过 |
| ABI inventory/header check | 通过，仍为 ABI 1.1 / 18 入口 |
| 严格 Clippy（两配置）、rustdoc、fmt、diff check | 通过 |
| Core 规范解释器 / Cranelift | 各 258 files / 65,294 passed directives |
| Threads 规范解释器 / Cranelift | 各 13 files / 551 passed directives |
| Python 既有已安装 wheel 回归 | 两后端各 32 tests 通过；各自真实 spawn 探针通过 |

C API 每轮 21 项由 17 unit + 1 ABI + 1 corpus + 2 lifecycle 组成，文档 target 无新增测试。
两项既有 ignored 是显式成本测试，不是新增跳过。规范报告 failed/disputed/deferred/skipped 均为 0。
Core pin `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`，清单 SHA-256
`c423f43190b91ce64a98aeb01124ec4f453bb16e201cc88dc29078321d198b23`；
Threads pin `cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0`，源工作树干净。
Python 本轮未修改 wrapper，也未重新构建 wheel；沿用 M25.4 追加验收的安装包。

## Linux x86_64 ASan 实测

- Docker `wasmd-fuzz-tool:latest`，image ID
  `sha256:7f8e09425b54b30bb72b07ac58624a133865088b7f6bd2833efa4b7f02a2938b`。
- Rust `nightly-2026-08-25` / 1.100.0-nightly，LLVM 23.1，cargo-fuzz 0.13.2，
  libfuzzer-sys 0.4.13；两个后端编入同一 harness，ASan 构建 10 分 43 秒。
- seed 2505，max_len 4096，timeout 10 秒，rss_limit_mb 2048，max_total_time 600 秒。
- **601 秒 / 76,746 次执行 / exit 0**，平均 127 exec/s，峰值 RSS 498 MiB。
  没有 sanitizer 报错或 crash/timeout artifact；artifacts 目录为空。
- libFuzzer 结束时 cov 14,160、ft 18,754、活动 corpus 166 / 70 KiB；磁盘 corpus
  170 文件 / 72,881 bytes（包含保留种子），两者不是同一统计口径。初始目录包含
  4 个控制种子和 README.md，共 5 文件 / 1,391 bytes。
- 二进制 SHA-256：`41b3742f7c667dfd658ac422edb3f6198c40540fa93056ff321060944715a528`。
- fuzz lock SHA-256：`12dc4764dfcd57fab6bee7058e37c99544af57211a9ae7c100abe7c5498fee6a`。
- 实测快照和当前 driver SHA-256 均为
  `1d2718bbfc218d49425441c15c6075f8930fb75e44f37667c0f47fb75b7853a1`。

过程说明：首次离线准备缺少依赖，未进入 campaign；补齐独立 fuzz lock 后重新构建。
成功构建后的 shell 因运行中编辑其绑定脚本而读文件中断，尚未启动 fuzzer；随后直接运行
**同一已构建、已记录 hash 的二进制**完成上述 601 秒 campaign。没有把准备失败计为通过。
最终脚本另做语法/锁文件 metadata 检查；不声称最终脚本未经中断地重跑了整个构建流程。

后续复现应先复制完整源码与脚本到不再编辑的快照，在已安装 cargo-fuzz 的 Linux x86_64
环境设置 `RUSTUP_TOOLCHAIN=nightly-2026-08-25`，从快照根目录执行：

```bash
bash scripts/fuzz-c-api.sh 3600 /absolute/new-campaign-directory
```

fuzz 的独立 lock 由 nightly 解析，包含与根 Release lock 不同的依赖版本；本结果不是
Rust 1.85 MSRV 或相同 Release 依赖图的 sanitizer 证明。Rust harness 调用 C ABI 的 rlib
实现，只提供有效 owned buffers，不是 Windows DLL loader fuzz，也不验证任意坏指针。
JIT guest 机器码不会因此自动获得 ASan 插桩。后端和 callback 模式均由首字节选择而相关：
混合 fuzz 中成功/坏结果模式配解释器、失败/重入模式配 Cranelift，**不宣称完整组合覆盖**；
双后端功能单测仍独立存在。单 seed、10 分钟运行不能证明长期稳定或线程共享安全。

## 剩余退出条件

- [x] ABI 候选审计、生命周期与错误压力、真实 C 调用成本及 Windows 全量回归。
- [x] 有界 Linux ASan campaign 与可追溯 corpus/锁文件/二进制身份。
- [ ] 多 seed、小时级/过夜 campaign，记录失败、超时、资源限制和复现归约结果。
- [ ] macOS 原生 C/C++ 动态/静态库和 Python 验收（继承 M25.3，未免除）。
- [ ] 汇总上述证据后确认 ABI 发布冻结；发行签名/SBOM/provenance 另行审核。

因此 roadmap 的 **M25.5 与父 M25 保持未勾选**，不直接宣称进入已完成 M25 后的 M26。

## 证据归档

[原始证据归档](acceptance/m25-5-windows-linux-x86_64.zip)，304 个文件。
SHA-256：`60942e0f023d4ddf14c8a614861b68e9acb23a06e7a0de6696c2463c61cd2607`。
归档包含 Windows 门禁/Python 日志、规范报告、最终 isolated CSV/JSON、构建环境日志、
fuzz lock/metadata/corpus 与源文件身份清单；不分发本机 DLL/EXE 或 sanitizer 构建目录。
二进制身份由 hash 记录，不意味着跨工具链可重现同一二进制。

Windows 门禁复现（需要固定的 Core/Threads checkout 和 wasm32-wasip1 工具链）：

```powershell
powershell -NoProfile -File scripts/check-m25-5.ps1 -CoreSpecRoot D:\code\spec -ThreadsSpecRoot D:\code\wasmd\target\threads-spec -StressRounds 20
```

该脚本不自动执行 Python、Linux ASan 或 C Release benchmark；它们的独立证据和复现方法
分别见 [Python 追加验收](M25_4_FOLLOWUP_ACCEPTANCE.md)、上文和 [成本文档](M25_5_C_API_COST_EVIDENCE.md)。
