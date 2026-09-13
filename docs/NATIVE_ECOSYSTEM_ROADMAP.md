# Wasmd Wasm-native Ecosystem Roadmap

> Status: planned, non-normative document<br>
> Website: <https://wasmd.com><br>
> Last updated: 2026-08-27

Wasmd defines no private runtime ABI. Runtime capabilities are exposed only through versioned WebAssembly
Core and WASI standards. Product layers separately define Package, Registry, and Orchestration and must not
turn Kubernetes, OCI, or vendor-specific cloud interfaces into runtime ABIs.

## Layer relationships

```text
Wasm Native Orchestration
            |
Wasm Native Registry + Wasm Native Package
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
provenance, SBOMs, and WASI capability requirements. The package format does not directly encode Registry URLs
or Orchestration objects.

## 3. Wasm Native Registry

Define namespaces, immutable versions, tags/digests, push/pull/resolve, authentication/authorization, signatures,
mirrors, caches, federation, quotas, and stable error codes. A Registry may itself compile to a standard WASI
service, but its HTTP/package protocols do not thereby become runtime interfaces.

## 4. Wasm Native Orchestration

Define workloads, revisions, replicas, placement, capability grants, resource budgets, health, retries, updates,
rollback, scaling, and multi-node trust. Schedulers select runtimes through standard WASI capability requirements
without depending on a private runtime wire protocol.

## Standardization process

Each product specification follows `Problem Statement → Draft → Experimental → Release Candidate → Stable`:
first define terminology, non-goals, and threat models, then provide schemas/WIT, test vectors, interoperable
implementations, security review, and migration notes. Standard WASI interfaces use upstream versions directly
as compatibility baselines; do not fork, rename, or duplicate them as Wasmd-private interfaces.
