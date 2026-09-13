//! M23.4: bounded DWARF 2–5 mapping, independent of executable and cache semantics.
use wasmd::{
    Config, Engine, ExecutionBackend, ExecutionLocationConfig, Linker, Module, SourceMapConfig,
    Trap,
};

#[cfg(feature = "cranelift")]
const BACKENDS: [ExecutionBackend; 2] =
    [ExecutionBackend::Interpreter, ExecutionBackend::Cranelift];
#[cfg(not(feature = "cranelift"))]
const BACKENDS: [ExecutionBackend; 1] = [ExecutionBackend::Interpreter];

fn engine(backend: ExecutionBackend) -> Engine {
    Engine::new(
        &Config::new()
            .with_execution_backend(backend)
            .with_execution_locations(Some(ExecutionLocationConfig::default())),
    )
}

fn leb(mut value: usize, bytes: &mut Vec<u8>) {
    loop {
        let byte = u8::try_from(value & 127).unwrap();
        value >>= 7;
        bytes.push(byte | if value == 0 { 0 } else { 128 });
        if value == 0 {
            break;
        }
    }
}

fn custom(bytes: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut section = Vec::new();
    leb(name.len(), &mut section);
    section.extend(name.bytes());
    section.extend(data);
    bytes.push(0);
    leb(section.len(), bytes);
    bytes.extend(section);
}

fn unit(bytes: Vec<u8>, dwarf64: bool) -> Vec<u8> {
    let mut result = Vec::new();
    if dwarf64 {
        result.extend(u32::MAX.to_le_bytes());
        result.extend(u64::try_from(bytes.len()).unwrap().to_le_bytes());
    } else {
        result.extend(u32::try_from(bytes.len()).unwrap().to_le_bytes());
    }
    result.extend(bytes);
    result
}

fn offset(bytes: &mut Vec<u8>, value: u32, dwarf64: bool) {
    if dwarf64 {
        bytes.extend(u64::from(value).to_le_bytes());
    } else {
        bytes.extend(value.to_le_bytes());
    }
}

