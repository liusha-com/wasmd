use super::{
    DwarfSourceMap, LineRange, Module, SourceFile, SourceMapConfig, SourceMapError, SymbolRange,
    reader::{Budget, Input},
};
use gimli::{AttributeValue, Dwarf, Reader, Unit};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

struct Context {
    budget: Rc<RefCell<Budget>>,
    records: usize,
    strings: usize,
    code_start: usize,
    code_end: usize,
}
impl Context {
    fn error(&self, code: &'static str) -> SourceMapError {
        let budget = self.budget.borrow();
        SourceMapError {
            code,
            section_index: budget.position.0,
            offset: budget.position.1,
        }
    }
    fn g<T>(&self, value: gimli::Result<T>) -> Result<T, SourceMapError> {
        value.map_err(|error| {
            self.budget.borrow().error.clone().unwrap_or_else(|| {
                self.error(match error {
                    gimli::Error::UnknownVersion(_) => "unsupported_version",
                    gimli::Error::UnknownForm(_) | gimli::Error::UnsupportedAttributeForm => {
                        "unsupported_form"
                    }
                    gimli::Error::UnsupportedAddressSize(_) => "unsupported_address_size",
                    gimli::Error::UnsupportedSegmentSize => "unsupported_segment_size",
                    _ => "invalid_dwarf",
                })
            })
        })
    }
    fn record(&mut self) -> Result<(), SourceMapError> {
        if self.records >= self.budget.borrow().config.max_records {
            return Err(self.error("record_limit"));
        }
        self.records += 1;
        Ok(())
    }
    fn text(&mut self, text: &Input<'_>) -> Result<String, SourceMapError> {
        let config = self.budget.borrow().config;
        if text.len() > config.max_string_bytes {
            return Err(self.error("string_limit"));
        }
        self.strings = self
            .strings
            .checked_add(text.len())
            .filter(|n| *n <= config.max_total_string_bytes)
            .ok_or_else(|| self.error("string_limit"))?;
        let bytes = self.g(text.to_slice())?;
        Ok(std::str::from_utf8(&bytes)
            .map_err(|_| self.error("invalid_utf8"))?
            .to_owned())
    }
    fn address(&self, address: u64) -> Result<usize, SourceMapError> {
        usize::try_from(address)
            .ok()
            .and_then(|n| self.code_start.checked_add(n))
            .filter(|n| *n <= self.code_end)
            .ok_or_else(|| self.error("address_out_of_bounds"))
    }
}

type Sections<'a> = BTreeMap<&'a str, (usize, &'a [u8])>;

// These are case-sensitive section identifiers, not filesystem extensions.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
fn sections<'a>(
    cx: &Context,
    module: &'a Module,
    config: SourceMapConfig,
) -> Result<Sections<'a>, SourceMapError> {
    if module.core().custom_sections.len() > config.max_sections {
        return Err(cx.error("section_limit"));
    }
    let mut sections = BTreeMap::new();
    let mut bytes = 0_usize;
    for (index, section) in module.core().custom_sections.iter().enumerate() {
        cx.budget.borrow_mut().position = (Some(index), 0);
        let name = section.name.as_str();
        if matches!(
            name,
            "external_debug_info" | ".gnu_debuglink" | ".gnu_debugaltlink" | ".debug_sup"
        ) {
            return Err(cx.error("unsupported_external"));
        }
        if name.starts_with(".zdebug_") {
            return Err(cx.error("unsupported_compression"));
        }
        if (name.starts_with(".debug_") && name.ends_with(".dwo"))
            || matches!(name, ".debug_cu_index" | ".debug_tu_index")
        {
            return Err(cx.error("unsupported_split"));
        }
        if name.starts_with("reloc.") && name.contains("debug") {
            return Err(cx.error("unsupported_relocation"));
        }
        if !name.starts_with(".debug_") {
            continue;
        }
        bytes = bytes
            .checked_add(section.data.len())
            .filter(|n| *n <= config.max_bytes)
            .ok_or_else(|| cx.error("byte_limit"))?;
        if sections
            .insert(name, (index, section.data.as_slice()))
            .is_some()
        {
            return Err(cx.error("duplicate_section"));
        }
    }
    Ok(sections)
}

