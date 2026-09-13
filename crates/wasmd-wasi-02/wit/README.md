# Fixed WASI WIT contracts

These files derive from the WebAssembly/WASI specification and retain its
[license and attribution](LICENSE.md).

- `0.3.0`: `3ee2a590c766594ae44a54730fc74fc27da5c609`
- `0.3.1`: `59e48bfe3fae9bf2480eb15abd8f55999eb3b395`
- Upstream: https://github.com/WebAssembly/WASI

The generator consolidates each package's WIT files in filename order, removing
only repeated package declarations. Attributes and documentation are retained.
`sources.json` records the original per-file SHA-256 identities. Reproduce or
verify with `scripts/generate-wasi-031-contract.py <official-git-checkout> [--check]`.
The host parses these sources with stable features only; unstable declarations
in a source file do not become enabled host interfaces.
