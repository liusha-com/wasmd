//! Command-line entry point for the Core WAST conformance runner.

use std::{fs, path::PathBuf};

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let root = arguments
        .next()
        .map_or_else(|| PathBuf::from("../spec/test/core"), PathBuf::from);
    let report_path = arguments.next().map_or_else(
        || PathBuf::from("target/core-conformance.md"),
        PathBuf::from,
    );
    let backend_name = arguments.next().unwrap_or_else(|| "interpreter".into());
    let backend = match backend_name.to_str() {
        Some("interpreter") => wasmd::ExecutionBackend::Interpreter,
        #[cfg(feature = "cranelift")]
        Some("cranelift") => wasmd::ExecutionBackend::Cranelift,
        _ => {
            eprintln!("backend must be interpreter or cranelift (requires --features cranelift)");
            std::process::exit(2);
        }
    };
    let profile = arguments.next().unwrap_or_else(|| "core".into());
    if !matches!(profile.to_str(), Some("core" | "threads")) || arguments.next().is_some() {
        eprintln!(
            "usage: wasmd-spec-test [suite-path] [report-path] [interpreter|cranelift] [core|threads]"
        );
        std::process::exit(2);
    }
    let result = if profile == "threads" {
        wasmd_spec_test::threads::run_suite(&root, backend)
    } else {
        wasmd_spec_test::run_suite_with_backend(&root, backend)
    };
    let (report, coverage) = result.unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(2);
    });
    if let Some(parent) = report_path.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| {
            eprintln!("{}: {error}", parent.display());
            std::process::exit(2);
        });
    }
    let text = format!(
        "{}\n## Execution backend\n\n- Backend: {backend:?} (includes interpreter fallback)\n- Compilation-event definition coverage: native={}, hybrid={}, interpreted={}\n- Native arithmetic sites: {}\n- Counts describe available compiled code, not dynamic execution coverage.\n",
        report.markdown_named(if profile == "threads" {
            "Threads"
        } else {
            "Core"
        }),
        coverage.native,
        coverage.hybrid,
        coverage.interpreted,
        coverage.native_sites
    );
    let text = if profile == "threads" {
        format!(
            "{text}\n## Pinned Threads profile\n\n- Upstream revision: {}\n- Complete source manifest verified before execution; no fixture rewriting.\n- Explicit features: shared-memory, atomics, atomic-wait-notify.\n- Nested thread assertions included; isolated Stores and script registries.\n- Per-file cooperative timeout: 30 seconds; maximum 64 agents.\n",
            wasmd_spec_test::threads::REVISION
        )
    } else {
        text
    };
    fs::write(&report_path, text).unwrap_or_else(|error| {
        eprintln!("{}: {error}", report_path.display());
        std::process::exit(2);
    });
    println!(
        "backend={backend:?} files={} passed={} failed={} skipped=0 report={}",
        report.file_count(),
        report.passed(),
        report.failed(),
        report_path.display()
    );
    if report.failed() != 0 {
        std::process::exit(1);
    }
}
