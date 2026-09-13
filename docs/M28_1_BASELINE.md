# M28.1: WASI 0.3.1 Baseline and Gap Gates

Date: 2026-09-07. Related: [complete M28 plan](M28_WASI_031.md). This phase changes no production execution
paths, host versions, dependencies, or Rust MSRV and does not claim WASI 0.3.1 support.

## Established baseline

The [machine-readable upgrade inventory](../spec/wasi-031-upgrade.json) is separate from existing
`wasi-03-inventory.json`: the latter still describes the running 0.3.0 host; the former describes only the target awaiting acceptance.

- WASI: `59e48bfe3fae9bf2480eb15abd8f55999eb3b395` (v0.3.1). Pins six WIT Git trees for cli/clocks/filesystem/
  http/random/sockets and the official feature-adoption blob, including dependency lockfiles.
- Component Model: `d98a0c4553fba25d707810777a589bf17a068db6`. Reuses the existing checkout and pins Explainer/
  Binary/CanonicalABI text and the test tree. Future changes require auditing, without automatically following the remote.
- Identity uses Git object IDs (SHA-1), not additional SHA-256 security signatures. Fixed revisions/trees enable
  reproduction tracking but do not replace source authentication, full semantic comparison, or release supply-chain review.

The [read-only checker](../scripts/check-wasi-031-baseline.py) validates schema, versions, cumulative features,
scope, exact revision/path inventory, Git object identities, and clean worktrees, rejecting tracked/staged/untracked
changes. It uses normal Git worktree checks, without promising detection of malicious Git configuration, hidden
assume-unchanged modifications, or compromised hosts. It never fetches/resets/cleans sources or runs upstream scripts.

Checker self-tests cover a valid inventory, 9 corrupt inventories, and 4 simulated rejection paths: wrong
revision, tracked dirtiness, untracked dirtiness, and object-identity mismatch. Simulated rejection tests are not additional real platform tests.

## Capability probes and gaps

[Rust probes](../crates/wasmd-wasi-03/tests/upgrade_031.rs) check five areas:

| Probe | Verified scope | What it does not establish |
|---|---|---|
| Separate upgrade inventory and host claims | Target 0.3.1, running host still 0.3.0, no automatic claim upgrade | Complete item-by-item WASI inventory audit |
| WIT map metadata | Map types enter the existing public WIT arena | Validation of every valid/invalid key type |
| Component host map passthrough | Duplicate-key entries survive round trips | Core memory / canon lift/lower execution |
| Two annotated named instances | Preserved implements/external-id metadata, independent explicit bindings, empty Linker rejection | Automatic external-id resolution or all nested/resource/cache paths |
| Command discovery version boundary | 0.3.0 recognized, 0.3.1 not yet recognized | Permanent rejection of 0.3.1; this records a gap |

M28.5 must deliberately replace the negative 0.3.1 discovery assertion with positive end-to-end tests and
update host-declaration tests. Passing current baseline tests cannot close M28.

## Explicit next-phase work

1. M28.2: audit Map key rules, aliases, and invalid binary/WIT inputs. Enabling every outer-parser feature does
   not establish Wasmd support for every Component Model proposal.
2. M28.3: `store_map` / `load_map`, recursive value validation, and async resource transfer already exist. Add
   runnable evidence for memory ranges, length multiplication/address addition, alignment, pre-allocation budgets,
   empty/nested/duplicate keys, memory64, and failure cleanup. Source existence alone does not complete these items.
3. M28.4: implements matching in `external_name_matches` cannot replace multi-instance world-binding/cache
   policy audits. external-id is metadata for explicit host selection, not automatic URL fetching or permission grants.
4. M28.5: host registration and command discovery still hardcode 0.3.0. Structurally compare stable WIT before
   integration; clocks/timezone in the checkout is still `@unstable`, not a required stable interface.

## Reproduction

Prepare independent clean checkouts at fixed revisions first. This round uses `target/wasi-0.3.1-m28` for WASI
and existing `target/component-model-d98a0c4` for the Component Model, then runs:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-m28-1.ps1 `
  -PythonExecutable C:\path\to\python.exe `
  -WasiSpecRoot D:\code\wasmd\target\wasi-0.3.1-m28 `
  -ComponentSpecRoot D:\code\wasmd\target\component-model-d98a0c4
```

`Bypass` applies only to the new PowerShell process, without changing system execution policy. The Python
checker uses only the standard library. Each gate writes a new GUID directory; Cargo uses `--locked -j 1`
for five Rust probes, five related crates, strict Clippy, fmt, and diff checks. This phase does not claim new
full Core/Component/WASI or dual-backend/platform acceptance runs; complete matrices follow in final acceptance.

## This round's acceptance

M28.1 local baseline gates are complete on Windows x86_64 / Rust 1.85.1 / LLVM 19.1.7.

| Item | Result |
|---|---|
| Inventory checker self-tests | 3 tests passed, including 9 inventory negatives and 4 simulated source-state negatives |
| Official WASI / Component Model source identity | Fixed revisions, 11 object identities, and clean worktrees passed |
| Rust baseline probes | 5 passed / 0 failed / 0 ignored |
| Five related crate regressions | 61 passed / 0 failed / 0 ignored, 13 targets (including the 5 probes rerun) |
| Strict Clippy, fmt, diff check | Passed |

Raw output: `target/m28-1-871caa3c6b92415da2f33d374cc6e0bc`.
[Logs and inventory archive](acceptance/m28-1-windows-x86_64.zip): 10 files, SHA-256
`78e97fe6f1a493592f0830297f22439ceca349c8da43cd9dcecbb910d1d20c6f`.
Contains environment/gate logs, upgrade inventory, and related source hashes, excluding binaries and full upstream checkouts.

Windows execution policy blocked the first launch before tests started. A new PowerShell process with Bypass
then passed without system-policy changes. PowerShell `NativeCommandError` wrappers in logs come from normal
Cargo/unittest stderr; gates use actual exit codes, so wrapper text is not a compilation/test failure.

Production Rust code, Cargo dependencies, and the existing 0.3.0 inventory were unchanged. Next: **M28.2**.
Parent M28 and outstanding M25.5 acceptance remain incomplete. No commits, pushes, or GitHub Actions runs occurred.
