# M23: debugging information and diagnostics

M23 preserves Core execution semantics, typed Trap matching and the existing cache/feature
boundaries. Optional metadata is untrusted and must never grant capabilities, trigger source
downloads or change compilation decisions. No registry changes, publication or remote CI
are part of this local development checkpoint.

## Staged delivery

1. [x] **M23.1 — bounded metadata:** opt-in `name`/`producers` decoding, public metadata API,
   inspect diagnostics, malformed/limit/cache/backend tests. Metadata failures do not reject
   otherwise valid executable Core modules.
2. [x] **M23.2 — execution locations:** retain bounded function/instruction byte positions,
   including nested control, calls and continuations; establish interpreter/native fallback
   mapping without changing fuel or instruction semantics.
3. [x] **M23.3 — Wasm backtraces:** stable bounded frame API, trap-time capture, host/indirect/
   tail calls, async suspension and reentry rules; no unbounded host stack collection.
4. [x] **M23.4 — source mapping:** bounded DWARF line/name integration, deterministic unsupported
   format diagnostics, file/line mapping; no implicit filesystem or network source access.
5. [x] **M23.5 — CLI and optional core dump:** explicit opt-in trace/dump output, safe default
   redaction and byte/frame limits, documented interoperable format and failure behavior.
6. [x] **M23.6 — final acceptance:** root/cancellation/backend regressions, normative Core and
   Threads gates, diagnostic cost evidence, documentation and repeatable local acceptance.

M23.1 metadata, M23.2 execution locations, M23.3 bounded Core backtraces and M23.4 explicit
DWARF maps are separate facilities. M23.5 adds explicit Core CLI diagnostics below; none is implied
by metadata inspection or a single live continuation coordinate.

## Metadata reference and policy

Name encoding follows the locked Core appendix at
`D:\code\spec\document\core\appendix\custom.rst` (baseline
`fc209c5ed8afc4dfeb9252024d217da3376c7a6f`). It describes module, function, local, type,
field and tag names (IDs 0, 1, 2, 4, 10, 11). Supported maps have strictly increasing indices;
subsection IDs must increase. Unknown subsection payloads are skipped by declared length.
Indices are annotations, not validation or a claim that a corresponding runtime entity exists.