struct Fixture {
    bytes: Vec<u8>,
    line: Vec<u8>,
    info: Vec<u8>,
    abbrev: Vec<u8>,
    start: usize,
    end: usize,
}
impl Fixture {
    #[allow(clippy::too_many_lines)] // Deliberately explicit byte-level DWARF fixture.
    fn new(version: u16, dwarf64: bool) -> Self {
        let e = engine(ExecutionBackend::Interpreter);
        let module = e.compile_text(r#"(module (@custom "padding" "pre-code") (func $demo (export "run") nop unreachable))"#).unwrap();
        let bytes = module.bytes().to_vec();
        let mut decoder = wasmd_binary::ModuleDecoder::new(&bytes).unwrap();
        let mut code_base = 0;
        while let Some(section) = decoder.next_section().unwrap() {
            if section.id == wasmd_binary::SectionId::Code {
                code_base = section.payload_offset;
            }
        }
        let locations = module.execution_locations().unwrap().unwrap();
        let start = locations.functions[0].instruction_offsets[0];
        let end = locations.functions[0].end_offset;
        let relative = u32::try_from(start - code_base).unwrap();
        let relative_end = u32::try_from(end - code_base).unwrap();
        // CU: stmt_list, comp_dir. Subprogram: name, low_pc, high_pc (offset in DWARF 4+).
        let abbrev = vec![
            1,
            0x11,
            1,
            0x10,
            if version >= 4 {
                0x17
            } else if dwarf64 {
                0x07
            } else {
                0x06
            },
            0x1b,
            0x08,
            0,
            0,
            2,
            0x2e,
            0,
            0x03,
            0x08,
            0x11,
            0x01,
            0x12,
            if version >= 4 { 0x06 } else { 0x01 },
            0,
            0,
            0,
        ];
        let mut info = Vec::new();
        info.extend(version.to_le_bytes());
        if version == 5 {
            info.extend([1, 4]);
            offset(&mut info, 0, dwarf64);
        } else {
            offset(&mut info, 0, dwarf64);
            info.push(4);
        }
        info.push(1);
        offset(&mut info, 0, dwarf64);
        info.extend(b"/build/never-open\0");
        info.push(2);
        info.extend(b"demo\0");
        info.extend(relative.to_le_bytes());
        info.extend(
            if version >= 4 {
                relative_end - relative
            } else {
                relative_end
            }
            .to_le_bytes(),
        );
        info.push(0);
        let info = unit(info, dwarf64);
        let mut header = vec![1];
        if version >= 4 {
            header.push(1);
        }
        header.extend([1, 0, 1, 13]);
        header.extend([0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1]);
        if version == 5 {
            // Directory/file paths use .debug_line_str via DW_FORM_line_strp.
            header.extend([1, 1, 0x1f, 1]);
            offset(&mut header, 0, dwarf64);
            header.extend([2, 1, 0x1f, 2, 0x0f, 1]);
            offset(&mut header, 4, dwarf64);
            header.push(0);
        } else {
            header.extend(b"src\0\0hello.rs\0\x01\0\0\0");
        }
        let mut line = Vec::new();
        line.extend(version.to_le_bytes());
        if version == 5 {
            line.extend([4, 0]);
        }
        offset(&mut line, u32::try_from(header.len()).unwrap(), dwarf64);
        line.extend(header);
        line.extend([0, 5, 2]);
        line.extend(relative.to_le_bytes()); // set_address
        if version == 5 {
            line.extend([4, 0]);
        } // file 0, DWARF 5 indexing
        line.extend([3, 6, 5, 3, 1]); // line 7, column 3, copy
        line.extend([2, 1, 3, 2, 1]); // next opcode, line 9
        line.extend([
            2,
            u8::try_from(relative_end - relative - 1).unwrap(),
            0,
            1,
            1,
        ]);
        Self {
            bytes,
            line: unit(line, dwarf64),
            info,
            abbrev,
            start,
            end,
        }
    }
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = self.bytes.clone();
        custom(&mut bytes, ".debug_abbrev", &self.abbrev);
        custom(&mut bytes, ".debug_info", &self.info);
        custom(&mut bytes, ".debug_line", &self.line);
        custom(&mut bytes, ".debug_line_str", b"src\0hello.rs\0");
        bytes
    }
    fn module(&self, engine: &Engine) -> Module {
        engine.compile(self.bytes()).unwrap()
    }
    // Helpers below operate on the DWARF 4 / 32-bit fixture.
    fn program_start(&self) -> usize {
        10 + usize::try_from(u32::from_le_bytes(self.line[6..10].try_into().unwrap())).unwrap()
    }
    fn address(&self) -> u32 {
        let start = self.program_start();
        u32::from_le_bytes(self.line[start + 3..start + 7].try_into().unwrap())
    }
    fn program(&mut self, instructions: &[u8]) {
        self.line.truncate(self.program_start());
        self.line.extend(instructions);
        let size = u32::try_from(self.line.len() - 4).unwrap();
        self.line[..4].copy_from_slice(&size.to_le_bytes());
    }
}

fn set_address(address: u32) -> Vec<u8> {
    let mut bytes = vec![0, 5, 2];
    bytes.extend(address.to_le_bytes());
    bytes
}

#[test]
fn line_sequences_are_half_open_and_equal_addresses_use_the_last_row() {
    let e = engine(ExecutionBackend::Interpreter);
    let mut f = Fixture::new(4, false);
    let mut program = set_address(f.address());
    program.extend([3, 6, 1, 3, 2, 1, 2, 1, 0, 1, 1]);
    f.program(&program);
    let map = f.module(&e).source_map(SourceMapConfig::default()).unwrap();
    assert_eq!(map.lookup_offset(f.start).unwrap().line, Some(9));
    assert!(map.lookup_offset(f.start + 1).is_none()); // end_sequence is exclusive
    assert_eq!(map.line_range_count(), 1);
    let mut program = set_address(f.address());
    program.extend([3, 0x7f, 1, 2, 1, 0, 1, 1]); // unknown line/column
    f.program(&program);
    let map = f.module(&e).source_map(SourceMapConfig::default()).unwrap();
    let source = map.lookup_offset(f.start).unwrap();
    assert_eq!((source.line, source.column), (None, None));
}

