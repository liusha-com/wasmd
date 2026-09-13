# M28.4：标注与链接语义

本阶段补齐 `implements` / `external-id` 的保留、显式选择和 WIT world 绑定。
采用 M28.1 的固定官方源身份；WASI host 仍为 0.3.0。

## 规则与实现

固定 Component Model revision `d98a0c4553fba25d707810777a589bf17a068db6`
的 [Explainer](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/Explainer.md)
和 [WIT](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/WIT.md)
规定：`implements` 标注 plain-name instance 所实现的 canonical interface；
`external-id` 是不透明的 Unicode 元数据；标注不改变组件结构类型兼容规则。
不同外部项可以拥有相同 external-id，但按 ID 选择时不能静默挑选其中一个。

- `Component::select_import_by_external_id` / `select_export_by_external_id` 只搜索当前
  组件的相应方向，按完整字符串精确选择；缺失或重复返回 Link 错误。空字符串可作为显式 ID。
  不解码 URL，不搜索嵌套组件，不回退到 name/implements，不访问网络或文件。
- Linker 仍按实际外部名称显式绑定。调用者先执行自己的授权策略，再使用选择结果的
  `name.name` 注册 host 实例/函数；标注本身不执行回调、不实例化、不授予能力。
- WIT world 绑定优先精确外部名称，其次允许唯一 implements 匹配。修复原先 `.find`
  在多实例场景静默取首项的问题。歧义、同一外部项被重复选择、未声明的剩余 import
  均返回错误。export 使用相同规则。
- `ComponentWorldBindingItem.component_name` 记录实际选中的外部名称；原 `name`
  保留 WIT world 项名称。CLI bind JSON 同时输出两个名称，便于审查和后续显式绑定。
- WIT 的 type、function、resource constructor/method、world import/export 不再丢失
  external-id。CLI component inspect 输出 implements、external_id、version_suffix；
  WIT inspect 输出相应 external_id。JSON 对引号、换行和控制字符做标准转义。
- portable cache 继续保存原始组件字节并在恢复时验证；不新增另一套标注缓存格式。

新增公共结构体字段会要求使用 Rust struct literal 的下游调用者补齐字段：
`WitTypeDefinition`、`WitFunction`、`WitWorldItem` 增加 `external_id: Option<String>`，
`ComponentWorldBindingItem` 增加 `component_name: String`。JSON 消费者应允许新增字段。
本轮没有更改 Cargo.lock、MSRV 或发布版本。

WIT world binder 仍保留既有检查范围：外部种类、名称及裸函数签名；它不提供完整的
interface 内部成员/资源 schema 校验。静态嵌套组件的结构类型检查由组件 validator 完成。
本阶段不将标注匹配成功描述为完整 WIT conformance；版本化 host 接入属于 M28.5。

## 专项矩阵

| 层次 | 验证内容 |
|---|---|
| 命名 host 实例 | 两个相同 implements、不同 name/ID 的实例，分别递增 10/100，重复调用不串线；两后端、原始/缓存均执行 |
| 嵌套 guest 实例 | 同一嵌套组件实例化两次，各有独立 Core global；经带标注 consumer 转发，输出 1、2、1；两后端、原始/缓存均执行 |
| 类型拒绝 | nested consumer 要求 string、producer 提供 u32 时，标注不能使不兼容实例通过验证 |
| world 绑定 | import/export 的 implements 歧义、唯一回退、精确名称优先、重复选择、剩余未声明 import；绑定结果缓存前后一致 |
| 显式 ID | Unicode/URL 字面值、空 ID、重复 ID、错误方向、嵌套作用域；仅注册 ID/implements 无法满足实际名称 import |
| 非法输入 | implements 用于函数、非 canonical 值、canonical-name 外部项、重复属性、export 非法标注、原始二进制非法 UTF-8 |
| WIT | world/type/function/resource 方法标注保留；不同项重复 ID 合法，同项重复属性非法 |
| CLI | component/WIT inspect 字段完整、控制字符正确转义；bind 返回实际组件名称 |

对应 [8 项运行时专项](../crates/wasmd/tests/component_annotations.rs)、
[2 项 WIT 专项](../crates/wasmd-wit/tests/annotations.rs)、
[2 项 CLI 专项](../crates/wasmd-cli/tests/annotations.rs)。

## 复现与验收

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-4.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

门禁串行执行 `--locked -j 1`：官方身份检查、专项、11 crate all-features 回归、
interpreter-only 专项、严格 Clippy、fmt/diff、固定 Component sync/async 套件。

Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7 本地结果：

| 门禁 | 结果 |
|---|---|
| 官方源身份 | 3 个检查器自测、12 个对象、两个干净 checkout 通过 |
| 新增专项 | 8 项运行时、2 项 WIT、2 项 CLI 全部通过；状态执行用例遍历 interpreter / Cranelift |
| 11 crate all-features 回归 | 553 passed、0 failed、2 ignored，57 targets，含专项和 doc-tests |
| interpreter-only | 8 项运行时专项通过 |
| 严格 Clippy | all-features（含 WIT 测试）及 interpreter-only 均通过 |
| fmt / diff check | 通过 |
| Component sync | 29 files，1118 passed，0 failed/disputed/deferred/skipped |
| Component async | 35 files，259 passed，55 项既有精确 disputes，0 failed/deferred/skipped |

两个 ignored 仍为既有手动 release 成本测试，55 项争议仍沿用 M17 固定文件身份和
精确位置约束；没有新增跳过或扩大豁免。完整 Core 规范、Linux/macOS 和应用互操作
留在后续阶段，本次本地结果不代表 WASI 0.3.1 支持声明。

首次门禁在相关回归通过后由 Clippy 阻止继续；修复一处结构体字段初始化顺序、
一处文档反引号及一处 format 写法。专项复跑通过，随后继续剩余门禁，全部通过。
这些修正不改变运行时行为；553 项回归的日志保留自首次运行，不重复计数。

原始输出：`target/m28-4-711f4afb36c04ce4a1729bc789bc09c6`。
[日志归档](acceptance/m28-4-windows-x86_64.zip)，SHA-256：
`eba13228736d60c14f9bca292a63c32c42ac50c9a9fdd6889ddbdb0def8947fa`。
包含环境、身份和测试日志、最初 Clippy 失败、续跑脚本、最终检查日志、组件报告、
升级清单与源码 hash；不含编译产物。PowerShell 对正常 stderr 可能显示
NativeCommandError 包装，门禁以真实进程退出码判定。

M28.4 完成本地阶段验收，下一步 M28.5 WASI 版本化接入。
未提交、推送或运行 GitHub Actions；WASI host 版本和默认权限保持既有设置。
