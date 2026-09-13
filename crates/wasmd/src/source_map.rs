//! Optional DWARF source labels. Never loads source files, external debug URLs or guest values.
mod parse;
mod reader;
use crate::{CoreLocation, Module};

/// Independent resource limits for optional DWARF inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceMapConfig {
    /// Maximum custom-section descriptors, including unrelated custom sections.
    pub max_sections: usize,
    /// Aggregate DWARF custom payload bytes, including ignored DWARF sections.
    pub max_bytes: usize,
    /// Maximum compilation units.
    pub max_units: usize,
    /// Aggregate DIE, emitted-row, file and symbol-range records visited or retained.
    pub max_records: usize,
    /// Maximum DIE nesting; additionally capped at 256.
    pub max_depth: usize,
    /// Shared parser read/split/skip operations across all reader clones.
    pub max_read_operations: usize,
    /// Aggregate bytes actually read/scanned/converted, including repeated references.
    pub max_read_bytes: usize,
    /// Maximum UTF-8 byte length of each string; bounds NUL searches as well.
    pub max_string_bytes: usize,
    /// Aggregate copied file/directory/function label bytes.
    pub max_total_string_bytes: usize,
}

impl Default for SourceMapConfig {
    fn default() -> Self {
        Self {
            max_sections: 4096,
            max_bytes: 16 * 1024 * 1024,
            max_units: 4096,
            max_records: 262_144,
            max_depth: 256,
            max_read_operations: 2_000_000,
            max_read_bytes: 64 * 1024 * 1024,
            max_string_bytes: 4096,
            max_total_string_bytes: 2 * 1024 * 1024,
        }
    }
}

/// Independent diagnostic; failure never makes an executable module invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceMapError {
    /// Stable code, never input-derived text.
    pub code: &'static str,
    /// Custom section index when available.
    pub section_index: Option<usize>,
    /// Offset relative to that custom section's data, not a Wasm instruction offset.
    pub offset: usize,
}
impl std::fmt::Display for SourceMapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "source map: {} at {:?}:{}",
            self.code, self.section_index, self.offset
        )
    }
}
impl std::error::Error for SourceMapError {}

/// Untrusted source labels, deliberately not resolved or normalized as host paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// File name/path as emitted by the producer.
    pub path: String,
    /// Line table directory, when provided.
    pub directory: Option<String>,
    /// Compilation directory, when provided.
    pub compilation_directory: Option<String>,
}

/// Borrowed source information for a known portable instruction.
#[derive(Clone, Debug)]
pub struct SourceLocation<'a> {
    /// File labels; these do not authorize opening a file or URL.
    pub file: &'a SourceFile,
    /// One-based line, or None when DWARF marks it unknown.
    pub line: Option<u64>,
    /// One-based column, or None for the left edge/unknown column.
    pub column: Option<u64>,
    /// Producer discriminator distinguishing code at the same source line.
    pub discriminator: u64,
    /// Raw subprogram linkage/name label; no automatic demangling or inline stack.
    pub function_name: Option<&'a str>,
}

#[derive(Clone, Debug)]
struct LineRange {
    start: usize,
    end: usize,
    file: usize,
    line: Option<u64>,
    column: Option<u64>,
    discriminator: u64,
}
#[derive(Clone, Debug)]
struct SymbolRange {
    start: usize,
    end: usize,
    name: std::sync::Arc<str>,
}

/// Transactional, immutable source map bound to one compiled Module identity.
/// Retains that immutable Module (including original bytes/maps), not an Instance or Store.
#[derive(Clone)]
pub struct DwarfSourceMap {
    module: Module,
    files: Vec<SourceFile>,
    lines: Vec<LineRange>,
    symbols: Vec<SymbolRange>,
}
impl std::fmt::Debug for DwarfSourceMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DwarfSourceMap")
            .field("files", &self.files.len())
            .field("line_ranges", &self.lines.len())
            .field("symbol_ranges", &self.symbols.len())
            .finish_non_exhaustive()
    }
}
impl DwarfSourceMap {
    /// Returns owned, untrusted file labels.
    #[must_use]
    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }
    /// Whether any nonempty line ranges were recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
    /// Number of retained source line intervals.
    #[must_use]
    pub fn line_range_count(&self) -> usize {
        self.lines.len()
    }
    /// Resolves a matching portable coordinate; foreign identities and native/function-only
    /// coordinates return None. No native PC or missing source line is guessed.
    #[must_use]
    pub fn resolve(&self, location: &CoreLocation) -> Option<SourceLocation<'_>> {
        self.lookup_offset(self.module.instruction_offset(location)?)
    }
    /// Resolves an absolute Core binary offset only if it is a known executable instruction.
    #[must_use]
    pub fn lookup_offset(&self, offset: usize) -> Option<SourceLocation<'_>> {
        let map = self.module.execution_locations()?.ok()?;
        let function = map
            .functions
            .get(map.functions.partition_point(|f| f.end_offset <= offset))?;
        function.instruction_offsets.binary_search(&offset).ok()?;
        let index = self
            .lines
            .partition_point(|range| range.start <= offset)
            .checked_sub(1)?;
        let range = &self.lines[index];
        if offset >= range.end {
            return None;
        }
        let symbol = self
            .symbols
            .partition_point(|range| range.start <= offset)
            .checked_sub(1)
            .and_then(|index| self.symbols.get(index))
            .filter(|symbol| offset < symbol.end);
        Some(SourceLocation {
            file: &self.files[range.file],
            line: range.line,
            column: range.column,
            discriminator: range.discriminator,
            function_name: symbol.map(|symbol| symbol.name.as_ref()),
        })
    }
}

impl Module {
    /// Parses bounded DWARF 2–5 line/subprogram metadata on explicit request.
    /// Compilation, caches, execution and default backtraces never invoke this parser.
    ///
    /// # Errors
    /// Returns independent malformed/unsupported/budget diagnostics, never partial maps.
    /// Embedded `.debug_info`/`.debug_abbrev` and successful M23.2 location collection are required
    /// when DWARF is present; external/split/compressed/relocatable debug input is unsupported.
    pub fn source_map(&self, config: SourceMapConfig) -> Result<DwarfSourceMap, SourceMapError> {
        parse::parse(self, config)
    }
}