#[test]
fn unsupported_opcodes_bad_indices_addresses_and_cycles_are_diagnostic() {
    let e = engine(ExecutionBackend::Interpreter);
    for (suffix, expected) in [
        (vec![0, 1, 99], "unsupported_line_opcode"),
        (vec![4, 99, 1, 2, 1, 0, 1, 1], "invalid_file_index"),
        (vec![1], "unterminated_sequence"),
    ] {
        let mut f = Fixture::new(4, false);
        let mut program = set_address(f.address());
        program.extend(suffix);
        f.program(&program);
        assert_eq!(
            f.module(&e)
                .source_map(SourceMapConfig::default())
                .unwrap_err()
                .code,
            expected
        );
    }
    for (next, expected) in [
        // gimli suppresses a backwards set_address as a linker tombstone;
        // a live pending row must still have an explicit terminating row.
        (1, "unterminated_sequence"),
        (u32::MAX - 1, "address_out_of_bounds"),
    ] {
        let mut f = Fixture::new(4, false);
        let mut program = set_address(f.address());
        program.push(1);
        program.extend(set_address(next));
        program.extend([0, 1, 1]);
        f.program(&program);
        assert_eq!(
            f.module(&e)
                .source_map(SourceMapConfig::default())
                .unwrap_err()
                .code,
            expected
        );
    }
    let mut f = Fixture::new(4, false);
    let file = f
        .line
        .windows(9)
        .position(|bytes| bytes == b"hello.rs\0")
        .unwrap();
    f.line[file + 9] = 99;
    assert_eq!(
        f.module(&e)
            .source_map(SourceMapConfig::default())
            .unwrap_err()
            .code,
        "invalid_directory_index"
    );
    f.line[file + 9] = 1;
    f.line[file] = 0xff;
    assert_eq!(
        f.module(&e)
            .source_map(SourceMapConfig::default())
            .unwrap_err()
            .code,
        "invalid_utf8"
    );
    let mut f = Fixture::new(4, false);
    let attr = f
        .abbrev
        .windows(3)
        .position(|bytes| bytes == [3, 8, 0x11])
        .unwrap();
    f.abbrev[attr..attr + 2].copy_from_slice(&[0x47, 0x13]); // specification / ref4
    let label = f
        .info
        .windows(5)
        .position(|bytes| bytes == b"demo\0")
        .unwrap();
    let reference = u32::try_from(label - 1).unwrap().to_le_bytes();
    f.info.splice(label..label + 5, reference);
    let size = u32::try_from(f.info.len() - 4).unwrap();
    f.info[..4].copy_from_slice(&size.to_le_bytes());
    assert_eq!(
        f.module(&e)
            .source_map(SourceMapConfig::default())
            .unwrap_err()
            .code,
        "reference_cycle"
    );
}

#[test]
fn no_row_programs_consume_work_budget_and_overlapping_sequences_are_rejected() {
    let e = engine(ExecutionBackend::Interpreter);
    let mut f = Fixture::new(4, false);
    f.program(&vec![6; 10_000]); // negate_stmt, no emitted rows
    assert_eq!(
        f.module(&e)
            .source_map(SourceMapConfig {
                max_read_operations: 1000,
                ..SourceMapConfig::default()
            })
            .unwrap_err()
            .code,
        "work_limit"
    );
    f = Fixture::new(4, false);
    let mut program = set_address(f.address());
    program.extend([1, 2, 1, 0, 1, 1]);
    program.extend(program.clone());
    f.program(&program);
    assert_eq!(
        f.module(&e)
            .source_map(SourceMapConfig::default())
            .unwrap_err()
            .code,
        "overlapping_line_ranges"
    );
}

