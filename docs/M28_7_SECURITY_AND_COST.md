# M28.7：安全回归与组件成本

2026-09-11，本地有界验收完成。没有修改运行时生产逻辑、默认权限、MSRV 或主工作区依赖；
本阶段增加结构化 fuzz、执行属性测试、成本基准与证据检查器。
这不是完整 WASI 0.3.1 支持声明，也不关闭 M26 的长周期或跨平台待办。

## 安全测试

`crates/wasmd/tests/support/component_hardening.rs` 为两个 libFuzzer target 和确定性测试
提供相同执行断言：

- map：真实 Core memory 上的 lift/lower 往返，Unicode、重复键、列表 payload 和顺序保真；
  连续调用及 post-return 后复用；33 个元素越过配置的 32 元素预算后拒绝，并检查后续空 map
  调用仍可用；另外对有效二进制进行最多 64 处变异并重新编译。
- 标注：输入派生的 opaque external-id、缓存序列化保真、显式选择、同接口不同命名实例的
  独立结果、缺少 host 绑定时拒绝、重复 external-id 歧义拒绝，以及有效二进制变异。
  未授权 URL 仅作标识符，不会被解析成网络访问。
- Windows 确定性测试：64 个 seed，在 interpreter 和 Cranelift 分别执行两类属性。
  原有 map ABI 10 项测试继续覆盖 memory32/64、预算、资源搬移、异步取消和端点回收。
- 完整回归还执行既有 resource/future/stream 生命周期、callback epoch 超时、取消、背压、
  ready-event 交付前缓冲区占用和过期 handle generation 检查；未以短程 fuzz 替代这些断言。

### Linux ASan 有界 campaign

使用 Docker Desktop Linux x86_64 隔离源码快照，镜像身份：
`sha256:7f8e09425b54b30bb72b07ac58624a133865088b7f6bd2833efa4b7f02a2938b`。
Rust nightly 完整提交 `e7769602aca3770e8d8ea55716becb22e839a579`，
rustc `1.100.0-nightly`，cargo-fuzz `0.13.2`，`--sanitizer address --codegen-units 16`，串行构建。
独立 fuzz lock 与 Rust 1.85.1 主工作区 lock 均保存；nightly ASan 不是 MSRV 验证。

每个 target/seed 从独立小 corpus 开始，预算 60 秒，`max_len=256`、单输入 timeout 10 秒、
RSS 上限 2048 MiB。实际各执行 61 秒，所有 exit-code 均为 0，artifact 目录均为空。

| Target | Seed | 执行次数 | 实际秒数 | 峰值 RSS MiB |
|---|---:|---:|---:|---:|
| component_map | 2871 | 12784 | 61 | 475 |
| component_map | 2872 | 16418 | 61 | 478 |
| component_map | 2873 | 14258 | 61 | 476 |
| component_annotations | 2871 | 34299 | 61 | 475 |
| component_annotations | 2872 | 37520 | 61 | 476 |
| component_annotations | 2873 | 38171 | 61 | 476 |

合计 **153450 次执行 / 366 秒进程运行时间**，无 sanitizer 故障报告。
这不是覆盖率完备证明：最大输入限制不意味着 corpus 已覆盖所有长度，最终 corpus 最大文件
为 98 字节；更大结构由确定性用例覆盖。没有把总执行次数写成独立语义用例数。

`scripts/check_component_fuzz_031.py` 校验驱动源码 hash、成功构建、退出码、完整时间、
sanitizer 错误和 artifact；短跑、缺失结果或 crash 不会被当成通过。
工作流 `.github/workflows/fuzz-long.yml` 已加入两个新 target，仍是每 seed 两小时的独立长期任务。
actionlint、bash 语法、ShellCheck 通过；**本次未触发 Actions，两小时 campaign 尚未执行**。

## 同机成本数据

Windows x86_64，Intel Core i5-13500H，12 核/16 线程；Rust 1.85.1 release 构建，
`wasmd-component-cost` 启用 Cranelift。采样开始前确认本任务无并行构建或 fuzz 进程。
未固定 CPU affinity、频率或隔离操作系统其他活动，因此不承诺跨机器复现绝对耗时。

固定 4 批预热，31 批正式采样，交替反转 control/treatment 顺序。两种后端、6 个 case、
compile/instantiate/invoke 三阶段，共 **1116 条原始批次记录**。
每批 compile 5 次、instantiate 25 次、invoke 100 次；报告 ns/op 的中位数、p95、min/max，
以及 31 个配对比值的中位数与固定 seed 的 2000 次 bootstrap 95% 区间。

- map 对照为相同 Canonical ABI 布局的 `list<tuple<string,list<u8>>>`，分别测空和 32 对数据。
  两种值表示有不同的宿主对象开销；调用计时包含结果比较和预期值 clone，不能据此单独归因
  某条 ABI 指令。编译/实例化阶段 0 与 32 case 使用相同二进制，代表独立配对采样位置。
