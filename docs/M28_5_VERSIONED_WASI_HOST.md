# M28.5：WASI 版本化接入

本阶段为现有 WASI 0.3 host 增加精确的 0.3.1 注册和入口发现，保留 0.3.0。
本地执行证据与最终兼容声明分开；`spec/wasi-031-upgrade.json` 的
`compatibility_claim` 仍为 false，M28.6–M28.8 尚未完成。

## 固定稳定 WIT 差异

比较官方 [0.3.0 revision](https://github.com/WebAssembly/WASI/tree/3ee2a590c766594ae44a54730fc74fc27da5c609)
与 [0.3.1 revision](https://github.com/WebAssembly/WASI/tree/59e48bfe3fae9bf2480eb15abd8f55999eb3b395)。
六个包为 clocks、random、sockets、filesystem、cli、http；每版 24 个 `.wit` 文件，
共 48 份源文件 SHA-256 记录于 [快照清单](../crates/wasmd-wasi-02/wit/sources.json)。

[快照脚本](../scripts/generate-wasi-031-contract.py) 从固定 Git 对象读取原文，仅合并同包
重复的 package 声明，保留所有属性和注释。`--check` 检查提交内源文件与嵌入快照一致。
运行时采用固定快照，不访问网络、磁盘上的 SDK 或浮动 main。

`parse_wit_packages` 按依赖顺序解析，保持解析器默认稳定特性集合。
测试将旧版源码的 package/reference `@0.3.0` 映射为 `@0.3.1` 后重新解析，再比较
完整 owned WIT document：package、elaborated world、interface、function、type arena
均相等，timezone 等 unstable 接口未启用。这是解析后的类型图比较，不是以文本替换
直接断言兼容。文本差异另有 HTTP fields 说明调整：返回字段保持原大小写，传输编码
可改变大小写；现有 fields 存储/读取策略可保留。

## 实现与边界

- `add_to_linker` 同时注册准确的 `0.3.0`、`0.3.1` 名称，共享调用者提供的 context。
  `WASI_03_SUPPORTED_VERSIONS` 公布这两个版本；既有 `WASI_03_VERSION`、revision、
  command-world 常量继续表示旧基线，避免改写 M17 库存和旧验收记录。
- command/HTTP handler 自动发现只接受支持列表中的准确稳定名称；多个候选、未来版本、
  prerelease、version suffix、仅有 implements/external-id 的别名不会被自动选择。
  CLI command 在调用前检查 async 和完整结构签名；0.3.1 HTTP handler 也在传入请求前检查。
- 新版 host 命名空间绑定固定稳定 WIT 契约。`define_instance_contract` 只附加类型策略，
  不提供回调或授予能力。声明的函数、async、参数名/类型、返回值、导出类型必须符合契约。
  资源通过实际 nominal identity 和稳定类型名称关联，不能将 fields 与 response 合并。
  跨接口外层资源别名可保持同一身份；跨版本资源句柄不能混用。
- 旧版 0.3.0 保留此前较宽松的 host callback 注册行为；本阶段没有把严格新版契约
  追溯应用到旧的简化 fixture。`matches_wit_function` 检查结构，资源身份和生命周期
  仍由实际资源传递检查；不是靠 external-id 判断类型。
- stdio 和 filesystem 的 0.3.1 注册使用 canonical stream/future，继续执行有界快照、
  预算和显式 descriptor 权限。filesystem 的失败返回值按稳定 WIT 转换成 variant，
  包括 stream completion future；旧版 enum 路径保持原行为。
- 完整 HTTP 错误类型暴露并修复了两个类型投影问题：导入实例内部索引不能直接复制到
  顶层；外层 compound value alias 也不能沿用原作用域索引。现在在不移动原始二进制
  索引的前提下追加并重映射内部类型，投影保留深度/数量限制，资源保持 nominal 关联。

HTTP 授权、socket 默认拒绝、stdio 显式捕获、preopen、确定性随机数和有限文件读取边界
没有因版本或标注而扩大。本阶段不提供通用授权 TCP/UDP、实时 OS stream 或全部平台合规声明。
WIT world binder 的完整 interface schema 检查仍不是本阶段新增的通用 API；严格契约应用
于本次注册的 0.3.1 host callbacks。

## 验证矩阵

| 路径 | 本地证据 |
|---|---|
| 稳定源/类型图 | 48 份固定源快照复现、六包解析后类型图等价、unstable 排除 |
| 版本化 host | 11 项专项：环境、时钟、随机、preopens、HTTP fields、混合版本、句柄隔离、坏签名/资源/版本拒绝、标注不自动发现 |
| stdio | 新版 stdout fixture 通过真实 Core/canonical stream 调用；无捕获权限不产生输出 |
| filesystem | 实际 descriptor + Core/canonical stream：读取、预算超限、无权限、写入；使用完整稳定 error-code |
| HTTP | 完整稳定 HTTP error-code 的异步 handler，POST body 往返并返回状态 202；旧版用例保留 |
| CLI command | 新增 [异步 command](../examples/component/wasi031-command.wat)，两个稳定版本自动发现并执行；未来版本、prerelease、同步冒充异步拒绝 |
| CLI serve | 通过本机 HTTP request 验证 0.3.1 路由进入新版 handler 签名检查，在 guest unreachable 之前拒绝坏签名 |

HTTP 成功往返使用组件 API 和显式测试 host handler；serve 用例验证真实请求的路由和
失败前检查。它们不是真实 Rust HTTP 应用的编译/部署互操作证据，后者仍由 M28.6 提供。

## 复现

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-5.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

WASI checkout 需同时具有两个固定提交对象；缺失旧对象时可运行：
`git -C target/wasi-0.3.1-m28 fetch origin 3ee2a590c766594ae44a54730fc74fc27da5c609 --depth=1`。
此操作不切换 checkout。门禁使用 Windows 串行 `--locked -j 1`，不修改依赖或 MSRV。

Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7，本地门禁通过：

| 门禁 | 结果 |
|---|---|
| 官方源身份 | 基线检查器 3 项自测、12 个官方对象、两个干净 checkout 通过 |
| WIT 快照 | 48 份固定官方源文件与嵌入快照一致 |
| M28.5 专项 | 稳定类型图 1、HTTP/filesystem 2、版本化 host 11、CLI command 1、serve 路由 1，共 16 项通过 |
| 11 crate all-features 回归 | 569 passed、0 failed、2 ignored，59 targets，包含专项和 doc-tests |
| interpreter-only 标注回归 | 8 passed；相关全量回归包含既有 Map、资源和两后端用例 |
| 严格 Clippy | all-features 与 interpreter-only 通过 |
| fmt / diff check | 通过 |
| Component sync | 29 files，1118 passed，0 failed/disputed/deferred/skipped |
| Component async | 35 files，259 passed，55 项既有精确 disputes，0 failed/deferred/skipped |

两个 ignored 是既有的手动 release 成本测试；55 项 disputes 未扩大，也未计为通过。
首次完整门禁在测试和 Clippy 通过后，由 diff-check 检出 sockets/stdio 两个文件的
CRLF 换行差异。恢复原有 LF 后复检格式与 diff，并继续完成 build 和两个规范套件。
这次续跑未改变代码行为，归档保留首次检查记录与续跑脚本。

原始输出：`target/m28-5-e36d0e30e2e44f3ab450bc795811848e`。
[验收日志归档](acceptance/m28-5-windows-x86_64.zip)，SHA-256：
`355d8d2103ff094d9a6adeb03a09f4d87fe7459df0b3ffc958d9db9a28997de1`。
归档包含环境、身份、专项、回归、Clippy/格式检查、组件报告、源文件 hash、WIT 源清单和
续跑记录，不包含编译产物。PowerShell 的 NativeCommandError 包装可能来自正常 stderr，
门禁始终按实际退出码判断。

M28.5 已完成本地阶段验收，下一阶段 M28.6 应用互操作。
没有提交、推送或运行 GitHub Actions；Linux/macOS、完整 Core 规范和最终支持声明仍按
后续阶段的矩阵执行。
