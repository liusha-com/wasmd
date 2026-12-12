# M14 WASI Preview 1 Completeness and Filesystem Hardening

M14 completes Wasmd's capability-oriented `wasi_snapshot_preview1` host without
weakening the empty-by-default sandbox. It treats syscall count, rights semantics,
cross-platform errno behavior, and filesystem race resistance as separate acceptance
criteria: an import is not considered complete merely because it links.

## Locked ABI inventory

Snapshot Preview 1 defines 46 imports. At the start of M14, Wasmd implemented 26;
M14.1 added `fd_fdstat_set_rights`, M14.4 added the remaining ten descriptor
operations, and M14.5 added the four remaining path operations. M14.6 completed polling
and added `proc_raise`; M14.8 adds the four socket calls, completing all 46 imports.

| Area | Implemented after M14.8 | Remaining |
|---|---|---|
| process/environment/clock/random | `args_*`, `environ_*`, `clock_*`, `random_get`, `proc_exit`, `proc_raise`, `sched_yield`, `poll_oneoff` | none |
| descriptor I/O and metadata | `fd_read`, `fd_write`, `fd_pread`, `fd_pwrite`, `fd_close`, `fd_renumber`, `fd_seek`, `fd_tell`, `fd_sync`, `fd_datasync`, `fd_advise`, `fd_allocate`, `fd_fdstat_get`, `fd_fdstat_set_flags`, `fd_fdstat_set_rights`, `fd_filestat_get`, `fd_filestat_set_size`, `fd_filestat_set_times`, `fd_readdir`, preopen metadata | none |
| path operations | create/remove directory, open, rename, unlink, link, symlink, readlink, filestat get/set times | none |
| sockets | `sock_accept`, `sock_recv`, `sock_send`, `sock_shutdown` over granted descriptors. [Wasmd extensions](network.md) add outbound TCP, TLS and DNS | none |

Socket ABI registration does not grant network access. A default `WasiCtx` contains no
socket descriptors, so missing fds return `BADF` and non-sockets return `NOTSOCK`.

## M14.1 descriptor rights model

Every directory and file descriptor now records:

- `rights_base`: operations allowed directly on that descriptor;
- `rights_inheriting`: the maximum rights a directory may pass to a child descriptor;
- Preview 1 descriptor flags;
- the underlying file, directory, or preopen resource.

Preopens receive the filesystem rights represented by the current implementation rather
than `u64::MAX`. `path_open` rejects requested base or inheriting rights outside the
parent's inheriting set with `ENOTCAPABLE`. Creating a file additionally requires
`PATH_CREATE_FILE`. Opened descriptors retain exactly the requested guest-visible rights.

Implemented descriptor and path operations check their corresponding right before host
I/O. `fd_fdstat_set_rights` may remove rights but can never restore or add them. This
one-way attenuation is tested end to end, including denial of read/write after reduction
and rejection of an overbroad `path_open` request.

## Security boundary

M14.3 replaces canonicalize-then-use path handling with `cap_std::fs::Dir` capability
handles. Ambient authority is used once, while `WasiCtxBuilder::build()` opens each host
preopen. The resulting descriptor retains the open directory, not its canonical host
path. Child directories and files are opened relative to that handle, and create,
metadata, rename, remove-directory, and unlink operations use the same handle-relative
API.

This closes the previous check/use window: renaming or replacing the host pathname after
context creation cannot retarget the guest capability. Intermediate symlink traversal is
confined by the directory capability rather than validated as one string and reopened by
ambient path. The runtime continues to validate the portable guest path grammar before
calling the capability filesystem.

Regression tests bind a context, rename/replace its original host directory, and verify
that the guest still observes the originally opened object. A directory symlink pointing
outside the preopen is also denied on Unix and on Windows hosts where symlink creation is
available; Windows handle sharing rules independently prevent replacing an open preopen.

Other invariants remain unchanged:

- guest paths must be non-empty relative paths; `.` and lexically confined `..` are
  accepted, while absolute paths and parent traversal above the preopen remain denied;
