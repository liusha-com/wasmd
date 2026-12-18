# Deploying with wasmd.yaml

Run `wasmd compose up` from the directory containing `wasmd.yaml`. It starts the
project in the foreground and streams each service's stdout and stderr with a
service-name prefix. Press Ctrl+C to stop the project. `wasmd compose` is shorthand
for `wasmd compose up`. Append `-d` or `--detach` to either form for background execution.

The [two-service example](../examples/compose/wasmd.yaml) includes the Wasm binaries
and their WAT sources.

```sh
cd examples/compose
wasmd compose config
wasmd compose up -d
wasmd compose ps
```

Open <http://localhost:8080/> and send a message from the page. The browser
posts to `/echo` on the same origin. The gateway uses the fixed backend address
`catalog:8137`. Only `POST /echo` adds a line to the history volume.
To send a request from the terminal, use the public gateway address.

```sh
curl --data 'hello' http://localhost:8080/echo
wasmd compose down
wasmd compose logs --tail 5 backend
wasmd volume inspect echo-demo_history
```

| Command | Effect |
| --- | --- |
| `wasmd build [SERVICE...]` | [Build local Rust services](build.md) without starting them. |
| `wasmd compose up -d --build` | Build the configured services before applying the deployment. |
| `wasmd compose up -d` | Start a background project or apply changes to one that is already running. |
| `wasmd compose -f FILE up` | Select a different manifest. Its canonical path identifies the running project. |
| `wasmd compose config` | Check references, dependencies, mounts and networks before startup. Render settings with guest environment values redacted. Use `--services` to list service names. |
| `wasmd compose ps` | List running services, their published ports and their internal guest ports. |
| `wasmd compose ps --all` (`-a`) | Include failed, stopped and successfully exited services until the project is taken down. |
| `wasmd compose ps --quiet` (`-q`) | Print only running instance IDs. Combine with `-a` to include all project instances. |
| `wasmd compose logs -f [SERVICE...]` | Follow selected logs, or all services by default. Ctrl+C detaches the viewer. Use `--tail N` for the last N lines per service. |
| `wasmd compose down` | Stop services in reverse launch order. Keep volume data and log files. |
| `wasmd compose down --remove` | Stop services, then permanently delete eligible project volumes. Keep log files. |

`wasmd compose up -d` prints the resulting project's instance IDs, one per
line in service name order. This includes unchanged services and completed
jobs. Foreground `up` reports IDs on stderr alongside service logs.
Both forms of `wasmd compose down` print the IDs of the records they remove.
An empty project produces no IDs. Build progress, the log directory and volume
cleanup messages go to stderr. With `--json`, detached `up` and `down` return
the IDs in an `instances` array.

After shutdown, use `wasmd compose logs` to read the retained output.

To [start services at boot](autostart.md), run `wasmd autostart enable` before
`wasmd compose up -d`. Wasmd remembers the HTTP services that reached readiness.
Stopping one service removes just that service from the list. Either form of
`compose down` removes the whole project from the list.

Run `wasmd ps` from any directory to list running instances across projects
sharing the same `WASMD_CONFIG`. This includes standalone `wasmd run` commands
and direct `.wasm` or `.wat` invocations. `wasmd ps -a` also lists exited
standalone instances and Compose services until their project is taken down.
The global table shows Compose names as `project/service`. You can pass
these directly to `wasmd logs`, `wasmd stop` and `wasmd rm`. For example,
`wasmd logs -f --tail 20 echo-demo/gateway` follows the current gateway
instance from any directory. Omit the target to include every instance in
`wasmd ps -a`. Use `wasmd compose logs` for service history across restarts.
If two projects share the same name, use a unique ID.

`wasmd compose ps` shows short service names only for the selected manifest,
identified by its canonical path. Use `-q` for IDs only or `--json` for an
object containing an `instances` array. Each entry has `id`, `name`,
`module`, `pid`, `status` and `ports`. Failed services also have `exit_code`
and `reason`. For example, a trapped command reports exit code `6` and
`WASMD_CLI_TRAP`. A guest that explicitly exits with the same code reports
`WASMD_CLI_PROCESS_EXIT`. The reason falls back to the OS exit description
when the child cannot report a diagnostic. The code can be null if the OS
did not provide one. With `-q --json`, entries are ID strings.

