use super::*;

#[test]
fn component_runner_uses_the_selected_backend() {
    #[allow(unused_mut)]
    let mut backends = vec![wasmd::ExecutionBackend::Interpreter];
    #[cfg(feature = "cranelift")]
    backends.push(wasmd::ExecutionBackend::Cranelift);
    for backend in backends {
        let runner = ComponentRunner::new(ComponentSuiteProfile::Synchronous, backend);
        assert_eq!(runner.engine.backend_metadata().backend(), backend);
    }
}

#[test]
fn locked_component_revision_is_a_full_git_sha1() {
    assert_eq!(COMPONENT_MODEL_REVISION.len(), 40);
    assert!(
        COMPONENT_MODEL_REVISION
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
}

#[test]
fn unsupported_callback_code_is_a_guest_trap_not_a_missing_feature() {
    assert!(!runner_failure(
        "component execution error: unsupported callback code"
    ));
    assert!(runner_failure(
        "component execution error: unsupported intrinsic"
    ));
    assert!(runner_failure(
        "runner deadline: component execution error: unsupported callback code"
    ));
}

#[test]
fn async_profile_does_not_defer_or_accept_missing_exports_as_traps() {
    let report = run_source(
        Path::new("async/profile.wast"),
        ComponentSuiteProfile::Async,
        r#"(component)
        (assert_trap (invoke "missing") "")"#,
    )
    .unwrap();
    assert_eq!(report.cases.len(), 2);
    assert!(report.cases[0].failure.is_none());
    assert!(report.cases[1].failure.is_some());
    assert!(
        !report.cases[1]
            .failure
            .as_ref()
            .unwrap()
            .contains("[deferred")
    );
}

#[test]
fn async_trap_assertions_match_the_expected_diagnostic() {
    let report = run_source(
        Path::new("async/traps.wast"),
        ComponentSuiteProfile::Async,
        r#"(component
            (core module $m (func (export "run") unreachable))
            (core instance $i (instantiate $m))
            (func (export "run") (canon lift (core func $i "run"))))
        (assert_trap (invoke "run") "unreachable")
        (assert_trap (invoke "run") "different trap")"#,
    )
    .unwrap();
    assert!(report.cases[1].failure.is_none());
    assert!(report.cases[2].failure.is_some());
}

#[test]
fn timeout_cannot_satisfy_assert_trap_or_reuse_the_abandoned_instance() {
    let report = run_source(
        Path::new("async/deadline.wast"),
        ComponentSuiteProfile::Async,
        r#"(component
            (core module $m (func (export "run") (loop br 0)))
            (core instance $i (instantiate $m))
            (func (export "run") (canon lift (core func $i "run"))))
        (assert_trap (invoke "run") "")
        (assert_return (invoke "run"))"#,
    )
    .unwrap();
    assert!(
        report.cases[1]
            .failure
            .as_ref()
            .unwrap()
            .contains("runner deadline")
    );
    assert!(
        report.cases[2]
            .failure
            .as_ref()
            .unwrap()
            .contains("depends on")
    );
}

#[test]
fn normative_disputes_require_exact_file_line_and_failure() {
    let path = Path::new("test/async/cross-abi-calls.wast");
    let failure = "component execution error: task.return memory or string encoding does not match the active task";
    assert!(normative_dispute(path, 491, failure, true).is_some());
    assert!(normative_dispute(path, 490, failure, true).is_none());
    assert!(normative_dispute(path, 491, "unreachable", true).is_none());
    assert!(normative_dispute(path, 491, failure, false).is_none());
    assert!(
        normative_dispute(
            Path::new("other/async/cross-abi-calls.wast"),
            491,
            failure,
            true
        )
        .is_none()
    );
    assert!(normative_dispute(Path::new("test/async/renamed.wast"), 491, failure, true).is_none());
    assert!(!normative_source_matches(path, "modified source"));
}
