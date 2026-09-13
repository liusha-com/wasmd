# M26：多平台与纵深安全加固

本里程碑把平台假设、资源失败和发布来源变成可执行门禁。实现与实测分别记录，
不得把 workflow 文件当成 Actions 成功记录，也不以模拟器替代原生 ARM64 验收。
M25 未关闭的长期 C ABI fuzz、macOS 和冻结签署条件继续有效。

## 平台和资源

`.github/workflows/hardening.yml` 执行 i686（32 位）、Linux ARM64 原生 runner、
s390x/QEMU（big-endian）上的 Core 与解释器测试。32 位和 big-endian 不启用
Cranelift；既有 `native.yml` 负责受支持平台的原生后端验收。

低内存 job 在编译完成后把实际测试二进制放入 256 MiB Docker cgroup，
`--memory-swap=256m` 禁用额外 swap，断网运行，保留配置、退出码与 OOM 状态。
编译不受此限；这不是全进程任意分配失败均可恢复的承诺。

`crates/wasmd/tests/hardening.rs` 提供：

- 128 个固定 PRNG seed 加空输入/全 255 边界输入，每个程序最多 64 个操作，
  用 Rust wrapping/rotate 算法独立计算期望结果，比较新编译与缓存反序列化执行。
- 检查未对齐与最后合法地址的 little-endian 字节，以及越界 store 不改变已有尾部字节。
- 256 次实例资源拒绝和 start trap 后的容量恢复；64 次 fuel 耗尽、memory.grow
  拒绝后仍能继续调用；8 线程 × 64 轮同步竞争，容量为 4，精确核对入场和拒绝计数。

资源故障是确定性的策略拒绝/guest trap 注入，没有修改全局 allocator，也不把它称为
malloc 故障覆盖。现有 GC、host panic、共享内存和等待测试作为回归一起执行。

## Fuzz

`structured_runtime` 直接复用上述有界驱动，每个输入都会形成可执行有效程序，
避免随机二进制只停留在解析失败路径。它覆盖解释器，不声称 JIT 差分、全部指令或
Component Model 生成覆盖。随机 `runtime` target 增加 memory/table/GC/stack 预算。

`fuzz-long.yml` 为 7 个 target × 3 个 seed 分别运行两小时 ASan；单 job 有三小时
超时，失败也上传日志、corpus、artifact、工具链、源码/锁文件/二进制 hash。
总预算约 42 runner 小时加构建，属于每周计划而非 PR 门禁；PR 保持 smoke。
`scripts/fuzz-hardening.sh` 在独立、运行期间不再编辑的源码快照中执行：

```bash
RUSTUP_TOOLCHAIN=nightly-2026-08-25 bash scripts/fuzz-hardening.sh structured_runtime 7200 2601 /absolute/new-evidence
```

任何非零退出、sanitizer 报告、timeout 或 OOM 都需要归约和回归；不能用另一个成功 seed
覆盖失败。执行次数、实际持续时间和 RSS 从日志读取；短时本地 smoke 不勾选长期退出条件。
C API campaign 默认解释器配置；M25 的双后端与长期 ABI 验收仍独立保留。

## 发布身份与依赖

`release.yml` 在各平台构建端生成最终 tar.gz，保留 Cargo.lock、工具链和 SPDX 2.3
清单，然后对同一归档生成 Sigstore 签名的 provenance 与 SBOM attestation。
发布 job 下载已签名归档，验证仓库、workflow、tag、source commit、两种 predicate 后
才创建 Release。签名 bundle 随发行归档保留，SHA256SUMS 使用可直接验证的 basename。
直接引用的发布和新增加固 workflow Actions 均固定到审阅时的 commit SHA。

SBOM 是 `cargo metadata --locked --filter-platform` 的指定 root normal/build 可达依赖
清单，排除 dev-only 边和无关 workspace 成员；Cargo workspace feature unification
可能保守扩大集合，不等同于最终链接代码清单。创建时间为实际 UTC，namespace 唯一，
包含依赖关系和不会因同名同版本不同 source 冲突的 ID。

消费者从可信渠道获得 repo、tag 和 commit 后运行：

```bash
bash scripts/verify-release.sh downloaded-release fengmao/wasmd refs/tags/vVERSION EXPECTED_40_HEX_COMMIT
```

本地 `scripts/test-release-verifier.sh` 使用 mock gh 验证参数与拒绝分支；只有实际
GitHub OIDC 签名和真实消费者验证才满足最终退出条件。此实现提供 SLSA provenance
证据路径，不自行宣称 SLSA 等级或认证。Actions attestation 还受仓库可见性和计划限制。

依据：[GitHub attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)、
[attest action](https://github.com/actions/attest)、[gh verification policy](https://cli.github.com/manual/gh_attestation_verify)。

## 退出条件

- [ ] i686、ARM64 原生、s390x/QEMU 的完整 CI 测试日志。
- [ ] 全部长期 fuzz target/seed 实际运行和故障处置记录。
- [ ] 实际候选发行的签名、SBOM、provenance 与消费者验证证据。
- [ ] 维护者参与的私密报告、分诊、修复、撤回与披露演练签署。

本地证据与剩余条件见 [M26_ACCEPTANCE.md](M26_ACCEPTANCE.md)。
