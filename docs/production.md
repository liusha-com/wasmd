# Running Wasmd 0.5.1 on a Linux host

Use one unprivileged account and a persistent `WASMD_CONFIG` directory per trust
boundary. The directory contains deployment state, control tokens, logs, cached
modules and volumes. Keep it private and outside the guest's mounts. Use the
same account, directory and absolute manifest path for operational commands.

For automatic restoration of detached services at boot, see
[Wasmd autostart](autostart.md). Choose one startup method per project.
The foreground systemd unit below provides ongoing supervision and restart
policies for a single project.

## Stage the service

1. Set `TRUSTED_COMMIT` to the full commit hash from a trusted source. Download
   both Linux archives and `SHA256SUMS` into a clean directory. Use a trusted copy of
   [verify-release.sh](../scripts/verify-release.sh) with an authenticated `gh`
   CLI to check both archives before installing the matching binary. Keep the
   previously tested executable and application files for rollback.

   ```sh
   bash scripts/verify-release.sh ./release liusha-com/wasmd refs/tags/v0.5.1 "$TRUSTED_COMMIT"
   ```

2. Put the manifest and reviewed Wasm artifacts in a directory writable only
   by the operator. For a GitHub Release asset, use a versioned URL and a
   `sha256` from a trusted build. Local files also accept `sha256`. Keep secrets
   out of arguments and version control. Restrict the service's `env_file` and
   logs to the service account.
3. Set a stable project name and declare persistent volumes. Back up data with
   the application quiesced. Test restoring the backup before a schema change.

This example assumes the `wasmd` account can read `/srv/wasmd/demo/wasmd.yaml`
and the [sample component](../examples/server.wasm) beside it.

```yaml
name: demo
services:
  web:
    source: ./server.wasm
    ports: ["127.0.0.1:8080:8080"]
    volumes: ["state:/data"]
    timeout_ms: 5000
volumes:
  state: {}
```

Standalone HTTP components without `-p` listen on `0.0.0.0:8080`. Bind explicitly
to loopback behind a TLS reverse proxy. Set request size, connection count and
read/write timeouts at the proxy. Without `timeout_ms`, a guest can run
indefinitely, even under a CPU quota. The example allows five seconds per
execution. Guest deadlines do not bound HTTP transport I/O. Size the
host's memory and CPU limits using measured peak traffic and
leave room for request bodies, workers and the runtime.

Wasmd schedules requests automatically, with no fixed backlog limit.
Use [service limits](compose.md#service-limits) to set optional CPU and
memory quotas independently. When using a custom systemd unit,
choose where to enforce CPU and memory quotas. Setting `CPUQuota=` and
`MemoryMax=` on a supervisor unit covers the whole project in its cgroup.
Per-service Compose quotas move individual processes to separate scopes.

## Supervise the foreground process

Example `/etc/systemd/system/wasmd-demo.service` for a host with systemd and an
existing `wasmd` account. Adjust the paths to match the host. This example uses
managed volumes. If a service needs a writable bind mount, allow that specific
path in the unit as well.

```ini
[Unit]
Description=Wasmd demo
After=network-online.target
Wants=network-online.target

[Service]
Type=exec
User=wasmd
WorkingDirectory=/srv/wasmd/demo
Environment=WASMD_CONFIG=/var/lib/wasmd-demo
StateDirectory=wasmd-demo
StateDirectoryMode=0700
UMask=0077
ExecStartPre=/usr/local/bin/wasmd compose config --services
ExecStart=/usr/local/bin/wasmd compose up
ExecStop=/usr/local/bin/wasmd compose down
Restart=on-failure
RestartSec=5
TimeoutStopSec=45
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ProtectHome=yes

[Install]
WantedBy=multi-user.target
```

Run Compose in the foreground so systemd can observe its exit. A failed
service stops the project by default. For independent workers, consider
[`on_failure: isolate`](compose.md#service-failures). Monitor
`wasmd compose ps -a --json` for failed workers even while the web endpoint
is healthy. A successful one-shot command can exit while peers continue
running. Check application readiness separately.

After installing the unit, have the host operator reload systemd and start the
service. Keep traffic off the new instance until checks pass.

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now wasmd-demo.service
sudo -u wasmd env WASMD_CONFIG=/var/lib/wasmd-demo /usr/local/bin/wasmd compose -f /srv/wasmd/demo/wasmd.yaml ps -a
curl --fail --max-time 5 http://127.0.0.1:8080/health
```

The sample returns `{"status":"ok"}`. Replace that probe with a readiness check
for your application's real dependencies. Test a write, restart, and verify
the read before switching traffic. Monitor HTTP errors, latency, restarts,
memory and disk usage. Compose appends service logs under
`$WASMD_CONFIG/deployments`. Plan retention for those files separately from
the journal. See the [systemd service](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html)
and [execution](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html)
references for host settings.

## Upgrade and rollback

Drain traffic first. Stop the unit, take an application-consistent backup,
replace the executable and application files, then start the unit and repeat
the checks. Plain `compose down` keeps volumes. Avoid `down --remove` and
`volume prune` during upgrades. If readiness or data checks fail, keep traffic
drained, stop the unit and restore the previous files. Restore compatible data
from backup when a migration prevents the older app from reading it.
