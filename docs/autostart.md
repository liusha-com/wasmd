# Start Wasmd services at boot

Enable boot restoration once per account and configuration directory. Install
the binary at a stable path and keep the application files available before
login. The platform hook runs `wasmd autostart restore` once at boot. The
detached node API daemon, HTTP services and Compose supervisors keep running after
the launcher exits. For automatic recovery after a crash during normal operation,
see the [foreground systemd example](production.md#supervise-the-foreground-process).

## Set up the account

- **Linux with systemd**. Use an unprivileged account. Check
  `loginctl show-user "$(id -u)" -p Linger`. If needed, have the administrator
  run `loginctl enable-linger USER` so the [user manager starts before login](https://www.freedesktop.org/software/systemd/man/latest/loginctl.html).
  Wasmd checks this setting and leaves it unchanged. `enable` installs a
  user unit under `$XDG_CONFIG_HOME/systemd/user` or
  `~/.config/systemd/user`. Running as root installs a system unit under
  `/etc/systemd/system` and runs the services as root. Use the same account
  for every step. With WSL the unit runs when the systemd-enabled distribution
  starts. Windows boot alone may leave the distribution stopped.
- **Windows**. Run `enable` and `disable` in an elevated terminal as the same
  user that manages the services. Task Scheduler requires an administrator
  to create a [boot trigger](https://learn.microsoft.com/en-us/windows/win32/taskschd/boottrigger).
  The task runs as that user with limited privileges. [S4U logon](https://learn.microsoft.com/en-us/windows/win32/taskschd/principal-logontype)
  stores no password and restricts access to network resources and encrypted
  files. Use local files and test any remote dependencies under the boot account.
- **Other boot managers**. Use `wasmd autostart enable --external` to keep the
  list without installing a hook. Configure the boot manager to run the absolute
  binary path with `autostart restore` and the same `WASMD_CONFIG`. Allow the
  detached processes to survive the launcher's exit.

## Register services

From the repository root, after completing the account setup, run

```sh
wasmd autostart enable
wasmd run -d -p 127.0.0.1:8081:8080 examples/server.wasm
wasmd compose -f examples/compose/wasmd.yaml up -d
wasmd autostart status --json
wasmd ps
```

Registration starts with the next successful detached launch. Existing
instance records omit launch arguments. To include services already running
when you enable the feature, restart them once with `-d` during a maintenance
window. Repeating `enable` updates the executable path and retains the list.

- **Standalone**. Wasmd saves the original working directory and command
  arguments, including literal `-e` values and guest arguments. `--inherit-env`
  looks up the variable again in the boot environment. Interactive shell
  variables may be absent at boot.
- **Compose**. Wasmd saves the canonical manifest path and the names of ready
  HTTP services. A restore rereads the manifest, `.env` and `env_file` files,
  preserving dependency order among those services. Completed jobs, services
  stopped by the operator and new names added later stay out of the list.
  Run `compose up -d` to apply changes after restore. This also starts new
  commands and retries failed services. A command worker with
  [failure isolation](compose.md#service-failures) still requires explicit
  startup after a reboot. Compose restores only registered HTTP services.
- **Credentials**. Keep `WASMD_CONFIG` private and outside guest mounts.
  The default is `~/.wasmd`. The file `autostart/state.json` contains sensitive
  launch data. On Unix the directory is created with mode `0700` and the file
  with mode `0600`. On Windows restrict access through the directory ACL.
  Prefer a protected Compose `env_file` for database passwords.

## Register the node API daemon

On Linux, use the default private Unix socket. Run these commands from the
repository root with a Wasmd binary installed at a stable path.

```sh
wasmd autostart enable
wasmd daemon -d --module-dir examples/compose
wasmd daemon status --json
```

On Windows, run the following in an elevated PowerShell terminal from the
repository root. Task Scheduler uses the configuration directory selected
when you run `enable`. This example assumes you have created the
[private token file](runtime-api.md#try-it-on-windows).

```powershell
$env:WASMD_CONFIG = Join-Path $HOME '.wasmd-w8s-demo'
$token = Join-Path $env:WASMD_CONFIG 'node.token'
wasmd autostart enable
wasmd daemon -d --module-dir examples\compose --listen 127.0.0.1:7808 --token-file $token
wasmd daemon status --json
```

Only a successful detached daemon launch registers the listener. Foreground
launches leave the boot list unchanged. The same registration rules apply
with `enable --external`. Restore starts at most one daemon per configuration
and rereads the token from its saved absolute path. The registry stores no
token contents. Use a fixed TCP port if the agent needs a stable address.
Port `0` can yield a different address on each launch. Restoring the listener
leaves workload starts to the node agent.

## Check and change the list

`wasmd autostart status` shows the saved configuration. Use `wasmd ps` for
live guests and `wasmd daemon status` for the daemon's PID, status and
actual listening address. The hook name is `wasmd-<hash>`, with a `.service`
suffix on Linux. Inspect it in Task Scheduler or with
`systemctl --user list-unit-files 'wasmd-*.service'` for a Linux user unit.

`wasmd autostart restore` is safe to repeat. It skips running instances and
projects. If a launch fails, Wasmd attempts the remaining entries and exits
with code 8, listing failures. Check the manifest, module paths, logs, port
availability and boot environment. Correct the issue and retry the command.

`wasmd stop` and `wasmd rm` remove the selected services from future boots.
`wasmd compose down` removes the whole project. `wasmd daemon stop` stops
the daemon and removes its entry even if the process already exited.
Other boot entries and running guests are preserved. To remove the platform hook
and clear all entries while keeping current processes running, use
`wasmd autostart disable`. With `--external` also remove the boot command
from your external manager.
