# M28.8 complete stable world link contracts

`command-contract.wasm` and `service-contract.wasm` exercise the complete stable
imports of `wasi:cli/command@0.3.1` and `wasi:http/service@0.3.1`. The integration
test only instantiates them: their dummy guest bodies are not application evidence.
Real application execution is covered by the M28.6 Rust fixtures.

Inputs are the M28.6 WIT directories populated from WASI revision
`59e48bfe3fae9bf2480eb15abd8f55999eb3b395` by `scripts/interop_031.py`.
Use the pinned `wasm-tools 1.259.0` binary from that phase:

```powershell
wasm-tools component embed examples/interop/m28-6/command/wit --world wasi:cli/command@0.3.1 --dummy -o target/command-core.wasm
wasm-tools component new target/command-core.wasm -o examples/interop/m28-8/command-contract.wasm
wasm-tools component embed examples/interop/m28-6/http/wit --world wasi:http/service@0.3.1 --dummy -o target/service-core.wasm
wasm-tools component new target/service-core.wasm -o examples/interop/m28-8/service-contract.wasm
cargo test -p wasmd-wasi-03 --test world_contracts_031 --locked -j 1
```

The source license is retained in `../m28-6/WASI-LICENSE.md`.
The final acceptance archive records fixture hashes and tool/source identities.