- the default context has no preopens, environment, arguments, stdin, or sockets;
- pointer, iovec, path, descriptor count, and transfer limits remain enforced;
- rights failure is `ENOTCAPABLE`, while malformed input, missing resources, and host I/O
  retain their distinct Preview 1 errno categories;
- audit events never expose host absolute paths or file contents.

## M14.2 embedding-time preopen policy

Embedding applications can now grant directory and inherited file permissions
independently with `WasiDirPerms` and `WasiFilePerms`:

```rust
use wasmd::{WasiCtx, WasiDirPerms, WasiFilePerms};

let context = WasiCtx::builder()
    .preopened_dir_read_only("./assets", "/assets")
    .preopened_dir_with_permissions(
        "./state",
        "/state",
        WasiDirPerms::READ | WasiDirPerms::MUTATE,
        WasiFilePerms::READ | WasiFilePerms::WRITE,
    )
    .build()?;
# Ok::<(), std::io::Error>(())
```

`preopened_dir_read_only` grants directory traversal/metadata and inherited file reads,
but denies file writes and directory mutation. The explicit method also supports
mixed policies, such as readable directory metadata with no writable files. The original
`preopened_dir` remains source-compatible and grants `ALL` directory/file permissions.

Guest preopen names form a platform-independent WASI namespace. `build()` now requires
normalized absolute `/`-separated names, applies `max_path_bytes` and `max_open_files`,
and rejects empty, relative, dot-segment, backslash, trailing-slash, duplicate, and
parent/child-overlapping mounts. Rejecting overlap avoids descriptor selection ambiguity
and makes the declared capability tree independent of host path syntax.

## M14.4 complete descriptor operations

All Preview 1 descriptor imports now link to executable implementations with rights,
integer-overflow, guest-memory, iovec, and transfer-limit checks:

- `fd_pread` and `fd_pwrite` preserve the descriptor's current offset on success and
  failure; positional writes also honor the descriptor's data/sync flags.
- `fd_allocate` performs a host allocation through the portable `fs4` abstraction and
  rejects offset-plus-length overflow with `EFBIG`; `fd_datasync` requests data-only
  persistence.
- `fd_fdstat_set_flags` validates the complete Preview 1 flag mask. Append is enforced
  by the synchronized descriptor operation, while `DSYNC`, `SYNC`, and `RSYNC` select
  the corresponding post-write synchronization. Unsupported flag bits return `EINVAL`.
- `fd_filestat_set_size` changes file length. `fd_filestat_set_times` implements explicit
  and `NOW` access/modification timestamps for files and directories and rejects mutually
  exclusive flag pairs.
- `fd_readdir` emits the exact 24-byte Preview 1 dirent layout, `.`/`..`, stable sorted
  cookies, object identities, partial records for short guest buffers, and raw Unix
  filename bytes. Other hosts use their portable UTF-8 guest representation.
- `fd_renumber` moves and atomically replaces an existing destination descriptor,
  including virtual
  stdin/stdout/stderr as either source or target. Standard streams now share close,
  fdstat, rights attenuation, and renumber lifecycle semantics with other descriptors.

`fd_advise` validates the right, descriptor type, and six standard advice values. The
portable backend intentionally treats valid advice as a successful
hint: advice cannot affect observable program correctness, and not every supported host
offers the same kernel hint API.

The end-to-end regression opens a real capability-relative file and verifies offset
preservation, allocation/resize, append and sync behavior, timestamps, invalid flags,
directory cookies and truncation, file renumbering, standard-stream renumbering, and the
final host bytes.

M14.4 acceptance on Windows passes formatting, warning-free workspace Clippy, all 139
workspace unit/integration tests, dependency policy, and the locked Core 3.0 baseline:
258 files and 65,294 directives passed with zero failures or skips. The reproducible Core
report is written to `target/m14-4-core-conformance.md`.

## M14.5 complete path operations

All Preview 1 path imports now execute relative to opened directory capabilities:

- `path_link` requires independent source and target rights and supports
  `SYMLINK_FOLLOW` on the source. Followed sources are canonicalized only inside the
  source directory capability before the handle-relative hard-link operation.