Producers encoding follows the WebAssembly tool-conventions
[Producers Section](https://github.com/WebAssembly/tool-conventions/blob/main/ProducersSection.md),
consulted 2026-09-06. It is optional tool metadata, not normative Core semantics. Unique
field/tool names and UTF-8 length encoding are checked; unfamiliar field/tool names are
preserved as untrusted extension data, not optimization hints or authenticated provenance.

The existing binary decoder still owns module/custom-section byte limits. The diagnostic
API adds independent section-count, aggregate relevant-payload byte, record-count, per-string
and total-string limits before copying text. Unknown custom sections count toward the section
limit but are not decoded; unknown name subsections count toward relevant bytes/records.
Indirect name maps have fixed two-level structure, not input-controlled recursive depth.

Parsing is transactional: a malformed/duplicate relevant custom section or limit failure
returns a separate diagnostic error, never a partially trustworthy metadata object. Placement
relative to non-custom sections is not enforced by this optional payload parser. Errors
identify the custom-section vector index and offset relative to that section's data, **not**
an original-file instruction offset. Strings are raw UTF-8; callers must escape them when
rendering into a terminal, HTML, logs or other executable contexts. CLI JSON escapes controls.

## M23.1 API and reproduction

```rust
let engine = wasmd::Engine::default();
let module = engine.compile_text("(module $demo (func $run (export \"run\")))")?;
let metadata = module.debug_metadata(wasmd::DebugMetadataConfig::default())?;
assert_eq!(metadata.module_name.as_deref(), Some("demo"));
assert_eq!(metadata.names[&1][0].name, "run");
```

The public types are `DebugMetadataConfig`, `DebugMetadata`, `DebugName` and
`DebugMetadataError`. `names` groups associations by Core subsection ID, and indirect names
carry an explicit parent index. `producers` maps field → tool/language → version. Repeated
human-readable names at different indices are allowed; duplicate indices/producer keys are
not. Results own their bounded strings and are independent of the module lifetime.

| Default limit | Value |
|---|---:|
| Custom-section descriptors | 4,096 |
| Aggregate relevant payload bytes | 4 MiB |
| Aggregate subsection/map/producer records | 16,384 |
| One UTF-8 string | 4,096 bytes |
| Aggregate copied UTF-8 strings | 1 MiB |

Limits count logical input/record/text sizes, not process RSS or every allocator header.
Callers can explicitly set other limits; zero rejects any positive charge in that category.
There is no guarantee of recovery from every host allocator OOM. Custom-section payloads
were already retained by the existing bounded binary decoder; diagnostic limits do not
retroactively limit that original allocation. No parsed metadata is cached inside the Module:
each requested inspection repeats bounded parsing. Compile/invoke paths do not parse it.

Core `wasmd inspect FILE --json` adds `debug_metadata`. Its nested `ok: false` reports a
diagnostic code, custom-section index and relative data offset, while top-level `ok` and
process success remain true for an executable module. For example, malformed UTF-8/LEB,
duplicate sections, non-increasing indices, trailing bytes and exceeded budgets are visible
without conflating metadata diagnostics with Core validation. Components and WIT inspection
are unchanged; this API does not yet traverse nested Component Core modules.

Diagnostic codes are `section_limit`, `byte_limit`, `record_limit`, `string_limit`,
`invalid_encoding`, `invalid_utf8`, `non_increasing_index`, `trailing_bytes`,
`duplicate_section`, `duplicate_producer_field` and `duplicate_producer_value`. Codes and
coordinates contain no untrusted label text. There is no guessed export-name fallback or
automatic Rust demangling in this stage.

Portable cache serialization preserves original custom bytes. Re-reading metadata after
cache deserialization gives the same result or diagnostic; cache format, metering version,
backend feature selection and typed runtime Trap behavior do not change. Cranelift-selected
modules use the same metadata parser; this is not DWARF or native-PC symbolization.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m23-1.ps1
```

The local gate runs workspace and no-default runtime/facade tests, strict Clippy, workspace
and fuzz formatting, 20 rounds each of parser and public metadata tests, plus fresh full
Core/Threads suites on both backends. Reports go to `target/m23-1-acceptance/`. It reads
existing specification checkouts and never fetches, resets, publishes or starts remote CI.

The existing WAT fuzz target now exercises metadata after successful encode/compile. Seeds
in `fuzz/seeds/metadata` cover named/producer annotations and malformed/over-budget payloads.
On a configured cargo-fuzz/nightly environment, run `cargo fuzz run wat seeds/metadata`
from the `fuzz` directory. The seeds do not imply a completed long-running fuzz or sanitizer campaign.
Deterministic unit tests separately run truncated payloads and 512 size-seeded arbitrary
name/producer payload attempts, with small diagnostic budgets.

## M23.1 final local acceptance

**Completed on 2026-09-06, Windows x86_64 / Rust 1.85.1.**
`scripts/check-m23-1.ps1` completed successfully with final implementation/test source.

| Gate | Result |
|---|---|
| Workspace / all features | **496 passed**, 0 failed, 1 existing ignored release benchmark; 57 targets |
| Runtime + facade / no default features | **254 passed**, 0 failed/ignored; 18 targets |
| Strict Clippy | Workspace/all-feature and facade/no-default, all targets, `-D warnings`: passed |
| Formatting / whitespace | Workspace and fuzz formatting, `git diff --check`: passed |
| Parser contracts | **20 × 6 = 120** passing cases |
| Public metadata/cache/backend contracts | **20 × 2 = 40** passing cases |
| CLI process contract | JSON control escaping and nonfatal malformed metadata: passed in workspace |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

Repeated cases and no-default results overlap workspace counts. The same 512 seeded payload
attempts repeat in each parser round (10,240 attempts), not a new unique corpus every round.
Both checked-in WAT fuzz seeds were also inspected through the actual CLI: the named seed
displayed `demo`, `identity`, local `input` and producer records; the malformed seed returned
top-level success with nested `invalid_encoding` at custom-section 0/data offset 3.

Logs and conformance reports are in `target/m23-1-acceptance/`, including `workspace.log`,
`interpreter-only.log`, Clippy logs, `parser-{1..20}.log`, `metadata-{1..20}.log` and
`{core,threads}-{interpreter,cranelift}.md`. No dependency/lockfile, cache or metering version,
feature default, runtime Trap contract, normative source, registry, commit/push or remote CI
state changed. Fuzz harness/corpus additions were formatted and seeded behavior exercised;
no cargo-fuzz campaign, sanitizer run or cross-platform CI was claimed.

**M23.1 handoff: M23.2 execution locations. Parent M23 remains open.** Metadata offsets
describe parsing diagnostics only; they must not be presented as runtime trap locations,
source file/line mapping, Wasm stack frames or core dumps.

## M23.2 execution locations

Core byte positions are collected **opt-in during the existing decoder pass**, not inferred
from instruction encodings afterward. `Config::with_execution_locations(Some(config))`
enables collection; `None` (the default) disables it. `execution_location_config()` reads
the Engine policy. Low-level callers can use `wasmd_binary::decode_module_with_locations`.
The ordinary decoder keeps its existing return type and executable error behavior.

```rust
let engine = wasmd::Engine::new(
    &wasmd::Config::new()
        .with_execution_locations(Some(wasmd::ExecutionLocationConfig::default())),
);
let module = engine.compile_text(
    r#"(module (func (export "run") (result i32) i32.const 42))"#,
)?;
let locations = module.execution_locations().expect("collection enabled")?;
let offset = locations.instruction_offset(0, 0).expect("first instruction");
assert_eq!(module.bytes()[offset], 0x41); // i32.const opcode, not its immediate
```

`ExecutionLocations::function(u32)` accepts the **module function index**, including its
function-import prefix. Non-function imports do not shift it. Imported functions have no
body here: their positions belong to their defining module. Empty defined functions still
have a function record, but have no executable bytecode cell. Out-of-range lookups return
`None`, including the position immediately after the last cell.

Each `FunctionLocations` records `body_offset` (the local-declaration vector after the body
size LEB), exclusive `end_offset` (after the final `end`), and `instruction_offsets`. These
are absolute offsets in the **original Core binary supplied to compilation**. For WAT they
refer to the emitted Wasm binary, not character offsets. They are neither Code-section-relative
nor body-relative, nor offsets in a containing Component binary. This stage adds no component
traversal or source-text mapping API.

### Coordinate contract

One portable bytecode cell corresponds to one AST instruction in pre-order. A block, loop,
if or try-table header precedes its children; an if's then arm precedes its else arm. Structural
`else` and `end` delimiters have no cells. Local declarations and constant expressions in
globals, tables, element/data segments are not function-body cells. Multi-byte immediates and
prefix subopcodes do not get their own cells: `0xfb`, `0xfc`, `0xfd` and `0xfe` instructions
point to the prefix byte. Offsets cannot be obtained by adding a bytecode index to a body offset.

`CoreContinuation::location()` returns at most one immutable `CoreLocation`, the innermost
live Wasm activation, skipping host activations. Its function index is in the **defining**
module. Its instruction index is a portable bytecode cell index, not the separate ordinary-
instruction side-table index and never a native machine PC.

- Before first execution the coordinate is function-only (`instruction_index() == None`).
- A parked host call reports its retained Wasm caller's call instruction, not the next cell.
  A separate `last_pc` field survives control-PC advancement, nested calls and repeated polls.
- A pending atomic wait continues to report its wait instruction across polls without replaying
  the instruction or recharging fuel. Loops and exception handlers select new sites normally.
- Direct, indirect and reference calls use the active callee's code. Tail calls remove replaced
  activations: a tail call into a host with no remaining Wasm caller has no Wasm location.
- Completion, terminal traps, cancellation and wrong-Store resume clear live locations. No
  trap-time snapshot is retained by this API. A caller may explicitly retain an earlier snapshot;
  it then describes that earlier suspension, not a subsequently raised trap.
- A whole native function runs synchronously without exposing a per-instruction native PC here.
  Its entry coordinate is function-only; once completed there is no live coordinate. Hybrid
  native instruction sites use their enclosing portable cell, so interpreter fallback and
  suspension preserve the same indexing. Location collection does not force interpreter mode.

Use `Module::contains_location(&location)` to check opaque compiled-code identity, then
`Module::instruction_offset(&location)` to resolve its instruction to bytes. For example,
after a caller-driven `resume()` returns `Poll::Pending`:

```rust,ignore
if let Some(location) = call.location() {
    if module.contains_location(&location) {
        let byte_offset = module.instruction_offset(&location);
        // None explicitly means unavailable; never substitute zero or a native PC.
    }
}
```

Cloned modules share identity. Independently compiled/deserialized copies, even of identical
bytes, do not. Imported Wasm calls must be resolved against the provider, not the consumer.
The lower-level `CoreLocation::is_from(&PreparedModule)` uses the same identity rule. Snapshot
debug formatting includes only numeric coordinates, not pointers, names, host data or source
contents. Snapshots retain immutable function bytecode, **not guest instances, locals, operand
values or GC roots**. Inspection does not consume fuel, execute guest code or collect garbage.
The reverse live-activation scan is bounded by existing guest call-depth limits and allocates
no frame list. This is not the M23.3 bounded backtrace/trap-capture API.

### Budgets and cache policy

| Default retained-map limit | Value |
|---|---:|
| Defined-function records | 65,536 |
| Aggregate instruction offsets | 1,048,576 |
| Logical record bytes | 16 MiB |

Charges occur before appending records: `size_of::<FunctionLocations>()` per function plus
`size_of::<usize>()` per instruction. Empty maps consume zero logical record bytes. Counts
and additions are checked; the existing decoder independently bounds module/vector/body sizes
and recursive nesting. Budgets apply per decoded Core module, not globally across all modules
in a component or process. These limits bound retained diagnostic records, **not total decoder
work, allocator capacity/header costs, RSS or every possible allocator failure**. Scalar
function identifiers and the last-cell field remain available even with byte mapping disabled;
no offset vectors are allocated in that mode. Per-step bookkeeping does not allocate maps or
clone names. Performance overhead measurement remains part of M23.6, not a zero-cost claim.

The first exceeded budget discards the **entire** partial map and disables further collection
for that decode. `Module::execution_locations()` returns `Some(Err(ExecutionLocationError))`
with `function_limit`, `instruction_limit` or `byte_limit` and an absolute binary offset;
`None` means disabled, `Some(Ok(map))` means complete. Executable decoding and validation still
run to completion and retain their original errors; a location-limit error cannot mask malformed
Wasm or make it executable. Zero limits accept an empty module, not positive charges.

Maps are shared by Module clones. Portable and compiler-signed native cache loading rebuild
them from authenticated/original Wasm using the **receiving Engine's** collection policy.
Maps are not serialized and do not change cache keys/format, native trust checks, feature
selection, compilation coverage, typed Trap matching, instruction fuel or metering version.
Optional `name`/`producers` payloads are not parsed to build locations.

### M23.2 reproduction and acceptance

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m23-2.ps1
```

The local script writes `target/m23-2-acceptance/`, runs the workspace and no-default
runtime/facade suites, both strict Clippy configurations, formatting/whitespace, 20 rounds
of binary-location and public location contracts, and full Core/Threads suites on both
backends. It verifies the existing pinned specifications and does not fetch or rewrite them.
The conformance runner uses its unchanged default collection-disabled policy; focused
contracts separately exercise enabled and over-budget collection on both backends.

Tests cover exact/exceeded budgets, all truncations of the binary fixture, 512 deterministic
seeded byte mutations, import index shifts, original offsets, empty functions, all prefix
families, local declarations and LEB immediates, nested controls/loops/exceptions, direct/
indirect/reference/tail calls, cross-module code identity, host and atomic suspension, wrong-
Store/cancellation cleanup, portable and signed native caches, and result/Trap/fuel/backend
policy equivalence. `fuzz/fuzz_targets/binary_decode.rs` now compares ordinary and mapped
decoding with small limits; this is a harness addition, not a completed fuzz campaign.

**Completed on 2026-09-06, Windows x86_64 / Rust 1.85.1.**
`scripts/check-m23-2.ps1` completed successfully with the final implementation and test source.

| Gate | Result |
|---|---|
| Workspace / all features | **508 passed**, 0 failed, 1 existing ignored release benchmark; 58 targets |
| Runtime + facade / no default features | **261 passed**, 0 failed/ignored; 19 targets |
| Strict Clippy | Workspace/all-feature and facade/no-default, all targets, `-D warnings`: passed |
| Formatting / whitespace | Workspace and fuzz formatting, `git diff --check`: passed |
| Decoder location contracts | **20 × 4 = 80** passing cases |
| Public location/cache/backend contracts | **20 × 7 = 140** passing cases |
| Signed native cache location contract | Passed in workspace; whole-native and hybrid coverage preserved |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

The 512 mutation attempts repeat with the same seed each round (10,240 attempts across 20
rounds), not a new independent corpus each time. Repeated and no-default cases overlap
workspace counts. The normative runner tests collection-disabled defaults; focused contracts
cover collection-enabled/limited behavior rather than claiming a full collection-enabled
normative run. No long-running fuzz/sanitizer campaign or cross-platform CI was performed.

Logs and reports are in `target/m23-2-acceptance/`: `workspace.log`, `interpreter-only.log`,
Clippy/format logs, `parser-{1..20}.log`, `locations-{1..20}.log`, and the four backend/profile
Markdown reports. No dependency/lockfile, cache or metering version, feature default, typed
Trap contract, normative source, registry, commit/push or remote CI state changed.

**M23.2 handoff: M23.3 bounded Wasm backtraces and trap-time capture. Parent M23 remains open.**

## M23.3 bounded Wasm backtraces

Trap capture is **disabled by default** and enabled explicitly per Store. It does not wrap,
replace or add variants to `Trap`; existing `Result<_, Trap>` signatures and typed matching
are unchanged. Binary offset collection is an independent Engine option: a backtrace can
identify functions without retaining a byte map, but byte resolution requires M23.2 collection.

```rust
use wasmd::{BacktraceConfig, Config, Engine, ExecutionLocationConfig, Linker, Trap};

let engine = Engine::new(&Config::new()
    .with_execution_locations(Some(ExecutionLocationConfig::default())));
let module = engine.compile_text(r#"(module
    (func $leaf unreachable)
    (func (export "run") call $leaf))"#)?;
let mut store = engine.new_store();
store.set_backtrace_config(Some(BacktraceConfig::default()));
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
assert_eq!(instance.invoke(&mut store, "run", &[]), Err(Trap::Unreachable));
let trace = store.last_backtrace().expect("capture enabled");
assert_eq!(trace.frames().len(), 2); // leaf first, then its caller
for frame in trace.frames() {
    if let Some(location) = frame.location() {
        if module.contains_location(location) {
            let offset = module.instruction_offset(location);
            // None is unavailable, never an offset of zero or an inferred native PC.
        }
    }
}
```

### Public API and ownership

- `Store::set_backtrace_config(Option<BacktraceConfig>)` selects capture policy for subsequent
  Core polls and clears the previous Store diagnostic. Policy is sampled once at the beginning
  of `resume`; a host changing policy mid-poll affects subsequent polls, not the current capture.
- `Store::backtrace_config()`, `last_backtrace()` and `take_backtrace()` inspect policy, borrow
  the latest Core diagnostic, or explicitly transfer it to the embedder. Cloning a Store copies
  policy but **clears results**, like the existing per-Store continuation identity.
- `CoreContinuation::backtrace(config)` explicitly snapshots its live activations, including
  host boundaries, without needing Store capture enabled or executing guest code.
- `CoreContinuation::trap_backtrace()` borrows the snapshot saved when its last valid poll
  trapped. It remains available after guest frames/locals have been released. The Store and
  continuation share immutable frame storage; cloning a snapshot does not copy a frame vector.
- `WasmBacktrace::frames()` returns an innermost-first slice of `BacktraceFrame`. Each frame
  provides `kind()` and optional `location()`. `origin()`, `omitted_frames()`, `truncated()`
  and `allocation_failed()` expose capture provenance and completeness explicitly.

Frame kinds are `Wasm` (portable execution including hybrid kernels), `Native` (whole-function
native execution, function-only location), and `Host` (opaque boundary with no location/name).
Frame locations use M23.2 compiled-code identity: resolve each frame against its **defining**
module, not necessarily the entry module. Clones share identity; fresh compilation and portable/
signed-native deserialization create new identities, even for identical bytes.
Keep the defining Module (or explicitly resolved coordinates) when later byte/name resolution
is needed; the snapshot does not retain the Module's original binary or optional metadata map.

`BacktraceOrigin::Live` identifies explicit live snapshots, `Trap` identifies an ordinary
trap/interrupt boundary, and `Exception` identifies a throw-site snapshot taken before destructive
exception unwind. The latter is also used if exception handling itself traps; it does not claim
to pinpoint the later handler failure. Caught exceptions discard that provisional snapshot and
do not publish a trap diagnostic. No host stack unwinder or native return-address collection is used.

### Execution and lifecycle rules

Portable faulting instructions report the selected cell, including a cell whose fuel/interrupt
checkpoint prevents execution. Rejection before function entry is function-only. Caller frames
report their retained call instruction rather than their advanced next PC. A depth-limit failure
does not invent an entered callee. Direct, indirect and reference calls retain the active callee;
tail-replaced frames are absent. Host failure, panic conversion and invalid host results retain an
opaque host boundary and existing Wasm callers, not host arguments or untrusted import names.
If result transfer exhausts the caller's value stack, the completed callee is absent, consistently
for interpreted, whole-native and host return paths; the retained caller reports its call site.

Pending continuations expose live frames without publishing a trap. Atomic waits retain the wait
prefix across repeated polls; cancellation while synchronously parked also captures the suspended
wait before cleanup. Host-resumable operations keep the same boundary across polls. Success and
`Pending` clear previous automatic results. Terminal failures release guest activations and retain
only diagnostic code coordinates. Re-resuming a finished continuation or using the wrong Store
returns the existing host error and clears diagnostics rather than attributing that API misuse to
a stale Wasm site. `CoreContinuation::new` has no Store and cannot alter one; `Func::call` entry
argument errors and missing/non-function `Instance::invoke` exports clear the Store's old result.

The snapshot scope is **one Core continuation**, not a stitched logical process stack. In a
Store-aware host reentry, the inner call temporarily publishes its own trace, which the host may
clone/take explicitly. When the outer poll finishes, its result supersedes the Store diagnostic:
outer success/pending clears it; outer failure captures the outer continuation and its host
boundary. It does not guess whether the host propagated, transformed or independently created a
Trap. Preserve the inner snapshot explicitly if both are needed. Host code invoking a different
Store is naturally isolated. No unbounded host-stack concatenation or inferred exception identity
is used to correlate separate invocations.

`AsyncExecutor::call/invoke` return the diagnostic with `AsyncOutcome::store()` alongside the
unchanged typed result. Async job submission clears previous results, including admission failures;
successful jobs and worker-panic conversion clear unrelated inner diagnostics. The general-purpose
`execute` closure still controls its own error mapping: on its ordinary error return, a saved
diagnostic describes the last Core call, not necessarily a newly constructed custom host error.
The embedder must explicitly take/preserve diagnostics when transforming or combining errors.

### Bounds and privacy

| Capture limit | Default / ceiling |
|---|---:|
| Retained innermost frames, including host boundaries | 128 by default; hard ceiling 1,024 |
| Logical frame-record bytes | 64 KiB by default |

Effective retention is the minimum of frame limit, hard ceiling, logical byte budget divided by
`size_of::<BacktraceFrame>()`, and available activations. Zero retains no frames and reports how
many were omitted. Omitted frames are counted from the existing activation length, not visited;
only the retained prefix is materialized. The record vector uses a fallible exact reservation.
A recoverable reservation failure yields an empty, flagged snapshot without replacing the Trap.
This does **not** guarantee recovery from every allocator/process OOM: fixed shared-container
allocations, existing decoder/runtime allocations and allocator headers are outside this guarantee.

Limits are per snapshot, not a global diagnostic memory quota. Frame records retain immutable
function bytecode for identity; they do not retain guest instances, memories, tables, locals,
operands, exceptions, GC objects or host closures. Logical frame-byte limits do not include the
potentially larger immutable code kept alive by a coordinate. Dropping/taking saved traces is under
embedder control. Snapshot debug formatting contains numeric coordinates, origin, kind and
completeness only—not guest values, names, source bytes or Trap messages. Existing application panic
hooks and explicit Trap logging are separate and are not redacted by this API.

There is no capture allocation on ordinary instruction steps. When enabled, popped enter/host/
native activations keep a transient value-free descriptor, and trapping/exception paths allocate
bounded snapshots. Caught exceptions may incur provisional capture cost. Disabled capture retains
no trace or frame vector. Fuel placement, GC behavior, native selection, cache format, metering
version and capability policy are unchanged. No claim of zero overhead or hard real-time capture
is made; diagnostic cost evidence remains part of M23.6.

M23.3 provides Core embedding APIs only, not a component-wide logical trace, DWARF line
mapping, automatic demangling, CLI backtrace flag or core dump. M23.4 below adds explicit mapping.

### M23.3 local acceptance

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m23-3.ps1
```

The script uses existing pinned specifications, writes `target/m23-3-acceptance/`, and runs
workspace/all-feature tests, no-default runtime/facade tests, both strict Clippy configurations,
workspace/fuzz formatting and whitespace, 20 rounds of decoder-location and public backtrace
contracts, then full default Core and pinned Threads suites on both backends. Normative suites
use unchanged capture-disabled defaults; focused tests enable capture, exercise budget limits
and compare typed results/fuel. No normative fixture rewriting, dependency changes, publishing,
long-running fuzz, sanitizer, cross-platform or remote CI is implied.

**Completed on 2026-09-06, Windows x86_64 / Rust 1.85.1.** The complete script was rerun
successfully with final implementation/test source, including result-transfer and host-Future
suspension coverage.

| Gate | Result |
|---|---|
| Workspace / all features | **525 passed**, 0 failed, 1 existing ignored release benchmark; 59 targets |
| Runtime + facade / no default features | **277 passed**, 0 failed/ignored; 20 targets |
| Strict Clippy | Workspace/all-feature and facade/no-default, all targets, `-D warnings`: passed |
| Formatting / whitespace | Workspace and fuzz formatting, `git diff --check`: passed |
| Decoder location regression | **20 × 4 = 80** passing cases |
| Public backtrace contracts | **20 × 14 = 280** passing cases |
| Internal bounded-work/storage contracts | 2 passing runtime cases; zero budget visits no frames, hard cap bounds visits, shared storage and clone clearing |
| Signed native backtrace | Passed; JIT and signed-cache native fuel traps have function-only coordinates |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

Focused contracts cover truncation/exact/zero/hard limits, nested/direct/indirect/reference/tail
calls, cross-module and cache identity, host errors/panics/bad results, return-transfer stack
overflow, fuel/depth entry boundaries, native unknown-PC handling, exception-origin preservation,
handled exception/reentry clearing, GC release with saved snapshots, repeated suspension,
wrong-Store/repeated-resume errors, atomic cancellation and async host Future/worker outcomes.
Repeated cases and no-default results overlap workspace counts. Allocation failure signaling
has a fallible reservation path, but no allocator-failure injection or general OOM recovery
campaign was performed. Existing decoder mutation rounds repeat the same 512-seed corpus.

Reports are in `target/m23-3-acceptance/`, including `workspace.log`, `interpreter-only.log`,
Clippy/format logs, `parser-{1..20}.log`, `backtraces-{1..20}.log` and four backend/profile
Markdown reports. No dependencies/lockfile, cache/metering version, normative source, registry,
commit/push or remote CI state changed. M23.3 adds no CLI trace/dump output.

M23.3 is followed by M23.4 bounded DWARF source mapping below. Parent M23 remains open.

## M23.4: explicit bounded DWARF source maps

`Module::source_map(SourceMapConfig)` builds an immutable `DwarfSourceMap` on explicit request.
No compile, deserialize, invoke, default backtrace or metadata-inspection path calls this parser.
It uses the already locked `gimli 0.31.1` reader with a shared budget wrapper. This stage adds
one direct `wasmd -> gimli` dependency edge to Cargo.lock, not a package upgrade. The reader is
available with no default features as well as the Cranelift facade feature.

### Encoding and scope

The address convention follows [WebAssembly DWARF](https://yurydelendik.github.io/webassembly-dwarf/):
debug sections are embedded custom payloads; code addresses are relative to the **Code section
payload**, including its function count, not to the complete binary, instruction vector or native
PC. DWARF formats follow [DWARF 5](https://dwarfstd.org/dwarf5std.html) and the reader's supported
earlier versions. These are optional tool metadata conventions, not an expansion of the locked
normative Core compatibility claims.

Supported scope:

- Embedded DWARF 2–5, DWARF32/DWARF64 unit and section offsets, little-endian 4/8-byte addresses.
- Compilation/partial units with `.debug_info` and `.debug_abbrev`; referenced line programs,
  line/file/directory tables, raw compilation directory, line, column and discriminator.
- Referenced strings through the reader's normal inline/section/indexed string forms; DWARF 5
  line-string forms are covered by the v5 fixtures.
- Subprogram names, preferring `DW_AT_linkage_name` over `DW_AT_name`, low/high PC and range
  lists through gimli. Same-unit abstract-origin/specification names use at most 16 reference
  hops and explicit cycle detection. Names are not demangled; inline DIEs do not create frames.

`lookup_offset` accepts only an exact instruction start from the successful M23.2 map. Immediate
bytes, locals, synthetic delimiters, function ends and unknown offsets return `None`. Line intervals
are half-open, `end_sequence` is exclusive, equal-address rows use the last row, and sequence gaps
do not borrow a previous line. Zero line/column becomes `None`. Resolved addresses must fit within
the Code payload. Rows themselves are not a second validation of all instruction boundaries.

`resolve(&CoreLocation)` additionally verifies the immutable compiled-module identity. A coordinate
from another module or a newly deserialized cache entry is rejected, even for identical bytes.
Whole-native frames with no portable instruction index return `None`: no native PC or line is
invented. A retained map owns an immutable Module clone, including original module bytes/maps/code,
but no Store, Instance, guest memory, operand, local or GC root.

No-DWARF modules yield an empty map. If DWARF is present, missing info/abbreviation sections or
disabled/failed execution-location collection yield independent diagnostics. Units without line
programs may provide no lines. Only line programs referenced by the parsed units are interpreted;
unused sections, unreferenced trailing line programs and unrelated DIE attributes are not fully
validated. This is a bounded source-label reader, **not a general DWARF validator or debugger**.

### Failure and resource policy

Parsing is transactional: errors return `SourceMapError`, never a partially accepted map. Error
codes are static strings; section index and offset describe the parser's last section-relative
position, not a guaranteed exact fault byte or guest execution location. Errors do not expose
input strings and do not replace a Trap, affect fuel or reject an otherwise valid executable.

External debug URLs, supplementary/debug-link files, split/DWO/package indexes, compressed
sections and debug relocations are explicitly unsupported. They are never opened, decompressed
or fetched. Unknown DWARF versions/forms, unsupported unit kinds, multi-operation VLIW line
tables and unknown line opcodes produce diagnostics when encountered. Cross-unit name references
are unsupported. Ambiguous overlapping line or symbol ranges are rejected instead of guessing.
The underlying reader suppresses linker tombstone rows; a pending live row without a terminating
row still fails with `unterminated_sequence`. Optimized/aliased binaries with overlapping debug
ranges may therefore execute successfully but fail optional source-map construction.

| Independent per-build budget | Default |
|---|---:|
| All custom-section descriptors | 4,096 |
| All `.debug_*` payload bytes, including ignored sections | 16 MiB |
| Units | 4,096 |
| Visited DIEs/name hops, rows, files and symbol ranges | 262,144 aggregate records |
| DIE nesting / name references | 256 hard nesting ceiling / 16 hard hops |
| Shared reader read/split/skip operations | 2,000,000 |
| Bytes read/scanned/converted, including repeated references | 64 MiB |
| Individual / aggregate copied label bytes | 4 KiB / 2 MiB |

All reader clones/splits share the work budget, including gimli's internal abbreviation/header
parsing and line instructions that never emit rows. NUL searches stop at the string/work bound.
Stored UTF-8 labels are checked before copying. Temporary reader allocations are also constrained
by finite input/work, but record/byte budgets are not a precise process-RSS quota or an allocator
failure recovery guarantee. Existing module bytes and compilation allocations predate this API
and are not charged again. Limits apply per invocation; repeated calls or retained/cloned maps
are under embedder control. Disabled mapping has no parsing work but adds a reader dependency;
binary-size/diagnostic performance evidence remains M23.6 work.

File paths, compilation directories and function names remain **untrusted raw labels**, without
normalization, filesystem resolution, joins, network access or source-content loading. Even an
absolute path or URL is only a string. Escape labels before rendering them in terminals/HTML/logs.
The map's `Debug` output contains counts, but explicit `SourceFile`/`SourceLocation` formatting
contains labels and is not a privacy-redacting output format.

### Embedding example

```rust
use wasmd::{BacktraceConfig, Config, Engine, ExecutionLocationConfig, Linker, SourceMapConfig};

let engine = Engine::new(&Config::new()
    .with_execution_locations(Some(ExecutionLocationConfig::default())));
let module = engine.compile(wasm_bytes)?;
// A failure here can be reported separately; it need not prevent execution.
let source_map = module.source_map(SourceMapConfig::default());
let mut store = engine.new_store();
store.set_backtrace_config(Some(BacktraceConfig::default()));
let instance = engine.instantiate(&module, &Linker::new(), &mut store)?;
let result = instance.invoke(&mut store, "debug_trap", &[]);
if let (Ok(map), Some(trace)) = (&source_map, store.last_backtrace()) {
    for frame in trace.frames() {
        let source = frame.location().and_then(|location| map.resolve(location));
        // Use escaped/structured presentation; None remains an unknown source site.
        let _ = source;
    }
}
let _ = result; // Preserve the original typed result/Trap.
```

### M23.4 local acceptance

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m23-4.ps1
```

Requires installed `wasm32-wasip1` and the existing pinned Core/Threads repositories; it does not
install targets or fetch specifications. The script compiles `tests/fixtures/dwarf_trap.rs` using
stable Rust with `debuginfo=2`, `opt-level=0` and `panic=abort`, sets `WASMD_DWARF_FIXTURE` for all
test gates, and restores the previous environment value. Ordinary cargo runs without that variable
do not compile/run the real-Rust fixture case; acceptance explicitly supplies it. Synthetic DWARF
2–5 × DWARF32/64 cases always run and do not depend on a compiler's DWARF-version option.

The real Rust case traps in a separate `core::arch::wasm32::unreachable` activation and resolves
its caller independently to `dwarf_trap.rs:9`, with a `debug_trap` function name on both backends.
It does not misattribute the intrinsic's own source line to the caller. Tests also cover cache
identity, malformed/truncated sections, 512 seeded mutations, unsupported formats, cycles, range
boundaries, bad UTF-8/indices, all configured limits and no-row work exhaustion. Reader unit tests
check shared clone/split accounting, sticky failure and bounded NUL searches.

**Completed on 2026-09-06, Windows x86_64 / Rust 1.85.1.** The complete script passed with the
final implementation/test source and a freshly compiled 4,122-byte Rust Wasm fixture.

| Gate | Result |
|---|---|
| Workspace / all features | **536 passed**, 0 failed, 1 existing ignored release benchmark; 60 targets |
| Runtime + facade / no default features | **288 passed**, 0 failed/ignored; 21 targets |
| Strict Clippy | Workspace/all-feature and facade/no-default, all targets, `-D warnings`: passed |
| Formatting / whitespace | Workspace and fuzz formatting, `git diff --check`: passed |
| Decoder location regression | **20 × 4 = 80** passing cases |
| Source-map public contracts | **20 × 9 = 180** passing cases, including real Rust on both backends |
| Internal reader budgets | 2 passing unit cases for shared work/offsets and bounded strings |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

Repeated and no-default cases overlap workspace counts. Each mutation round repeats the same
512-seed corpus; it is not a long-running fuzz or sanitizer campaign. The script uses the unchanged
locked Core baseline/manifest and pinned Threads revision documented above. Normative runs use
unchanged diagnostic-disabled defaults; focused contracts explicitly enable maps/capture.

Reports are under `target/m23-4-acceptance/`: `rust-dwarf.log`, `workspace.log`,
`interpreter-only.log`, strict Clippy/format logs, `parser-{1..20}.log`,
`source-maps-{1..20}.log`, the real `dwarf-trap.wasm`, and four backend/profile Markdown reports.
No cache/metering format, normative fixtures, runtime capabilities, registry, commit/push or remote
CI state changed. The only dependency graph change is the existing-version gimli reader edge.

M23.4 is followed by M23.5 below. Parent M23 remains open.

## M23.5: CLI backtraces and redacted partial core dumps

Diagnostics are explicit opt-in options for `wasmd run` and its direct `.wasm`/`.wat` shorthand.
They currently accept **Core modules only**, including WASI Preview 1. Components reject these
options with usage exit code 2 rather than imply a component-wide logical stack. `serve` has no
new trace/dump option. Existing module execution, CLI error codes/messages and success output
remain unchanged when the options are absent. No registry, upload or remote debug service is used.

```powershell
# Numeric, value-free trace on a Core failure; does not read source labels.
.\target\debug\wasmd.exe run .\examples\trap.wasm --backtrace

# Explicitly allow raw function names and DWARF source labels in the diagnostic envelope.
.\target\debug\wasmd.exe run .\examples\trap.wasm --backtrace --debug-names --json

# Redacted partial Wasm dump, created only on a captured failure. Never overwrites a file.
.\target\debug\wasmd.exe run .\examples\trap.wasm --coredump .\trap.core.wasm `
    --backtrace-frames 32 --diagnostic-bytes 16384 --coredump-bytes 16384 --json
```

`examples/trap.wasm` in these commands is a placeholder for the caller's own module, not a shipped
example. A real reproducible Rust case is generated by the acceptance script:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/check-m23-5.ps1
.\target\debug\wasmd.exe run .\target\m23-5-acceptance\dwarf-trap.wasm `
    --invoke debug_trap --backtrace --debug-names --json
```

The second command exits 6 (`WASMD_CLI_TRAP`), showing the intrinsic activation and the caller's
`dwarf_trap.rs:9`. The source path belongs to the compiler's debug information, not a file read
by the runtime. `--debug-names` enables both the bounded M23.1 name reader and M23.4 DWARF reader
only when captured frames exist. It does not load source contents or external debug links.

### Options and output contract

| Option | Default / accepted bounds |
|---|---|
| `--backtrace` | Off; enables numeric Core failure diagnostics |
| `--debug-names` | Off; permits untrusted name/source labels in CLI diagnostics, never dump labels |
| `--backtrace-frames N` | 128; 0 through 1,024; captures innermost frames |
| `--diagnostic-bytes N` | 65,536; 512 through 1,048,576 serialized diagnostic bytes |
| `--coredump PATH` | Off; explicit nonempty destination, create-new only |
| `--coredump-bytes N` | 65,536; 0 through 16,777,216 total file bytes |

Names/limit options require `--backtrace` or `--coredump`; limits do not independently enable
diagnostics. A dump request implicitly enables capture and reports its status. Runtime snapshot
storage also has a fixed 64 KiB logical frame-record ceiling. M23.2 location collection and the
two metadata parsers retain their own default resource limits; output ceilings are not a quota
for all compilation/parser allocations or retained module bytes.

`--json` adds one optional `diagnostics` object to the existing error envelope. It is absent by
default and on successful results. The object has schema `wasmd.diagnostics.v1`, scope
`core-continuation`, origin (`trap`, `exception`, or `unavailable`), innermost-first `frames`,
`omitted_frames`, `allocation_failed`, and `locations` status. Optional `name_error` and
`source_error` carry only stable codes. Each frame includes its kind, module index (0 for the
input module), function index, portable instruction index, absolute binary `offset`, and
function-body-relative `code_offset`; unavailable coordinates are JSON null. Matching module
identity is checked before resolving coordinates. Native/function-only and opaque host boundaries
remain explicit unknowns. Enabled labels add `name` and/or `source` with file/directory/compiler
directory, line/column and discriminator. Foreign module locations are not attributed to module 0.

Human mode preserves the original error line, followed by `wasmd backtrace: ` and one compact
JSON diagnostic line. Its strings use ASCII JSON escapes, including C1 controls, bidi characters
and UTF-16 surrogate pairs. Machine mode uses ordinary JSON string encoding. The byte ceiling
is checked against the larger ASCII-escaped representation, so both diagnostic representations
fit. The human prefix/newline and the surrounding existing CLI envelope/error text are outside
this ceiling. A conservative 512-byte header/status reserve may truncate before the exact limit;
`--diagnostic-bytes 512` retains no frames. Truncation preserves an inner prefix and reports the
omitted count, including runtime capture omissions. It never appends a made-up outer frame.

Compile/input/usage errors have no captured trace. Missing imports, bad exports/arguments and
other pre-call failures may return an `unavailable` diagnostic with no frames. A start-function
Trap retains its existing instantiation exit code 5 and can produce a trace/dump even though the
Instance was not returned. Ordinary invocation Trap/fuel/timeout/unhandled exception errors
retain exit code 6. Successful invocation and invocation-time WASI `proc_exit`, including nonzero
status, never produce dumps; existing guest stdout/stderr and process status handling are unchanged.
Start-function `proc_exit` still follows the existing instantiation-error behavior; this stage
does not redefine start-function process-exit handling.

### Dump format and privacy

The file uses the experimental [WebAssembly Coredump tool convention](https://github.com/WebAssembly/tool-conventions/blob/main/Coredump.md)
(consulted 2026-09-06), not ELF or a ratified Core standard. The Wasm container carries `core`,
`coremodules`, `coreinstances` and youngest-first `corestack` custom sections. Frame offsets use
the beginning of the function body, including local declarations, not the absolute binary offset.
Independent `wasmparser 0.254.0` coredump readers verify these sections in tests.

Wasmd's **redacted partial profile** records only representable numeric frames for this one Core
continuation. Process/module/thread labels are fixed `wasmd-redacted`, `module-0`, `main`; users
must supply the matching original binary to an offline consumer. Module/instance index 0 denotes
the one input module's invocation (or partial start invocation). There is no embedded module,
module hash, file path, command line, environment, credentials, source text, debug sections, guest
memory, globals, tables, local values, arguments or operands. Captured memory/global/local/operand
vectors are empty to avoid exposing guest state. `--debug-names` never changes this dump policy.
Readers must not interpret empty vectors as evidence that the original execution had no state.

An additional `wasmd.coredump` custom section holds UTF-8 JSON:

```json
{"schema":"wasmd.coredump.v1","partial":true,"scope":"core-continuation",
 "origin":"trap","guest_state":"omitted","labels":"redacted",
 "omitted_frames":0,"allocation_failed":false,"code_offset_base":"function-body"}
```

Missing-PC/native/host/foreign frames that cannot be represented are excluded, never encoded as
a fictional PC 0. The extension counts them along with capture, CLI-output and dump-budget
omissions. CLI output limits also bound the frames available to the dump; dump limits may shorten
that set further. No complete process, thread inventory, component stack, guest-value inspection
or debugger-session compatibility is claimed. Generic convention readers can read the stack;
they may ignore the extension and thus miss Wasmd's explicit redaction/completeness information.

The entire container is encoded and byte-checked before opening a destination. The encoder selects
a fitting inner prefix using bounded search; if even the fixed container/metadata cannot fit,
it reports `byte_limit` and creates no file. An empty corestack with omission metadata is valid.
Dump output is never instantiated by the writer and is not intended as an executable module.

### Filesystem and failure behavior

Dump status is one static `coredump` field inside the CLI diagnostic, with no host path or OS error
text: `written`, `exists`, `open_failed`, `write_failed_partial_file`, `byte_limit`, or `unavailable`.
Only the explicitly requested path is opened; parent directories are not created. Atomic
create-new semantics protect an existing file (including concurrent writers and an existing final
symlink); there is no force/overwrite option. Unix creation requests mode 0600, while Windows
uses the destination directory's inherited ACL. Parent paths/ACLs are caller-controlled; this is
not a secure-directory traversal or Windows ACL-hardening facility.

An open/write/sync failure does not replace the original execution error, typed runtime result,
CLI code or exit status. If a write/sync fails after creation, a partial file can remain. The
writer reports that explicitly and does not delete a path that another actor could have replaced.
It does not promise atomic publication to readers or crash-proof durability. Use a private trusted
directory and consume only a completed `written` file. Formatting/output errors likewise do not
become guest execution errors; the new human diagnostic writer returns I/O failure to the existing
error-output boundary. Existing CLI error printing, guest stderr and panic hooks are separate:
the new redaction policy does **not** redact every legacy message or application log.

There are no new production dependencies for the CLI implementation. Tests add a direct dev edge
to the already locked `wasmparser 0.254.0`; no package version is upgraded. The M23.4 gimli edge
remains unchanged. Recoverable vector-reservation failures in the bounded JSON writer return an
error, but this is not general OOM or disk-failure recovery. Diagnostic cost remains M23.6 work.

### M23.5 local acceptance

`scripts/check-m23-5.ps1` uses the existing pinned specifications and installed `wasm32-wasip1`
target. It compiles the real Rust fixture, supplies its environment path for the test gates,
and restores that variable on exit. Without the variable, ordinary cargo runs do not exercise
the real-Rust CLI/source-map case. The script runs workspace and interpreter-only tests, strict
workspace/facade/CLI Clippy, formatting and whitespace, 20 rounds of CLI diagnostic and source-map
contracts, then both default Core and pinned Threads suites on interpreter and Cranelift.

**Completed on 2026-09-06, Windows x86_64 / Rust 1.85.1.**

| Gate | Result |
|---|---|
| Workspace / all features | **549 passed**, 0 failed, 1 existing ignored release benchmark; 61 targets |
| Runtime + facade / no default features | **288 passed**, 0 failed/ignored; 21 targets |
| Strict Clippy | Workspace/all-feature, facade/no-default and CLI/no-default, all targets, `-D warnings`: passed |
| Formatting / whitespace | Workspace/fuzz formatting and `git diff --check`: passed |
| CLI process diagnostics | **20 × 11 = 220** passing cases |
| Source-map contracts | **20 × 9 = 180** passing cases |
| Internal diagnostic contracts | 2 passing cases: escaped-byte boundaries, fallible output, exact dump size, unknown-frame omissions |
| Default Core | Interpreter and Cranelift each: **258 files / 65,294 directives**, zero failed/disputed/deferred/skipped |
| Pinned Threads | Interpreter and Cranelift each: **13 files / 551 directives**, zero failed/disputed/deferred/skipped |

The new cases cover unchanged default error envelopes, opt-in names, escaped terminal controls,
frame/byte truncation, independent parser interoperability, absence of guest state/labels, existing
files, missing parents, concurrent create-new writers, successful/WASI exits, start/link/API failures,
malformed metadata, component/option rejection, real Rust sources, fuel, timeout and exception origin.
No-default and repeated tests overlap workspace counts. No remote CI, Unix runtime test, sanitizer,
allocator-OOM injection or real disk-full/sync-failure injection was performed on this Windows host;
Unix-only permission assertions remain available for a future platform run. The earlier source-map
mutation corpus is repeated, not expanded into a long-running fuzz campaign.

Reports and the Rust fixture are in `target/m23-5-acceptance/`, including `workspace.log`,
`interpreter-only.log`, three Clippy logs, format logs, `cli-diagnostics-{1..20}.log`,
`source-maps-{1..20}.log`, and four backend/profile reports. A manual invocation also produced
`rust-trap.core.wasm`, returned the unchanged `WASMD_CLI_TRAP` error, resolved the caller at
`dwarf_trap.rs:9:5` and reported `coredump: written`. Re-running with that destination reports
`exists`; the writer never replaces it.

No runtime execution/capability semantics, cache or metering version, normative fixtures, registry,
commit/push or remote CI state changed. M23.5 is followed by final acceptance below.

## M23.6: final acceptance and diagnostic costs

Completed on 2026-09-06: [final acceptance](M23_FINAL_ACCEPTANCE.md) records 553 workspace and
289 interpreter-only passing tests, 20 rounds of the complete diagnostic chain, both normative
backends and strict checks. The combined lifecycle test confirms that retained maps, metadata
and live/failed traces do not retain cancelled guest GC objects or host import closures.

[Release cost evidence](M23_DIAGNOSTIC_COST_EVIDENCE.md) covers 156 cells and 4,680 batch samples,
with raw timings, source/binary hashes, semantic/output-size checks and ten negative checker cases.
Measurements separate mapping/capture/lookup/encoding and do not claim zero overhead or individual
request p99 latency. The complete reproducer is `scripts/check-m23-6.ps1`.

**The six-stage M23 Core diagnostics milestone is complete.** Earlier section-end references to
an open parent record the status at those historical checkpoints. Component-wide/serve traces,
precise native PCs, automatic demangling and full guest-state dumps remain outside this delivery.
Next planned work is **M24: observability and runtime hooks**. No commit/push or remote CI was run.
