# Wasmd node runtime API

A scheduler such as Wubernetes (w8s) chooses a node. Its node agent stages
the Wasm artifact, calls the local Wasmd daemon and reports the observed
state to the control plane. Wasmd owns guest processes, HTTP listeners,
resource settings, logs and exit status on that node.

The [OpenAPI 3.0 contract](runtime-api.openapi.yaml) describes the Wasmd
`v1` HTTP/1.1 JSON protocol. Kubernetes CRI clients would need a separate
gRPC adapter. The API is opt-in. Existing CLI and Compose deployments
continue to work without a daemon.

## Try it on Linux

From the repository root, build the current checkout and start the daemon
in the background under an unprivileged account.

```sh
cargo build --locked -p wasmd-cli
export WASMD_CONFIG="$HOME/.wasmd-w8s-demo"
target/debug/wasmd daemon -d --module-dir examples/compose
target/debug/wasmd daemon status --json
```

In the same shell, create an instance of the included echo handler, start it
and send a request to the port assigned by the OS.

```sh
sock="$WASMD_CONFIG/daemon/wasmd.sock"
api() { curl --fail-with-body -sS --unix-socket "$sock" "$@"; }
base=http://localhost/v1
unit="$base/workloads/echo-1"
api "$base/version"
api -X PUT -H 'Content-Type: application/json' "$unit" \
  -d '{"source":"echo.wasm","ports":["127.0.0.1:0:8080"],"labels":{"app":"echo"}}'
api -X POST "$unit/start"
addr=$(api "$unit" | python3 -c 'import json,sys; print(json.load(sys.stdin)["endpoint"]["address"])')
curl -sS --data-binary 'hello w8s' "http://$addr/echo"
api "$base/workloads"
api "$unit/logs"
api -X POST "$unit/stop"
api -X DELETE "$unit"
target/debug/wasmd daemon stop
```

Unix defaults to `$WASMD_CONFIG/daemon/wasmd.sock` with mode `0600`.
Override the path with `--socket PATH`. The parent must be a private
directory owned by the daemon user. A supplied `--token-file` also requires
Bearer authentication on this socket.

## Try it on Windows

Use PowerShell 7 from the repository root. Keep the token in a private
directory outside the module tree. The following creates it on first use.

```powershell
cargo build --locked -p wasmd-cli
$env:WASMD_CONFIG = Join-Path $HOME '.wasmd-w8s-demo'
New-Item -ItemType Directory -Force $env:WASMD_CONFIG | Out-Null
$token = Join-Path $env:WASMD_CONFIG 'node.token'
if (-not (Test-Path -LiteralPath $token)) {
    $random = [Security.Cryptography.RandomNumberGenerator]::GetBytes(32)
    [IO.File]::WriteAllText($token, [Convert]::ToHexString($random))
}
.\target\debug\wasmd.exe daemon -d --module-dir examples\compose --listen 127.0.0.1:7808 --token-file $token
.\target\debug\wasmd.exe daemon status --json
```

Run the agent calls in the same terminal.

```powershell
$headers = @{ Authorization = 'Bearer ' + [IO.File]::ReadAllText($token).Trim() }
$unit = 'http://127.0.0.1:7808/v1/workloads/echo-1'
$body = @{ source = 'echo.wasm'; ports = @('127.0.0.1:0:8080') } | ConvertTo-Json
Invoke-RestMethod -Headers $headers -Method Put -Uri $unit -ContentType 'application/json' -Body $body
$live = Invoke-RestMethod -Headers $headers -Method Post -Uri "$unit/start"
Invoke-RestMethod -Method Post -Uri "http://$($live.endpoint.address)/echo" -Body 'hello w8s'
Invoke-RestMethod -Headers $headers -Uri "$unit/logs"
Invoke-RestMethod -Headers $headers -Method Post -Uri "$unit/stop"
Invoke-RestMethod -Headers $headers -Method Delete -Uri $unit
.\target\debug\wasmd.exe daemon stop
```

TCP is available on both platforms. It accepts only loopback IP addresses
and requires `--token-file` for every route. On Windows the default address
is `127.0.0.1:7808`. Port `0` asks the OS to select a port on each start.
Use a fixed port for an agent with a configured address.
The token is read once on startup and must contain 32–256 printable ASCII
bytes without spaces, with an optional trailing newline. Restart the
daemon to rotate it. Never forward the agent token to a guest.

## Manage the listener

`wasmd daemon` runs in the foreground by default. Use `-d` or `--detach` to
return to the shell once the listener is ready. Only one daemon can serve a
given `WASMD_CONFIG`. Run `wasmd daemon status --json` with that configuration
to read the actual listening address, PID and status.

