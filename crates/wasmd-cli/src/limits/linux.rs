//! One transient systemd scope per guest. The manager reaps it when empty.
use super::Limits;
use crate::CliError;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    process::{self, Command},
    thread,
    time::{Duration, Instant},
};

const CGROUPS: &str = "/sys/fs/cgroup";

pub(super) fn apply(limits: &Limits) -> Result<(), CliError> {
    if !Path::new(CGROUPS).join("cgroup.controllers").is_file() {
        return Err(CliError::input(
            "process limits require cgroup v2 mounted at /sys/fs/cgroup",
        ));
    }
    // PIDs are local to a namespace. A container may see the host's bus
    // socket or procfs even when its own PID 1 is not the system manager.
    let pid = process::id();
    let status = fs::read_to_string("/proc/self/status")
        .map_err(|e| CliError::input(format!("cannot read /proc/self/status: {e}")))?;
    let field = |key: &str| status.lines().find_map(|line| line.strip_prefix(key));
    if field("Tgid:").and_then(|s| s.trim().parse().ok()) != Some(pid)
        || !fs::read_to_string("/proc/1/comm").is_ok_and(|name| name.trim() == "systemd")
    {
        return Err(CliError::input(
            "process limits require systemd running as PID 1 in the same PID namespace",
        ));
    }
    let uid = field("Uid:")
        .and_then(|ids| ids.split_ascii_whitespace().nth(1))
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| CliError::input("cannot determine effective user ID for process limits"))?;
    let unit = format!("wasmd-{pid}.scope");
    let output = scope_command(uid, pid, &unit, limits)
        .output()
        .map_err(|e| CliError::input(format!("process limits require systemd and busctl: {e}")))?;
    if !output.status.success() {
        let manager = if uid == 0 { "system" } else { "user" };
        return Err(CliError::input(format!(
            "cannot create {unit} for process limits (check the systemd {manager} bus): {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    // StartTransientUnit only queues a job. Wait for our own PID to move, then
    // check the kernel settings in case systemd lacks a delegated controller.
    let start = Instant::now();
    loop {
        let membership = fs::read_to_string("/proc/self/cgroup")
            .map_err(|e| CliError::input(format!("cannot read /proc/self/cgroup: {e}")))?;
        if let Some(path) = scope_path(&membership, &unit) {
            return verify(&path, limits);
        }
        if start.elapsed() >= Duration::from_secs(5) {
            return Err(CliError::input(format!(
                "systemd did not move this process into {unit}, check cgroup v2 delegation"
            )));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn scope_command(uid: u32, pid: u32, unit: &str, limits: &Limits) -> Command {
    let count = 2 + u8::from(limits.cpu_millis.is_some()) + u8::from(limits.memory_bytes.is_some());
    let mut command = Command::new("busctl");
    // Use the local system or XDG runtime socket, never a redirected bus.
    command.env_remove("DBUS_SYSTEM_BUS_ADDRESS");
    command.env_remove("DBUS_SESSION_BUS_ADDRESS");
    command.args([
        if uid == 0 { "--system" } else { "--user" },
        "--allow-interactive-authorization=no",
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        "ssa(sv)a(sa(sv))",
        unit,
        "fail",
        &count.to_string(),
        "PIDs",
        "au",
        "1",
        &pid.to_string(),
        "CollectMode",
        "s",
        "inactive-or-failed",
    ]);
    if let Some(millis) = limits.cpu_millis {
        command
            .args(["CPUQuotaPerSecUSec", "t"])
            .arg((u64::from(millis) * 1000).to_string());
    }
    if let Some(bytes) = limits.memory_bytes {
        command.args(["MemoryMax", "t"]).arg(bytes.to_string());
    }
    command.arg("0"); // Empty auxiliary units array.
    command
}

fn scope_path(membership: &str, unit: &str) -> Option<PathBuf> {
    let path = Path::new(
        membership
            .lines()
            .find_map(|line| line.strip_prefix("0::/"))?,
    );
    (path.ends_with(unit) && path.components().all(|c| matches!(c, Component::Normal(_))))
        .then(|| Path::new(CGROUPS).join(path))
}

fn verify(path: &Path, limits: &Limits) -> Result<(), CliError> {
    let unavailable = |name: &str| {
        CliError::input(format!(
            "systemd did not enforce {name} in {}, check cgroup v2 controller delegation",
            path.display()
        ))
    };
    if let Some(millis) = limits.cpu_millis {
        let value = fs::read_to_string(path.join("cpu.max")).map_err(|_| unavailable("cpu.max"))?;
        let mut fields = value.split_ascii_whitespace();
        let mut number = || {
            fields
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .map(u128::from)
                .ok_or_else(|| unavailable("cpu.max"))
        };
        let quota = number()?;
        let period = number()?;
        // systemd adjusts the period for very small quotas. Allow sub-µs rounding.
        if quota == 0 || (quota * 1000).abs_diff(period * u128::from(millis)) >= 1000 {
            return Err(unavailable("cpu.max"));
        }
    }
    if let Some(bytes) = limits.memory_bytes {
        let value =
            fs::read_to_string(path.join("memory.max")).map_err(|_| unavailable("memory.max"))?;
        // Memory is charged in pages. Reject "max" and any weaker limit.
        if !value.trim().parse::<u64>().is_ok_and(|max| max <= bytes) {
            return Err(unavailable("memory.max"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(uid: u32, cpu_millis: Option<u32>, memory_bytes: Option<u64>) -> String {
        let limits = Limits {
            cpu_millis,
            memory_bytes,
        };
        let command = scope_command(uid, 42, "wasmd-42.scope", &limits);
        assert_eq!(command.get_program(), "busctl");
        command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn creates_a_collectible_scope_for_only_the_guest_pid() {
        assert_eq!(
            arguments(1000, Some(1250), Some(8_589_934_592)),
            "--user --allow-interactive-authorization=no call org.freedesktop.systemd1 \
             /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager StartTransientUnit \
             ssa(sv)a(sa(sv)) wasmd-42.scope fail 4 PIDs au 1 42 CollectMode s inactive-or-failed \
             CPUQuotaPerSecUSec t 1250000 MemoryMax t 8589934592 0"
        );
        let cpu = arguments(0, Some(1), None);
        assert!(cpu.starts_with("--system "));
        assert!(cpu.contains(" fail 3 PIDs "));
        assert!(cpu.ends_with("inactive-or-failed CPUQuotaPerSecUSec t 1000 0"));
        let memory = arguments(1000, None, Some(16_777_216));
        assert!(memory.contains(" fail 3 PIDs "));
        assert!(memory.ends_with("inactive-or-failed MemoryMax t 16777216 0"));
    }

    #[test]
    fn verifies_only_the_new_unified_scope() {
        let unit = "wasmd-42.scope";
        assert_eq!(
            scope_path("0::/system.slice/wasmd-42.scope\n", unit).unwrap(),
            Path::new("/sys/fs/cgroup/system.slice/wasmd-42.scope")
        );
        for other in [
            "1:cpu:/wasmd-42.scope",
            "0::/system.slice/wasmd-43.scope",
            "0::/../wasmd-42.scope",
        ] {
            assert!(scope_path(other, unit).is_none());
        }
    }

    #[test]
    fn refuses_missing_unlimited_or_weaker_controllers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let limits = Limits {
            cpu_millis: Some(500),
            memory_bytes: Some(16_777_216),
        };
        fs::write(path.join("cpu.max"), "50000 100000\n").unwrap();
        assert!(verify(path, &limits).is_err());
        for invalid in ["max", "33554432"] {
            fs::write(path.join("memory.max"), invalid).unwrap();
            assert!(verify(path, &limits).is_err());
        }
        fs::write(path.join("memory.max"), "16777216\n").unwrap();
        verify(path, &limits).unwrap();
        for invalid in ["max 100000", "100000 100000"] {
            fs::write(path.join("cpu.max"), invalid).unwrap();
            assert!(verify(path, &limits).is_err());
        }
    }
}
