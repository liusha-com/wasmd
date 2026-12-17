//! Version-specific canonical streams; preview2 stream resources never escape here.
#[allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn add_to_linker(
    linker: &mut ComponentLinker,
    context: &Arc<Wasi02Ctx>,
    interface: &str,
) {
    let limit = context.max_stream_bytes;
    linker.define_instance_resource_func(
        interface,
        "[method]descriptor.read-via-stream",
        move |_store, host, values| {
            let [descriptor, CanonicalValue::U64(offset)] = values else {
                return Err(host_error("read-via-stream expects self and offset"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            let (bytes, status) = read_snapshot(&descriptor, *offset, limit);
            let bytes = bytes
                .into_iter()
                .map(|b| Some(CanonicalValue::U8(b)))
                .collect();
            stream_result(host, bytes, status)
        },
    );
    for (name, append) in [("write-via-stream", false), ("append-via-stream", true)] {
        linker.define_instance_resource_func(
            interface,
            format!("[method]descriptor.{name}"),
            move |store, host, values| {
                let (descriptor, stream, mut offset) = if append {
                    let [descriptor, stream] = values else {
                        return Err(host_error("append-via-stream expects self and data"));
                    };
                    (descriptor, stream, 0)
                } else {
                    let [descriptor, stream, CanonicalValue::U64(offset)] = values else {
                        return Err(host_error("write-via-stream expects self, data and offset"));
                    };
                    (descriptor, stream, *offset)
                };
                let descriptor = host.resource::<FsDescriptor>(descriptor)?;
                host.consume_stream_to_future(
                    store,
                    stream,
                    usize::try_from(limit).unwrap_or(usize::MAX),
                    fs_ok(None),
                    fs_err("file-too-large"),
                    move |values| {
                        let bytes = values
                            .iter()
                            .map(|v| match v {
                                Some(CanonicalValue::U8(b)) => Ok(*b),
                                _ => Err(fs_err("invalid")),
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        write_batch(&descriptor, &mut offset, append, &bytes).map_err(fs_err)
                    },
                )
                .map(Some)
            },
        );
    }
    linker.define_instance_resource_func(
        interface,
        "[method]descriptor.read-directory",
        move |_store, host, values| {
            let [descriptor] = values else {
                return Err(host_error("read-directory expects self"));
            };
            let descriptor = host.resource::<FsDescriptor>(descriptor)?;
            let (entries, status) = directory_snapshot(&descriptor, limit);
            stream_result(host, entries, status)
        },
    );
}

fn fs_err(code: &'static str) -> CanonicalValue {
    normalize_error(super::fs_err(code), true)
}

fn stream_result(
    host: &ComponentHostContext,
    values: Vec<Option<CanonicalValue>>,
    status: Result<(), &'static str>,
) -> Result<Option<CanonicalValue>, wasmd::ComponentExecutionError> {
    let stream = host.new_ready_stream_result(values)?;
    let done = host.new_ready_future_result(Some(status.map_or_else(fs_err, |()| fs_ok(None))))?;
    Ok(Some(CanonicalValue::Tuple(vec![stream, done])))
}

// Input is a bounded snapshot. Exceeding policy yields the prefix plus an error,
// never a successful EOF silently truncating a file. Read::take also bounds growth
// if another process appends while the snapshot is being collected.
fn read_snapshot(
    descriptor: &FsDescriptor,
    offset: u64,
    limit: u64,
) -> (Vec<u8>, Result<(), &'static str>) {
    let mut bytes = Vec::new();
    let status = (|| {
        if !descriptor.readable {
            return Err("access");
        }
        let FsNode::File(file) = &descriptor.node else {
            return Err("is-directory");
        };
        let mut file = lock(file);
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| io_code(&e))?;
        (&mut *file)
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|e| io_code(&e))?;
        let mut extra = [0];
        if file.read(&mut extra).map_err(|e| io_code(&e))? != 0 {
            return Err("file-too-large");
        }
        Ok(())
    })();
    (bytes, status)
}

fn write_batch(
    descriptor: &FsDescriptor,
    offset: &mut u64,
    append: bool,
    bytes: &[u8],
) -> Result<(), &'static str> {
    if !descriptor.writable {
        return Err("read-only");
    }
    let FsNode::File(file) = &descriptor.node else {
        return Err("is-directory");
    };
    if bytes.is_empty() {
        return Ok(());
    }
    let next = offset
        .checked_add(u64::try_from(bytes.len()).map_err(|_| "overflow")?)
        .ok_or("overflow")?;
    if append {
        if let Some(file) = &descriptor.append {
            lock(file).write_all(bytes).map_err(|e| io_code(&e))?;
        } else {
            // Only synthetic in-crate descriptors omit the O_APPEND handle.
            let mut file = lock(file);
            file.seek(SeekFrom::End(0)).map_err(|e| io_code(&e))?;
            file.write_all(bytes).map_err(|e| io_code(&e))?;
        }
    } else {
        let mut file = lock(file);
        file.seek(SeekFrom::Start(*offset))
            .map_err(|e| io_code(&e))?;
        file.write_all(bytes).map_err(|e| io_code(&e))?;
    }
    *offset = next;
    Ok(())
}

type DirectorySnapshot = (Vec<Option<CanonicalValue>>, Result<(), &'static str>);

fn directory_snapshot(descriptor: &FsDescriptor, limit: u64) -> DirectorySnapshot {
    let mut entries = Vec::new();
    let status = (|| {
        if !descriptor.readable {
            return Err("access");
        }
        let Some(directory) = directory(descriptor) else {
            return Err("not-directory");
        };
        let mut size = 0_u64;
        for entry in directory.entries().map_err(|e| io_code(&e))? {
            let entry = entry.map_err(|e| io_code(&e))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "illegal-byte-sequence")?;
            if matches!(name.as_str(), "." | "..") {
                continue;
            }
            size = size
                .checked_add(
                    u64::try_from(name.len())
                        .map_err(|_| "overflow")?
                        .saturating_add(16),
                )
                .ok_or("overflow")?;
            if size > limit {
                return Err("insufficient-memory");
            }
            let kind = entry
                .file_type()
                .map(file_type_name)
                .map_err(|e| io_code(&e))?;
            entries.push(Some(CanonicalValue::Record(vec![
                ("type".into(), descriptor_type_value(kind, true)),
                ("name".into(), CanonicalValue::String(name)),
            ])));
        }
        Ok(())
    })();
    (entries, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_FIXTURE_ID: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            Self::at_timestamp(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
            )
        }
        fn at_timestamp(timestamp: u128) -> Self {
            loop {
                let sequence = NEXT_FIXTURE_ID.fetch_add(1, Ordering::Relaxed);
                let root = std::env::temp_dir().join(format!(
                    "wasmd-fs03-{}-{timestamp}-{sequence}",
                    std::process::id(),
                ));
                match std::fs::create_dir(&root) {
                    Ok(()) => return Self(root),
                    // Never take ownership of a pre-existing directory after a crash.
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => panic!("cannot create filesystem fixture: {error}"),
                }
            }
        }
        fn file(&self, readable: bool, writable: bool) -> Arc<FsDescriptor> {
            let dir = Dir::open_ambient_dir(&self.0, ambient_authority()).unwrap();
            let file = dir
                .open_with(
                    "data",
                    OpenOptions::new().create(true).read(true).write(true),
                )
                .unwrap();
            let append = dir
                .open_with("data", OpenOptions::new().append(true))
                .unwrap();
            Arc::new(FsDescriptor {
                node: FsNode::File(Arc::new(Mutex::new(file))),
                append: Some(Arc::new(Mutex::new(append))),
                readable,
                writable,
                mutate_directory: false,
            })
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn simultaneous_fixtures_are_unique_even_with_an_unchanged_clock() {
        let barrier = Arc::new(std::sync::Barrier::new(16));
        let workers: Vec<_> = (0..16)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    Fixture::at_timestamp(0)
                })
            })
            .collect();
        let fixtures: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect();
        let paths: std::collections::HashSet<_> =
            fixtures.iter().map(|fixture| &fixture.0).collect();
        assert_eq!(paths.len(), fixtures.len());
        assert!(fixtures.iter().all(|fixture| fixture.0.is_dir()));
    }

    // The Preview 3 filesystem error variants can carry strings. The original
    // stdio fixture has a byte-sized enum and needs no realloc for future.read.
    fn filesystem_guest(source: &str, version: &str) -> String {
        // 0.3.0 and 0.3.1 share this type. The WIT test helper starts at 0.3.1.
        let types = if version == "0.3.0" { "0.3.1" } else { version };
        let errors = super::super::super::contract_031::error_declarations("filesystem", types);
        source.replace("@0.3.0", &format!("@{version}"))
            .replace(";; filesystem-errors", &errors)
            .replace("(type $error (enum \"io\" \"illegal-byte-sequence\" \"pipe\"))", "(alias export $fs \"error-code\" (type $error))")
            .replace("(memory (export \"mem\") 1)", "(memory (export \"mem\") 1) (func (export \"realloc\") (param i32 i32 i32 i32) (result i32) i32.const 2048)")
            .replace("(canon future.read $future async (memory (core memory $memory \"mem\")))", "(canon future.read $future async (memory (core memory $memory \"mem\")) (realloc (core func $memory \"realloc\")))")
    }

    // Reuse the stdio guest's assertions about pending futures and two batches,
    // but route through the real filesystem import and a descriptor capability.
    fn output_component(append: bool, version: &str) -> String {
        let source = include_str!("../../../../examples/component/wasi-03-stdout.wat");
        let method = if append {
            "append-via-stream"
        } else {
            "write-via-stream"
        };
        let offset_type = if append { "" } else { "(param \"offset\" u64)" };
        let mut source = format!(
            r#"(component
          (import "wasi:filesystem/types@0.3.0" (instance $fs
            (export "descriptor" (type $descriptor (sub resource)))
            ;; filesystem-errors
            (export "[method]descriptor.{method}" (func (param "self" (borrow $descriptor)) (param "data" (stream u8)) {offset_type} (result (future (result (error $error))))))))
          (alias export $fs "descriptor" (type $descriptor))
          (import "test:fixture/files" (instance $fixture (export "get" (func (result (own $descriptor))))))
          (core func $get (canon lower (func $fixture "get")))
          (core func $drop-descriptor (canon resource.drop $descriptor))
          {}"#,
            &source[source.find("  (core module $Memory").unwrap()..]
        );
        source = filesystem_guest(&source, version);
        source = source.replace(
            "(core func $output (canon lower (func $stdout \"write-via-stream\")))",
            &format!(
                "(core func $raw-output (canon lower (func $fs \"[method]descriptor.{method}\")))"
            ),
        );
        let core_offset_type = if append { "" } else { "i64" };
        let core_offset = if append { "" } else { "(i64.const 2)" };
        let wrapper = format!(
            r#"
          (core module $Adapter
            (import "" "raw" (func $raw (param i32 i32 {core_offset_type}) (result i32)))
            (import "" "get" (func $get (result i32)))
            (import "" "drop" (func $drop (param i32)))
            (func (export "output") (param $data i32) (result i32) (local $descriptor i32)
              (local.set $descriptor (call $get))
              (call $raw (local.get $descriptor) (local.get $data) {core_offset})
              (call $drop (local.get $descriptor))))
          (core instance $adapter (instantiate $Adapter (with "" (instance (export "raw" (func $raw-output)) (export "get" (func $get)) (export "drop" (func $drop-descriptor))))))
          (alias core export $adapter "output" (core func $output))
        "#
        );
        source
            .replace(
                "  (core module $M\r\n",
                &format!("{wrapper}  (core module $M\r\n"),
            )
            .replace(
                "  (core module $M\n",
                &format!("{wrapper}  (core module $M\n"),
            )
    }

    fn invoke_output(
        source: &str,
        descriptor: Arc<FsDescriptor>,
        limit: u64,
        name: &str,
    ) -> CanonicalValue {
        let engine = wasmd::Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode(source).unwrap())
            .unwrap();
        let context = Arc::new(
            Wasi02Ctx::builder()
                .max_stream_bytes(limit)
                .build()
                .unwrap(),
        );
        let mut linker = ComponentLinker::new();
        super::super::super::add_wasi_03_to_linker(&mut linker, &context);
        linker.define_instance_resource_func("test:fixture/files", "get", move |_, host, _| {
            host.new_owned_result(descriptor.clone()).map(Some)
        });
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &linker, &mut store)
            .unwrap();
        instance.invoke(&mut store, name, &[]).unwrap().unwrap()
    }

    fn input_component(version: &str) -> String {
        let source = include_str!("../../../../examples/component/wasi-03-stdin.wat");
        let source = format!(
            r#"(component
          (import "wasi:filesystem/types@0.3.0" (instance $fs
            (export "descriptor" (type $descriptor (sub resource)))
            ;; filesystem-errors
            (export "[method]descriptor.read-via-stream" (func (param "self" (borrow $descriptor)) (param "offset" u64) (result (tuple (stream u8) (future (result (error $error)))))))))
          (alias export $fs "descriptor" (type $descriptor))
          (import "test:fixture/files" (instance $fixture (export "get" (func (result (own $descriptor))))))
          (core func $get (canon lower (func $fixture "get")))
          (core func $drop-descriptor (canon resource.drop $descriptor))
          {}"#,
            &source[source.find("  (core module $Memory").unwrap()..]
        );
        let source = filesystem_guest(&source, version).replace(
            "(core func $input (canon lower (func $stdin \"read-via-stream\")",
            "(core func $raw-input (canon lower (func $fs \"[method]descriptor.read-via-stream\")",
        );
        let wrapper = r#"
          (core module $Adapter
            (import "" "raw" (func $raw (param i32 i64 i32)))
            (import "" "get" (func $get (result i32)))
            (import "" "drop" (func $drop (param i32)))
            (func (export "input") (param $ptr i32) (local $descriptor i32)
              (local.set $descriptor (call $get))
              (call $raw (local.get $descriptor) (i64.const 1) (local.get $ptr))
              (call $drop (local.get $descriptor))))
          (core instance $adapter (instantiate $Adapter (with "" (instance (export "raw" (func $raw-input)) (export "get" (func $get)) (export "drop" (func $drop-descriptor))))))
          (alias core export $adapter "input" (core func $input))
        "#;
        source
            .replace(
                "  (core module $M\r\n",
                &format!("{wrapper}  (core module $M\r\n"),
            )
            .replace(
                "  (core module $M\n",
                &format!("{wrapper}  (core module $M\n"),
            )
    }

    #[test]
    fn file_read_returns_canonical_stream_and_error_future() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("data"), b"abcdef").unwrap();
        let source = input_component("0.3.0");
        assert_eq!(
            invoke_output(&source, fixture.file(true, false), 64, "run"),
            CanonicalValue::U32(0x6362)
        );
        assert_eq!(
            invoke_output(&source, fixture.file(true, false), 3, "run"),
            CanonicalValue::U32(0x100_6362)
        );
        assert_eq!(
            invoke_output(&source, fixture.file(false, false), 64, "run"),
            CanonicalValue::U32(0x100_0000)
        );
    }

    #[test]
    fn wasi_031_file_streams_use_stable_variant_errors_and_explicit_descriptors() {
        for &version in &WASI_03_SUPPORTED_VERSIONS[1..] {
            let fixture = Fixture::new();
            std::fs::write(fixture.0.join("data"), b"abcdef").unwrap();
            let input = input_component(version);
            assert_eq!(
                invoke_output(&input, fixture.file(true, false), 64, "run"),
                CanonicalValue::U32(0x6362)
            );
            assert_eq!(
                invoke_output(&input, fixture.file(true, false), 3, "run"),
                CanonicalValue::U32(0x100_6362)
            );
            assert_eq!(
                invoke_output(&input, fixture.file(false, false), 64, "run"),
                CanonicalValue::U32(0x100_0000)
            );
            let output = output_component(false, version);
            assert_eq!(
                invoke_output(&output, fixture.file(true, false), 64, "denied"),
                CanonicalValue::U32(1)
            );
            assert_eq!(
                invoke_output(&output, fixture.file(true, true), 64, "run"),
                CanonicalValue::U32(0)
            );
            assert_eq!(
                std::fs::read(fixture.0.join("data")).unwrap(),
                b"abHello, wasmd!\n"
            );
        }
    }

    #[test]
    fn file_output_streams_preserve_offsets_and_complete_after_close() {
        for append in [false, true] {
            let fixture = Fixture::new();
            std::fs::write(fixture.0.join("data"), b"prefix").unwrap();
            let descriptor = fixture.file(true, true);
            assert_eq!(
                invoke_output(&output_component(append, "0.3.0"), descriptor, 64, "run"),
                CanonicalValue::U32(0)
            );
            assert_eq!(
                std::fs::read(fixture.0.join("data")).unwrap(),
                if append {
                    b"prefixHello, wasmd!\n".to_vec()
                } else {
                    b"prHello, wasmd!\n".to_vec()
                }
            );
        }
    }

    #[test]
    fn file_output_errors_resolve_futures_without_losing_prior_batches() {
        let fixture = Fixture::new();
        assert_eq!(
            invoke_output(
                &output_component(false, "0.3.0"),
                fixture.file(true, false),
                64,
                "denied"
            ),
            CanonicalValue::U32(1)
        );
        assert_eq!(std::fs::read(fixture.0.join("data")).unwrap(), b"");
        let source = output_component(false, "0.3.0").replace(
            "(i32.const 7) (i32.const 7)) (i32.const 112)",
            "(i32.const 7) (i32.const 7)) (i32.const 1)",
        );
        assert_eq!(
            invoke_output(&source, fixture.file(true, true), 7, "run"),
            CanonicalValue::U32(1)
        );
        assert_eq!(
            std::fs::read(fixture.0.join("data")).unwrap(),
            b"\0\0Hello, "
        );
    }

    #[test]
    fn file_snapshots_bound_reads_and_distinguish_limits_from_eof() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("data"), b"abcdef").unwrap();
        let descriptor = fixture.file(true, true);
        assert_eq!(
            read_snapshot(&descriptor, 1, 3),
            (b"bcd".to_vec(), Err("file-too-large"))
        );
        assert_eq!(read_snapshot(&descriptor, 3, 3), (b"def".to_vec(), Ok(())));
        assert_eq!(read_snapshot(&descriptor, 8, 3), (Vec::new(), Ok(())));
        assert_eq!(
            read_snapshot(&descriptor, 0, 0),
            (Vec::new(), Err("file-too-large"))
        );
        assert_eq!(
            read_snapshot(&fixture.file(false, true), 0, 3),
            (Vec::new(), Err("access"))
        );
        let mut offset = u64::MAX;
        assert_eq!(
            write_batch(&descriptor, &mut offset, false, b"x"),
            Err("overflow")
        );
        assert_eq!(std::fs::read(fixture.0.join("data")).unwrap(), b"abcdef");
    }

    #[test]
    fn directory_stream_snapshots_enforce_capabilities_and_budget() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("data"), b"x").unwrap();
        let mut descriptor = FsDescriptor {
            node: FsNode::Directory(Arc::new(
                Dir::open_ambient_dir(&fixture.0, ambient_authority()).unwrap(),
            )),
            append: None,
            readable: true,
            writable: false,
            mutate_directory: false,
        };
        let (entries, status) = directory_snapshot(&descriptor, 64);
        assert_eq!(status, Ok(()));
        assert_eq!(
            entries,
            vec![Some(CanonicalValue::Record(vec![
                (
                    "type".into(),
                    CanonicalValue::Variant {
                        case: "regular-file".into(),
                        payload: None
                    }
                ),
                ("name".into(), CanonicalValue::String("data".into()))
            ]))]
        );
        assert_eq!(
            directory_snapshot(&descriptor, 19),
            (Vec::new(), Err("insufficient-memory"))
        );
        descriptor.readable = false;
        assert_eq!(
            directory_snapshot(&descriptor, 64),
            (Vec::new(), Err("access"))
        );
    }
}
