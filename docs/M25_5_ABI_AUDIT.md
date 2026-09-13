# M25.5：ABI 1.1 冻结审计与兼容政策

> 本轮审计对象：现有 18 个 `wasmd_v1_*` 入口，不新增 guest ABI，不改变 WASI。
> 兼容政策和审计清单已建立；**发布冻结待最终证据签署**，不以文档存在替代验收。

## 兼容政策

- ABI major/minor 独立于 Rust crate、Python 包和运行时发行版本。当前为 `0x00010001`。
  客户端要求 major=1，minor 不低于自己使用的入口版本；不拒绝兼容的更高 minor。
- 保留既有 18 个符号名、cdecl calling convention、参数/返回类型及所有权语义。
  不删除/重新解释既有状态码 0–13、后端 0/1、数值 tag 1–4。新增状态码必须允许客户端
  作为未知非零失败处理；新增能力只通过明确的新入口或显式 opt-in 暴露。
- `wasmd_val_t` 永远保持 16 字节、8 字节对齐、0/4/8 字段偏移；reserved 必须为 0。
  不把 reserved 偷改成句柄/指针，不通过增大既有结构承载 refs/SIMD/Component 值。
  需要新的表示时另定义接口与结构，并保留旧接口。
- 句柄始终为不可解引用的 uint64，0 是空句柄；创建 OS 线程/库加载实例绑定、不复用。
  不把句柄变为地址，不允许用 free 或别的库副本释放，不隐式解除线程约束。
- 默认空 Linker、有限 fuel、原有安全预算保持；新权限必须显式启用。
  解释器/Cranelift 选择不能静默回退。不得把 host 工作声称为 guest fuel 或沙箱所约束。
- 错误文字不是机器可解析协议；稳定的是状态分类与安全契约。调用方初始化输出，错误后
  只读取明确允许的 BUFFER 所需长度，不依赖所有入口都会清零输出。
  多个参数同时违规时不承诺一种全局错误优先级，不擅自重试可能已有 guest 副作用的调用。
- 破坏性修改必须使用新的 ABI major 和符号前缀，并明确迁移路径；不能仅改头文件或
  自动重设 inventory 来“修好”兼容检查。发布前必须审核独立基线差异及行为回归。

## 逐族审计

本轮阅读 `src/api.rs` 与 `src/ffi.rs` 的实现，并对照已有 C/Python 契约与测试。

| 入口（均为 wasmd_v1_ 前缀） | 冻结检查点 | 现有/本轮证据 |
|---|---|---|
| abi_version | 独立 ABI major/minor，查询无 registry 副作用 | AST inventory、Python 兼容/拒绝测试 |
| engine_new / engine_new_limits | 显式后端、收紧预算、无默认 host 权限 | 两配置 C API tests、预算负例 |
| module_compile | Core 输入复制与上限、失败不占句柄槽 | fuzz 非法二进制、1,024 次失败后容量回收测试 |
| store_new / store_set_fuel | 继承 Engine、有限 fuel、0 合法 | 双后端 fuel 与所有权测试 |
| instance_new / instance_new_linked | 同 Engine、默认空 Linker/显式导入分离、start 失败为 LINK | 默认拒绝、callback start、容量在 start 前检查 |
| instance_signature / instance_call | 纯签名查询、类型检查、短结果数组不执行、void 只调用一次 | C/Python 容量与无副作用测试、数值位模式回放 |
| store_define_host | 上限/重名、同步 callback/context 生命周期、BUSY 重入拒绝 | 扩展 fuzz 的成功/失败/坏值/重入四模式 |
| memory_size/read/write/grow | 输出仅复制、不借指针、范围失败不部分写、增长上限 | fuzz 内存末尾范围与增长、Python/C 原生用例 |
| handle_delete | 所有者线程、stale、0/no-op、父对象保留、失败保留回调根 | 多种释放顺序、线程 churn、Python close 失败测试 |
| last_error_code/message | TLS、静态有界诊断、查询不覆盖状态、NUL 长度 | 边界单测、Python 即时拷贝 |

上述分组恰好包含 18 个入口。没有修改运行时或 FFI 执行实现，也没有把 source review
当作内存安全证明。裸指针有效性、disjoint/初始化/容量与 callback 不越界仍是 C 调用方义务。
显式 `unsafe` 仅在 FFI/测试边界，runtime 内核约束不变。

## 工程门禁与证据边界

1. `wasmd-c-api-tools check` 对照独立 `abi/v1.1.txt` 检查源驱动头文件、类型/状态/布局/版本。
   `generate` 不自动重设基线；其 AST 子集检查不是任意 Rust 宏展开或函数行为证明。
2. Windows/Linux C11/C++17 的共享/静态消费者与实际导出集合；Python 原型/布局核对。
   macOS 仍待实测，不自动扩展到所有 64 位平台。
3. `tests/lifecycle.rs`：4 个独立 OS 线程各 128 次回放，覆盖带错误的 host callback 与
   多种释放顺序；另验证反复编译失败不会消耗 256 个句柄槽，释放后容量恢复。
4. `fuzz-c-api.sh`：隔离快照、独立 fuzz workspace lock、真实 libFuzzer + ASan，
   用输入字节选择解释器/Cranelift；只使用有效 owned buffers，不制造悬空地址作为“负例”。
5. `benchmark-c-api.ps1`：真实动态链接 Release C 消费者，完整格子校验与坏报告拒绝。
   ABI version 路径只是 harness 下限参考；不通过相减得出“纯 FFI 成本”。

Sanitizer 是动态发现工具，不是形式化证明；Cranelift 生成的 guest 机器码不因此自动获得
Rust 编译时 ASan instrumentation。两后端按 fuzz 输入选择，不保证固定执行占比。
长期、多 seed、多平台 campaign 应另外保留时长、执行次数、失败/超时/资源限制、corpus 和锁文件。
参考 [cargo-fuzz 指南](https://rust-fuzz.github.io/book/cargo-fuzz/tutorial.html) 与
[LLVM libFuzzer 参数说明](https://llvm.org/docs/LibFuzzer.html)。

## 不在本阶段完成声明中的能力

不承诺任意 C 地址验证、foreign unwind/longjmp、OOM/abort、TLS 析构/运行中库卸载安全；
不新增 async callbacks、Caller memory、Component/WASI C bindings、32 位或 free-threaded Python。
Python 需确定性 close/with；Go/.NET 仍是接入设计，不是已实现 SDK。
签名、SBOM、第三方许可证集与发行 provenance 仍需正式 release 审核。

父 M25 完成前必须补齐 macOS 与约定的长周期证据；本轮本地实测与尚待完成项见
[M25.5 验收记录](M25_5_ACCEPTANCE.md)。
