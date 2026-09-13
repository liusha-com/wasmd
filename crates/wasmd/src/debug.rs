//! Optional, bounded Core annotation decoding; never part of executable validation.
use std::collections::BTreeMap;
use wasmd_binary::Reader;

/// Independent admission limits for optional diagnostic metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DebugMetadataConfig {
    /// Maximum custom-section descriptors considered (including unknown sections).
    pub max_sections: usize,
    /// Aggregate bytes of name/producers payloads, including skipped subsections.
    pub max_bytes: usize,
    /// Aggregate subsection, map, field and value records admitted.
    pub max_records: usize,
    /// Maximum UTF-8 byte length of one string.
    pub max_string_bytes: usize,
    /// Maximum aggregate copied UTF-8 string bytes.
    pub max_total_string_bytes: usize,
}

impl Default for DebugMetadataConfig {
    fn default() -> Self {
        Self {
            max_sections: 4096,
            max_bytes: 4 * 1024 * 1024,
            max_records: 16_384,
            max_string_bytes: 4096,
            max_total_string_bytes: 1024 * 1024,
        }
    }
}

/// One name association; names are untrusted annotations, not executable identities.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DebugName {
    /// Primary function/type index for indirect local/field maps; otherwise absent.
    pub parent: Option<u32>,
    /// Index in the subsection's annotated index space.
    pub index: u32,
    /// Untrusted UTF-8 label; render with context-appropriate escaping.
    pub name: String,
}

/// Owned optional metadata. No runtime stack, byte location or DWARF is implied.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DebugMetadata {
    /// Optional untrusted module label.
    pub module_name: Option<String>,
    /// Name subsection ID to associations: 1/functions, 2/locals, 4/types, 10/fields, 11/tags.
    pub names: BTreeMap<u8, Vec<DebugName>>,
    /// Producer field to tool/language name to version; not authenticated provenance.
    pub producers: BTreeMap<String, BTreeMap<String, String>>,
}

/// Non-fatal-to-execution optional metadata failure. No partial metadata is returned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DebugMetadataError {
    /// Index into the module's custom sections, or absent for the section-count gate.
    pub section_index: Option<usize>,
    /// Offset relative to custom-section data, not an instruction/file offset.
    pub offset: usize,
    /// Stable diagnostic code without untrusted input text.
    pub code: &'static str,
}

impl std::fmt::Display for DebugMetadataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "debug metadata {} at custom section {:?}, data offset {}",
            self.code, self.section_index, self.offset
        )
    }
}
impl std::error::Error for DebugMetadataError {}

impl From<wasmd_binary::DecodeError> for DebugMetadataError {
    fn from(error: wasmd_binary::DecodeError) -> Self {
        Self {
            section_index: None,
            offset: error.offset(),
            code: "invalid_encoding",
        }
    }
}

fn failure(offset: usize, code: &'static str) -> DebugMetadataError {
    DebugMetadataError {
        section_index: None,
        offset,
        code,
    }
}

struct Budget {
    config: DebugMetadataConfig,
    records: usize,
    strings: usize,
}
impl Budget {
    fn records(&mut self, count: usize, offset: usize) -> Result<(), DebugMetadataError> {
        if count > self.config.max_records.saturating_sub(self.records) {
            return Err(failure(offset, "record_limit"));
        }
        self.records += count;
        Ok(())
    }
    fn count(&mut self, reader: &mut Reader<'_>) -> Result<u32, DebugMetadataError> {
        let count = reader.read_u32()?;
        self.records(count as usize, reader.offset())?;
        Ok(count)
    }
    fn text(&mut self, reader: &mut Reader<'_>) -> Result<String, DebugMetadataError> {
        let length = reader.read_u32()? as usize;
        if length > self.config.max_string_bytes
            || length
                > self
                    .config
                    .max_total_string_bytes
                    .saturating_sub(self.strings)
        {
            return Err(failure(reader.offset(), "string_limit"));
        }
        let offset = reader.offset();
        let text = std::str::from_utf8(reader.read_exact(length)?)
            .map_err(|_| failure(offset, "invalid_utf8"))?;
        self.strings += length;
        Ok(text.to_owned())
    }
}

fn ascending(
    previous: &mut Option<u32>,
    value: u32,
    offset: usize,
) -> Result<(), DebugMetadataError> {
    if previous.is_some_and(|old| value <= old) {
        return Err(failure(offset, "non_increasing_index"));
    }
    *previous = Some(value);
    Ok(())
}