- `path_symlink` separates the symlink contents from the capability-relative link name.
  Contents may include `..` or an absolute path because they are inert link data;
  dereferencing such a link through Wasmd remains confined and an escape is rejected.
- `path_readlink` returns the link contents without a trailing NUL, reports the exact
  copied byte count, and implements Preview 1 short-buffer truncation. Unix preserves raw
  pathname bytes; other hosts use their portable UTF-8 guest representation.
- `path_filestat_set_times` implements explicit and `NOW` timestamps with follow and
  nofollow semantics through capability-safe `cap-primitives` operations. It never
  reconstructs an ambient host path.

`path_filestat_get` now validates lookup flags and distinguishes a symlink (`filetype=7`)
from its followed target. Unknown lookup bits, conflicting timestamp flags, and missing
source/target/read/timestamp rights return their stable Preview 1 errors before host
mutation. Windows error 1314 (missing symlink privilege) is normalized to `EPERM`; the
positive symlink regression runs where the host grants that privilege, while all other
path and rights tests remain mandatory.

M14.5 acceptance on Windows passes formatting, warning-free workspace Clippy, all 141
workspace unit/integration tests, dependency policy, and the locked Core 3.0 baseline:
258 files and 65,294 directives passed with zero failures or skips. The reproducible Core
report is written to `target/m14-5-core-conformance.md`.

## M14.6 polling and process signals

`poll_oneoff` now decodes the exact 48-byte Preview 1 subscription layout and emits the
exact 32-byte event layout. It implements:

- relative and absolute realtime/monotonic clock subscriptions;
- blocking until the earliest clock event, returning only events ready at wakeup;
- immediate regular-file read/write readiness, including remaining readable bytes;
- virtual stdin EOF/hangup and stdout/stderr write readiness;
- mixed fd/clock polling without waiting when an fd or error event is already ready;
- subscription-specific `BADF`, `ENOTCAPABLE`, `EINVAL`, and `NOTSUP` event errors while
  reserving syscall errors for malformed counts, unknown tags, and invalid memory;
- deterministic-mode timers that become ready without host wall-clock delay.

`WasiLimits::max_poll_duration` defaults to 60 seconds. Longer individual waits produce
an `EINVAL` event, preventing an untrusted guest from trapping a host thread in an
unbounded sleep; guests may issue repeated bounded polls. Realtime and monotonic clocks
are supported, while portable process/thread CPU clocks return `NOTSUP`.

`proc_raise` validates the complete Preview 1 signal range 1..=30. Signals whose standard
action is ignore/continue return success. Terminating and stopping signals become the
public `Trap::ProcessSignal(u8)`, preserving the signal for the embedder without ever
sending a native signal to the Wasmd host process. Signal zero and unknown values return
`EINVAL`.

M14.6 acceptance on Windows passes formatting, warning-free workspace Clippy, all 143
workspace unit/integration tests, dependency policy, and the locked Core 3.0 baseline:
258 files and 65,294 directives passed with zero failures or skips. The reproducible Core
report is written to `target/m14-6-core-conformance.md`.

## M14.7 locked upstream interoperability suite

The Rust-native `wasmd-wasi-test` harness executes the official WebAssembly
`wasi-testsuite` Preview 1 precompiled corpus without Python. The repository is locked to
commit `9f80ca35444cfd9e63100725615140a346652e6c`; each module receives an isolated copy of
its declared root, exact args/environment, captured streams, and declared exit-code
validation. The runner has no skip state and emits a 46-import evidence matrix.

Run the reproducible gate from Windows PowerShell 5 or newer:

```bash
bash scripts/run-wasi-preview1-conformance.sh
```

The same gate is available directly through
`wasmd test-wasi <tests-root> --revision <commit> --report <path>`. On the M14.7 Windows
host, all 72 modules were processed: 65 passed, five executed but were classified
host-limited because Windows denied symbolic-link creation with privilege error 1314,
two require the deliberately unsupported socket profile, zero failed, and zero skipped.
The generated report is `target/m14-7-wasi-preview1.md`.