#[test]
fn versions_2_to_5_dwarf32_and_dwarf64_resolve_original_offsets_names_and_traps() {
    for backend in BACKENDS {
        for version in 2..=5 {
            for dwarf64 in [false, true] {
                let e = engine(backend);
                let fixture = Fixture::new(version, dwarf64);
                let m = fixture.module(&e);
                let map = m.source_map(SourceMapConfig::default()).unwrap();
                assert_eq!(map.line_range_count(), 2);
                let first = map.lookup_offset(fixture.start).unwrap();
                assert_eq!(first.file.path, "hello.rs");
                assert_eq!(first.file.directory.as_deref(), Some("src"));
                assert_eq!(
                    first.file.compilation_directory.as_deref(),
                    Some("/build/never-open")
                );
                assert_eq!(
                    (first.line, first.column, first.function_name),
                    (Some(7), Some(3), Some("demo"))
                );
                assert_eq!(map.lookup_offset(fixture.start + 1).unwrap().line, Some(9));
                assert!(map.lookup_offset(fixture.end).is_none());
                assert!(map.lookup_offset(fixture.start - 1).is_none());
                let mut store = e.new_store();
                store.set_backtrace_config(Some(wasmd::BacktraceConfig::default()));
                let instance = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
                assert_eq!(
                    instance.invoke(&mut store, "run", &[]),
                    Err(Trap::Unreachable)
                );
                let trace = store.last_backtrace().unwrap();
                let location = trace.frames()[0].location().unwrap();
                assert_eq!(map.resolve(location).unwrap().line, Some(9));
                let restored = e.deserialize(&m.serialize()).unwrap();
                let restored_map = restored.source_map(SourceMapConfig::default()).unwrap();
                assert!(restored_map.resolve(location).is_none());
                assert_eq!(
                    restored_map.lookup_offset(fixture.start).unwrap().line,
                    Some(7)
                );
                assert_eq!(m.serialize(), restored.serialize());
            }
        }
    }
}

#[test]
fn limits_are_transactional_and_do_not_change_executable_or_cache_behavior() {
    let e = engine(ExecutionBackend::Interpreter);
    let fixture = Fixture::new(4, false);
    let m = fixture.module(&e);
    let base = SourceMapConfig::default();
    for (config, expected) in [
        (
            SourceMapConfig {
                max_sections: 0,
                ..base
            },
            "section_limit",
        ),
        (
            SourceMapConfig {
                max_bytes: 0,
                ..base
            },
            "byte_limit",
        ),
        (
            SourceMapConfig {
                max_units: 0,
                ..base
            },
            "unit_limit",
        ),
        (
            SourceMapConfig {
                max_records: 0,
                ..base
            },
            "record_limit",
        ),
        (
            SourceMapConfig {
                max_depth: 0,
                ..base
            },
            "depth_limit",
        ),
        (
            SourceMapConfig {
                max_read_operations: 0,
                ..base
            },
            "work_limit",
        ),
        (
            SourceMapConfig {
                max_read_bytes: 0,
                ..base
            },
            "work_limit",
        ),
        (
            SourceMapConfig {
                max_string_bytes: 2,
                ..base
            },
            "string_limit",
        ),
        (
            SourceMapConfig {
                max_total_string_bytes: 2,
                ..base
            },
            "string_limit",
        ),
    ] {
        assert_eq!(m.source_map(config).unwrap_err().code, expected);
        let mut store = e.new_store();
        let i = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
        assert_eq!(i.invoke(&mut store, "run", &[]), Err(Trap::Unreachable));
        assert!(
            e.deserialize(&m.serialize())
                .unwrap()
                .source_map(config)
                .is_err()
        );
    }
    let disabled = Engine::default().compile(fixture.bytes()).unwrap();
    assert_eq!(
        disabled.source_map(base).unwrap_err().code,
        "locations_unavailable"
    );
}

