# M25.4：Python binding 与 Go/.NET 接入契约

> 2026-09-07。Python 开发预览 0.1.0，基于原生 C ABI 1.1；不是 ABI 最终冻结。
> 用户确认：不提交、不推送、不运行 GitHub Actions；M25.3 macOS 验收保留待补，不阻塞本阶段。

## 交付与分层

`bindings/python` 是独立、可离线构建安装的纯 Python 包，无运行时第三方依赖。
`_abi.py` 声明 18 个入口和 cdecl callback，检查 ABI major=1/minor>=1 与数值布局；
`_values.py` 负责复制缓冲区和显式数值转换；公共 API 封装
Library、Engine、Module、Store、Instance、ValType/Value、Status/WasmdError/UsageError。
没有修改 Rust 运行时、C ABI 实现、Cargo 依赖或 ABI inventory。

原生库由调用方提供明确可信路径，不从 PATH/cwd 猜测、不下载、不捆绑到 Python wheel。
同一规范化路径复用常驻库对象；不提供卸载接口，不跨库传递句柄。
Python 模块使用标准库 ctypes；cdecl 和 callback 强引用要求参考
[Python ctypes 官方文档](https://docs.python.org/3/library/ctypes.html)。
ABI 的线程/Store 生命周期要求比 ctypes 的一般规则更严格。

安装、两个完整示例和 API 见 [Python README](../bindings/python/README.md)。
`scripts/check-m25-4.ps1` 离线 wheel 构建/安装到全新目录，从实际安装包导入，
串行构建解释器/Cranelift DLL 后测试；Unix 脚本接受已经验证的两种原生库和安装目录。
没有发布 PyPI 包；包名尚未进行公共索引占用/发布审核。

## 关键语义

- `with` 在正常或异常离开作用域时执行 `close()`；显式 close 在创建线程上幂等。
  不使用 `__del__` 或 weakref finalizer 做原生释放，避免 GC 在错误线程删除资源。
  **丢弃未关闭的 wrapper 不是释放操作**；必须由应用管理确定性作用域。
- 记录创建线程对象和进程，拒绝跨线程、fork 后复用、复制、pickle；独立线程可创建独立对象。
  子对象保留 Python 父引用；Engine/Module 关闭后不影响已有实例执行，Store 关闭后拒绝执行。
- 原生库持有注册 callback 的 Python 强根，直到 Store 原生删除成功才移除。
  失败 close 保留句柄及回调；callback 捕获 Store 形成环也必须 close，不能靠 GC 回收。
- `signature()` 是纯查询；调用先取得类型、校验参数、分配精确结果数组，再执行一次，
  不以零容量调用探测结果数量，避免重复执行 void 函数。
- i32/i64 普通参数按有符号范围校验，不接受 bool 或静默溢出；`Value`/`call_values`
  支持原始位模式。普通 Python float 转换不承诺保留全部 NaN payload。
- host callback 只在显式 `linked=True` 时可用，支持 start、数值多返回与零返回。
  参数复制成 Python 数值，回调返回 tuple/list；先编码验证全部结果，再写输出数组。
- 回调中捕获 Python `BaseException`，返回 host failure，外层抛出链式 `WasmdError`
  （TRAP/start LINK）；原生执行结束即清除临时异常槽。包括创建/关闭在内的重入在 Python 拒绝。
- memory read/write 只复制、每次最多 16 MiB；memory grow 保持原 ABI 预算。
  finite fuel 不限制 Python callback 工作，不增加 WASI/Component/网络/文件隐式权限。

不保证异步强制打断、解释器关闭、OOM/abort 或非法原生代码可恢复。
Python wrapper 的私有属性不是对恶意 Python 宿主的安全边界。

## Go 接入契约（设计交付，不是已发布 Go binding）

Go 的 goroutine 可能在 OS 线程之间调度；因此针对本 ABI 的拟定实现采用一个专属
goroutine，在创建第一个句柄前调用 `runtime.LockOSThread()`，关闭全部句柄后才 Unlock。
其他 goroutine 通过有界消息队列提交操作，不直接拿原始句柄。不得只在每次 C 调用期间
分别 Lock/Unlock。该约束基于 [Go runtime 官方文档](https://pkg.go.dev/runtime#LockOSThread)
与 wasmd thread-affinity 契约，是本项目的接入设计。

- 用生成的 `wasmd.h` 经 cgo/C trampoline 连接；handle/status 为 uint64/uint32，size_t
  使用 C.size_t，不借助 Go int 的默认宽度。启动验证 64 位与 CValue 16/8/0,4,8 布局。
- byte/tag/value slice 只在同步调用期间提供有效且不重叠的缓冲区；native 不保留指针。
  不将 Go 对象地址存入 `uint64_t context`；采用 `runtime/cgo.Handle` 的整数 token，
  由 C trampoline 调回 Go 查表。必须在 Store 成功删除后才删除 token；参考
  [cgo.Handle 官方文档](https://pkg.go.dev/runtime/cgo#Handle)。
- `Close` 请求调度到 owner，成功后置零；native 失败保留状态，不在 Go finalizer 中直接
  调 C ABI。Module/Store 保持 Engine identity，Instance 保持 Store，跨 owner 拒绝。
- callback 的 Go 入口必须在同一同步调用栈 `defer/recover` 转换 panic 为非零状态，
  不允许 panic 穿越 C；禁止 Goexit、阻塞等待自己 owner 队列或再次调用 wasmd。
- native 失败后立即在 owner 线程复制 last-error，再返回包含稳定 status 的 Go error。
  错误值不应保留 C scratch 指针；不擅自 retry 已可能产生副作用的 guest 调用。
- 后续实现必须通过调度迁移拒绝、callback GC/token 生命周期、panic、重复 Close、
  start、数值位模式、内存越界和所有权压力测试，才可声称 Go SDK 已实现。

## .NET 接入契约（设计交付，不是已发布 NuGet binding）

拟定实现使用专用 `Thread` 执行全部 handle 操作，不在 async continuation/线程池上
直接操作句柄。`Dispose` 在 owner 上执行，其他线程通过有界请求队列调度；不得在
callback 中同步等待该队列，避免死锁。不得仅用锁来代替 OS 线程亲和性。

- P/Invoke/cdecl：`uint64_t -> ulong`、`uint32_t -> uint`、`size_t -> nuint`；
  限制 64 位。Value 使用显式或经断言的 sequential layout：size=16、align=8，
  tag/reserved/bits offsets=0/4/8。字符串先转 UTF-8 byte[]，传 byte length，不传 UTF-16 字符数。
- callback delegate 使用 `[UnmanagedFunctionPointer(CallingConvention.Cdecl)]`，
  Store 拥有强根/GCHandle，注册前建立，Store 原生删除成功后释放；仅在注册调用期间
  `GC.KeepAlive` 不足以保证后续 start/call 可回调。依据
  [.NET callback 官方文档](https://learn.microsoft.com/en-us/dotnet/standard/native-interop/marshalling-a-delegate-as-a-callback-method)。
- 普通 `SafeHandle.ReleaseHandle` 的 finalizer 路径不满足 owner-thread 约束；本项目
  不采用“finalizer 直接调用 handle_delete”的模板。采用 owner 调度的 IDisposable
  与确定性关闭，遗失对象仅诊断/入队（owner 已停止时不能假装释放成功）。参考
  [SafeHandle 官方文档](https://learn.microsoft.com/en-us/dotnet/api/system.runtime.interopservices.safehandle)。
- callback 边界捕获可恢复 managed Exception、转非零状态，禁止 managed exception
  穿越原生边界；StackOverflow/进程损坏不是保证可恢复异常。callback 不使用 async void。
- 固定/复制输入和结果数组只覆盖同步调用期间；不跨 await 持有 native scratch 指针。
  非零 status 立即复制 thread-local error，再抛对应异常；释放失败保留 delegate 根。
- 后续 NuGet 实现须实测强制 GC、owner 退出、Dispose 重复/失败、同步回调异常、
  memory bounds、跨库混用与 numeric layout，不将这份设计契约当作实现完成。

## 阶段边界

M25.4 交付首个 Python binding 与 Go/.NET 设计契约，不包含 Go/.NET 可安装包、
WASI/Component C bindings、异步 host callback、32 位或 free-threaded Python 支持。
macOS 沿用 M25.3 待验收；本阶段不静默补记其通过，也不触发 CI。
实际本地测试数量、环境、安装包和日志见 [M25.4 验收](M25_4_ACCEPTANCE.md)。
后续 M25.5 负责 ABI 冻结审计、长期 fuzz/生命周期压力及调用成本；父 M25 仍未完成。
