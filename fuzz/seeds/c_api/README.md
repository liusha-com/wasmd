# C API seeds

`numeric.txt`, `capacity.txt`, `malformed.txt` and `memory.txt` feed the `c_api` target.
Inputs are arbitrary bytes, not a text format: up to 4096 bytes are submitted for
Core compilation; groups of at most eight bytes become i64 bit patterns. The low
bit selects result capacity 0 or 1 for a fixed identity function. The driver also
checks handle cleanup and double release, using only valid owned buffers.
ABI 1.1 also copies eight bytes near the end of an exported memory, checking
both valid ranges and that failed reads leave caller output unchanged.

`cargo test -p wasmd-c-api --test corpus --locked -j 1` replays these seeds plus
empty input and all byte values. It compiles/runs the same driver as the fuzz
target but does not execute the libFuzzer engine or sanitizers.

On a separately provisioned cargo-fuzz/nightly toolchain, run from the repo root:

```text
cargo +nightly fuzz run c_api fuzz/seeds/c_api -- -max_len=4096
```

Long-running fuzz/sanitizer acceptance is not claimed by the M25.1 local gate.
Do not add dangling pointers or false allocation lengths as fuzz inputs: those
violate the API's caller contract rather than exercising a recoverable error.