To restore the listener at boot, run `wasmd autostart enable` before starting
the detached daemon. With an external boot manager, use `enable --external`.
Wasmd registers a detached daemon after it binds successfully. Restore
rereads the token file from its saved absolute path. Token contents stay out
of the boot registry. The agent controls recovery of individual workloads.
See the [Linux and Windows boot examples](autostart.md#register-the-node-api-daemon).

`wasmd daemon stop [--json]` stops the listener and removes its boot entry,
including a stale entry for a daemon that has exited. Running guests and
other boot entries are preserved. To clear the entire boot list and remove
the Wasmd-installed hook while leaving the daemon and guests running, use
`wasmd autostart disable`.

## Lifecycle contract

| Request | Result |
| --- | --- |
| `GET /v1/health` | API liveness. Check workload readiness separately. |
| `GET /v1/version` | Runtime name, binary version and API version. |
| `GET /v1/workloads` | All API-managed attempts in this configuration, including terminal ones. |
| `PUT /v1/workloads/{id}` | Snapshot the artifact and save an immutable spec. Return 201 on creation, 200 for an identical retry or 409 on conflict. |
| `POST /v1/workloads/{id}/start` | Launch once and wait for the supervisor handshake. Repeated calls return the current state. |
| `GET /v1/workloads/{id}` | Current state, labels, digest, instance ID, PID, endpoint and exit details. |
| `GET /v1/workloads/{id}/logs` | Last 65,536 bytes of combined guest output, decoded as UTF-8 with replacement, plus a `truncated` flag. |
| `POST /v1/workloads/{id}/stop` | Ask a live instance to stop, allowing up to five seconds before forced termination. Other states stay unchanged. |
| `DELETE /v1/workloads/{id}` | Terminate the instance and delete its snapshot, logs, metadata and private HTTP data. Repeated deletes return 200. |

Use one ID per execution attempt, such as `pod-uid-worker-3`. Use 1–63
lowercase ASCII letters, digits and hyphens, with an alphanumeric first
and last character. Keep your logical pod UID, container name and attempt
number in labels. A PID or `instance_id` is only diagnostic.

1. Create the attempt and call `start`. After a lost response, retry with
   the same ID. A short-lived command may already have exited on return.
2. Poll its status or reconcile against the list. `created`, `pending`,
   `starting` and `running` are nonterminal. HTTP `endpoint.address` is the
   node-local dial address. `endpoint.published` gives the published bind
   address when configured. Commands have no HTTP endpoint.
3. `exited` means success with exit code zero. `failed` includes an exit code
   and reason when available. An initial startup failure returns HTTP 422.
   Read the record and logs before deciding whether to retry. `stopped`
   also covers loss of the supervisor while a service was live.
4. Allocate a **new ID** for intentional restarts and upgrades. Starting a
   terminal attempt cannot replay it. Delete old attempts after collecting
   logs. Deletion ends deduplication for that ID, so avoid reusing it.

The daemon records a start claim before launching. If interrupted in that
window, it can report a failed attempt without having run the guest. Check
external side effects before issuing a new ID for a job. This API does
not guarantee exactly-once effects across machine failures.

## Workload options and boundaries

`PUT` accepts a JSON object up to 64 KiB with `Content-Type: application/json`.
All other requests have empty bodies. Query parameters are unsupported.
Errors use `{"error":{"code":"...","message":"..."}}`.

- `source` names a pre-staged binary under `--module-dir`. Use slash-separated
  relative components containing only ASCII letters, digits, dots, underscores
  and hyphens, with a lowercase `.wasm` extension. Absolute paths, dot
  segments, paths outside the directory and URLs are rejected. The limit is
  256 MiB. Optionally pin `sha256` to 64 hex digits with an optional `sha256:`
  prefix. Wasmd validates the header at creation and loads the guest on start.
  The daemon accepts only staged paths. An orchestrator can resolve a
  published `NAME:VERSION`, stage the binary as `<sha256>.wasm` and supply
  the matching `sha256`. Wubernetes also includes the selected reference
  in the `w8s.module` label. The daemon needs no access to the publisher's
  local version store.
- `labels` and `environment` map strings to strings. `args` is a string list.
  Values are literal. Compose interpolation and implicit host environment
  inheritance are disabled for API input. The status omits arguments and
  environment values. Keep secrets out of labels and guest logs.
- `ports` accepts one [Compose-style binding](compose.md). Explicitly use
  `127.0.0.1:0:8080` for a loopback-only ephemeral port. Omitting the host
  IP in a published binding exposes it on all IPv4 interfaces. With no
  binding, auto-detected HTTP components use an internal loopback port.
- `allow_http`, `allow_tcp`, `allow_tls` and `allow_dns` grant outbound access.
  Use [network permissions](network.md) sparingly. The API accepts no
  host mounts, builds, environment files or shell commands.
- HTTP `/data` is temporary storage for one attempt. Stop retains it. Delete
  removes its owned volume after checking active leases. If another process
  still uses that volume, release the lease and retry deletion after HTTP 409.
- Set process resource limits with `cpus` and `mem_limit`, both strings.
  Wasmd applies neither limit by default. See the
  [service limits](compose.md#service-limits) for platform requirements.
- `lifecycle` is a string. Set `timeout_ms` to a positive integer to limit
  execution time in milliseconds. Wasmd sets no execution timeout by default.

Use a private `WASMD_CONFIG` and an administrator-controlled module
directory. The configuration holds the generated manifest, including
plaintext guest arguments and environment, and runtime control credentials.
Protect it with the OS account's permissions. Every authorized caller can
manage all workloads in this daemon. Keep the API local to a trusted agent.

Each workload runs under its own supervisor and appears in `wasmd ps -a` once launched.
The node API cannot target unrelated CLI or Compose instances. Stop and
delete API workloads through the API so the agent retains their history.
Stopping only the daemon leaves supervised guests running. Restart with
the same configuration to recover them. A host reboot or a service manager
that terminates the whole process group can also stop guests. API launches
are excluded from Wasmd autostart. The agent decides what to recreate.
