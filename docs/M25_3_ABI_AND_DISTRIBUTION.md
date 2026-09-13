# M25.3：头文件生成、ABI guard 与原生库分发基础

> ABI 仍为 1.1，18 个入口；不改变 M25.2 的执行行为、默认权限或所有权契约。
> 本阶段有“实现/本地验收”和“三平台验收”两种状态，不把 CI 配置当作已运行证据。

## 生成与兼容性基线

新增独立 `wasmd-c-api-tools`，使用锁定的 `syn 2.0.119` 读取 Rust 语法树。
`syn`、`sha2` 只属于开发工具依赖，不加入 C API 运行库依赖图。
源文件为 C API `src/api.rs` 的 Status/CValue 与 `src/ffi.rs` 的 18 个导出、
HostCallback 和版本返回值，公共缓冲区契约/类型别名/固定标签来自 `abi/contract.h.in`。

```powershell
cargo run -p wasmd-c-api-tools --locked -j 1 -- check
cargo run -p wasmd-c-api-tools --locked -j 1 -- generate
cargo run -p wasmd-c-api-tools --locked -j 1 -- inventory
cargo test -p wasmd-c-api-tools --locked -j 1
```

`check` 比较 Rust 推导的规范化类型、状态值、回调和 ABI 版本与独立提交的
`abi/v1.1.txt`，并逐字检查生成头文件（只规范化 CRLF）。`generate` 同样先检查基线，
只生成 `include/wasmd.h`，不自动重新设定 ABI 基线。基线还包含公共契约模板和布局断言，
修改这些内容也需显式审核，不通过更新生成物绕过兼容性检查。
`inventory` 只打印当前推导结果；后续有意扩展必须评审版本与基线差异。

不支持的导出类型、引用、未知泛型、非 C calling convention、可变参数、条件导出属性等
直接报错，不猜测映射。参数使用等价的定宽 C 整数类型，不靠 Rust 参数名决定 C 类型。
这不是通用 Rust-to-C 工具，也不是函数行为、回调生命周期或任意 Rust 宏展开的形式化证明。
静态属性与动态行为测试仍需共同维护。

Rust integration test 与生成的 C11/C++17 static assertions 共同验证：64 位宿主、
CValue size=16/align=8、tag/reserved/bits offsets=0/4/8；Rust 另验证 Status 为 4 字节、
nullable callback 为 8 字节。32 位不在本阶段支持声明内，头文件会拒绝而非悄悄适配。

## 原生动态/静态链接

```powershell
cargo build -p wasmd-c-api --locked -j 1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-c-api-linkage.ps1
```

```sh
cargo build -p wasmd-c-api --locked -j 1
bash scripts/check-c-api-linkage.sh target/debug target/c-api-linkage
```

分别构建解释器和 `--features cranelift` 库。每种库运行 2 个示例 × C11/C++17 ×
动态/静态两种链接，共 8 次进程验证。原生示例选择解释器；Rust C API all-features
测试覆盖两种执行后端。不仅检查返回值，还通过 dumpbin/readelf/otool 检查消费者依赖，
确认“静态”消费者不依赖 wasmd 的 DLL/SO/dylib。静态嵌入不代表静态链接操作系统/CRT。
动态库的 `wasmd_*` 导出集合须与独立基线的 18 个符号一致。

Windows 使用 MSVC x64、`/MD` 和 Rust 报告的系统库依赖；锁定的
`windows_x86_64_msvc 0.52.6` import library 通过限定平台的 Cargo metadata 查找，
复制到构建输出供 SDK 候选包使用，不修改 Cargo registry。不依赖机器专属硬编码缓存路径。
Linux GNU ld 的消费者去掉调试段以减少挂载目录的大型调试链接成本，不剥离待验收共享库的导出。
macOS 门禁显式设置测试进程的 dylib 搜索路径；配置存在不代表已在该平台运行。

## SDK 候选包

先完成同一构建配置的 ABI/native gates，再打包；必须使用新的输出目录：

```powershell
cargo run -p wasmd-c-api-tools --locked -j 1 -- bundle target/debug target/c-api-sdk cranelift
cargo run -p wasmd-c-api-tools --locked -j 1 -- verify-bundle target/c-api-sdk
```

`interpreter|cranelift` 是调用方声明的配置，必须与之前 build 对应。
包含生成头文件、ABI 基线、两个 C 示例、根 LICENSE、使用说明、动态/静态库，
Windows 另含 DLL import library 与 windows-targets import library。
BUILD.txt 记录打包宿主/工具链与声明的 feature；不是二进制来源或编译配置的证明。
流式 SHA-256 生成逐文件清单，验证拒绝损坏、漏列/重复文件、不安全相对名、非普通文件。
输出目录不覆盖；失败的部分候选目录留作诊断。只支持本机构建产物，不推断 cross-target。

这些是 **unsigned development SDK candidates**，没有自动上传/发布。
校验和不能防止清单被一起替换。正式公开发行仍需精确构建的第三方 license/NOTICE、
SBOM、签名与 provenance 审核；根 LICENSE 不能代替依赖许可证集合。
本阶段不把候选目录称为完成发行合规的 release 包。

## CI 与退出状态

`.github/workflows/c-api.yml` 配置 Windows/Ubuntu/macOS × interpreter/Cranelift
六个 job：生成物检查、负例、C ABI tests、两种原生链接、候选包与校验、日志/artifact 上传。
本次没有提交/推送或手动触发该 workflow。完整三平台退出条件须以实际 runner 结果补齐。

Windows 全工作区/双后端规范本地门禁为 `scripts/check-m25-3.ps1`；Linux 容器单独验证
C API/工具/原生消费者，不将其称为 Linux 全工作区或最低 Rust 版本的验收。
最终结果与尚待完成的平台见 [M25.3 验收记录](M25_3_ACCEPTANCE.md)。
