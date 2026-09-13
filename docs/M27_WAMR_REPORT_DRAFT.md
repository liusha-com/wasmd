# Draft — Windows WAMR 2.4.5 discarded out-of-bounds load does not trap in default/LLVM JIT

Unsent draft for review. No upstream issue number or maintainer response exists.

## Environment

Windows x86_64; official `iwasm-2.4.5-x86_64-windows-2022.zip`.
Archive SHA-256: `180326425f676927b4a6ed6f9db683c2fea9b7cbffe19418af14862481910fb9`.
Executable SHA-256: `4070d44f00a070e51468407819a11a2320306218f755dcc24604d364b728dced`.

## Minimal input

```wat
(module (memory 1 1)
  (func (export "run") i32.const 65535 i32.load drop))
```

Compile to `oob-drop.wasm`, then run:

```text
iwasm -f run oob-drop.wasm
iwasm --llvm-jit -f run oob-drop.wasm
iwasm --interp -f run oob-drop.wasm
```

Expected: all modes trap. The four-byte load starts at 65535 in a 65536-byte memory.
Observed: default and LLVM JIT exit 0; interpreter exits 1 with an out-of-bounds memory exception.
No WASI imports, host output, or memory growth are involved in this minimized module.

## Controls

| Function body | Signature | default | interp | llvm-jit |
| --- | --- | --- | --- | --- |
| `i32.const 65535 i32.load drop` | no result | exit 0 | OOB trap | exit 0 |
| `i32.const 65535 i32.load` | result i32 | OOB trap | OOB trap | OOB trap |
| `i32.const 65532 i32.load drop` | no result | exit 0 | exit 0 | exit 0 |
| `i32.const 65535 i32.const 42 i32.store` | no result | OOB trap | OOB trap | OOB trap |

`scripts/reproduce_wamr_oob.py` generates all inputs and records commands, hashes, stdout,
stderr, and exit codes. The original WASI success-marker vector also reproduced this difference;
Linux default mode matched the expected trap for that original vector. The minimized controls
above were run on Windows only. Internal cause, security impact, other versions and other
platforms have not been established.
