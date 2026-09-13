# M11：性能、加固与 Wasmd 1.0

Wasmd 1.0.0 完成 Core 3.0 合规、性能基线和发布加固。运行时继续使用无 `unsafe` 的可移植解释器作为唯一执行真值；profile-guided 优化减少了函数调用热路径中的参数复制，并为短栈预分配容量。JIT/AOT 只有在独立 feature、等价资源计量和持续差分覆盖齐备后才能进入候选。

## 性能基线

Windows x64、release thin-LTO、20 次启动、500 次编译、10,000 次实例化和 1,000,000 次调用的更名后基线：

| 指标 | 结果 |
|---|---:|
| CLI 启动中位数 | 15.997 ms |
| WAT 编译 | 8,656 ns/op |
| Wasm 编译与验证 | 2,364 ns/op |
| 可移植缓存加载 | 2,739 ns/op |
| 实例化 | 2,292 ns/op |
| 调用 | 243 ns/op |
| 调用吞吐 | 4,105,703 ops/s |
| 峰值 RSS | 6,492,160 B |

微基准用于发现同机回归，不用于跨机器排名。可用 `scripts/benchmark.ps1` 重现。

## 加固门禁

- libFuzzer 覆盖 decoder、validator、WAT、WAST 和 runtime；每个 target 的发布门禁为 10,000 次。
- Miri 使用 strict-provenance 与 symbolic-alignment 检查 types/binary/validation。
- Linux AddressSanitizer 覆盖完整 workspace 与 doc-tests。
- 确定性向量持续与 WABT `wasm-interp` 和 Wasmtime 差分。
- RustSec、cargo-deny、SPDX 2.3 SBOM 和可复现 CLI 归档是发布门禁。

项目不发布 Kubernetes server、Helm chart、集群清单或 Kubernetes E2E。未来 daemon、package、registry 和 orchestration 制品须等待对应 Wasm 原生规范进入 Experimental 阶段。

## 发布流程

1. 验证锁定规范提交并运行 258 个 Core 文件、65,294 条 directives。
2. 执行 fmt、Clippy、workspace tests、Fuzz、Miri、ASan、差分和供应链检查。
3. 运行 `scripts/reproducible-build.ps1`，确认两次 clean release 的 `wasmd` 和 ZIP SHA-256 相同。
4. 生成 SPDX SBOM 和锁定的 WASI 0.2 interface inventory，创建版本 tag；release workflow 在 Component Model 与依赖策略 gate 后产生 Linux、Windows、macOS CLI 包及 `SHA256SUMS`。

公开兼容面遵循语义版本。安全报告流程见根目录 `SECURITY.md`，规范升级规则见 `SPEC_UPGRADE_POLICY.md`。

本次更名后 Windows 可复现制品：`wasmd.exe` SHA-256 为 `4067694988b8492072c01931bb317299f1ee0c0fa3f8fb512d390306ccd581d3`，ZIP SHA-256 为 `f6940ad9f1dd6a70d87573a0db6b0d33fcdb71101b7eed314cfdf597edd836ab`。
