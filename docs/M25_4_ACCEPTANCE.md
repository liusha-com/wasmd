# M25.4 本地验收：Python binding 与语言接入契约

> 日期：2026-09-07。状态：**M25.4 本地范围完成**；下一步 M25.5，父 M25 未完成。
> 用户要求保持不提交、不推送、不运行 GitHub Actions；没有发布 PyPI/NuGet/Go 包。
> M25.3 macOS 验收仍待补，不把本阶段通过称为三平台完成。
> 后续追加：加载失败诊断与真实 spawn/fork 探针见 [M25.4 补强验收](M25_4_FOLLOWUP_ACCEPTANCE.md)。
> 本文保留首轮 26 项测试和原 wheel/归档摘要，不用后续数据覆盖历史记录。

## 交付

- Python 开发包 `wasmd 0.1.0`：Library、Engine、Module、Store、Instance 与数值/错误类型。
  独立于原生运行时版本，通过 ABI major=1/minor>=1 校验；绑定 18 个明确原型。
- 显式可信原生库路径、无默认库搜索/下载；64 位 ctypes 布局检查。
- `with` 确定性释放与幂等 close；线程/进程/Engine 身份检查，禁止复制、pickle、fork 后复用。
  不在 GC finalizer 中删除原生句柄；遗忘 close 会保留资源，见使用契约。
- 数值多返回与原始位模式、纯签名查询、Store-owned 同步 host callback、内存复制/增长。
  回调强根保留至 Store 原生删除成功；Python BaseException 转为链式 TRAP/start LINK，
  创建/释放/执行重入在 Python 层拒绝。
- 离线 wheel 构建/安装、本地 Windows/Unix 门禁、Hello/embedding 示例、Go/.NET 接入设计契约。

本次没有修改 Rust runtime、C API 执行实现、ABI 基线或 Cargo 依赖。
Go/.NET 交付的是具体接入与验收约束，**不是可安装的 SDK 实现**。
详见 [Python README](../bindings/python/README.md) 和 [语言接入契约](M25_4_LANGUAGE_BINDINGS.md)。

## 最终结果

| 项目 | Windows x86_64 | Linux x86_64 |
|---|---|---|
| Python | CPython 3.12.14 / MSVC 1944 | CPython 3.11.2 / GCC 12.2.0 |
| 原生库 | 本轮 Rust 1.85.1 构建，MSVC | M25.3 已验收的 interpreter/Cranelift SO |
| 解释器库 / 解释器后端 | **20 × 26 passed** | **20 × 26 passed** |
| Cranelift 库 / 解释器后端 | **20 × 26 passed** | **20 × 26 passed** |
| Cranelift 库 / Cranelift 后端 | **20 × 26 passed** | **20 × 26 passed** |
| 两个示例 × 三配置 | **6 次通过** | **6 次通过** |

最终两平台共 **120 轮 / 3,120 次 Python 测试执行，0 failure、0 skip**。
这是 26 个测试的重复执行数量，不是 3,120 个不同测试。
每轮额外含 300 次完整 Module/Store/Instance 创建—调用—关闭循环，用于检查句柄释放，
也检查应用异常离开 `with` 时的 Store 与 callback 根释放。

26 个测试覆盖：ABI major/minor、18 原型和 status/布局/回调声明与独立基线核对、
四种数值及 NaN/负零原始位模式、输入范围/错误类型、void 查询无副作用/调用一次、
默认拒绝 host imports 与显式 opt-in/start、重复/超量注册、callback GC 存活与 close 后释放、
失败 close 保留根、BaseException/非法结果转 trap、重入拒绝、memory 越界不部分写与增长清零、
关闭父句柄、跨 Engine/线程拒绝和独立线程调用、进程身份拒绝、复制/pickle 拒绝、
fuel/compile/trap/unsupported、缺失库/无后端回退、UTF-8 导出名及生命周期循环。
进程身份测试模拟 PID 变化，并非真实多进程 fork 压力验收。

Windows 另实际通过：

