# M9：公开 API、CLI 与兼容性稳定

M9 为 Wasmd 增加稳定的 `wasmd` 嵌入 API 和 `wasmd` 命令行入口。公开层只暴露经过验证的 `Module`；未验证的语法树不能直接进入实例化流程。

## 嵌入 API

```rust
use wasmd::{Config, Engine, Linker, Value};

let engine = Engine::new(&Config::new());
let module = engine.compile_text(
    r#"(module
        (func (export "add") (param i32 i32) (result i32)
            local.get 0 local.get 1 i32.add))"#,
)?;
let mut store = engine.new_store();
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
let result = instance.invoke(
    &mut store,
    "add",
    &[Value::from_i32(19), Value::from_i32(23)],
)?;
assert_eq!(result, vec![Value::from_i32(42)]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

公开对象及所有权语义：

- `Engine`、`Module` 和资源 handles 使用共享所有权，可安全跨线程传递；`Engine` 与 `Module` 是 `Send + Sync`。
- `Store` 是每条执行流的可变状态，调用需要 `&mut Store`，因此同一个 Store 不会被并发执行。
- `Func`、`Memory`、`Table`、`Global`、`Tag` 和 `Instance` handles 保持底层资源生命周期；注册到 Linker 或写入表的函数不会因原 Instance handle 释放而失效。
- 宿主函数必须是 `Send + Sync + 'static`；宿主 panic 被捕获并转换为 `Trap::Host`，不会穿过运行时边界展开。
- `CancellationHandle` 可从其他线程调用 `cancel()`；解释器在下一条指令预算检查处返回 `Trap::Cancelled`。再次执行前显式调用 `Store::reset_cancellation()`。

## CLI

```text
wasmd <module.wasm|module.wat> [OPTIONS] [-- PROGRAM_ARGS...]
wasmd validate <module.wasm|module.wat> [--json]
wasmd run [OPTIONS] <module|namespace/package[:version]> [OPTIONS] [-- PROGRAM_ARGS...]
wasmd volume create <NAME> | inspect <NAME> | ls
wasmd inspect <module> [--json]
wasmd login [REGISTRY] [--token-stdin]
wasmd logout [REGISTRY]
wasmd namespace create <NAME> [--description TEXT] [--registry URL]
wasmd namespace inspect <NAME> [--registry URL]
wasmd push <module.wasm> <namespace/package:version> [OPTIONS]
wasmd pull <namespace/package[:version]> [OPTIONS]
wasmd test-spec <core-test-root> [--report PATH] [--json]
```

CLI 默认直接输出 guest stdout/stderr，并自动识别 WASI Preview 1 导入；
`--json` 保留稳定的机器可读 envelope。运行选项包括导出函数及参数、fuel、
wall-clock timeout，以及 memory/table/call/value-stack/GC 资源上限。CLI 在独立的
受控大栈线程中执行 guest，避免复杂合法模块耗尽调用方线程的默认宿主栈。