To stop a single service, run `wasmd stop echo-demo/gateway`. Its record stays
visible in `wasmd ps -a`, and its backend dependency keeps running.
HTTP requests in progress have up to 10 seconds to finish. Use
`wasmd stop -t 3 echo-demo/gateway` to allow three seconds, or `-t 0` for
an immediate stop.
`wasmd rm echo-demo/gateway` removes the stopped instance's record.
`wasmd rm -f echo-demo/gateway` stops and removes the service in one command.
Both commands preserve volumes and accept multiple targets. They print one
ID per line or return the IDs in an `instances` array with `--json`.
Identify each target by full ID, unique ID prefix, unique name or `project/service`.

To select a Compose file, place `-f FILE` before the Compose subcommand. After
`logs`, `-f` means follow. Foreground and detached projects append logs under
`deployments` in the Wasmd configuration directory.
`--json` sends foreground service output to stderr and reserves stdout for the
command result. `logs --json` emits one JSON object per line.

## Public and private services

```yaml
name: shop
services:
  frontend:
    source: https://github.com/OWNER/PROJECT/releases/download/v1.2.0/frontend.wasm
    ports: ["127.0.0.1:${PUBLIC_PORT:-8080}:8080"]
    depends_on: [billing]
    networks: [edge, backend]
    environment:
      BILLING_URL: http://billing:8081
  billing:
    source: ./private/billing.wasm
    expose: [8081]
    networks: [backend]
    volumes: ["billing-data:/data"]
    env_file: ./billing.env
    environment:
      LOG_LEVEL: "${LOG_LEVEL:-info}"
volumes:
  billing-data: # down --remove can permanently delete the billing records stored here.
networks:
  edge:
  backend:
    internal: true
```

Replace the public URL with a tagged release asset you own and copy the private
Wasm file to the indicated path on the server. For an existing GitHub Release,
`gh release upload v1.2.0 ./dist/frontend.wasm --repo OWNER/PROJECT` publishes
the selected file in your application's release. Wasmd reads local source files
directly on the deployment host.