pub(super) fn parse(
    module: &Module,
    config: SourceMapConfig,
) -> Result<DwarfSourceMap, SourceMapError> {
    let budget = Budget::new(config);
    let mut cx = Context {
        budget: budget.clone(),
        records: 0,
        strings: 0,
        code_start: 0,
        code_end: 0,
    };
    let sections = sections(&cx, module, config)?;
    let mut map = DwarfSourceMap {
        module: module.clone(),
        files: Vec::new(),
        lines: Vec::new(),
        symbols: Vec::new(),
    };
    if sections.is_empty() {
        return Ok(map);
    }
    if !sections.contains_key(".debug_info") || !sections.contains_key(".debug_abbrev") {
        return Err(cx.error("missing_debug_info"));
    }
    if !matches!(module.execution_locations(), Some(Ok(_))) {
        return Err(cx.error("locations_unavailable"));
    }
    let mut decoder = wasmd_binary::ModuleDecoder::with_config(
        module.bytes(),
        wasmd_binary::DecoderConfig {
            max_section_size: usize::MAX,
            ..wasmd_binary::DecoderConfig::default()
        },
    )
    .map_err(|_| cx.error("invalid_module"))?;
    while let Some(section) = decoder
        .next_section()
        .map_err(|_| cx.error("invalid_module"))?
    {
        if section.id == wasmd_binary::SectionId::Code {
            cx.code_start = section.payload_offset;
            cx.code_end = section.payload_offset + section.payload.len();
            break;
        }
    }
    let dwarf = Dwarf::load(|id: gimli::SectionId| {
        let (index, bytes) = sections
            .get(id.name())
            .map_or((None, &[][..]), |(index, bytes)| (Some(*index), *bytes));
        Ok::<_, SourceMapError>(Input::new(bytes, index, budget.clone()))
    })?;
    let mut units = dwarf.units();
    let mut count = 0;
    while let Some(header) = cx.g(units.next())? {
        if count >= config.max_units {
            return Err(cx.error("unit_limit"));
        }
        count += 1;
        if !matches!(
            header.type_(),
            gimli::UnitType::Compilation | gimli::UnitType::Partial
        ) {
            return Err(cx.error("unsupported_unit_type"));
        }
        if !matches!(header.address_size(), 4 | 8) {
            return Err(cx.error("unsupported_address_size"));
        }
        let unit = cx.g(dwarf.unit(header))?;
        if unit.dwo_id.is_some() {
            return Err(cx.error("unsupported_split"));
        }
        lines(&mut cx, &dwarf, &unit, &mut map)?;
        symbols(&mut cx, &dwarf, &unit, &mut map)?;
    }
    map.lines.sort_by_key(|line| (line.start, line.end));
    if map.lines.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return Err(cx.error("overlapping_line_ranges"));
    }
    map.symbols.sort_by_key(|symbol| (symbol.start, symbol.end));
    if map
        .symbols
        .windows(2)
        .any(|pair| pair[0].end > pair[1].start)
    {
        return Err(cx.error("overlapping_symbol_ranges"));
    }
    Ok(map)
}

