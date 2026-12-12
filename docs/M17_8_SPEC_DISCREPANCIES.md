# M17.8 pinned-source discrepancies

Reference: `WebAssembly/component-model@d98a0c4553fba25d707810777a589bf17a068db6`.
Both the prose and fixtures below are from this same revision. These are not blanket
exemptions for the async profile: unrelated runtime failures remain implementation work.
The upstream files have not been edited. By explicit project decision on 2026-09-04, the
normative prose is the compatibility authority. Affected directives are disputes, never
passes, deferred directives, or skips.

| Locked async fixture | SHA-256 | Disputed assertion lines |
|---|---|---|
| `big-interleaving-test.wast` | `63a0002de42ee9c92c779904935da2530860f4f2e7ccc9970233769d5e6fa98b` | 863, 873, 884, 896, 906, 934, 946, 964, 1024, 1058, 1104, 1132, 1160, 1206, 1256, 1288, 1344, 1392, 1417, 1427, 1469, 1481, 1491, 1504, 1520, 1533, 1544, 1555, 1568, 1584, 1603, 1614, 1633, 1644 |
| `cancel-stream.wast` | `dc263e6e4d922073d8c8bbcd5bf3d4abca72417fb2d1c0a0da9ad696b7cc4d15` | 202 |
| `cross-abi-calls.wast` | `32a9b35490c7f3ca8191ddd9d812810d9d0b70d67b50b97e10f75a72bfd8b85e` | 491, 495 |
| `dont-block-start.wast` | `1307825cd82ecb3f3cf3dd3d7eaee7ae6143cd28bc62bb867eb0332510f8a91f` | 24 |
| `trap-if-block-and-sync.wast` | `1285ae51f57649b42ae7d73f12ab75f1d31e4f655f0c9a8f11b94bea3d2af685` | 287, 289, 291, 293, 295, 315, 317, 319, 321, 323, 325, 327, 329, 331 |
| `trap-on-reenter.wast` | `8c6f080b113256ec7a682ccea7591b245830b8722925c617b0cca5e48fd1fc92` | 65, 86, 110 |

## 1. `task.return` memory options

`design/mvp/CanonicalABI.md`, `canon_task_return`, requires
`LiftOptions.equal(opts, task.opts)`. The following explanation explicitly compares the
identity of the memory instance, without exempting empty/scalar return types.

In `test/async/cross-abi-calls.wast`:

- `$task.return0` at line 167 has no memory option.
- `async-17-param` at lines 209–215 is lifted with a memory option.
- Its Core body calls `$task.return0` at line 143.
- The assertions at lines 491 and 495 expect successful calls.

Wasmd retains the memory-identity guard. Omitting it for empty results would satisfy these
fixtures but contradict the pinned prose's explicit guard. The approved policy retains this
guard and records the exact fixture conflict.

## 2. Cancelling a stream after partial progress

The same document's `stream_copy` sets a pending COMPLETED event in `on_copy`, with progress
evaluated when delivered. Its `cancel_copy` first checks `has_pending_event()`; when an event
already exists it delivers that event and must not call the stream's cancellation hook.

In `test/async/cancel-stream.wast`, a pending read of 100 bytes receives four bytes from the
peer. Cancellation then expects `0x42` (CANCELLED with four bytes), rather than `0x40`
(COMPLETED with four bytes). The analogous writer case has the same discrepancy.

The M17.8 implementation delivered COMPLETED under this older pin. WASI 0.3.3
adopts the revised stream and future semantics. Wasmd now determines stream status
at event delivery, preserves the copied count and returns CANCELLED with four bytes
in this case. A peer drop before delivery takes precedence over cancellation.
See [Component Model change #719](https://github.com/WebAssembly/component-model/pull/719).

## 3. Synchronous blocking and start-function diagnostics

`test/async/trap-if-block-and-sync.wast` expects an unconditional synchronous-block
trap for several operations. The pinned `Thread.wait_until` permits continuing when
the readiness predicate is true, while `Task` permits ready-thread progress without
blocking its synchronous caller. Some fixtures instead reach their own `unreachable`,
invalid-handle guard, or deadlock diagnostic under that ordering.

The second assertion in `test/async/dont-block-start.wast` calls a synchronous lower
of an async lift whose body immediately executes `unreachable`. It expects the
blocking diagnostic before that body executes. Wasmd currently reports the body's trap.
The first assertion (an actual empty-set wait in a Core start function) does pass.

The approved policy follows the normative ordering. Every affected line is enumerated by the
runner; this is not permission to suppress any other synchronous-blocking failure.

## 4. Parent/child reentry

`test/async/trap-on-reenter.wast` explicitly expects traps "for now" for direct
parent-to-child and child-to-parent calls, as well as a parent/child/parent callback chain.
The same revision's `ComponentInstance.entering_set` subtracts the caller's instance
and ancestors from the callee's set. Its accompanying explanation explicitly permits
donut-wrapping reentry between parent and child components.

Applying a blanket parent/child rejection would match these fixtures but contradict that
explanation. The approved policy follows `entering_set` and keeps positive parent/child
admission behavior.

## Acceptance impact

The complete async report exposes these cases in a separate `Disputed directives` count.
The matcher requires the locked async path, exact SHA-256 source digest, exact one-based line,
and expected normative runtime observation. It cannot turn a modified source, unrelated or
changed failure into a dispute.

The accepted report has 55 disputed directives, including cascades after an earlier trap
poisons a reused instance in `big-interleaving-test.wast`. Do not describe all 55 as
independently verified upstream defects: later paths must still be exercised after the
first discrepancy is resolved. The source checkout remains unmodified. Negative runner tests
prove that a changed source digest, file, line, or diagnostic remains a real failure.
