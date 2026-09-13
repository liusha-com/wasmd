# M27 Known Differences

## WAMR 2.4.5 Windows default/LLVM-JIT: out-of-bounds load with a discarded result

2026-09-08, local Windows x86_64, pinned release package
`iwasm-2.4.5-x86_64-windows-2022.zip`, package SHA-256
`180326425f676927b4a6ed6f9db683c2fea9b7cbffe19418af14862481910fb9`;
iwasm.exe SHA-256 `4070d44f00a070e51468407819a11a2320306218f755dcc24604d364b728dced`.

The `trap-oob` vector defines memory with min=max=1 page and executes
`i32.const 65535 i32.load drop` in `_start` before writing a success marker. The 4-byte load crosses
the 65536-byte boundary, so a memory OOB trap is expected and the success marker must not appear.

- Wasmd 1.0.0 workspace, Wasmtime 48.0.1, Wasmer 7.4.0: nonzero exit, OOB trap.
- WAMR default and explicit `--llvm-jit`: exit 0, stdout `OK\n`.
- WAMR `--heap-size=0`: still exit 0, stdout `OK\n`.
- WAMR explicit `--interp`: exit 1, `Exception: out of bounds memory access`.

This bounds the difference to the current release package/execution modes, without asserting behavior on other
versions/platforms or confirming an internal root cause. Discarding the result is one reproduction condition;
observations alone do not establish an optimizer cause or security impact. The full default matrix remains
43 match / 1 difference; the interpreter control matrix separately retains 44 matches. No vectors were removed,
expected traps changed, or default results overwritten by control experiments.

`scripts/interop.py` writes the reproduction file `trap-oob.wasm` into the report directory. SHA-256:
`7c66dcfa2113078421619b3fc7409116d3f13bfca24923dd1b9d4b1c53810020`.

```text
iwasm trap-oob.wasm
iwasm --llvm-jit trap-oob.wasm
iwasm --interp trap-oob.wasm
```

Status: local reproduction and mode differences recorded; upstream has not been contacted. Default-mode CI
differences still return nonzero. This is not a Wasmd runtime failure, but the governance alert must not be ignored.
See M27 acceptance for separate Linux results; do not infer them from this table.

### M27.5 Minimization and disposition

After removing all WASI imports, output markers, and `_start`, the issue still reproduces with `-f run`:

```wat
(module (memory 1 1)
  (func (export "run") i32.const 65535 i32.load drop))
```

`scripts/reproduce_wamr_oob.py` generates four modules and runs each in default/interp/llvm-jit modes.
Of 12 executions, only default/llvm-jit oob-drop differ. oob-return and oob-store trap correctly in all three
modes; inbounds-drop succeeds in all modes. The script returns 1 overall, preserving raw commands, output,
and input hashes in an independent report. This control result does not confirm the internal root cause.

Disposition: retain the default failure, add Windows default-mode CI with separate Linux reporting, and prepare
an [upstream report draft](M27_WAMR_REPORT_DRAFT.md). It has not been sent, reviewed by maintainers, or exempted.
