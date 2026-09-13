# M28.6：真实 Rust 应用互操作

日期：2026-09-11；Windows x86_64 本地验收。完整门禁结果与归档身份见下文。
本阶段不声明完整 WASI 0.3.1 conformance。

## 固定输入与复现

应用源码、独立 Cargo.lock、组合配置及工具身份在
[`examples/interop/m28-6`](../examples/interop/m28-6/README.md)。
生成器为 wit-bindgen **0.62.0**，应用编译器为 Rust **1.98.0**，完整提交
`88d9e12ae178fab0fb5cc050a94da85685d449ea`。使用 `wasm32-wasip2` reactor
模式导出稳定 `wasi:cli/run@0.3.1` 或 `wasi:http/handler@0.3.1` 异步接口。
Rust 标准库同时产生 **0.2.9** imports；这不是纯 0.3 标准库目标。
运行时继续使用 Rust **1.85.1**；主工作区依赖、MSRV 和既有 Cargo.lock 未因本阶段改变。

WIT 直接来自已审核的 WASI **0.3.1** 固定提交
`59e48bfe3fae9bf2480eb15abd8f55999eb3b395`。完整门禁先验证固定源树和快照身份，
再把快照复制进应用的构建目录；不浮动下载 WIT，不修改已生成二进制中的版本字符串。

参考实现为 [Wasmtime 48.0.1](https://github.com/bytecodealliance/wasmtime/releases/tag/v48.0.1)，
组合器为 [wasm-tools 1.259.0](https://github.com/bytecodealliance/wasm-tools/releases/tag/v1.259.0)。
下载 URL、归档 SHA-256、Windows 可执行文件 SHA-256 均固定在 `toolchain.json`，
门禁拒绝可执行文件 hash 或版本不符。参考实现与 wasmd 执行**同一个生成文件**，
对照稳定 0.3.1 接口和同一应用预期；没有声称 Wasmtime 内部恰好使用项目的 CM revision。
项目原有 CM revision `d98a0c4553fba25d707810777a589bf17a068db6` 仍单独执行固定回归。

```powershell
./scripts/check-m28-6.ps1 `
  -PythonExecutable C:/path/to/python.exe `
  -WasiSpecRoot target/wasi-0.3.1-m28 `
  -ComponentSpecRoot target/component-model-d98a0c4 `
  -WasmtimeExecutable C:/path/to/wasmtime.exe `
  -WasmToolsExecutable C:/path/to/wasm-tools.exe `
  -FixtureToolchain stable
```

`stable` 只是本机工具链选择器，门禁要求它的 release 和完整 commit 与固定值一致；
也可使用已安装的 `1.98.0`。应用构建使用独立 workspace 的 `--locked -j 1`。
固定 `wasm-tools compose` 会提示弃用，但门禁保留该版本和配置以便复现，输出验证未关闭。

## 实际应用矩阵

| 应用 | 实际执行 | 两边共同预期 |
|---|---|---|
| Rust command | 通过 0.3.1 environment 取参数，通过 Rust std 输出 | `M28.6 Rust command: arguments verified`，exit 0 |
| Rust HTTP service | loopback POST `/m28?case=echo`；校验方法/路径，转发正文 stream/trailers | 202，`X-M28-Rust: 0.3.1`，正文逐字节相同 |
| Rust 多实例组合 | 相同 counter 组件实例化两次，Rust command 交错调用 | 左侧 1,2,3；右侧 1,2，exit 0 |
| command 负例 | 缺少 `m28-check` 参数 | 非零退出，guest assertion 的 unreachable trap |
| 组合负例 | 把两个 import 故意指向同一个 counter 实例 | 得到共享序列，guest assertion 的 unreachable trap |

HTTP 分别发送 21 字节文本、空正文和 65,536 字节二进制正文，共 **6 次**真实 HTTP 对照。
header 名称比较不区分大小写；保存两边原始 header，允许 HTTP 传输规范许可的大小写差异。
正文和状态严格一致；不会忽略错误返回来通过验收。服务转发流，不宣称覆盖所有应用侧
stream 读写调度模式、全 service world imports 或通用网络授权能力。

应用矩阵使用 wasmd CLI 默认 **interpreter**，inspect JSON 保存了后端及覆盖数量；
相关回归包含现有 Cranelift/interpreter 测试，但不能据此把上述应用矩阵记成双后端实测。
Linux/macOS、应用级 Cranelift 矩阵及更广泛工具链组合未在本阶段执行。

## 修复与回归边界

- CLI 自动识别 command 时，保留显式 `--wasi-02` / `--wasi-03`。发现 0.3 command
  时同时注册 Rust std 所需 0.2 host，两组接口使用同一个显式构造的权限上下文。
- 0.3 command 签名检查依赖**选中的入口版本**，不把启用 0.3 imports 的 0.2 command
  误判成异步入口。新增专项覆盖该方向的混合链接。
- `serve` 为 0.3 handler 同时注册 0.2 host，复用请求原有权限上下文。既有严格签名
  测试加入 0.2.9 import，验证混合链接后仍拒绝错误 handler 签名。

没有放宽未来版本或预发布版本选择，也没有增加环境继承、socket 或出站 HTTP 默认授权。
Rust 标准库混合 imports 的实际执行发现这些缺口；此前手写最小组件无法覆盖它们。

## 验收证据

本地完整门禁目录：`target/m28-6-eb134830df464e1fab043e0099c7c313`。

- 基线检查器 3 项、12 个固定源对象、2 个干净 checkout；48 个 WIT 原文件身份验证通过。
- 稳定 WIT 比较 1 项、HTTP/filesystem 2 项、版本化 host 11 项、CLI 2 项、serve 1 项通过。
- 11 个相关 crate：**570 passed / 0 failed / 2 existing ignored**，59 个测试目标；
  interpreter-only 标注专项 8 项通过。最终入口选择条件另复跑 CLI 2 项通过。
- Clippy all-features / interpreter-only、主工作区和应用 workspace fmt、diff-check 通过。
- 应用门禁记录 35 次工具/进程操作和 6 次 HTTP 对照，4 次预期 guest trap；全部符合预期。
- 固定同步套件：29 文件，**1118 passed / 0 failed**；固定异步套件：35 文件，
  **259 passed / 55 原有精确争议 / 0 failed**；均无 skipped/deferred，争议集合未扩大。

| 生成产物 | 字节数 | SHA-256 |
|---|---:|---|
| command.wasm | 110759 | `cb857efff2d6db3ccf567f59085361108696aaa4e7ac2acd79de9103fe7b3ce2` |
| http.wasm | 150192 | `59cc34d5a5653b6ec984c4e363ffa573b90e58b200c83a75a3b659f7637f8eba` |
| multi-instance.wasm | 127482 | `dd9c6a8369430e4db8bb3b227565581a497510989b419b5dc698ee89f5952b4f` |

`interop/report.json` 还保存 provider、组合前 command 和误接线产物的 hash，全部源码、
构建与运行命令、退出码、stdout/stderr、imports/exports、wasmd inspect JSON、HTTP
headers/body 均随证据保留。实际路径和工具链身份参与构建，复现应先核对接口和行为，
不同目录重新构建不能不经验证就沿用这里的字节 hash。

归档：[m28-6-windows-x86_64.zip](acceptance/m28-6-windows-x86_64.zip)，415104 字节；
SHA-256：`cb9917427e8dbba1e6f3b23a51e1aa789f7f9eacc65ae8e631cb5e479e27a5ed`。
已重新读取归档并校验全部组件 hash 与 ZIP 完整性。

未提交、未推送、未运行 Actions；下一阶段为 M28.7 安全与性能回归。
