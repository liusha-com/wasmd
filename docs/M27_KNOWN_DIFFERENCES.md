# M27 已知差异记录

## WAMR 2.4.5 Windows 默认/LLVM-JIT：结果被丢弃的越界 load

2026-09-08，本地 Windows x86_64，固定发行包
`iwasm-2.4.5-x86_64-windows-2022.zip`，包 SHA-256
`180326425f676927b4a6ed6f9db683c2fea9b7cbffe19418af14862481910fb9`；
iwasm.exe SHA-256 `4070d44f00a070e51468407819a11a2320306218f755dcc24604d364b728dced`。

向量 `trap-oob` 定义 memory min=max=1 page，在 `_start` 执行
`i32.const 65535 i32.load drop`，随后才写入成功标记。4-byte load 跨过 65536
字节边界，预期 memory OOB trap，不能输出成功标记。

- Wasmd 1.0.0 工作区、Wasmtime 48.0.1、Wasmer 7.4.0：非零退出，OOB trap。
- WAMR 默认和显式 `--llvm-jit`：exit 0，stdout `OK\n`。
- WAMR `--heap-size=0`：仍 exit 0，stdout `OK\n`。
- WAMR 显式 `--interp`：exit 1，`Exception: out of bounds memory access`。

这将差异限定到当前发行包/执行模式；没有据此断言其他版本或平台行为，也未确认内部
根因。结果被 drop 是复现条件之一，不能仅由表象推断优化器根因或安全影响。
默认完整矩阵保留 43 match / 1 difference；解释器控制矩阵单独保留 44 match。
没有删除向量、修改预期 trap 或将控制实验覆盖默认结果。

复现文件由 `scripts/interop.py` 写入报告目录的 `trap-oob.wasm`；SHA-256：
`7c66dcfa2113078421619b3fc7409116d3f13bfca24923dd1b9d4b1c53810020`。

```text
iwasm trap-oob.wasm
iwasm --llvm-jit trap-oob.wasm
iwasm --interp trap-oob.wasm
```

状态：本地复现、模式差异已记录；尚未联系上游。CI 的默认模式出现差异仍返回非零，
不能视为本项目运行时失败，也不能忽略治理告警。Linux 结果另见 M27 验收，不从此表推断。

### M27.5 最小化及处置

移除全部 WASI imports、输出标记和 `_start` 后，仍可使用 `-f run` 复现：

```wat
(module (memory 1 1)
  (func (export "run") i32.const 65535 i32.load drop))
```

`scripts/reproduce_wamr_oob.py` 生成四个模块，并各执行 default/interp/llvm-jit。
12 次执行中，仅 oob-drop 的 default/llvm-jit 两项出现差异；oob-return、oob-store
均在三个模式正确 trap，inbounds-drop 均成功。脚本整体返回 1，原始命令、输出、输入
hash 保存在独立报告。此控制结果没有确认内部根因。

处置：保留默认失败；在 CI 增加 Windows 默认模式，与 Linux 独立报告；准备
[上游报告草稿](M27_WAMR_REPORT_DRAFT.md)，尚未发送，也没有获得维护者审核或豁免。
