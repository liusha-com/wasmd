# M4 Proposal Runtime Design

M4 adds bulk memory, multi-value, and first-generation reference types to the MVP reference interpreter. Execution still accepts only `ValidatedModule`.

## Modules and lifecycle

`DataMode` distinguishes active and passive data segments; `ElementMode` distinguishes active, passive, and declarative element segments. During instantiation, active segments are invalidated immediately after bounds checking and copying. Passive segments remain available for `memory.init`/`table.init` or their corresponding drop instructions; declarative element segments are not stored at runtime. DataCount must match the data section and is required when data-index instructions are present.

## Multi-value and references

Type-index blocks use full function types, allowing block/loop/if to consume parameters and produce multiple results. Typed select explicitly carries a single value type. `Value` adds `FuncRef` and `ExternRef`; `ExternReference` wraps thread-safe host objects, compares by identity, and exposes concrete types through `downcast_ref`.

Tables support funcref and externref, implementing get, set, size, grow, fill, copy, init, and elem.drop. Indirect calls retrieve function handles from funcref tables and still require exact function type checks.

## Numeric operations and constants

The interpreter implements five sign-extension instructions and eight saturating float-to-int conversions. NaN converts to zero; out-of-range values clamp to the target integer bounds. Extended constant expressions support i32/i64 addition, subtraction, and multiplication, previously defined immutable globals, ref.null, and ref.func.

The full official `.wast` proposal matrix depends on the M8 text frontend and script harness. M4 is currently covered by positive/negative binary tests, validator tests, AST execution tests, and end-to-end tests using real binaries.