- 标注对照仅去掉 `implements`/`external-id`，保留接口与 host callback。
  该 case 没有 Core guest 计算，Cranelift 行不能解释成该调用走了 native 编译代码。
- 这是**同一 revision 的结构对照**，不是之前版本的历史回归曲线，不设置没有校准过的速度门槛。

下表为 treatment/control 比值，括号内为配对中位数 bootstrap 95% 区间；小于 1 表示本机
该批次结构对照更低，不能外推为引擎排名。

| 对照 | 阶段 | Interpreter | Cranelift |
|---|---|---|---|
| 空 map/list | compile | 0.945 (0.870–0.961) | 0.888 (0.850–0.948) |
| 空 map/list | instantiate | 0.983 (0.932–1.023) | 0.904 (0.867–0.964) |
| 空 map/list | invoke | 0.991 (0.972–1.007) | 0.995 (0.982–1.007) |
| 32 对 map/list | compile | 0.906 (0.836–0.966) | 0.884 (0.815–0.955) |
| 32 对 map/list | instantiate | 0.956 (0.921–1.031) | 0.926 (0.903–0.958) |
| 32 对 map/list | invoke | 0.879 (0.859–0.964) | 0.916 (0.873–0.922) |
| 标注/无标注 | compile | 1.483 (1.087–1.630) | 1.170 (1.100–1.564) |
| 标注/无标注 | instantiate | 1.203 (1.042–1.355) | 1.082 (1.022–1.203) |
| 标注/无标注 | invoke | 1.000 (0.996–1.004) | 0.998 (0.994–1.000) |

标注的额外元数据处理在编译/实例化阶段可见，调用成本在这个固定负载下接近无标注对照。
完整原始样本、所有绝对耗时分位数、fixture 内容/hash、probe hash 与实际命令均在
`cost/samples.jsonl` 和 `cost/report.json`，不只保留上表中的比值。

## 回归与复现

证据根目录：`target/m28-7-ee16b7f4e8744810b564b75a7617d002`。

归档：[m28-7-windows-linux-x86_64.zip](acceptance/m28-7-windows-linux-x86_64.zip)，
2310299 字节，SHA-256：`abf2557ec3bf8cb9ec1501db692389737f104e4967a25024889b66cdebda67f8`。
包含实际 Linux fuzz 源码快照、构建清单/锁、日志/corpus、Windows 回归与成本原始数据、
最终新增源码和脚本。已校验 241 个 fuzz 源文件、2523 个 corpus 文件及 ZIP 完整性；
归档保留空 artifact 目录，解压后可重新运行证据检查器。

- 相关 11 crate：**571 passed / 0 failed / 2 existing ignored**，60 个测试目标。
- interpreter-only 标注 8 项、稳定 WIT/版本化 host/CLI/serve、M28.6 真实应用互操作再次通过。
- 固定 CM 同步：29 文件，1118 passed / 0 failed；异步：35 文件，259 passed /
  55 原有精确争议 / 0 failed，无 skipped/deferred；没有扩展争议集合。
- 新增成本检查器 2 项和 fuzz 证据检查器 1 项负例测试通过；Clippy、fmt、diff-check 通过。

Windows 常规回归门禁（参数与 M28.6 相同）：

```powershell
./scripts/check-m28-7.ps1 -PythonExecutable C:/path/python.exe `
  -WasiSpecRoot target/wasi-0.3.1-m28 -ComponentSpecRoot target/component-model-d98a0c4 `
  -WasmtimeExecutable C:/path/wasmtime.exe -WasmToolsExecutable C:/path/wasm-tools.exe
cargo build -p wasmd-bench --bin wasmd-component-cost --features cranelift --release --locked -j 1
python scripts/component_cost_031.py --probe target/release/wasmd-component-cost.exe `
  --wasm-tools C:/path/wasm-tools.exe --output target/new-m28-7-cost
python scripts/check_component_fuzz_031.py target/copied-asan-evidence
```

Linux 隔离快照，使用上述 nightly/cargo-fuzz 版本：

```sh
bash scripts/fuzz-component-031.sh /absolute/new-asan-evidence 60
```

基准在测试/构建/fuzz 均结束后独立执行。常规回归门禁不会伪造 ASan 或性能报告，完成本阶段
必须分别收齐三组证据。本地工作树含此前阶段修改，源码身份以归档快照和 hash 为准，
不把仓库 HEAD 单独当成当前执行的版本。

本阶段未发现需要修复的运行时安全回归；有界观察不能证明没有潜在缺陷。
Linux/macOS 全矩阵、原生 ARM64、长周期 ASan 与最终兼容声明仍由对应阶段单独验收。
未提交、未推送、未运行 Actions；下一阶段为 M28.8。
