# M28.3：Map Canonical ABI

日期：2026-09-10。关联 [M28 计划](M28_WASI_031.md)。本阶段验证 Map 的实际
lift/lower、跨组件内存转换和生命周期；WASI host 版本仍为 0.3.0。

## 规范依据与修复

继续使用 Component Model `d98a0c4553fba25d707810777a589bf17a068db6` 的
[CanonicalABI.md](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/CanonicalABI.md)。
Map 按 list-of-pairs 的布局传递，保留顺序和重复键；不添加自动排序、去重或重复键 trap。
pair 字段偏移与尾部 padding 依 key/value 对齐，外层指针/长度依 canonical memory 宽度。

本轮测试与源码审计发现并修复：

1. `load_map` 原先在检查完整 span 前预分配结果容器；长度为零时未检查指针。
   现在先做长度乘法、`MAX_LIST_BYTE_LENGTH = (1 << 28) - 1`、对齐、指针加法与内存边界
   检查，再用可失败的 `try_reserve_exact` 分配容器。空 Map 也检查地址，对齐的 memory-end
   指针可用于空值，unaligned/out-of-range 不可。循环内加法由完整 span 的检查保证不溢出。
2. `store_map` 补齐内部元素限制和字节长度限制，在 guest realloc 前拒绝。
   不能依赖只在普通 host 参数入口运行的值验证，因为 async payload 同样使用该 helper。
3. Map 内嵌 list 的 load/store 采用同一字节检查；`read_bytes` 在为字符串等数据分配
   buffer 前验证范围。没有仅修 Map 外层而留下内嵌容器的对应漏洞。
4. 组件适配器原先使用 `CanonicalAbiConfig::default()`，忽略引擎设置的 host-value
   预算。现在每次实例化（含嵌套实例）的所有 adapter 继承引擎限制。
   memory width、string encoding 和 callback ABI 仍由 component canon options 决定，
   不被宿主用于独立 WIT 布局查询的默认值覆盖。

预算沿用现有每个动态容器/字符串的限制及类型深度限制，不新增全调用累计内存预算 API。
`try_reserve_exact` 的可报告容量/分配失败转为 Canonical ABI 错误；本轮没有模拟 OS 全局
内存耗尽，也不承诺进程在所有 OS 内存压力下存活。

## 可运行证据

[集成测试](../crates/wasmd/tests/map_abi.rs) 的每项都在 interpreter/Cranelift 引擎配置下
运行；另用无 Cranelift feature 的独立构建复跑。WAT 经本地锁定工具链编码并真正执行
Core memory、realloc、canon lift/lower；不是 host passthrough 替代 ABI 证明。

| 测试范围 | 实际断言 |
|---|---|
| host → guest → host | memory32/64，11 种 key，u64 value 对齐与 padding，整数边界和 Unicode |
| guest → host → guest | lower import 的 map 参数和间接结果区；再次 lift 返回宿主 |
| 嵌套动态值 | Map<string, Map<u32, list<u8>>>，空容器、重复 key、非 ASCII、空 string |
| 字符串编码 | UTF-8、UTF-16、compact UTF-16 下的两种同步内存宽度 |
| guest → guest | 独立的两块 memory，32→64 和 64→32；UTF-8↔UTF-16，重新分配后结果相等 |
| 非法 guest 返回值 | 空 Map 指针、对齐、末端越界、超长、u64 乘法/地址加法溢出；嵌套 list 越界、非法 UTF-8 |
| host 预算 | Map 数量、嵌套 list 数量、字符串长度超限；guest realloc/post-return 计数仍为零 |
| realloc 失败 | 外层 pair 已分配后内层 string realloc trap；没有执行 post-return，调用状态可按现有规则结束 |
| host 错误结果 | 返回错误类型时 trap，跨 lower 边界的组件保持 poisoned、禁止重新进入 |
| future/stream payload | memory32 中 Map<string,list<u8>> 跨组件传递，重复键保留，循环后 endpoint 数为零 |
| 取消 | 停止排队的 future/stream write 时不读取损坏的未消费 Map；活动 Map 调用经 executor 协作取消，之后拒绝 poisoned 实例重入 |
| own resource | [Map resource future](../crates/wasmd/tests/fixtures/map-resource-future.wat) 经 future 转移后 consumer drop，旧句柄拒绝 |
| post-return | 每个成功 echo 执行一次 post-return；不是按 Map 条目数调用 |

