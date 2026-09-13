# M25.4 追加验收：加载失败与真实进程隔离

> 日期：2026-09-07。继续 M25.4 的本地补强，不进入 M25.5。
> [首轮 M25.4 验收](M25_4_ACCEPTANCE.md) 及其归档保留，本文追加新结果，不覆盖旧证据。
> 未提交、推送、发布包或运行 GitHub Actions；macOS 仍待验收。

## 本轮改动

1. 原生库缺少 `wasmd_v1_abi_version` 或其他必需入口时，给出包含符号名的 `ImportError`，
   不再直接泄漏 ctypes 的 `AttributeError`。版本必须先通过兼容检查才继续绑定其他入口。
2. 启动布局检查补齐 `size_t` 宽度、tag/reserved/bits 的全部偏移及 callback 指针宽度，
   在库加载前拒绝不符合 64 位 ABI 的宿主布局。
3. 增加六项 loader 负例/兼容测试：缺失版本入口、缺失普通入口、不兼容版本的检查顺序、
   兼容 minor 及所有原型、free-threaded 拒绝、布局异常拒绝。使用受控 fake library，
   不调用猜测出的外部地址，也不把这些 mock 用例称为原生执行测试。
4. 增加独立 `process_probe.py`，在真实 spawn 子进程中加载库并执行 `answer=42`。
   Linux 另验证 fork 后的库加载、fuel 更新和 Store 关闭全部被拒绝；fork 时故意持有
   loader mutex，证明子进程在获取继承锁前拒绝。父进程原有实例随后仍可正常调用。
5. Windows/Unix 门禁已接入进程探针，仍只本地运行；探针有超时并清理自己创建的子进程。

公共 API、Python 包预览版本 0.1.0、C ABI 1.1 和 Rust runtime 均未改变。
本轮 wheel 与首轮 wheel 字节不同，以各自摘要区分；没有用未发布包的版本号冒充唯一构建标识。

## 验收范围

本轮每组测试为 **26 项既有测试 + 6 项 loader 测试 = 32 项**。
Windows CPython 3.12.14 和 Linux CPython 3.11.2，均验证以下三组：

| 原生库配置 | 实际执行后端 | 每平台测试轮次 |
|---|---|---|
| interpreter | interpreter | 20 × 32 |
| Cranelift | interpreter | 20 × 32 |
| Cranelift | Cranelift | 20 × 32 |

每平台 60 轮，两平台总计 **120 轮 / 3,840 次测试执行**；不将重复运行计为独立用例。
全部最终轮次通过，无失败或 skip。两个原生示例仍在两平台三组配置全部通过。
每组另运行一次进程探针：两平台各 3 个真实 spawn 子进程；Linux 另有 3 个真实 fork 子进程。
进程探针不计入上表 32 项测试数量，不将单次探针称作长期多进程压力。

Linux 探针实际输出：

```text
spawn: independent child answer=42
fork: inherited handles and library rejected before loader lock
parent: original instance remains usable
```

Windows 输出 spawn 与 parent 两行；没有声称 Windows 测试了 fork。
fork 仍是明确不支持的执行方式，本次验证的是拒绝路径，不是为 fork 后运行 Wasm 增加支持。
free-threaded Python 仍不支持，相关负例是模拟环境检查，不是该解释器的原生验收。

## 构建与复现

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-4.ps1 -PythonExecutable C:\path\to\python.exe
```

Windows 本轮再次离线构建 wheel、安装到新目录并检查导入路径，实际运行两种原生库的
Rust C API 专项（各 19 项）、ABI 工具测试（6 项）、ABI inventory/header check、fmt、diff check。
没有重跑全工作区规范或新增 Rust 内核功能。

Windows 日志与安装目录：`target/m25-4-737c5c3f085c4a2294a4d90c634a7800`。
该目录 `wheels/wasmd-0.1.0-py3-none-any.whl` 的 SHA-256：
`87de8ced43d83a8878509b30c571816c174da5de3fb396e78543dc4f0ecb4491`。

Linux 使用与首轮相同的本地容器和 M25.3 已验收的两种 SO；这次直接复用上面的
**新安装目录**，不是旧源码或旧安装包。三个 Python 模块逐文件核对安装内容与源码哈希，
记录于 `installed-source-hashes.log`。Linux 不重编译原生库，不声称 Linux pip 安装或 Rust MSRV 验收。

```sh
bash scripts/check-python-bindings.sh \
  /workspace/target/m25-3-linux/sdk-interpreter/libwasmd_c_api.so \
  /workspace/target/m25-3-linux/sdk-cranelift/libwasmd_c_api.so \
  /workspace/target/m25-4-737c5c3f085c4a2294a4d90c634a7800/site \
  /results
```

仓库只读挂载 `/workspace`，`target/m25-4-followup-linux` 挂载为可写 `/results`。
环境/原生库来源与剩余能力边界沿用首轮验收；macOS、Python 3.10、长期 fuzz/成本仍待各自验收。

## 持久证据

[追加证据归档](acceptance/m25-4-followup-windows-linux-x86_64.zip) 共 157 个文件：
156 份日志/哈希记录与本轮 Python wheel，不含大型原生库。
归档 SHA-256：`e24be4078abf9e374b5b24389e68e3d7a5e2484981f6523acfb48baf93a6d273`。
首轮 M25.3/M25.4 的 Markdown 和 ZIP 不删除、不覆盖，也未改变它们记录的历史测试数量。
