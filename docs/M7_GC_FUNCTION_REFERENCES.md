# M7 Recursive Types, Function References, and GC Design

M7 integrates Core 3.0 composite types and GC references throughout Wasmd decoding, validation, and execution while preserving validation before execution, no `unsafe`, and explicit limits for all resources.

## Type representation and validation

- `Module::types` is a unified flat type index space containing `SubType` entries with `final_type`, direct `supertypes`, and `CompositeType`; `RecursiveTypeGroup` preserves original rec group boundaries.
- `CompositeType` covers functions, structs, and arrays; fields support ordinary values, i8/i16 packed storage, and mutability.
- The validator computes nominal supertype closure. Function parameters are contravariant and results covariant; structs support width subtyping, immutable fields are covariant, and mutable fields are invariant.
- Concrete references are supported across locals, globals, tables, elements, function signatures, and control stacks. `ref.func` produces a concrete function reference; `call_ref` and `return_call_ref` statically require the corresponding concrete heap type.

## Instructions and object model

- Implements `ref.eq`, `ref.as_non_null`, null branches, `ref.test`, `ref.cast`, cast branches, and any/extern conversions.
- Structs support explicit/default construction, ordinary and signed/unsigned packed gets, and mutable sets.
- Arrays support explicit/default/fixed/data/elem construction and get/set/len/fill/copy/data/elem initialization.
- i31 stores the low 31 bits; `i31.get_s` sign-extends bit 30, while `i31.get_u` zero-extends.
- GC construction and `ref.i31` are available in Core extended constant expressions, so globals and element initializers share object semantics with function bodies.

## Tracing GC and resource policies

Store uses a weak object registry, while GC object fields use ordinary `Value` references. Collection first counts incoming edges within the object graph, identifies external strong references as roots, traces reachable objects, and clears fields in unreachable cycles to break reference cycles.

Execution stacks, locals, globals, tables, exception payloads, and host-held `Value::GcRef` values therefore naturally act as roots without unsafe pointers or hidden thread state. `RuntimeConfig::max_gc_objects` limits simultaneously live objects. Reaching the limit triggers collection; if no space is recovered, allocation returns `GcHeapExhausted`.

Subsequent work in [M22.1](M22_GC_PERFORMANCE_AND_LATENCY.md) added pre-allocation byte/object admission, a default 256 MiB
`max_gc_bytes`, lifetime allocation accounting, and `Store::gc_stats()`. Bytes measure logical runtime storage rather than process RSS.
Store clones share allocation accounting but retain separate tracing registries. Subsequent work in
[M22.3](M22_BOUNDED_GC_STEPS.md) added bounded candidate batches and resumable enumeration; explicit release may still perform unbounded work.
Generational collection, incremental marking across steps, and write barriers are not implemented. Collection of every cross-registry or opaque reference cycle is not claimed.

## Verification boundaries

Current Rust tests cover type/instruction encoding, positive/negative subtyping, typed call_ref, cast/test, struct/array/i31, packed fields, GC extended constant expressions, and self-cycle collection. The full official Core 3.0 GC/function-references `.wast` matrix depends on the M8 text frontend and WAST harness and must run without skipped cases.
