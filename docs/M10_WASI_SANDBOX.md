# M10：WASI 与安全沙箱

M10 为 Wasmd 增加 capability-oriented 的 WASI Snapshot Preview 1 宿主层。WASI 不会被 `Engine` 自动启用：嵌入方必须创建 `WasiCtx` 并显式调用 `add_wasi_to_linker`，CLI 也只有在传入 `--wasi` 或某个 WASI capability 参数时才链接它。

## 默认安全边界

`WasiCtx::builder()` 从空权限集开始：不继承宿主参数、环境变量、目录、标准输入或网络。参数通过 `arg`，环境通过 `env`，目录通过 `preopened_dir` 逐项授予。嵌入方可用 `preopened_dir_read_only` 建立只读挂载，或用 `preopened_dir_with_permissions` 和 `WasiDirPerms`/`WasiFilePerms` 分别限制目录操作与文件继承权限。`inherit_args` 和 `inherit_env` 是有意显式命名的高权限操作。Preview 1 的四个 `sock_*` ABI 始终可链接，但只有嵌入方通过 `preopened_tcp_listener`/`preopened_tcp_stream` 注入宿主已创建的 descriptor 后才具备网络能力；运行时不提供 ambient socket 创建、bind 或 connect。

预打开目录保存已打开的 `cap_std::fs::Dir` capability handle，而不是稍后重新解析的宿主绝对路径。所有 guest path 必须是非空相对路径，只允许 normal components；绝对路径、`.`、`..` 和平台前缀均被拒绝。打开、创建、元数据、重命名和删除始终相对此 handle 执行，因此目录穿越、根外符号链接以及宿主路径被换名后的替换目录都不能重定向既有 capability。

## Preview 1 接口

当前注册的 `wasi_snapshot_preview1` 调用包括：

- `args_get`、`args_sizes_get`、`environ_get`、`environ_sizes_get`；
- `clock_res_get`、`clock_time_get`、`random_get`；
- `fd_read`、`fd_write`、`fd_pread`、`fd_pwrite`、`fd_close`、`fd_renumber`、`fd_seek`、`fd_tell`、`fd_sync`、`fd_datasync`、`fd_advise`、`fd_allocate`；
- `fd_fdstat_get`、`fd_fdstat_set_flags`、`fd_fdstat_set_rights`、`fd_filestat_get`、`fd_filestat_set_size`、`fd_filestat_set_times`、`fd_readdir`、`fd_prestat_get`、`fd_prestat_dir_name`；
- descriptor 权限只允许单向减少；所有已支持的 fd/path 操作校验对应 Preview 1 rights，并以 `ENOTCAPABLE` 拒绝越权；
- `path_open`、`path_create_directory`、`path_remove_directory`、`path_unlink_file`、`path_rename`、`path_link`、`path_symlink`、`path_readlink`、`path_filestat_get`、`path_filestat_set_times`；
- `poll_oneoff`、`sched_yield`、`proc_exit`、`proc_raise`。

stdout/stderr 保存在 `WasiCtx` 中，由嵌入方读取；`proc_exit` 映射为 `Trap::ProcessExit`。`proc_raise` 对忽略类信号返回成功，对终止/停止类信号映射为 `Trap::ProcessSignal`，不会向宿主进程发送原生信号。`poll_oneoff` 支持 realtime/monotonic clock、regular-file/标准流 readiness、混合订阅和每订阅错误事件；它是有界同步等待，不是异步 reactor。

确定性模式固定 wall clock，并使用种子化伪随机流，便于测试重放。默认模式的随机字节来自操作系统 CSPRNG。确定性随机不可用于密钥、令牌或其他安全用途。

## 预算、截止与取消

`WasiLimits` 默认限制同时打开的描述符为 128、单次 I/O 为 16 MiB、guest path 为 4 KiB、保留审计事件为 4096，并将单次 `poll_oneoff` 阻塞限制为 60 秒。Core runtime 继续限制解码大小、调用深度、value stack、memory pages、table elements 和 GC objects；Store fuel 提供确定的指令预算。