#[test]
fn empty_modules_need_no_debug_or_execution_location_budget() {
    let e = Engine::default();
    let zero = SourceMapConfig {
        max_sections: 0,
        max_bytes: 0,
        max_units: 0,
        max_records: 0,
        max_depth: 0,
        max_read_operations: 0,
        max_read_bytes: 0,
        max_string_bytes: 0,
        max_total_string_bytes: 0,
    };
    assert!(
        e.compile_text("(module)")
            .unwrap()
            .source_map(zero)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn malformed_and_external_formats_report_numeric_diagnostics_without_execution_failure() {
    let e = engine(ExecutionBackend::Interpreter);
    for (name, code) in [
        ("external_debug_info", "unsupported_external"),
        (".debug_sup", "unsupported_external"),
        (".gnu_debugaltlink", "unsupported_external"),
        (".debug_cu_index", "unsupported_split"),
        (".zdebug_line", "unsupported_compression"),
        (".debug_info.dwo", "unsupported_split"),
        ("reloc..debug_info", "unsupported_relocation"),
    ] {
        let fixture = Fixture::new(4, false);
        let mut bytes = fixture.bytes();
        custom(&mut bytes, name, b"https://never-fetch.invalid/private\0");
        assert_eq!(
            e.compile(bytes)
                .unwrap()
                .source_map(SourceMapConfig::default())
                .unwrap_err()
                .code,
            code
        );
    }
    let mut fixture = Fixture::new(4, false);
    fixture.line[4..6].copy_from_slice(&6_u16.to_le_bytes());
    assert_eq!(
        fixture
            .module(&e)
            .source_map(SourceMapConfig::default())
            .unwrap_err()
            .code,
        "unsupported_version"
    );
    let fixture = Fixture::new(4, false);
    let mut duplicate = fixture.bytes();
    custom(&mut duplicate, ".debug_line", &fixture.line);
    assert_eq!(
        e.compile(duplicate)
            .unwrap()
            .source_map(SourceMapConfig::default())
            .unwrap_err()
            .code,
        "duplicate_section"
    );
    for length in 0..fixture.line.len() {
        let mut truncated = Fixture::new(4, false);
        truncated.line.truncate(length);
        let module = truncated.module(&e);
        assert!(
            module.source_map(SourceMapConfig::default()).is_err(),
            "truncated line length {length}"
        );
    }
}

#[test]
fn seeded_metadata_mutations_never_panic_or_affect_core_compilation() {
    let e = engine(ExecutionBackend::Interpreter);
    let mut seed = 0x0023_0426_u64;
    for case in 0..512 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let mut fixture = Fixture::new(4, false);
        let section = match case % 3 {
            0 => &mut fixture.line,
            1 => &mut fixture.info,
            _ => &mut fixture.abbrev,
        };
        let index = usize::try_from(seed % u64::try_from(section.len()).unwrap()).unwrap();
        section[index] = seed.to_le_bytes()[1];
        let module = fixture.module(&e);
        let _ = module.source_map(SourceMapConfig {
            max_records: 1000,
            max_read_operations: 5000,
            max_read_bytes: 32768,
            ..SourceMapConfig::default()
        });
    }
}

#[test]
fn rust_fixture_when_requested_maps_the_compiler_trap_line() {
    let Ok(path) = std::env::var("WASMD_DWARF_FIXTURE") else {
        return;
    };
    let bytes = std::fs::read(path).unwrap();
    for backend in BACKENDS {
        let e = engine(backend);
        let m = e.compile(&bytes).unwrap();
        let map = m.source_map(SourceMapConfig::default()).unwrap();
        let mut store = e.new_store();
        store.set_backtrace_config(Some(wasmd::BacktraceConfig::default()));
        let i = e.instantiate(&m, &Linker::new(), &mut store).unwrap();
        assert_eq!(
            i.invoke(&mut store, "debug_trap", &[]),
            Err(Trap::Unreachable)
        );
        let trace = store.last_backtrace().unwrap();
        // With opt-level=0 the intrinsic is a separate core::arch activation.
        // Preserve its source, and resolve the Rust caller independently.
        let inner = map.resolve(trace.frames()[0].location().unwrap()).unwrap();
        assert!(inner.function_name.unwrap().contains("unreachable"));
        let source = trace
            .frames()
            .iter()
            .filter_map(|frame| map.resolve(frame.location()?))
            .find(|source| source.file.path.ends_with("dwarf_trap.rs"))
            .unwrap();
        assert_eq!(source.line, Some(9));
        assert!(source.function_name.unwrap().contains("debug_trap"));
    }
}
