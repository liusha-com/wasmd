# Wasmd Wasm-native Ecosystem Roadmap

> Status: planned, non-normative document<br>
> Website: <https://wasmd.com><br>
> Last updated: 2026-08-27

Wasmd defines no private runtime ABI. Runtime capabilities are exposed only through versioned WebAssembly
Core and WASI standards. Project deployment uses local artifacts and public GitHub Releases.

## Layer relationships

```text
Wasm Native Orchestration
            |
Local Wasm artifacts or GitHub Release assets
            |
  Standard WASI capabilities / wasi:http
            |
        WebAssembly Core
```

## 1. WASI compatibility roadmap

- Preserve capability-based WASI Preview 1 command compatibility.
- Implement the Component Model, Canonical ABI, and versioned WIT linking.
- Use standard `wasi:http/incoming-handler` for server workloads.
- Negotiate filesystem, io, clocks, random, sockets, and other capabilities by standard WASI package/version.
- Fuel, deadlines, memory, stacks, and instance pools are Wasmd configuration, not guest ABIs.
- Private experiments must not masquerade as standard WASI through unnamed imports.

## 2. Wasm Native Package

Define manifests, modules/components, resources, entry points, dependencies, lockfiles, digests, signatures,
provenance, SBOMs, and WASI capability requirements.

## 3. Artifact distribution

Publish open-source Wasm binaries as tagged GitHub Release assets. Copy private binaries
to the deployment host. A service in `wasmd.yaml` selects either source and can pin its SHA-256.

## 4. Wasm Native Orchestration

Single-host projects use `wasmd compose up` and `wasmd compose down`. Individual instances can be stopped
with `wasmd stop` and removed with `wasmd rm`. Future work includes revisions, replicas, placement, health, retries, updates,
rollback, scaling, and multi-node trust. Schedulers select runtimes through standard WASI capability requirements
without depending on a private runtime wire protocol.

## Standardization process

Each product specification follows `Problem Statement → Draft → Experimental → Release Candidate → Stable`:
first define terminology, non-goals, and threat models, then provide schemas/WIT, test vectors, interoperable
implementations, security review, and migration notes. Standard WASI interfaces use upstream versions directly
as compatibility baselines; do not fork, rename, or duplicate them as Wasmd-private interfaces.