`run` 也会自动拉取 registry 包并识别 HTTP 组件；`-p [IP:]HOST:GUEST` 发布一个 TCP
处理器，默认监听 `0.0.0.0:8080`。`-v NAME:/path` 自动创建并复用命名卷，也可传
宿主机目录作为源。HTTP 服务默认提供稳定的 `/data` 卷。旧 `serve`、`--listen` 和
`--data` 已移除；完整迁移示例见 [README](../README.md#运行-wasi-http-服务)。
语法参考 [Docker run](https://docs.docker.com/engine/containers/run/)，不提供 Docker 容器网络。

Registry 命令使用 `wasmd.package/v0`。push 默认将 `.wasm` 所在 Git 仓库根目录的
`README.md`（也支持 `readme.md` / `Readme.md`）
作为 manifest 的 `overview` 字段提交，支持 `.git` 文件形式的 worktree；不在 Git 仓库时
查找 artifact 同目录的 README。与命令的当前工作目录无关。`--readme PATH` 可显式指定，
`--no-readme` 跳过发送；找不到 README 时保留服务端已有 Overview。
README 必须是 UTF-8，最多 64 KiB，校验失败时不会上传 artifact。
支持 Overview 的 Registry 会更新包首页文档；历史版本的 manifest 保持不变。

push 计算并上传不可变 SHA-256 blob，随后发布 SemVer manifest；
pull 可按精确版本或最高非 yanked 版本解析，流式落盘并
在提交缓存文件前验证摘要和大小。`pull` 与 `run` 共用 `.wasmd/images` 镜像目录，
重复拉取复用通过校验的缓存；`--force` 强制重新下载，不再接受 `-o` / `--output`。
`login` 通过 `/v1/auth/check` 验证 bearer token，
`--token-stdin` 适用于 CI；环境变量 `WASMD_CONFIG` 可隔离配置目录。
namespace 必须在首次 push 前由 `admin` 或具备 `namespace:create` scope 的 token
显式创建；push 遇到缺失 namespace 时会返回可直接执行的修复命令。

稳定退出码：

| Code | Meaning |
|---:|---|
| 0 | 成功 |
| 2 | CLI 用法错误 |
| 3 | 输入、路径或 I/O 错误 |
| 4 | 文本、解码或验证失败 |
| 5 | 链接或实例化失败 |
| 6 | 执行 trap，包括 fuel/cancellation |
| 7 | 规范测试存在失败 directive |
| 8 | Registry 网络、鉴权、协议或完整性错误 |

JSON 错误输出包含稳定的 `code`、`kind` 和 `message` 字段。诊断文本可随版本改善，自动化应匹配 `code` 或退出码。

`wasmd inspect --json` 额外输出模块实际使用的 `required_features`、编译 Engine 的 `enabled_features`、execution backend metadata 和 `metering_version`。feature 名称使用稳定 kebab-case ID 顺序。非 JSON 模式以可读摘要展示同一组能力信息以及模块资源计数。

自动化必须使用 `--json`、忽略未知字段并按字段名读取数据；人类可读布局与诊断 prose
可在兼容版本中改善。M13 各字段、稳定 ID 和兼容矩阵见
[Engine Compatibility and Upgrade Guide](M13_ENGINE_COMPATIBILITY.md)。

## 可移植缓存

`Module::serialize()` 产生格式版本为 2 的缓存，包含：

- Wasmd crate 版本；
- portable backend 标识，或非 portable backend 的操作系统、架构和平台 family；
- Core feature profile 稳定位图；
- execution backend 稳定 ID 与 backend compatibility version；
- deterministic metering compatibility version；
- 原始 Wasm 长度与 SHA-256 完整性摘要。

格式 v2 使用显式 header 长度，便于安全解析和后续版本扩展。`Engine::deserialize()` 在重新解码和验证 Wasm 前检查全部元数据；feature profile、backend ID/version 或 metering version 不一致都会返回 `ErrorKind::Cache`。缓存不包含、映射或反序列化本机机器码，因此不能绕过 decoder/validator。缓存仍应视为不可信输入，并受当前 Engine 解码限制约束。格式 v1 缓存不会被 v2 加载器静默接受，需要从原始 Wasm 重新生成。

应用必须保留原始 Wasm；cache miss 或 `ErrorKind::Cache` 时应使用同一显式 Engine
配置重新编译并序列化，不能原地修改 cache header。完整 v1→v2 步骤见
[M13 升级指南](M13_ENGINE_COMPATIBILITY.md#portable-cache-v1-to-v2)。

## 兼容性策略

- 自 1.0 起遵循语义版本：主版本承载破坏性公开 API/CLI 机器接口变化，次版本向后兼容地增加能力，补丁版本修复缺陷。
- 标记为 `#[non_exhaustive]` 的错误枚举允许新增类别；调用者必须保留通配分支。
- CLI 的退出码、JSON `code` 和缓存格式版本是显式兼容面；破坏性变化需要新主/次版本或新的缓存格式号。
- `wasmd-types`、`wasmd-binary`、`wasmd-validation` 与 `wasmd-runtime` 是分层实现 crate；嵌入程序应优先依赖顶层 `wasmd` crate。

## 验证

M9 测试覆盖 API 编译/运行、缓存往返与篡改拒绝、Send/Sync 约束、取消/reset、四个 CLI 子命令、直接模块执行、WASI 自动识别、deadline、真实子进程退出码和 JSON schema。M8 的 258 文件、65,294 directives 合规套件继续作为兼容性回归门。
