# M28.1：WASI 0.3.1 基线与差距门禁

日期：2026-09-07。关联 [M28 完整计划](M28_WASI_031.md)。本阶段不改变生产执行路径、
host 版本、依赖版本或 Rust MSRV；也不声明 WASI 0.3.1 已支持。

## 已建立的基线

[机器可读升级清单](../spec/wasi-031-upgrade.json) 与既有 `wasi-03-inventory.json` 分离：
后者仍描述运行中的 0.3.0 host，前者仅描述待验收目标。

- WASI：`59e48bfe3fae9bf2480eb15abd8f55999eb3b395`（v0.3.1）。锁定 cli/clocks/filesystem/
  http/random/sockets 的六个 WIT Git tree 及官方特性采用表 blob，包含其依赖锁文件。
- Component Model：`d98a0c4553fba25d707810777a589bf17a068db6`。沿用现有 checkout，锁定
  Explainer/Binary/CanonicalABI 正文与 test tree，后续如需变更先审计，不自动跟随远端。
- 身份采用 Git object ID（SHA-1），不是额外 SHA-256 安全签名。固定 revision 和 tree
  用于复测追踪，不替代来源认证、完整语义比较或正式发行供应链审核。

[只读检查器](../scripts/check-wasi-031-baseline.py) 校验 schema、版本、累计特性列表、范围、
精确 revision/path inventory、Git 对象身份与干净工作树；拒绝 tracked/staged/untracked
改动。使用 Git 的正常工作树检查，不承诺检测恶意 Git 配置、被标记 assume-unchanged 的
隐藏更改或受损宿主。不会 fetch/reset/清理源码，也不会运行上游脚本。

检查器自测包括：有效清单；9 种损坏清单；模拟错误 revision、tracked dirty、untracked
dirty 和对象身份不匹配的 4 个拒绝分支。模拟拒绝测试不是另一次真实跨平台测试。

## 能力探针与差距

[Rust 探针](../crates/wasmd-wasi-03/tests/upgrade_031.rs) 检查五个范围：

| 探针 | 验证范围 | 不代表什么 |
|---|---|---|
| 升级清单与 host 声明分离 | 目标 0.3.1，运行中仍 0.3.0，不自动提升支持声明 | 不代表整个 WASI inventory 已逐项审核 |
| WIT map metadata | map 类型进入已有公共 WIT arena | 不代表所有合法/非法 key 类型已验证 |
| Component host map passthrough | 重复键条目往返保留 | 没有跨 Core memory / canon lift/lower |
| 两个带标注的命名实例 | implements/external-id 元数据保留；显式绑定结果独立；空 Linker 拒绝 | 不代表 external-id 自动解析或全部嵌套/资源/缓存路径已验证 |
| command discovery 版本边界 | 0.3.0 被识别，0.3.1 尚未被识别 | 这是差距锁定，不是要求未来永久拒绝 0.3.1 |

M28.5 实现新版接入时必须有意识地把 discovery 的 0.3.1 负断言替换为正向端到端测试，
并调整 host 声明测试；不能因当前基线测试通过就关闭 M28。

## 下一阶段明确工作

1. M28.2：审计 map key 类型规则、别名与不合法二进制/WIT；不把外层 parser 的全特性
   开启等同于 Wasmd 已支持所有 Component Model 提案。
2. M28.3：现有 `store_map` / `load_map`、递归值验证及异步资源转移已有实现；逐项补齐
   内存范围、长度乘法/地址加法、对齐、allocation 前预算、empty/nested/duplicate keys、
   memory64 与失败回收的可运行证据。当前仅源码存在，不能提前打勾。
3. M28.4：已有 `external_name_matches` 的 implements 匹配不能代替多实例世界绑定/缓存
   策略审计；external-id 只作显式宿主选择的元数据，不自动拉取 URL 或开放权限。
4. M28.5：WASI host 注册和 command discovery 仍硬编码 0.3.0；对稳定 WIT 做结构化差异
   检查再接入新版本。比如 checkout 的 clocks/timezone 仍为 `@unstable`，不能误当必需稳定接口。

## 复现

先准备固定 revision 的独立干净 checkout（本轮 WASI 使用 `target/wasi-0.3.1-m28`，
Component Model 使用已有 `target/component-model-d98a0c4`），然后执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-1.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

`Bypass` 仅作用于新建 PowerShell 进程，不更改系统执行策略。Python 检查器仅使用标准库。
每次门禁写入新的 GUID 目录；Cargo 使用 `--locked -j 1`，执行五个 Rust 探针、相关五个
crate 回归、严格 Clippy、fmt 和 diff 检查。本阶段不重复声称完整 Core/Component/WASI
套件或双后端/跨平台验收已重跑，完整矩阵在后续最终验收阶段执行。

## 本轮验收

M28.1 本地基线门禁已完成；Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7。

| 项目 | 结果 |
|---|---|
| 清单检查器自测 | 3 tests 通过，含 9 个清单负例和 4 个模拟 source-state 负例 |
| 官方 WASI / Component Model 源身份 | 固定 revision、11 个对象身份与干净工作树检查通过 |
| Rust 基线探针 | 5 passed / 0 failed / 0 ignored |
| 相关五 crate 回归 | 61 passed / 0 failed / 0 ignored，13 targets（包含再次执行上述 5 项） |
| 严格 Clippy、fmt、diff check | 通过 |

原始输出：`target/m28-1-871caa3c6b92415da2f33d374cc6e0bc`。
[日志与清单归档](acceptance/m28-1-windows-x86_64.zip)：10 文件，SHA-256
`78e97fe6f1a493592f0830297f22439ceca349c8da43cd9dcecbb910d1d20c6f`。
归档包括环境/门禁日志、升级清单和相关源文件 hash，不包含二进制或上游完整 checkout。

最初启动被 Windows 执行策略阻止，尚未进入测试；仅对新 PowerShell 进程使用 Bypass
后执行通过，未修改系统策略。日志中的 PowerShell `NativeCommandError` 包装来自 Cargo/
unittest 正常 stderr 输出，实际门禁按退出码判断，不能将包装文字误记为编译或测试失败。

本轮没有修改生产 Rust 实现、Cargo 依赖或既有 0.3.0 inventory。下一步 **M28.2**；
M28 总体以及 M25.5 剩余验收继续保持未完成。未提交、推送或运行 GitHub Actions。