[内部测试](../crates/wasmd/src/component_runtime/map_tests.rs) 额外验证：

- Map 第一个 own 移动成功、后一个句柄无效时，整体转移回滚；没有残余 transfer token，
  host payload 在原句柄释放时恰好 drop 一次。
- Map 中 borrow 的 loan 保持原 owner 存活，pending work 的持有者释放后可回收 owner。
- 绕过 public 参数入口直接使用 `store_map`，预算仍在 realloc/内存需求之前拒绝。
- 精确字节上限、u64 乘法溢出、host 容量溢出返回错误，不进行巨量实际分配。

成功/失败后的 guest allocator 堆空间不承诺逐次 rollback/free：固定 Canonical ABI 的
OOM 路径是 trap，没有通用的嵌套 realloc 回滚协议。本阶段验证资源/loan/endpoint 与
调用状态，guest memory 仍归其实例所有；不伪造 guest free 调用。
future/stream memory64 的全部组合不在上述专项矩阵中；memory64 证据来自同步实际调用。

## 复现

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-3.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

门禁按 Windows `--locked -j 1` 串行执行：12 个官方对象/干净 checkout 身份，
10 项两后端 integration tests、4 项内部测试、11 个相关 crate 的 all-features 回归、
interpreter-only 专项、两种 feature 构建的严格 Clippy、fmt/diff 和锁定组件规范套件。
没有升级依赖/MSRV，没有更改 M17 的 dispute/skip 清单，完整 Core 规范及 Linux/macOS
矩阵留在 M28 后续阶段；本阶段两后端测试不等于跨平台通过。

## 本轮结果

Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7，本地门禁完整通过：

| 门禁 | 结果 |
|---|---|
| 基线检查器、官方源身份 | 3 个自测通过；12 个对象与两个干净 checkout 通过 |
| 两后端 Map 执行专项 | 10 passed / 0 failed / 0 ignored，各测试遍历两种引擎 |
| Map 内部资源与边界测试 | 4 passed / 0 failed / 0 ignored |
| 11 crate all-features 回归 | 541 passed / 0 failed / 2 ignored，54 targets（包含专项及 doc-tests） |
| 无 Cranelift feature 构建 | 10 项 Map 执行专项全部通过 |
| 严格 Clippy | all-features 与 interpreter-only 两种构建均通过 |
| fmt / diff check | 通过 |
| Component sync | 29 files，1118 passed，0 failed/disputed/deferred/skipped |
| Component async | 35 files，259 passed，0 failed/deferred/skipped，55 项既有精确 disputes |

两个 ignored 是既有手动 release 成本测试：CLI `diagnostic_encoding_cost_evidence` 和
Cranelift `native_release_benchmark`，不是新增跳过的 Map 测试。55 项 disputes 仍受
M17 同 revision/文件 hash/精确位置约束，没有扩大豁免，也不计作通过。

原始输出：`target/m28-3-c1cd5c446bce4f38a6141f8774a56d8d`。
[日志归档](acceptance/m28-3-windows-x86_64.zip)，SHA-256：
`bd0a278849d884b5396c039850f4b7ebf7bc5bc481f708bc19f6543bb84026c5`。
归档包含环境、全部门禁日志、组件报告、升级清单和相关源码 SHA-256；不包含编译产物。
日志中 PowerShell 的 `NativeCommandError` 包装可能来自正常 stderr，按实际退出码判定。
完整门禁前已修复专项发现的问题及一处 Clippy 空字符串写法；完整门禁本次无失败。

M28.3 已完成本地阶段验收。下一步 **M28.4 标注与链接语义**。
未提交、推送或运行 GitHub Actions；未改变 WASI 0.3.0 host 版本和默认权限。