- `cargo test -p wasmd-c-api` 两种 feature 配置各 **19 项**（17 unit + 1 ABI + 1 corpus）。
- `wasmd-c-api-tools` **6 项**测试与生成头文件/独立 inventory check。
- C API 与工具 all-targets/all-features Clippy `-D warnings`。
- `cargo fmt --all -- --check`、`git diff --check`。
- wheel 离线构建、安装到全新 target 目录、已安装 import 路径断言。
- wheel 内容检查：Python 文件/元数据/完整 Apache-2.0 LICENSE，无 DLL/SO/dylib/PYD。

本轮是新增 Python 边界的针对性回归，没有重跑全工作区/全部 Core 与 Threads 规范。
最近完整 Windows 647 passed / 2 ignored 及双后端规范结果属于
[M25.3 验收](M25_3_ACCEPTANCE.md)，不重复算成本轮完成的测试。

## 环境、包与复现

Windows 最终门禁：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-4.ps1 -PythonExecutable C:\path\to\python.exe
```

需要已安装的 Python/pip/setuptools >= 77；本机 setuptools 为 84.0.0。
脚本使用 `--no-index --no-deps --no-build-isolation`，不会联网获取构建依赖。
Cargo 串行 `--locked -j 1`。输出目录每次新建，不覆盖旧的候选包与日志。
最终目录：`target/m25-4-28181333621749b3a8548e86420b056d`。

本地最终 wheel：`wheels/wasmd-0.1.0-py3-none-any.whl`，SHA-256：
`08dea8fdaf5ec0e129d2267db76d0e94834318f8097cc3ac57c39ae4e0e29150`。
纯 Python wheel 的 `py3-none-any` 不代表其原生库跨架构通用；仍需匹配的 64 位原生库。
未签名、未发布；校验和是完整性记录，不是可信来源证明。

Linux 使用已有 `wasmd-fuzz-tool:latest` 容器；镜像及原生 SO 的 nightly 工具链信息见
M25.3 验收。Linux 本轮没有重编译原生库，不是 Linux Rust MSRV 验收。
仓库只读挂载 `/workspace`，最终日志目录 `target/m25-4-linux-final` 可写挂载 `/results`。
Linux 镜像没有 pip，因此直接复用首轮 Windows 安装得到的纯 Python 目录，而不是声称
Linux pip 安装已经通过。两轮 Windows 安装目录的三个模块文件与最终源码逐个 SHA-256
核对一致，记录在 `installed-source-hashes.log`；最终测试均使用更新后的同一份测试文件。

```sh
bash scripts/check-python-bindings.sh \
  /workspace/target/m25-3-linux/sdk-interpreter/libwasmd_c_api.so \
  /workspace/target/m25-3-linux/sdk-cranelift/libwasmd_c_api.so \
  /workspace/target/m25-4-7b3018c93ca64fb785ac9fd25de63f4f/site \
  /results
```

成功示例在三个配置、两平台上均输出：

```text
wasmd Python: answer=42
wasmd Python: host=42 memory=ok
```

## 持久证据与剩余边界

[本地证据归档](acceptance/m25-4-windows-linux-x86_64.zip) 含 **154 个文件**：
153 份日志/哈希记录，以及一个 Python wheel；不含大型原生库或可执行文件。
归档 SHA-256：`6f71be80b98a527910759e1ec853e45b727ac1d68db7ac02e0b6427416965971`。
Windows 两种 DLL 与 Linux 两种 SO 的实际摘要、源码/安装内容摘要包含在日志中。

尚未实测 macOS、Python 3.10、32 位、free-threaded Python、subinterpreters；
不支持 live unload、异步 callback、Caller memory 或 WASI/Component Python binding。
强制中断线程/解释器关闭/abort/OOM 不在异常隔离保证内。host Python 代码可信且不受 guest fuel 限制。
未运行长期 fuzz/ASan/Miri、跨平台 CI 或 release 调用成本测量，未宣称最终 ABI 冻结。
下一步 **M25.5：ABI 冻结审计、生命周期/长期 fuzz/成本与父阶段最终验收**；
其中需要其他平台或额外工具链的条件仍应单独记录，不以本地通过替代。
