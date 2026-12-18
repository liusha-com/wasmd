//! WASI 0.3 stdio uses canonical streams and completion futures, not preview2 resources.
use super::{
    Arc, CanonicalValue, ComponentLinker, Wasi02Ctx, host_error, lock, mirror_captured, ok,
    write_output_bytes,
};

fn io_error() -> CanonicalValue {
    CanonicalValue::Result {
        ok: false,
        payload: Some(Box::new(CanonicalValue::Enum("io".into()))),
    }
}

pub(super) fn add_to_linker(linker: &mut ComponentLinker, context: &Arc<Wasi02Ctx>, version: &str) {
    linker.define_instance_namespace(format!("wasi:cli/types@{version}"));
    let input = context.stdin.clone();
    let input_limit = usize::try_from(context.max_stream_bytes).unwrap_or(usize::MAX);
    linker.define_instance_resource_func(
        format!("wasi:cli/stdin@{version}"),
        "read-via-stream",
        move |_store, host, values| {
            if !values.is_empty() {
                return Err(host_error("read-via-stream expects no arguments"));
            }
            let (bytes, status) = if let Some(input) = &input {
                let mut input = lock(input);
                let remaining = input.bytes.len() - input.cursor;
                let count = remaining.min(input_limit);
                let end = input.cursor + count;
                let values = input.bytes[input.cursor..end]
                    .iter()
                    .map(|byte| Some(CanonicalValue::U8(*byte)))
                    .collect();
                input.cursor = end;
                // A bounded snapshot must never report successful EOF while
                // silently truncating unread input. Keep the remainder for the
                // next call and signal this stream's quota through its future.
                (
                    values,
                    if count < remaining {
                        io_error()
                    } else {
                        ok(None)
                    },
                )
            } else {
                (Vec::new(), io_error())
            };
            let stream = host.new_ready_stream_result(bytes)?;
            let done = host.new_ready_future_result(Some(status))?;
            Ok(Some(CanonicalValue::Tuple(vec![stream, done])))
        },
    );
    for (name, output) in [
        ("stdout", context.stdout.clone()),
        ("stderr", context.stderr.clone()),
    ] {
        let limit = context.max_stream_bytes;
        linker.define_instance_resource_func(
            format!("wasi:cli/{name}@{version}"),
            "write-via-stream",
            move |store, host, values| {
                let [stream] = values else {
                    return Err(host_error("write-via-stream expects one stream"));
                };
                let output = output.clone();
                host.consume_stream_to_future(
                    store,
                    stream,
                    usize::try_from(limit).unwrap_or(usize::MAX),
                    ok(None),
                    io_error(),
                    move |values| {
                        let Some(output) = &output else {
                            return Err(io_error());
                        };
                        let bytes = values
                            .iter()
                            .map(|value| match value {
                                Some(CanonicalValue::U8(byte)) => Ok(*byte),
                                _ => Err(io_error()),
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        let mut output = lock(output);
                        write_output_bytes(&mut output, &bytes, limit).map_err(|_| io_error())?;
                        mirror_captured(output, &bytes);
                        Ok(())
                    },
                )
                .map(Some)
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stdout_consumes_multiple_batches_and_completes_a_pending_future() {
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/wasi-03-stdout.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let context = Arc::new(Wasi02Ctx::builder().capture_stdout().build().unwrap());
        let mut linker = ComponentLinker::new();
        super::super::add_wasi_03_to_linker(&mut linker, &context);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(0))
        );
        assert_eq!(context.stdout_bytes().unwrap(), b"Hello, wasmd!\n");
    }

    #[test]
    fn output_denial_and_quota_resolve_error_futures() {
        let source = include_str!("../../../examples/component/wasi-03-stdout.wat");
        for denied in [true, false] {
            let source = if denied {
                source.to_string()
            } else {
                source.replace(
                    "(i32.const 7) (i32.const 7)) (i32.const 112)",
                    "(i32.const 7) (i32.const 7)) (i32.const 1)",
                )
            };
            let engine = wasmd::Engine::default();
            let component = engine
                .compile_component(wasmd_text::encode(&source).unwrap())
                .unwrap();
            let mirrored = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let sink = Arc::clone(&mirrored);
            let builder = Wasi02Ctx::builder()
                .max_stream_bytes(7)
                .tee_output(move |bytes| sink.lock().unwrap().extend_from_slice(bytes));
            let context = Arc::new(
                if denied {
                    builder
                } else {
                    builder.capture_stdout()
                }
                .build()
                .unwrap(),
            );
            let mut linker = ComponentLinker::new();
            super::super::add_wasi_03_to_linker(&mut linker, &context);
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            assert_eq!(
                instance
                    .invoke(&mut store, if denied { "denied" } else { "run" }, &[])
                    .unwrap(),
                Some(CanonicalValue::U32(1))
            );
            assert_eq!(
                context.stdout_bytes(),
                if denied {
                    None
                } else {
                    Some(b"Hello, ".to_vec())
                }
            );
            assert_eq!(
                *mirrored.lock().unwrap(),
                context.stdout_bytes().unwrap_or_default()
            );
        }
    }

    #[test]
    fn stdin_has_shared_cursor_eof_and_explicit_capability_errors() {
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/wasi-03-stdin.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        for granted in [true, false] {
            let builder = Wasi02Ctx::builder();
            let context = Arc::new(
                if granted {
                    builder.stdin_bytes(b"hi".to_vec())
                } else {
                    builder
                }
                .build()
                .unwrap(),
            );
            let mut linker = ComponentLinker::new();
            super::super::add_wasi_03_to_linker(&mut linker, &context);
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(if granted { 26984 } else { 1 << 24 }))
            );
            assert_eq!(
                instance.invoke(&mut store, "run", &[]).unwrap(),
                Some(CanonicalValue::U32(if granted { 0 } else { 1 << 24 }))
            );
        }
    }

    #[test]
    fn stdin_snapshot_quota_preserves_unread_bytes_and_reports_error() {
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../examples/component/wasi-03-stdin.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        for limit in [1, 2] {
            // The public builder already rejects an oversized input snapshot.
            // Lower the private limit here to exercise the reader's defensive
            // truncation path independently of that construction-time guard.
            if limit == 1 {
                assert!(
                    Wasi02Ctx::builder()
                        .stdin_bytes(b"hi".to_vec())
                        .max_stream_bytes(limit)
                        .build()
                        .is_err()
                );
            }
            let mut context = Wasi02Ctx::builder()
                .stdin_bytes(b"hi".to_vec())
                .max_stream_bytes(2)
                .build()
                .unwrap();
            context.max_stream_bytes = limit;
            let context = Arc::new(context);
            let mut linker = ComponentLinker::new();
            super::super::add_wasi_03_to_linker(&mut linker, &context);
            let mut store = engine.new_store();
            let instance = engine
                .instantiate_component(&component, &linker, &mut store)
                .unwrap();
            let expected = match limit {
                1 => [(1 << 24) | u32::from(b'h'), u32::from(b'i'), 0],
                _ => [26984, 0, 0],
            };
            for value in expected {
                assert_eq!(
                    instance.invoke(&mut store, "run", &[]).unwrap(),
                    Some(CanonicalValue::U32(value))
                );
            }
        }
    }

    #[test]
    fn stderr_capture_is_separate_from_stdout() {
        let source = include_str!("../../../examples/component/wasi-03-stdout.wat")
            .replace("wasi:cli/stdout", "wasi:cli/stderr");
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode(&source).unwrap())
            .unwrap();
        let context = Arc::new(
            Wasi02Ctx::builder()
                .capture_stdout()
                .capture_stderr()
                .build()
                .unwrap(),
        );
        let mut linker = ComponentLinker::new();
        super::super::add_wasi_03_to_linker(&mut linker, &context);
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(0))
        );
        assert_eq!(context.stderr_bytes().unwrap(), b"Hello, wasmd!\n");
        assert!(context.stdout_bytes().unwrap().is_empty());
    }
}
