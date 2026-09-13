//! Explicit-backend Component Model acceptance runner; no altered dispute policy.
use std::{fs, path::PathBuf};
use wasmd::ExecutionBackend;
use wasmd_spec_test::component::{ComponentSuiteProfile, run_component_suite_with_backend};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(
        args.len(),
        5,
        "usage: wasmd-component-spec-test ROOT REPORT interpreter|cranelift sync|async"
    );
    let backend = match args[3].as_str() {
        "interpreter" => ExecutionBackend::Interpreter,
        #[cfg(feature = "cranelift")]
        "cranelift" => ExecutionBackend::Cranelift,
        _ => panic!("unsupported backend"),
    };
    let profile = match args[4].as_str() {
        "sync" => ComponentSuiteProfile::Synchronous,
        "async" => ComponentSuiteProfile::Async,
        _ => panic!("unsupported profile"),
    };
    let report = run_component_suite_with_backend(&args[1], profile, None, backend).unwrap();
    let path = PathBuf::from(&args[2]);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(
        path,
        format!(
            "{}\nBackend: {backend:?} (may include interpreter fallback).\n",
            report.markdown_named("Component Model")
        ),
    )
    .unwrap();
    println!(
        "backend={backend:?} profile={profile:?} files={} passed={} failed={}",
        report.file_count(),
        report.passed(),
        report.failed()
    );
    if report.failed() != 0 {
        std::process::exit(1);
    }
}
