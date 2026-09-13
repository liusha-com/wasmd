//! Optional, transactional instruction coordinates collected by the Core decoder.

#[cfg(test)]
mod tests;

/// Logical retained-record limits, independent of executable decoder limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLocationConfig {
    /// Maximum number of defined-function records, including empty functions.
    pub max_functions: usize,
    /// Maximum total number of instruction offsets across all defined functions.
    pub max_instructions: usize,
    /// Maximum logical record bytes (not allocator capacity or process RSS).
    pub max_bytes: usize,
}

impl Default for ExecutionLocationConfig {
    fn default() -> Self {
        Self {
            max_functions: 65_536,
            max_instructions: 1_048_576,
            max_bytes: 16 * 1024 * 1024,
        }
    }
}

/// A nonfatal diagnostic: executable decoding continues, but no partial map is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecutionLocationError {
    /// Stable limit code: `function_limit`, `instruction_limit`, or `byte_limit`.
    pub code: &'static str,
    /// Absolute offset in the original Core binary where collection stopped.
    pub offset: usize,
}

impl core::fmt::Display for ExecutionLocationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "execution locations: {} at byte {}",
            self.code, self.offset
        )
    }
}

impl std::error::Error for ExecutionLocationError {}

/// Coordinates for one defined function. All offsets are absolute Core binary offsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionLocations {
    /// First byte of the local-declaration vector, after the body's size LEB.
    pub body_offset: usize,
    /// Byte immediately after the function's final `end`.
    pub end_offset: usize,
    /// Opcode starts in pre-order, excluding structural `else` and `end` delimiters.
    /// Prefixed instructions point to their prefix byte, not their subopcode.
    pub instruction_offsets: Vec<usize>,
}

/// A complete map in defined-function order; imports have no body or instruction offsets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecutionLocations {
    /// Number of function imports (other kinds of imports do not count).
    pub imported_functions: usize,
    /// Function records, ordered exactly like the Code section.
    pub functions: Vec<FunctionLocations>,
}

impl ExecutionLocations {
    /// Looks up a module function index, including its imported-function prefix.
    #[must_use]
    pub fn function(&self, function_index: u32) -> Option<&FunctionLocations> {
        let index = usize::try_from(function_index).ok()?;
        self.functions
            .get(index.checked_sub(self.imported_functions)?)
    }

    /// Resolves a portable bytecode cell index to an absolute opcode byte offset.
    #[must_use]
    pub fn instruction_offset(&self, function_index: u32, instruction_index: u32) -> Option<usize> {
        self.function(function_index)?
            .instruction_offsets
            .get(usize::try_from(instruction_index).ok()?)
            .copied()
    }
}

#[derive(Default)]
pub(crate) struct LocationRecorder {
    config: Option<ExecutionLocationConfig>,
    map: ExecutionLocations,
    error: Option<ExecutionLocationError>,
    instructions: usize,
    bytes: usize,
}

impl LocationRecorder {
    pub(crate) fn new(config: ExecutionLocationConfig) -> Self {
        Self {
            config: Some(config),
            ..Self::default()
        }
    }

    fn fail(&mut self, code: &'static str, offset: usize) {
        self.error = Some(ExecutionLocationError { code, offset });
        self.config = None;
        // Drop all previously retained offsets; never expose a misleading partial map.
        self.map = ExecutionLocations::default();
    }

    fn charge(&mut self, bytes: usize, offset: usize) -> bool {
        let Some(config) = self.config else {
            return false;
        };
        if let Some(total) = self
            .bytes
            .checked_add(bytes)
            .filter(|n| *n <= config.max_bytes)
        {
            self.bytes = total;
            true
        } else {
            self.fail("byte_limit", offset);
            false
        }
    }

    pub(crate) fn start_function(&mut self, offset: usize) {
        let Some(config) = self.config else { return };
        if self.map.functions.len() >= config.max_functions {
            self.fail("function_limit", offset);
        } else if self.charge(core::mem::size_of::<FunctionLocations>(), offset) {
            self.map.functions.push(FunctionLocations {
                body_offset: offset,
                end_offset: offset,
                instruction_offsets: Vec::new(),
            });
        }
    }

    pub(crate) fn instruction(&mut self, offset: usize) {
        let Some(config) = self.config else { return };
        if self.instructions >= config.max_instructions {
            self.fail("instruction_limit", offset);
        } else if self.charge(core::mem::size_of::<usize>(), offset) {
            self.instructions += 1;
            self.map
                .functions
                .last_mut()
                .expect("function started")
                .instruction_offsets
                .push(offset);
        }
    }

    pub(crate) fn end_function(&mut self, offset: usize) {
        if self.config.is_some() {
            self.map
                .functions
                .last_mut()
                .expect("function started")
                .end_offset = offset;
        }
    }

    pub(crate) fn finish(
        mut self,
        imported_functions: usize,
    ) -> Result<ExecutionLocations, ExecutionLocationError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.map.imported_functions = imported_functions;
        Ok(self.map)
    }
}
