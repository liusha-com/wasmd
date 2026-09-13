# M28.4: Annotations and Linking Semantics

This phase completes preservation, explicit selection, and WIT world binding for `implements` / `external-id`.
It uses M28.1's pinned official-source identities; the WASI host remains 0.3.0.

## Rules and implementation

The [Explainer](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/Explainer.md)
and [WIT](https://github.com/WebAssembly/component-model/blob/d98a0c4553fba25d707810777a589bf17a068db6/design/mvp/WIT.md)
at Component Model revision `d98a0c4553fba25d707810777a589bf17a068db6` specify that `implements` identifies
the canonical interface implemented by a plain-name instance, while `external-id` is opaque Unicode metadata.
Annotations do not change structural component type compatibility. Different external items may share an
external-id, but selection by ID must not silently choose one.

- `Component::select_import_by_external_id` / `select_export_by_external_id` search only the corresponding
  direction of the current component, matching the full string exactly. Missing/duplicate matches return Link
  errors. Empty strings are valid explicit IDs. No URL decoding, nested search, name/implements fallback, or network/file access occurs.
- Linker still binds explicitly by actual external name. Callers apply their own authorization policy, then
  register host instances/functions with the selected `name.name`. Annotations invoke no callbacks, instantiate nothing, and grant no capabilities.
- WIT world binding prefers exact external names, then unique implements matches. This fixes `.find` silently
  choosing the first of multiple instances. Ambiguity, repeated selection of one item, and leftover undeclared
  imports are errors. Exports follow the same rules.
- `ComponentWorldBindingItem.component_name` records the selected actual external name; existing `name` retains
  the WIT world item name. CLI bind JSON emits both for review and subsequent explicit binding.
- WIT types, functions, resource constructors/methods, and world imports/exports now retain external-id.
  Component inspect emits implements, external_id, and version_suffix; WIT inspect emits corresponding
  external_id fields. JSON uses standard escaping for quotes, newlines, and control characters.
- Portable caches still preserve original component bytes and validate on restore; no separate annotation cache format is added.

New public struct fields require downstream Rust struct literals to supply them: `WitTypeDefinition`,
`WitFunction`, and `WitWorldItem` add `external_id: Option<String>`; `ComponentWorldBindingItem` adds
`component_name: String`. JSON consumers should accept additional fields. Cargo.lock, MSRV, and release versions are unchanged.

The WIT world binder retains its existing scope: external kinds, names, and bare function signatures. It does
not fully validate interface members/resource schemas. Component validation handles structural typing of static
nested components. Successful annotation matching is not full WIT conformance; versioned hosts belong to M28.5.

## Targeted matrix

| Layer | Verification |
|---|---|
| Named host instances | Two instances with identical implements but different names/IDs increment by 10/100 independently across repeated calls; both backends, original/cache |
| Nested guest instances | Instantiate one nested component twice with independent Core globals; annotated consumer forwards outputs 1,2,1; both backends, original/cache |
| Type rejection | Annotations cannot validate a nested consumer requiring string against a producer providing u32 |
| World binding | import/export implements ambiguity, unique fallback, exact-name priority, duplicate selection, leftover undeclared imports; cache-consistent results |
| Explicit IDs | Unicode/URL literals, empty/duplicate IDs, wrong direction, nested scopes; registering only ID/implements cannot satisfy actual-name imports |
| Invalid inputs | implements on functions, noncanonical values, canonical-name external items, duplicate attributes, invalid export annotations, raw invalid UTF-8 |
| WIT | Preserved world/type/function/resource-method annotations; duplicate IDs across items valid, duplicate attributes on one item invalid |
| CLI | Complete component/WIT inspect fields, correct control-character escaping, actual component names from bind |

See [8 runtime tests](../crates/wasmd/tests/component_annotations.rs),
[2 WIT tests](../crates/wasmd-wit/tests/annotations.rs), and
[2 CLI tests](../crates/wasmd-cli/tests/annotations.rs).

## Reproduction and acceptance

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-4.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

Gates run serially with `--locked -j 1`: official identity, targeted tests, 11-crate all-features regressions,
interpreter-only tests, strict Clippy, fmt/diff, and pinned Component sync/async suites.

Local Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7 results:

| Gate | Result |
|---|---|
| Official source identity | 3 checker self-tests, 12 objects, two clean checkouts passed |
| New targeted tests | 8 runtime, 2 WIT, 2 CLI passed; stateful execution cases traverse interpreter / Cranelift |
| 11-crate all-features regressions | 553 passed, 0 failed, 2 ignored, 57 targets, including targeted/doc-tests |
| interpreter-only | 8 runtime tests passed |
| Strict Clippy | all-features (including WIT tests) and interpreter-only passed |
| fmt / diff check | Passed |
| Component sync | 29 files, 1118 passed, 0 failed/disputed/deferred/skipped |
| Component async | 35 files, 259 passed, 55 existing exact disputes, 0 failed/deferred/skipped |

The two ignored tests remain existing manual release-cost tests. The 55 disputes retain M17's fixed file
identities and exact locations, without new skips or expanded exemptions. Full Core, Linux/macOS, and application
interoperability follow later; these local results do not establish WASI 0.3.1 support.

The first gate stopped at Clippy after related regressions passed. One struct initialization order, one
documentation backtick, and one format expression were corrected. Targeted tests passed again, followed by
all remaining gates. These fixes do not change runtime behavior; the original 553-test logs are retained without double counting.

Raw output: `target/m28-4-711f4afb36c04ce4a1729bc789bc09c6`.
[Log archive](acceptance/m28-4-windows-x86_64.zip), SHA-256:
`eba13228736d60c14f9bca292a63c32c42ac50c9a9fdd6889ddbdb0def8947fa`.
Includes environment, identity/test logs, initial Clippy failure, continuation script, final checks, component
reports, upgrade inventory, and source hashes; excludes builds. PowerShell may wrap normal stderr as
NativeCommandError; actual process exit codes govern.

M28.4 local acceptance is complete. Next: M28.5 versioned WASI integration.
No commits, pushes, or GitHub Actions runs occurred; host versions and default permissions retain their existing settings.