Each service requires `source`. Use an absolute path, a path relative to the
manifest, a [published local version](#using-a-local-module-version), or a
tagged GitHub Release asset URL. Use the optional `sha256` field to verify
the exact bytes.
Release downloads have a 256 MiB size limit and a 120-second request timeout.
Wasmd verifies cached content on reuse, so a previously downloaded tag works
offline. Use a new tag or digest to deploy updated content. The cache lives in
`cache/github` under the Wasmd configuration directory. Run a small, working
mixed-source example with `wasmd compose -f examples/deployment/wasmd.yaml up`.

The optional `.env` next to the manifest supplies values for `${NAME}` and
`${NAME:-default}` in string fields. The invoking environment takes precedence.
Use `$$` for a literal dollar sign. Set `environment` to pass specific values
to a guest. Use `env_file` to grant variables from one file or a list of files.
Later files override earlier ones, and `environment` overrides all of them.
Relative file paths and bind mounts resolve from the manifest directory.

Use either a mapping or a list of `KEY=VALUE` strings for `environment`. Pass
guest arguments as a list under `args` or `command`. The short `depends_on` list waits for each
dependency to finish instantiation or bind its HTTP socket before launching its
dependents. A successful one-shot command leaves peers running.

## Service failures

By default a failed service stops the project (`on_failure: stop`). Set
`on_failure: isolate` on a service whose runtime failure should leave its
peers running. For example, an independent scheduled worker can fail while
the web service continues serving requests.

```yaml
services:
  web:
    source: ./web.wasm
    ports: ["127.0.0.1:8080:8080"]
  worker:
    source: ./worker.wasm
    on_failure: isolate
```

Isolation starts when that service has finished instantiation or bound its
listener. A runtime trap or nonzero exit marks the instance `failed`, clears
its PID and endpoint, and retains its exit details and logs. Wasmd does not
retry it automatically. Successful commands remain `exited`. Invalid manifests,
missing sources, failed initialization, bind failures and unsatisfied startup
dependencies still fail startup or trigger update rollback. Isolation does
not make a failed service satisfy a pending `depends_on`.

Inspect the failure, correct its cause, then explicitly retry the detached
project with the same manifest.

```sh
wasmd compose ps -a --json
wasmd compose logs --tail 100 worker
wasmd compose up -d
wasmd compose ps -a
```

The failed service gets a new instance ID. Unchanged healthy services keep
their IDs and PIDs. Check for partial writes before retrying a failed job.
When all services exit, the supervisor exits too. The records remain readable
until `compose down`, which keeps logs and volumes. After a failure with no
live supervisor, detached retry reuses a successful job record with the same
project, service name and module filename. This also protects completed jobs
across boot recovery. To deliberately rerun one, remove its exited record with
`wasmd rm <id>` before applying the project.

## Using a local module version

Run `wasmd module publish echo:1.0.0 ./echo.wasm` once on the deployment
host. Use the same `WASMD_CONFIG` for publishing and running the project.

```yaml
services:
  backend:
    source: "echo:1.0.0"
    ports: ["127.0.0.1:8080:8080"]
```

Publish the next binary with `wasmd module publish echo:2.0.0 ./echo.wasm`,
change `source` and run `wasmd compose up -d`. To roll back, restore
`source: "echo:1.0.0"` and run the same command. Update any explicit
`sha256` pin to match the selected version. Wasmd checks for missing or
corrupt versions and mismatched pins before replacing existing services.
Use an explicit named volume for data that must follow a service across
versions. A module rollback does not revert data written by a guest.

The original file can be moved or deleted after publishing. A `build`
section requires a file path as its output. Publish that file separately
before referencing it by version. See [local module versions](M9_PUBLIC_API_AND_CLI.md#local-module-versions).

## Applying changes

For a trusted source checkout, `wasmd compose up -d --build` first compiles
services with a [build section](build.md). A normal `up -d` and boot recovery
only read the existing artifacts. For services that declare `build`, Wasmd
checks the output bytes even when the filename stays the same. Replacing
an artifact can therefore trigger an update without a YAML change.

After editing `wasmd.yaml`, run `wasmd compose up -d` again from the same
directory, or select the same manifest with `-f`. The command re-reads the
invoking shell's variables, `.env` and each `env_file`. It starts new or
stopped services, removes services no longer declared and recreates services
whose settings or discovery routes changed. Unchanged running services keep
their instance IDs. Comments alone have no effect. Completed jobs run again
only when their own configuration changes while the project is running.

Wasmd checks the manifest and resolves all sources before stopping any service.
A replacement can briefly interrupt traffic on its port. If startup fails,
Wasmd reports the error and tries to restart the previous services with their
old settings. It keeps logs and volumes. It cannot undo writes made by a guest.
Use `wasmd compose ps` to check the result. With `--json`, a successful
`up -d` returns `started`, `updated` or `unchanged` in the `result` field.

For a foreground project, stop it with Ctrl+C before restarting it. When
upgrading a supervisor that predates `on_failure`, plan a maintenance window
and run `wasmd compose down` once before starting it with the new binary.
This clears job records, so check that any one-shot tasks are safe to run
again. The [MongoDB shutdown fix](../crates/wasmd-mongodb/README.md#client-shutdown)
also requires rebuilding the guest.

## Volumes

Declare a top-level volume and mount it in each service that needs it. In the
example, `billing-data` is stored as `shop_billing-data`. The project name defaults
to the manifest directory name. An explicit `name` on a volume selects the exact
storage name, and `external: true` requires an existing volume. Undeclared volume
names retain their original global names for compatibility. A host bind such as
`./files:/files` resolves relative to the manifest. Multiple mounts are supported.

`wasmd compose down --remove` deletes only volumes
that Wasmd recorded as created and owned by this manifest. These include declared
volumes with default or explicit names and automatically created HTTP data volumes.
Bind mounts, external volumes, undeclared global names, pre-existing volumes and
volumes from older releases without ownership records are preserved.

Wasmd records ownership when it creates the volume. Editing or deleting the
manifest does not change which volumes a cleanup at that same path can remove.
You can run `wasmd compose down --remove` after a plain `wasmd compose down` and retry it after other
services release their mounts. `wasmd compose down --remove --json` lists the
names in `removed_volumes` and `in_use_volumes`.

### Cleaning up volumes across projects

`wasmd volume prune` works across the current Wasmd configuration directory.
By default it selects unused volumes whose names consist of `run-` followed by
exactly 24 lowercase hexadecimal digits. This name check also matches volumes
from older releases and manually created volumes with matching names.

```sh
wasmd volume prune --dry-run
wasmd volume prune --all --dry-run --json
```

`--all` (`-a`) includes every unused named volume, including external volumes
and volumes belonging to stopped projects. Pruning asks for confirmation before
deleting data. Noninteractive use requires `--dry-run` or `--force` (`-f`).
`--force` skips only the prompt. Use `wasmd volume rm NAME [NAME...]` to
permanently delete specific volumes without a prompt. It refuses volumes in use.

With `--json`, a prune preview reports `candidate_volumes` and a completed prune
reports `removed_volumes`. Both include `in_use_volumes`.

The usage check covers current Compose and direct `wasmd run` processes sharing
the same Wasmd configuration directory. Older Wasmd processes and programs
accessing volume files directly may go undetected. Stop them before deleting
their data.

## Service networks

Services share a project-local `default` network unless they select networks
explicitly. WASI HTTP 0.2 and 0.3 clients can call peers by service name or a
network-specific alias at the guest port, for example `http://billing:8081`.
The resolver only supplies routes for networks shared by the caller and peer.
The [gateway example](../examples/compose/wasmd.yaml) uses `catalog` as an alias.

Each service has one HTTP handler. `ports` publishes it on a host address,
and host port `0` requests an available port. `expose` alone gives a handler a
guest port backed by an ephemeral loopback listener. An auto-detected HTTP
component without either field uses guest port 8080 on loopback. Local host
processes can reach loopback listeners. Network membership controls WASI HTTP
routing, without OS network namespaces or general TCP/UDP service discovery.

### Service limits

Both limits are optional and independent. Wasmd sets no quota by default.
The host, container or parent process can still impose limits. Zero is invalid.

| Service field | Runtime flag | Meaning |
| --- | --- | --- |
| `cpus` | `--cpus` | CPU time in cores, in increments of 0.001. For example, `0.5` allows half of one CPU. |
| `mem_limit` | `-m`, `--memory` | Memory budget for the service process. Use positive integer bytes or a binary unit such as `512m`, `512MiB` or `1g`. |

```yaml
services:
  web:
    source: ./web.wasm
    ports: ["127.0.0.1:8080:8080"]
    cpus: 1.5
    mem_limit: "${WEB_MEMORY:-512m}"
```

CPU and memory quotas apply to the service process, including the runtime
and all of its workers. Each Compose service has its own process. Wasmd
applies the quota before compiling the guest on foreground, detached and
boot launches. A requested quota that cannot be installed fails startup.
`compose config` checks the values without changing the host.

- **Linux** uses a [transient systemd scope](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html)
  and checks the resulting `cpu.max` or `memory.max` on cgroup v2. The host
  needs systemd as PID 1, `busctl` and the requested controllers. An
  unprivileged account needs a running user manager, its local D-Bus socket
  and delegated controllers. Root uses the system manager. [Memory charged
  before joining the scope](https://docs.kernel.org/admin-guide/cgroup-v2.html#memory-ownership)
  stays with the original group.
- **Windows** uses a Job Object. [CPU rates](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_cpu_rate_control_information)
  round down in units of 0.01% of the logical processors' total capacity.
  Rates below one unit or above host capacity are rejected. The memory
  budget limits [committed virtual memory](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_extended_limit_information).

Wasmd reads request bodies asynchronously before scheduling guest work.
For synchronous handlers it adds threads on demand, keeps one warm and
retires the others after 30 seconds idle. There is no fixed limit on the
number of waiting requests. Buffered requests consume process memory.
For public services, consider limiting incoming connections at a reverse proxy.

Commands and HTTP requests have no execution deadline by default.
Set `timeout_ms` to a positive integer to limit each execution in milliseconds.
For example, `timeout_ms: 5000` is equivalent to `wasmd run --timeout-ms 5000`.
The HTTP deadline covers guest initialization, execution and async suspension.
Queueing, incoming uploads and response delivery are outside that deadline.
Network operations have their own timeouts.

The CLI option `--max-memory-pages` limits each Wasm linear memory. Module maxima,
runtime safety checks and explicit pool or snapshot budgets still apply.

### Standard WASI Preview 3 HTTP

Use `build: {lib: true}` with a Rust HTTP library
and set `ports` or `expose`. Wasmd detects `wasi:http/handler@0.3.x` and
creates a fresh instance per request. See the [Rust example](../examples/wasip3-http/)
for a complete project that runs with `wasmd compose up -d --build`.

### Persistent HTTP workers

Set `ports` or `expose` to select HTTP execution. The [Rust HTTP bindings](../crates/wasmd-http/)
export `wasmd-http-handle` or `wasmd-http-poll` from a `wasm32-wasip3`
or `wasm32-wasip2` component. For the Preview 3 default, install the target
on Rust 1.100 or newer. Set `build: {target: wasm32-wasip2, lib: true}`
to retain a Preview 2 build. Existing Core modules keep their `wasmd_http_handle` and
`wasmd_http_poll` exports.

```yaml
services:
  api:
    source: ./api.wasm
    ports: ["127.0.0.1:8080:8080"]
    lifecycle: persistent
```

The `lifecycle` field maps to `--lifecycle` and accepts `fresh`, `pool`,
`snapshot` or `persistent`. An SDK component exporting `wasmd-http-poll` or a Core module exporting `wasmd_http_poll` uses
`persistent` automatically and rejects the other policies. A single
instance interleaves requests and shares application state across them.
Each suspended request can time out independently. For
graceful shutdown, stop the service first with `wasmd stop -t 10 PROJECT/api`
using your project name. Direct `compose down` can interrupt active requests.
See [async worker lifetimes](M20_INSTANCE_LIFECYCLE.md#asynchronous-core-http-workers).

With the serial handler and `persistent`, a worker handles requests serially
in one instance. Each worker has its own memory and client pool.
Any worker can receive any request. Keep user-specific state local to the
request. Traps, execution timeouts and invalid responses
discard that worker's instance. Retiring an idle worker releases its instance.
The default `fresh` policy creates a new instance per request. Legacy
`_start` services and WASI HTTP components reject `persistent`.

See the [jobs API manifest](../examples/mongodb-http/wasmd.yaml) for a
database example. Allow enough time for initial authentication when setting a deadline.
The listener becomes ready before the first database connection. Check
`/ping` on each worker to warm its pool and verify connectivity.

### Outbound network permissions

Grant each service only the destinations it needs. All lists default to
empty. Compose passes each entry separately to the service's `wasmd run`
process, before the guest arguments.

| Service field | Value | Effect |
| --- | --- | --- |
| `allow_http` | List of authorities | External WASI HTTP requests |
| `allow_tcp` | List of `HOST:PORT` strings | `--allow-tcp` for raw TCP and address lookup |
| `allow_tls` | List of `HOST:PORT` strings | `--allow-tls` for verified TLS and address lookup |
| `allow_dns` | List of hostnames | `--allow-dns` for address, TXT and MongoDB SRV queries |
| `tls_ca` | One host path | `--tls-ca` replaces system roots with a PEM bundle. Requires `allow_tls` |

For example, run the [MongoDB guest](../examples/mongodb-official/) against
a TLS server using a private CA. Set the credentials in the parent environment
or in the project's `.env` file.

```yaml
services:
  probe:
    source: ./wasmd-mongodb-official.wasm
    allow_tls: ["${DB_HOST:-localhost}:27017"]
    tls_ca: ./certs/ca.pem
    environment:
      MONGO_HOST: "${DB_HOST:-localhost}"
      MONGO_USERNAME: "${MONGO_USERNAME}"
      MONGO_PASSWORD: "${MONGO_PASSWORD}"
```

Relative CA paths use the directory containing the manifest, including when
you select it with `-f`. The host reads the PEM file at startup. The guest
needs no volume mount for it. Omit `tls_ca` to use system roots.

For a local plaintext server, replace `allow_tls` with `allow_tcp`, remove
`tls_ca` and set `MONGO_TLS: "false"` under `environment`. For a
`mongodb+srv://` URI, use `allow_dns` for the seed name and `allow_tls`
for every advertised node and port. Discovery alone grants no connection.

`network_mode: none` and services attached only to `internal: true`
networks reject outbound grants. Components can use `allow_tcp` for address
lookup and TCP. Host TLS and independent DNS grants require the Wasmd SDK
network interface or its legacy Core equivalent.
See [guest networking](network.md) for the full permission model.

## Running a WASI HTTP service

`wasmd run` automatically serves a standalone WASI HTTP or SDK HTTP component on
`0.0.0.0:8080`. Use `-p` for an explicit port mapping or to serve a legacy
Core Preview 1 HTTP module. Use `--invoke NAME` to invoke an export as a command.

```sh
wasmd run -e LOG_LEVEL=info ./api.wasm -p 127.0.0.1:8080:8080 -v api-data:/data
```

`-p` accepts one TCP mapping in the form `[HOST_IP:]HOST_PORT:GUEST_PORT`.
`-v` accepts `NAME:/guest/path` or `HOST_PATH:/guest/path`.
Named volumes persist under the Wasmd configuration directory. HTTP services
without an explicit `/data` mount get one based on the local artifact path.
Manage named volumes with `wasmd volume create NAME`, `wasmd volume ls` and
`wasmd volume inspect NAME`. `WASMD_CONFIG` overrides the default
`~/.wasmd` directory.

Each component request has an independent Store and optional deadline. Grant
outbound HTTP access with `--allow-http AUTHORITY`. See `wasmd run --help-all`
for request limits and other HTTP options.
