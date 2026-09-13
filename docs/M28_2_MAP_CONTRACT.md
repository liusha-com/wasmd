# M28.2：Map 类型与 WIT 契约

日期：2026-09-10。关联 [M28 计划](M28_WASI_031.md)。本阶段覆盖类型验证与元数据；
Map Canonical ABI 执行、内存预算与失败回收留在 M28.3，WASI host 仍为 0.3.0。

## 规范与实现

沿用 Component Model `d98a0c4553fba25d707810777a589bf17a068db6`，没有切换 revision。
除 M28.1 的正文身份外，升级清单增加 `design/mvp/WIT.md` 的 Git blob
`f7c58af7c6a56456fe10042e4cfaf23837a8ff8f`，检查器现校验 12 个对象。

- [Explainer 类型语法](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/Explainer.md#type-definitions)：
  key 仅 bool、八种有符号/无符号整数、char、string；Map 构造器与 list-of-pairs 不类型等价。
- [Binary](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/Binary.md)：
  `0x63` 后是 key/value 两个 valtype，key 可通过类型索引指向合法 primitive。
- [WIT](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/WIT.md)：
  `map '<' kt ',' ty '>'` 中 `kt` 只列直接 primitive token，不包含命名类型。
  因此 `type key = string; map<key, u8>` 拒绝，Map 本身的别名、跨接口 use 和 value 别名合法。

专项负例揭示 `wasmparser 0.254.0` 验证 Map 两个操作数存在，但未检查 key 限制。
Wasmd 现在在上游验证成功后扫描完整 resolved defined-type arena，拒绝非法键。
扫描包含闭合 component/instance type 作用域中的未导出类型，避免仅查公开元数据导致绕过。
别名由上游解析为实际类型身份；合法 value 不受 key 的额外约束。

扫描为 O(已分配类型数)，不构建额外类型图、不递归展开或执行 guest。
使用锁定 parser 的公开但 doc-hidden `TypeIdentifier::from_index` API；依赖升级时必须复核
完整 arena 的连续索引/保留语义，并运行闭合作用域回归。补充检查的诊断为
`invalid map key type: expected bool, integer, char, or string`，offset 是验证结束位置
（文件末尾），不是伪称精确的 key token 地址；原有 parser 错误仍保留原始 offset。
WIT 错误保留路径及原有 Parse/Resolve 分类，没有新增行列号承诺。

外层验证 profile 从 `WasmFeatures::all()` 改为逐项明确的列表，快照测试确认与 0.254.0
原有位集合完全相同，nested names 仍关闭。原有实验特性用于锁定 reference suite，
并非 WASI 必需特性或执行能力声明；以后 parser 新增位不会自动开启。
未改变 Cargo.lock、MSRV、Core profile、host 授权或既有 async 行为。

## 专项矩阵

| 范围 | 断言 |
|---|---|
| 二进制 key | 11 primitive × 直接/类型索引接受；17 类非法 key × 直接/索引拒绝 |
| 原始二进制 | `0x63` metadata 精确匹配；非法 primitive/index、缺失 value、无效 value index 拒绝 |
| alias / 嵌套 | outer alias、instance export alias、嵌套 Map 保真；闭合未导出作用域不能绕过 |
| value | float、容器、future/stream、own/borrow 等 16 类合法 value 不因 key 规则被拒绝 |
| 类型等价 | 嵌套 Map 结构相同可实例化；key/value 不同及 list-of-pairs 双向不等价 |
| WIT | 11 primitive key、17 类非法 key、命名 key 拒绝；Map alias 和跨接口 use 身份保留 |
| CLI | inspect JSON 保留 key/value、嵌套 arena ID 和 alias 引用；非法 WIT/component 校验失败 |
| feature profile | 精确位快照，无新增特性位、nested names 保持关闭 |

测试入口：
[Component](../crates/wasmd-component-validation/tests/map_contract.rs)、
[WIT](../crates/wasmd-wit/tests/map_contract.rs)、
[CLI](../crates/wasmd-cli/tests/map_contract.rs)、
[profile](../crates/wasmd-component-validation/src/features.rs)。
14 项 integration tests 加 1 项 profile 单测；循环矩阵不虚计为独立 test 数量。
已有重复键保留探针继续作为 M28.1 回归，本阶段未引入排序、去重或重复键 trap。

## 复现与验收

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-2.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

门禁使用独立 GUID 输出目录和 Windows 串行 `--locked -j 1`，先验证干净的官方源身份，
再跑专项、八个相关 crate、严格 Clippy、fmt/diff 与 sync/async 组件套件。
不修改上游文件、M17 dispute 身份清单或 skip/deferred 集合。

本地 Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7 验收已完成：

| 门禁 | 结果 |
|---|---|
| 基线检查器与源身份 | 3 个自测通过，12 个对象及两个干净 checkout 身份通过 |
| 专项 integration tests | 14 passed / 0 failed / 0 ignored |
| 八 crate 回归（26 targets，含 doc-tests） | 144 passed / 0 failed / 1 ignored；包含专项和 profile 测试 |
| 严格 Clippy、fmt、diff check | 通过 |
| Component sync | 29 files，1118 passed，0 failed/disputed/deferred/skipped |
| Component async | 35 files，259 passed，0 failed/deferred/skipped，55 项既有精确 disputes |

唯一 ignored 是 CLI 的 `diagnostic_encoding_cost_evidence`，原有手动 release 成本采样，
需要显式输出环境变量，与 Map 类型契约无关；本轮没有新增 ignored。
异步 55 项仍对应同 revision、同文件 hash 的 M17 精确记录，没有新增或扩大豁免，
不将它们算作规范通过，也不把这次 reference 回归当作 WASI 0.3.1 完整符合性声明。

第一次门禁在 Clippy 发现测试 raw string 多余 `#` 后停止；只修正字符串写法，复跑
Clippy 通过，然后继续 fmt/diff、构建和两个规范套件。没有因为格式修正重复八 crate 回归。
门禁脚本额外锁定上述 suite 汇总数，减少漏选文件或增加 deferred/skip 的风险。

原始日志：`target/m28-2-3d2649b4a2634df0bb70d79ea1b96650`。
[日志与清单归档](acceptance/m28-2-windows-x86_64.zip)，SHA-256：
`250c459f1c1bc59ab933e8848c52b6ffd6baf7b2e31c4c0c8ac92c87c4faa147`。
日志中的历史 PowerShell `NativeCommandError` 包装来自
正常 stderr；门禁按实际退出码判断。未运行 Linux/macOS 或完整 Core 双后端，
Map ABI、跨平台及 WASI 0.3.1 支持声明仍留在后续阶段。下一步 **M28.3**。
未提交、推送或运行 GitHub Actions。