每个 `Engine` 持有共享的单调 epoch。调用方通过 `Store::set_epoch_deadline` 设置绝对截止值，并从计时线程调用 `Engine::increment_epoch`；解释器在下一条指令边界返回 `Trap::EpochDeadlineReached`。`CancellationHandle` 同样在线程安全标志被观察后返回 `Trap::Cancelled`。这两种机制都是协作式中断，不终止宿主线程。

## 威胁模型与审计

不可信资产包括 Wasm 二进制、线性内存中的全部指针/长度、参数、环境值和 guest path。可信计算基包括 Wasmd、Rust 标准库/操作系统接口、嵌入方配置，以及预打开目录的宿主侧所有者。Wasm 不能直接获得原生指针；Caller 只暴露经过边界检查的 memory handle。

主要防护如下：

- 所有 guest pointer、长度、iovec 和整数运算都经过范围/溢出检查，错误转换为 WASI errno；宿主 panic 仍由 runtime 边界捕获为 trap。
- preopen 和子目录以已打开的 `cap_std::fs::Dir` capability handle 保存；文件打开、元数据和目录变更不再重新解析宿主绝对路径，宿主换名不能把既有 guest capability 重定向到替换目录。
- 路径采用 deny-by-default capability 解析；逃逸路径、根外符号链接与未预打开 fd 被拒绝。
- 环境、参数、文件系统和网络均不隐式继承；CLI 的每项授权在命令行上可见。
- 资源上限、fuel、epoch 与取消降低内存、描述符、I/O 和 CPU 拒绝服务风险。
- 审计事件只记录稳定操作名、guest-visible path 和 errno，不记录文件内容、随机字节、环境值或宿主绝对路径；达到上限后不再增长。

本阶段的逃逸/模糊审计回归覆盖目录 `..`、越界线性内存、超长路径、空 socket capability、socket rights、资源 errno、确定性 clock/random、stdio 与 `proc_exit`。实现全程 `forbid(unsafe_code)`。仍需由部署方限制预打开目录及 socket 权限，并为不可信租户设置 fuel 或 epoch deadline；无限预算是嵌入 API 的显式策略选择。

## 使用

```rust
use std::sync::Arc;
use wasmd::{Engine, Linker, WasiCtx, add_wasi_to_linker};

let engine = Engine::default();
let mut linker = Linker::new();
let wasi = Arc::new(
    WasiCtx::builder()
        .arg("app")
        .env("MODE", "batch")
        .preopened_dir_read_only("./data", "/data")
        .build()?,
);
add_wasi_to_linker(&mut linker, &wasi);
# Ok::<(), Box<dyn std::error::Error>>(())
```

CLI 示例：

```powershell
cargo run -p wasmd-cli -- run app.wasm --wasi --wasi-arg app --env MODE=batch --dir /data=./data --fuel 1000000
cargo run -p wasmd-cli -- run app.wasm --wasi --deterministic 7:123456
```

Preview 2 与 Component Model 不在 Preview 1 兼容层中模拟，将作为独立子项目推进。

M14 的完整 ABI inventory、descriptor rights 模型、目录 handle 加固计划和当前
TOCTOU 已知边界见 [M14 WASI Preview 1](M14_WASI_PREVIEW1.md)。

## 验收结果

M10 完成时的锁定验收结果：

- `cargo fmt --all -- --check`：通过；
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`：通过；
- `cargo test --workspace --all-features --locked`：100 个测试通过，0 失败；
- Core 3.0 基线 `fc209c5ed8afc4dfeb9252024d217da3376c7a6f`：258 个 `.wast` 文件、65,294 条 directives 通过，0 失败、0 跳过；报告输出到 `target/m10-core-conformance.md`。
