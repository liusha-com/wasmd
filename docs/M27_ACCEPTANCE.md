# M27 本地验收（2026-09-08）

本文保留最初 v1 验收的原始结论；后续 v2 校准、最小复现和 CI 补充见
[M27.5 记录](M27_5_CALIBRATION.md)。下文的“最终”指 v1 当时的最终测量。

M27.1–M27.4 的采集、统计规则、互操作向量和 PR 工作流已经实现；M27.5 保留未完成。
没有提交、推送、触发 Actions 或联系其他项目维护者。M25/M26 的剩余项继续独立存在。

## 最终结果

| 项目 | 结果 |
| --- | --- |
| Rust fmt / probe 严格 Clippy | 通过 |
| 统计/构建身份单测 | 9 项通过 |
| 互操作结果分类单测 | 2 项通过 |
| 陈旧 CLI hash 注入 | 采集前拒绝，status=invalid，exit 3 |
| workflow actionlint 1.7.12 | 通过 |
| Windows 最终 base/head 配对 | 21 对；6 指标 pass，实例化 inconclusive，exit 2 |
| Linux 四运行时默认模式 | 44 match / 0 difference |
| Windows 四运行时默认模式 | 43 match / 1 difference（WAMR OOB） |
| Windows WAMR 显式解释器控制 | 44 match / 0 difference，单独报告 |
| Linux RSS 路径 | 成功读取 probe 峰值 RSS 3,735,552 bytes；单次功能 smoke，不用于性能比较 |

### Windows 最终性能样本

baseline 为干净 HEAD `c39bb63`（完整 SHA 见 samples.json），candidate 为当前 dirty
工作区，包含 M21–M27 累积修改。两边使用相同 probe 源码、Rust 1.85.1、release/default
配置，baseline 和 candidate CLI 都明确构建；因此不能把这个差值全归因于 M27。

| 指标 | 配对比值中位数（head/base） | 状态 |
| --- | ---: | --- |
| compile | 1.079 | pass |
| instantiate | 0.912 | inconclusive |
| invoke | 1.040 | pass |
| GC full collection | 0.933 | pass |
| probe peak RSS | 1.032 | pass |
| HTTP latency | 1.036 | pass |
| HTTP server peak RSS | 1.010 | pass |

实例化较大的相对 MAD 为 0.16544，超过固定的 0.15 噪声上限。即使比值中位数小于 1，
也没有把它标为通过或宣称性能提升。离线重算同一报告仍 exit 2。没有放宽阈值或删除
该指标，也没有继续重跑最终比较以追求绿色结果。稳定 runner 上的长期校准留在 M27.5。

最终 probe 源码 SHA-256：
`2e313218bcbbddfb4523f3bc8ea5a57d2d8c2eb2f5c2898decb87866b03276ec`。
最终 Windows CLI SHA-256：
`f8bd7bb7514f9463edfb0f9f37d3d2baab02b8ee8d0903bc1be6290e43e0677c`。
采集前验证构建清单，采集结束核对 probe、CLI、lock 和 workload hash 未改变。

### 互操作

Wasmtime 48.0.1、WAMR 2.4.5、Wasmer 7.4.0 使用固定发行包和 SHA-256；实际可执行
文件 hash、版本、完整命令、逐例输入 hash、stdout/stderr 均保留。Linux 通过 Docker
Desktop x86_64 执行，Wasmd 使用 nightly-2026-08-25 构建；Windows 使用 Rust 1.85.1。
Linux 的行为验证不是 Linux MSRV 或 GitHub CI 的替代证明。

Linux 的 Wasmtime guest trap 直接退出 134，而不是收到 SIGABRT；Python 直接
Popen 的信号退出是负数。最初分类器错误地把所有 >=128 的正值当成信号，修正后
三个 trap 都符合预期，并添加 134/负数/Windows exception status 分类回归。

Windows WAMR 默认/LLVM-JIT 的 OOB 差异在最终工作区重新复现，`--interp` 控制结果
单独记录，详见 [已知差异](M27_KNOWN_DIFFERENCES.md)。Linux 默认 WAMR 未观察到
这一差异。未推断根因、安全影响或其他版本结果。

## 准备阶段的修正

- 初始自对照 15 对曾通过，但 HTTP 使用已有 CLI 文件，未证明它对应当前源码。
  两次初始 base/head 试跑也存在这一身份缺口，**均不作为最终源码性能结论**。
  显式重建 CLI 后加入构建清单匹配与陈旧二进制拒绝测试，最终另采集 21 对。
- 初始配对还与工具包解压发生重叠；噪声告警保留。最终采集时两个构建及工具准备已完成。
- Linux 容器 Python 3.11.2 不支持 tarfile 的 data filter 参数，改为只提取常规文件和目录、
  校验路径并拒绝链接/设备；下载摘要校验继续保留。重试只复用校验通过的下载包。
- 本地 Linux 源码快照最初漏拷 spec/threads-files.sha256 导致 CLI 构建失败；补全
  spec 后成功。不是 GitHub 完整 checkout 的构建失败，也不把首次失败计为通过。

## 复现

本地规则门禁（Python 路径可指定）：

```powershell
pwsh -NoProfile -File scripts/check-m27.ps1 -Python python
```

按 workflow 的两个独立 checkout 路径执行 `build_performance.py`，再调用
`performance_run.py`。两份 `--base-build-info` / `--head-build-info` 清单必须与二进制
匹配。完整参数模板见 `.github/workflows/governance.yml`；不需要修改系统 PATH。

互操作（先构建 CLI 和 probe）：

```text
python scripts/fetch_interop.py --manifest spec/interop/runtimes.json --output target/m27-tools --platform windows
python scripts/interop.py --vectors spec/interop/vectors.json --encoder target/release/wasmd-governance-probe.exe --wasmd target/release/wasmd.exe --tools target/m27-tools/tools.json --output target/new-interop
```

Linux 使用 `--platform linux` 和无 `.exe` 的二进制名。WAMR 控制实验另加
`--wamr-mode interp` 并使用新的输出目录；不能覆盖默认实验。

## 尚未关闭的退出条件

- 真实 PR base/head 的 GitHub workflow 运行与所需合并检查配置。
- 固定 runner 的连续样本、实例化噪声处置与阈值校准。
- Windows WAMR 差异的维护者审核及后续处置；没有自动发送报告或豁免。
- 后续扩展 workload 与 proposal 覆盖；当前 11 向量不等于完整规范互操作。

## 证据归档

[原始样本、矩阵和代码身份](acceptance/m27-local-governance.zip)。
SHA-256：`4c5f16900d91aabda37d2dfd26713ddd24a8c5989e659a30dfbe7a153aa5c752`。

包含最终 21 对性能样本、构建清单和日志、Linux/Windows 逐例矩阵与 Wasm 输入、
WAMR 模式控制、陈旧构建拒绝、单测/Clippy/fmt/actionlint 日志，以及脚本和工作负载副本。
`exploratory/` 单独保留不用于最终结论的初始测量及退出码分类结果。
不包含第三方运行时发行包或宿主可执行文件；可从固定 pins 重新获取。
