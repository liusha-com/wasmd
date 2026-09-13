# wasmd Python binding (development preview)

Pure-Python, standard-library-only Core embedding over **wasmd C ABI 1.1**.
Package version `0.1.0` is independent of the runtime version and native ABI version.
No native libraries are included or downloaded; no package has been published to PyPI.
Requires 64-bit, GIL-enabled CPython 3.10+ with `ctypes`. Current tested versions/platforms
are recorded in the repository's `docs/M25_4_ACCEPTANCE.md`; macOS, Python 3.10,
free-threaded Python, subinterpreters and live library unloading are not validated.

## Install and run locally

From the repository root, build the native library and install the local Python project
in your chosen virtual environment (build requires setuptools >= 77):

```powershell
cargo build -p wasmd-c-api --locked -j 1
python -m pip install --no-deps --no-build-isolation ./bindings/python
python bindings/python/examples/hello.py D:\code\wasmd\target\debug\wasmd_c_api.dll
python bindings/python/examples/embedding.py D:\code\wasmd\target\debug\wasmd_c_api.dll
```

On Linux use the absolute path to `target/debug/libwasmd_c_api.so`; the unverified
macOS recipe uses `libwasmd_c_api.dylib`. To request Cranelift, build with
`--features cranelift` and pass `--backend cranelift` to either example. An unavailable
backend fails; it is never silently replaced. Windows requires the corresponding
MSVC runtime. Native architecture must match Python. Load only a trusted library.

Expected output:

```text
wasmd Python: answer=42
wasmd Python: host=42 memory=ok
```

The library path is always explicit. The binding does not search PATH/cwd or trust
an environment variable automatically; tests choose to read `WASMD_LIBRARY`.
ABI major must equal 1 and minor must be >= 1. All 18 function prototypes are bound
with exact-width integers, `size_t`, cdecl and a checked 16-byte numeric structure.

## API

```python
from pathlib import Path
from wasmd import Engine, Instance, Library, Module, Store, ValType

library = Library("/absolute/path/libwasmd_c_api.so")
with Engine(library, memory_pages=2, call_depth=64, value_stack=4096) as engine:
    with Module(engine, Path("my-core-module.wasm").read_bytes()) as module:
        with Store(engine, fuel=10000) as store:
            store.define_host("h", "f", [ValType.I64], [ValType.I64], lambda n: (n + 1,))
            with Instance(module, store, linked=True) as instance:
                print(instance.signature("run"))
                print(instance.call("run", 41))  # (42,)
                instance.memory_write("m", 0, b"hello")
                assert instance.memory_read("m", 0, 5) == b"hello"
```

Only `linked=True` enables Store-registered imports. No implicit WASI, environment,
filesystem or network grants; modules are Core binaries, not WAT or components.
`signature()` never runs the guest. `call()` queries the signature then invokes
exactly once, including zero-result functions, and always returns a tuple.
Integer arguments use signed i32/i64 ranges (bool and implicit truncation rejected).
Floating arguments accept Python int/float; f32 is rounded to f32. For exact bits,
pass `Value(ValType.F32, 0x7fc01234)` or `Value(ValType.I32, 0xffffffff)` and use
`call_values()` to obtain immutable `Value` results. `.value` converts to Python
signed int/float; float conversion need not preserve NaN payloads.

Memory APIs copy at most 16 MiB; no pointer/view remains borrowed. Offsets are bytes,
size/grow units are 64 KiB pages, and grow returns the previous page count. Invalid
write ranges do not partially write. The caller must separately synchronize shared
memory; these operations are not application-level transactions.

## Ownership, callbacks and errors

Use `with` (deterministic automatic close on scope exit) or explicitly call `close()`.
Close is idempotent on the owner thread. **There is intentionally no GC finalizer**:
GC may run on the wrong thread. Dropping a wrapper without closing it leaks the
native handle until owner-thread/process teardown; callback Python roots may remain
until process exit. Callback closures that capture their Store also require close.
Do not rely on GC as resource management. Parent references keep Python owners alive;
native children can keep working after Engine/Module close. Store close invalidates
Instance execution, but an Instance can still be closed afterward.

Handles cannot be copied, pickled, passed to a different OS thread, shared across
library instances, or used after fork. Use a dedicated owner thread or multiprocessing
spawn. Separate threads may create their own engines/stores. No async/await or worker
pool migration is provided. Forced thread termination/asynchronous interruption and
interpreter shutdown ordering are outside the recovery guarantee.

Callbacks receive Python numeric arguments and must return a tuple/list of the exact
declared result arity (including `()` for void). Function trampolines and closures
remain strongly rooted until **successful native Store deletion**, including during
start functions and after failed operations. No callbacks may call back into wasmd:
creation, cleanup, memory access and execution are non-reentrant. Reentry is rejected
in Python before it reaches C. No Caller memory or async callbacks are exposed.

Every Python `BaseException` raised inside a callback is caught and translated to
host failure. The outer `WasmdError` has status `TRAP` (`LINK` during start) and chains
the original exception as `__cause__`; no Python exception intentionally crosses the
C boundary. Ordinary native errors become `WasmdError` with `.status` and a copied,
bounded diagnostic; lifecycle/thread misuse becomes `UsageError`; input type/range
errors become `TypeError`/`ValueError`. Rust PANIC/POISONED do not reset the thread.
Abort, OOM, invalid native code, signals and segmentation faults are not recoverable.
This is not a sandbox for Python host callbacks; guest fuel does not bound host work.

## Local validation

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m25-4.ps1 -PythonExecutable C:\path\to\python.exe
```

The gate builds and installs a wheel offline into a fresh target directory, verifies
the installed import location and runs tests/examples against both native feature
configurations. No commit, upload, package publishing or GitHub Actions is performed.

Implementation rationale: Python's [ctypes documentation](https://docs.python.org/3/library/ctypes.html)
describes cdecl loading and the need to retain callback objects while native code
can call them. The additional Store lifetime and owner-thread restrictions come from
wasmd's own C ABI contract, not from a general Python guarantee.