The upstream corpus exposed and locked fixes for current-directory and confined-parent
paths, zero-length descriptor validation, create-without-I/O-rights on Windows, preopen
close, directory-right attenuation, allocation length, negative seek errors, readdir
dot entries/cookies/inodes, filestat field layout and timestamps, truncation rights,
renumber validation, and platform errno normalization. Imports not exercised by an
upstream module (`fd_sync`, `fd_datasync`, and `proc_raise`) retain named executable
`wasmd-wasi` tests in the generated matrix, so every supported import has executable
evidence.

M14.7 acceptance on Windows passes formatting, warning-free workspace Clippy, all 145
workspace unit/integration tests, dependency policy, the locked 72-module Preview 1
corpus, and the Core 3.0 baseline: 258 files and 65,294 directives passed with zero
failures or skips. The Core report is `target/m14-7-core-conformance.md`.

## Execution plan

1. `[x]` Store exact base/inheriting rights and flags per descriptor; enforce rights on
   every existing fd/path operation; implement one-way `fd_fdstat_set_rights`.
2. `[x]` Add explicit embedding-time read/write directory grants and validate duplicate,
   malformed, and overlapping guest preopen names.
3. `[x]` Replace canonicalize-then-use paths with directory-handle-relative resolution;
   lock symlink traversal and race tests on Windows and Unix.
4. `[x]` Complete descriptor positioning, allocation, data sync, flags, size, time,
   positional I/O, renumbering, and directory iteration.
5. `[x]` Complete link, symlink, readlink, and path timestamp operations with lookup-flag
   and rights semantics.
6. `[x]` Implement Preview 1 subscription/event behavior and `proc_raise`, with stable
   cross-platform errno mapping.
7. `[x]` Lock an upstream/interoperability WASI Preview 1 test corpus and publish a
   per-import conformance matrix; no supported import may be skipped.
8. `[x]` Implement sockets as an explicit opt-in capability; ambient network access
   remains forbidden.

M14 is complete only when the selected Preview 1 profile has executable positive,
negative-rights, hostile-memory, and cross-platform errno coverage, while the locked Core
3.0 suite remains at 65,294/65,294 directives.

## M14.8 explicit socket capabilities

Standard Preview 1 has no socket creation, bind or connect call. The
[`wasmd_net_v1` extension](network.md) supports outbound TCP, TLS and DNS
under explicit grants. An embedder can also create a `TcpListener` or connected
`TcpStream` and grant it at an explicit guest fd with `preopened_tcp_listener` or
`preopened_tcp_stream`. Fine-grained grants use
`preopened_tcp_*_with_permissions` and `WasiSocketPerms::{RECEIVE,SEND,ACCEPT,SHUTDOWN}`.
Socket fds must be at least 3, unique, type-compatible with their permissions, and count
toward `WasiLimits::max_open_files`.

The implementation covers exact Preview 1 flag widths and layouts, scatter/gather I/O,
peek/wait-all receive modes, partial sends, half/full shutdown, accepted descriptor
allocation, socket fdstat type/rights/flags, nonblocking mode, transfer limits, stable
network errno mapping, and audit records. Guest memory ranges and output pointers are
validated before host network I/O. Rights are checked on every operation and can still
be attenuated irreversibly with `fd_fdstat_set_rights`.

Executable regressions cover an empty context, invalid and non-socket descriptors,
permission denial, builder validation, loopback accept/receive/send/shutdown, and accepted
fd exhaustion. The locked official suite now executes all 72 modules: 67 pass, five are
host-limited by Windows symbolic-link privilege, zero fail, zero are unsupported, and
zero are skipped. The report is `target/m14-8-wasi-preview1.md`.

M14.8 acceptance on Windows passes formatting, warning-free workspace Clippy, all 148
workspace unit/integration tests, dependency policy, the locked 72-module Preview 1
corpus, and the Core 3.0 baseline: 258 files and 65,294 directives passed with zero
failures or skips. The Core report is `target/m14-8-core-conformance.md`.