fn name_map(
    reader: &mut Reader<'_>,
    budget: &mut Budget,
    parent: Option<u32>,
    output: &mut Vec<DebugName>,
) -> Result<(), DebugMetadataError> {
    let count = budget.count(reader)?;
    let mut previous = None;
    for _ in 0..count {
        let index = reader.read_u32()?;
        ascending(&mut previous, index, reader.offset())?;
        output.push(DebugName {
            parent,
            index,
            name: budget.text(reader)?,
        });
    }
    Ok(())
}

fn names(
    data: &[u8],
    budget: &mut Budget,
    output: &mut DebugMetadata,
) -> Result<(), DebugMetadataError> {
    let mut reader = Reader::new(data);
    let mut previous = None;
    while !reader.is_empty() {
        budget.records(1, reader.offset())?;
        let id = reader.read_u8()?;
        ascending(&mut previous, u32::from(id), reader.offset())?;
        let length = reader.read_u32()? as usize;
        let mut sub = reader.read_sub_reader(length)?;
        match id {
            0 => output.module_name = Some(budget.text(&mut sub)?),
            1 | 4 | 11 => name_map(&mut sub, budget, None, output.names.entry(id).or_default())?,
            2 | 10 => {
                let count = budget.count(&mut sub)?;
                let mut previous = None;
                let entries = output.names.entry(id).or_default();
                for _ in 0..count {
                    let parent = sub.read_u32()?;
                    ascending(&mut previous, parent, sub.offset())?;
                    name_map(&mut sub, budget, Some(parent), entries)?;
                }
            }
            _ => continue,
        }
        if !sub.is_empty() {
            return Err(failure(sub.offset(), "trailing_bytes"));
        }
    }
    Ok(())
}

fn producers(
    data: &[u8],
    budget: &mut Budget,
    output: &mut DebugMetadata,
) -> Result<(), DebugMetadataError> {
    let mut reader = Reader::new(data);
    let count = budget.count(&mut reader)?;
    for _ in 0..count {
        let field = budget.text(&mut reader)?;
        if output.producers.contains_key(&field) {
            return Err(failure(reader.offset(), "duplicate_producer_field"));
        }
        let count = budget.count(&mut reader)?;
        let mut values = BTreeMap::new();
        for _ in 0..count {
            let name = budget.text(&mut reader)?;
            if values.contains_key(&name) {
                return Err(failure(reader.offset(), "duplicate_producer_value"));
            }
            values.insert(name, budget.text(&mut reader)?);
        }
        output.producers.insert(field, values);
    }
    if !reader.is_empty() {
        return Err(failure(reader.offset(), "trailing_bytes"));
    }
    Ok(())
}

impl crate::Module {
    /// Parses optional Core name/producers annotations with independent limits.
    /// This never changes compilation, validation, runtime state or trap behavior.
    ///
    /// # Errors
    /// Returns a diagnostic-only error for malformed or over-budget metadata.
    /// The already compiled module remains executable. No partial result is returned.
    pub fn debug_metadata(
        &self,
        config: DebugMetadataConfig,
    ) -> Result<DebugMetadata, DebugMetadataError> {
        parse(&self.core().custom_sections, config)
    }
}

pub(crate) fn parse(
    sections: &[wasmd_types::CustomSection],
    config: DebugMetadataConfig,
) -> Result<DebugMetadata, DebugMetadataError> {
    if sections.len() > config.max_sections {
        return Err(failure(0, "section_limit"));
    }
    let mut budget = Budget {
        config,
        records: 0,
        strings: 0,
    };
    let mut output = DebugMetadata::default();
    let mut bytes = 0;
    let mut seen_name = false;
    let mut seen_producers = false;
    for (index, section) in sections.iter().enumerate() {
        let seen = match section.name.as_str() {
            "name" => &mut seen_name,
            "producers" => &mut seen_producers,
            _ => continue,
        };
        let result = (|| {
            if section.data.len() > config.max_bytes.saturating_sub(bytes) {
                return Err(failure(0, "byte_limit"));
            }
            bytes += section.data.len();
            if *seen {
                return Err(failure(0, "duplicate_section"));
            }
            *seen = true;
            if section.name == "name" {
                names(&section.data, &mut budget, &mut output)
            } else {
                producers(&section.data, &mut budget, &mut output)
            }
        })();
        result.map_err(|mut error| {
            error.section_index = Some(index);
            error
        })?;
    }
    Ok(output)
}

#[cfg(test)]
mod tests;