fn lines(
    cx: &mut Context,
    dwarf: &Dwarf<Input<'_>>,
    unit: &Unit<Input<'_>>,
    map: &mut DwarfSourceMap,
) -> Result<(), SourceMapError> {
    let Some(program) = unit.line_program.clone() else {
        return Ok(());
    };
    let header = program.header();
    if header.maximum_operations_per_instruction() != 1 {
        return Err(cx.error("unsupported_vliw"));
    }
    let mut instructions = header.instructions();
    while let Some(instruction) = cx.g(instructions.next_instruction(header))? {
        if matches!(
            instruction,
            gimli::LineInstruction::UnknownStandard0(_)
                | gimli::LineInstruction::UnknownStandard1(_, _)
                | gimli::LineInstruction::UnknownStandardN(_, _)
                | gimli::LineInstruction::UnknownExtended(_, _)
        ) {
            return Err(cx.error("unsupported_line_opcode"));
        }
    }
    let mut files = BTreeMap::new();
    let mut rows = program.rows();
    let mut pending: Option<LineRange> = None;
    while let Some((header, row)) = cx.g(rows.next_row())? {
        cx.record()?;
        let address = cx.address(row.address())?;
        if let Some(mut previous) = pending.take() {
            if address < previous.start {
                return Err(cx.error("non_monotonic_line"));
            }
            if address > previous.start {
                previous.end = address;
                map.lines.push(previous);
            }
        }
        if row.end_sequence() {
            continue;
        }
        let file = if let Some(file) = files.get(&row.file_index()) {
            *file
        } else {
            cx.record()?;
            let entry = row
                .file(header)
                .ok_or_else(|| cx.error("invalid_file_index"))?;
            let path = cx.text(&cx.g(dwarf.attr_string(unit, entry.path_name()))?)?;
            if entry.directory(header).is_none()
                && (header.version() >= 5 || entry.directory_index() != 0)
            {
                return Err(cx.error("invalid_directory_index"));
            }
            let directory = entry
                .directory(header)
                .map(|value| cx.g(dwarf.attr_string(unit, value)))
                .transpose()?
                .map(|value| cx.text(&value))
                .transpose()?;
            let compilation_directory = unit
                .comp_dir
                .as_ref()
                .map(|value| cx.text(value))
                .transpose()?;
            let file = map.files.len();
            map.files.push(SourceFile {
                path,
                directory,
                compilation_directory,
            });
            files.insert(row.file_index(), file);
            file
        };
        pending = Some(LineRange {
            start: address,
            end: address,
            file,
            line: row.line().map(std::num::NonZeroU64::get),
            column: match row.column() {
                gimli::ColumnType::LeftEdge => None,
                gimli::ColumnType::Column(column) => Some(column.get()),
            },
            discriminator: row.discriminator(),
        });
    }
    if pending.is_some() {
        return Err(cx.error("unterminated_sequence"));
    }
    Ok(())
}

fn symbols(
    cx: &mut Context,
    dwarf: &Dwarf<Input<'_>>,
    unit: &Unit<Input<'_>>,
    map: &mut DwarfSourceMap,
) -> Result<(), SourceMapError> {
    let mut entries = unit.entries();
    let mut depth = 0_isize;
    while let Some((delta, entry)) = cx.g(entries.next_dfs())? {
        cx.record()?;
        depth = depth
            .checked_add(delta)
            .ok_or_else(|| cx.error("depth_limit"))?;
        if depth < 0
            || usize::try_from(depth).unwrap_or(usize::MAX)
                > cx.budget.borrow().config.max_depth.min(256)
        {
            return Err(cx.error("depth_limit"));
        }
        if entry.tag() != gimli::DW_TAG_subprogram {
            continue;
        }
        let Some(name) = name(cx, dwarf, unit, entry.offset())? else {
            continue;
        };
        let name: Arc<str> = name.into();
        let mut ranges = cx.g(dwarf.die_ranges(unit, entry))?;
        while let Some(range) = cx.g(ranges.next())? {
            cx.record()?;
            if range.begin == range.end
                || range.begin == u64::MAX
                || range.begin == u64::from(u32::MAX)
            {
                continue;
            }
            if range.begin > range.end {
                return Err(cx.error("invalid_range"));
            }
            map.symbols.push(SymbolRange {
                start: cx.address(range.begin)?,
                end: cx.address(range.end)?,
                name: name.clone(),
            });
        }
    }
    Ok(())
}

fn name(
    cx: &mut Context,
    dwarf: &Dwarf<Input<'_>>,
    unit: &Unit<Input<'_>>,
    mut offset: gimli::UnitOffset<usize>,
) -> Result<Option<String>, SourceMapError> {
    let mut visited = Vec::new();
    for _ in 0..16 {
        if visited.contains(&offset) {
            return Err(cx.error("reference_cycle"));
        }
        visited.push(offset);
        cx.record()?;
        let entry = cx.g(unit.entry(offset))?;
        let linkage = cx.g(entry.attr_value(gimli::DW_AT_linkage_name))?;
        let label = if linkage.is_some() {
            linkage
        } else {
            cx.g(entry.attr_value(gimli::DW_AT_name))?
        };
        if let Some(label) = label {
            return Ok(Some(cx.text(&cx.g(dwarf.attr_string(unit, label))?)?));
        }
        let origin = cx.g(entry.attr_value(gimli::DW_AT_abstract_origin))?;
        let origin = if origin.is_some() {
            origin
        } else {
            cx.g(entry.attr_value(gimli::DW_AT_specification))?
        };
        match origin {
            Some(AttributeValue::UnitRef(next)) => offset = next,
            None => return Ok(None),
            _ => return Err(cx.error("unsupported_reference")),
        }
    }
    Err(cx.error("reference_limit"))
}
