# Fixed WASI WIT contracts

These files derive from the WebAssembly/WASI specification and retain its
[license and attribution](LICENSE.md).

- `0.3.0`: `3ee2a590c766594ae44a54730fc74fc27da5c609`
- `0.3.1`: `59e48bfe3fae9bf2480eb15abd8f55999eb3b395`
- `0.3.2`: `bdadbbb8cadd287cc5014c4b5a0bf76efc60291c`
- `0.3.3`: `b21c0a17b777e13af68e2a34dd4e3b4ec4523b3e`
- Upstream: https://github.com/WebAssembly/WASI

The generator consolidates each package's WIT files in filename order, removing
only repeated package declarations. Attributes and documentation are retained.
`sources.json` records the original per-file SHA-256 identities. Reproduce or
verify with `scripts/generate-wasi-031-contract.py <official-git-checkout> [--check]`.
The default host resolves stable WIT declarations. The opt-in HTTP filter host
also resolves the `http-filter` feature for the 0.3.3 packages.
