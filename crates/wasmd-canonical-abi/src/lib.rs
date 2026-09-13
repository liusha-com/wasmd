//! Deterministic Canonical ABI layout, flattening, call planning, and value checks.

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fmt;

use wasmd_wit::{WitCase, WitDocument, WitFunction, WitType, WitTypeDefinitionKind, WitTypeId};

/// Maximum number of synchronous flat Core parameters.
pub const MAX_FLAT_PARAMS: usize = 16;
/// Maximum number of asynchronous lowered flat Core parameters.
pub const MAX_FLAT_ASYNC_PARAMS: usize = 4;
/// Maximum number of synchronous flat Core results.
pub const MAX_FLAT_RESULTS: usize = 1;
/// Canonical ABI maximum element size accepted by the Component Model.
pub const MAX_ELEMENT_SIZE: u64 = 1 << 28;

/// Canonical linear-memory address width.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CanonicalMemory {
    /// A Core `memory` with 32-bit addresses.
    #[default]
    Memory32,
    /// A Core `memory64` with 64-bit addresses.
    Memory64,
}

impl CanonicalMemory {
    /// Returns the pointer byte width.
    #[must_use]
    pub const fn pointer_size(self) -> u64 {
        match self {
            Self::Memory32 => 4,
            Self::Memory64 => 8,
        }
    }

    /// Returns the corresponding Core value type.
    #[must_use]
    pub const fn pointer_type(self) -> CanonicalCoreType {
        match self {
            Self::Memory32 => CanonicalCoreType::I32,
            Self::Memory64 => CanonicalCoreType::I64,
        }
    }

    /// Returns the stable public spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Memory32 => "memory32",
            Self::Memory64 => "memory64",
        }
    }
}

/// Canonical string encoding option.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CanonicalStringEncoding {
    /// UTF-8 code units.
    #[default]
    Utf8,
    /// UTF-16 code units.
    Utf16,
    /// Latin-1 where possible, UTF-16 otherwise.
    CompactUtf16,
}

impl CanonicalStringEncoding {
    /// Returns the Component Model option spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf8",
            Self::Utf16 => "utf16",
            Self::CompactUtf16 => "latin1+utf16",
        }
    }
}

/// Canonical ABI policy and validation limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CanonicalAbiConfig {
    /// Address width used by the selected Core memory.
    pub memory: CanonicalMemory,
    /// String encoding used at the canonical boundary.
    pub string_encoding: CanonicalStringEncoding,
    /// Whether an async lifted function uses the callback ABI.
    pub async_callback: bool,
    /// Maximum recursive value/type traversal depth.
    pub max_depth: u32,
    /// Maximum number of elements accepted in one dynamic value.
    pub max_list_elements: u64,
    /// Maximum UTF-8 bytes accepted in one host string.
    pub max_string_bytes: u64,
    /// Maximum number of Core types materialized by public flattening APIs.
    pub max_flat_types: usize,
}

impl Default for CanonicalAbiConfig {
    fn default() -> Self {
        Self {
            memory: CanonicalMemory::Memory32,
            string_encoding: CanonicalStringEncoding::Utf8,
            async_callback: false,
            max_depth: 100,
            max_list_elements: 1 << 20,
            max_string_bytes: 1 << 28,
            max_flat_types: 1 << 20,
        }
    }
}

/// A Core WebAssembly type used by a flattened canonical signature.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanonicalCoreType {
    /// Core `i32`.
    I32,
    /// Core `i64`.
    I64,
    /// Core `f32`.
    F32,
    /// Core `f64`.
    F64,
}

impl CanonicalCoreType {
    /// Returns the WAT spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }
}

/// In-memory shape of one canonical value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalLayout {
    /// Element size in bytes, including tail padding.
    pub size: u64,
    /// Required byte alignment.
    pub align: u64,
    /// Ordered field/element offsets for records, tuples, and fixed lists.
    pub field_offsets: Vec<u64>,
    /// Shared payload offset for variants, enums, options, and results.
    pub payload_offset: Option<u64>,
    /// Discriminant byte width for variants, enums, options, and results.
    pub discriminant_size: Option<u8>,
}

impl CanonicalLayout {
    const fn scalar(size: u64, align: u64) -> Self {
        Self {
            size,
            align,
            field_offsets: Vec::new(),
            payload_offset: None,
            discriminant_size: None,
        }
    }
}

/// Side of a canonical adapter being planned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanonicalCallDirection {
    /// `canon lift`: a Core function is exposed as a component function.
    Lift,
    /// `canon lower`: a component function is exposed as a Core function.
    Lower,
}

/// Fully resolved Core signature and canonical-option requirements.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)]
pub struct CanonicalFunctionPlan {
    /// Final Core parameter types.
    pub params: Vec<CanonicalCoreType>,
    /// Final Core result types.
    pub results: Vec<CanonicalCoreType>,
    /// Unbounded flattened component parameters before indirect fallback.
    pub flat_params: Vec<CanonicalCoreType>,
    /// Unbounded flattened component results before indirect fallback.
    pub flat_results: Vec<CanonicalCoreType>,
    /// Whether all component parameters are stored in a tuple in memory.
    pub indirect_params: bool,
    /// Whether the component result is transferred through memory.
    pub indirect_result: bool,
    /// Layout of the indirect parameter tuple, when used.
    pub params_layout: Option<CanonicalLayout>,
    /// Layout of the indirect result, when used.
    pub result_layout: Option<CanonicalLayout>,
    /// Whether the canonical adapter must name a memory.
    pub requires_memory: bool,
    /// Whether the canonical adapter must name a realloc function.
    pub requires_realloc: bool,
    /// Whether a post-return hook is legal for this adapter.
    pub post_return_allowed: bool,
    /// Whether result cleanup makes a post-return hook useful.
    pub post_return_recommended: bool,
    /// Address width used to build the plan.
    pub memory: CanonicalMemory,
    /// String encoding used to build the plan.
    pub string_encoding: CanonicalStringEncoding,
}

/// An owned, typed host-side Canonical ABI value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CanonicalValue {
    /// Boolean.
    Bool(bool),
    /// Unsigned integers.
    U8(u8),
    /// Unsigned 16-bit integer.
    U16(u16),
    /// Unsigned 32-bit integer.
    U32(u32),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// Signed 8-bit integer.
    S8(i8),
    /// Signed 16-bit integer.
    S16(i16),
    /// Signed 32-bit integer.
    S32(i32),
    /// Signed 64-bit integer.
    S64(i64),
    /// Canonicalized 32-bit float.
    F32(f32),
    /// Canonicalized 64-bit float.
    F64(f64),
    /// Unicode scalar value.
    Char(char),
    /// Unicode string.
    String(String),
    /// Named record fields in declaration order.
    Record(Vec<(String, CanonicalValue)>),
    /// Positional tuple elements.
    Tuple(Vec<CanonicalValue>),
    /// A named variant case and optional payload.
    Variant {
        /// Selected case.
        case: String,
        /// Case payload.
        payload: Option<Box<CanonicalValue>>,
    },
    /// A named enum case.
    Enum(String),
    /// Optional payload.
    Option(Option<Box<CanonicalValue>>),
    /// Result payload.
    Result {
        /// `true` selects `ok`; `false` selects `error`.
        ok: bool,
        /// Optional selected payload.
        payload: Option<Box<CanonicalValue>>,
    },
    /// Dynamic or fixed-length list.
    List(Vec<CanonicalValue>),
    /// Map entries in deterministic iteration order.
    Map(Vec<(CanonicalValue, CanonicalValue)>),
    /// Set flag names.
    Flags(Vec<String>),
    /// Owned resource handle index.
    Own(u32),
    /// Borrowed resource handle index.
    Borrow(u32),
    /// Future handle index.
    Future(u32),
    /// Stream handle index.
    Stream(u32),
    /// Error-context handle index.
    ErrorContext(u32),
}

/// Stable Canonical ABI failure category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanonicalAbiErrorKind {
    /// A type-arena reference was invalid.
    InvalidType,
    /// A nominal resource was used where a value type is required.
    ResourceType,
    /// A size calculation overflowed or exceeded the specification bound.
    Size,
    /// Traversal exceeded the configured recursion limit.
    Depth,
    /// A host value did not match its WIT type.
    TypeMismatch,
    /// A host value exceeded a configured resource limit.
    Limit,
}

/// Structured Canonical ABI diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CanonicalAbiError {
    kind: CanonicalAbiErrorKind,
    message: String,
}

impl CanonicalAbiError {
    /// Returns the stable failure category.
    #[must_use]
    pub const fn kind(&self) -> CanonicalAbiErrorKind {
        self.kind
    }

    /// Returns the stable diagnostic text.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    fn new(kind: CanonicalAbiErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for CanonicalAbiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Canonical ABI error: {}", self.message)
    }
}

impl std::error::Error for CanonicalAbiError {}

/// Canonical ABI planner tied to one resolved WIT document.
#[derive(Clone, Copy, Debug)]
pub struct CanonicalAbi<'a> {
    document: &'a WitDocument,
    config: CanonicalAbiConfig,
}

impl<'a> CanonicalAbi<'a> {
    /// Creates a planner over a resolved WIT type arena.
    #[must_use]
    pub const fn new(document: &'a WitDocument, config: CanonicalAbiConfig) -> Self {
        Self { document, config }
    }

    /// Returns the active policy.
    #[must_use]
    pub const fn config(self) -> CanonicalAbiConfig {
        self.config
    }

    /// Computes the memory layout of a WIT value type.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid IDs, raw resources, cycles, depth, or size overflow.
    pub fn layout(self, ty: WitType) -> Result<CanonicalLayout, CanonicalAbiError> {
        self.layout_at(ty, 0)
    }

    /// Flattens a WIT value into Core register types without applying call limits.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid IDs, raw resources, cycles, or depth overflow.
    pub fn flatten(self, ty: WitType) -> Result<Vec<CanonicalCoreType>, CanonicalAbiError> {
        self.flatten_at(ty, 0)
    }

    /// Builds a deterministic synchronous or asynchronous canonical call plan.
    ///
    /// # Errors
    ///
    /// Returns an error when any signature type is invalid for the Canonical ABI.
    pub fn function_plan(
        self,
        function: &WitFunction,
        direction: CanonicalCallDirection,
    ) -> Result<CanonicalFunctionPlan, CanonicalAbiError> {
        let param_types = function
            .params
            .iter()
            .map(|param| param.ty)
            .collect::<Vec<_>>();
        let result_types = function.result.into_iter().collect::<Vec<_>>();
        let flat_params = self.flatten_types(&param_types)?;
        let flat_results = self.flatten_types(&result_types)?;
        let max_params = if function.async_ && direction == CanonicalCallDirection::Lower {
            MAX_FLAT_ASYNC_PARAMS
        } else {
            MAX_FLAT_PARAMS
        };
        let indirect_params = flat_params.len() > max_params;
        let mut params = if indirect_params {
            vec![self.config.memory.pointer_type()]
        } else {
            flat_params.clone()
        };
        let (results, indirect_result) = if function.async_ {
            match direction {
                CanonicalCallDirection::Lift => {
                    let results = if self.config.async_callback {
                        vec![CanonicalCoreType::I32]
                    } else {
                        Vec::new()
                    };
                    (results, flat_results.len() > MAX_FLAT_PARAMS)
                }
                CanonicalCallDirection::Lower => {
                    if !flat_results.is_empty() {
                        params.push(self.config.memory.pointer_type());
                    }
                    (vec![CanonicalCoreType::I32], !flat_results.is_empty())
                }
            }
        } else if flat_results.len() <= MAX_FLAT_RESULTS {
            (flat_results.clone(), false)
        } else {
            match direction {
                CanonicalCallDirection::Lift => (vec![self.config.memory.pointer_type()], true),
                CanonicalCallDirection::Lower => {
                    params.push(self.config.memory.pointer_type());
                    (Vec::new(), true)
                }
            }
        };
        let params_layout = indirect_params
            .then(|| self.record_layout(&param_types))
            .transpose()?;
        let result_layout = indirect_result
            .then(|| self.record_layout(&result_types))
            .transpose()?;
        let params_dynamic = param_types.iter().try_fold(false, |found, ty| {
            Ok::<_, CanonicalAbiError>(found || self.contains_dynamic(*ty, 0)?)
        })?;
        let result_dynamic = result_types.iter().try_fold(false, |found, ty| {
            Ok::<_, CanonicalAbiError>(found || self.contains_dynamic(*ty, 0)?)
        })?;
        let result_cleanup = result_types.iter().try_fold(false, |found, ty| {
            Ok::<_, CanonicalAbiError>(found || self.contains_cleanup(*ty, 0)?)
        })?;
        let (requires_memory, requires_realloc) = match direction {
            CanonicalCallDirection::Lift => (
                params_dynamic || result_dynamic || indirect_params || indirect_result,
                params_dynamic || indirect_params,
            ),
            CanonicalCallDirection::Lower => (
                params_dynamic || result_dynamic || indirect_params || indirect_result,
                result_dynamic,
            ),
        };
        Ok(CanonicalFunctionPlan {
            params,
            results,
            flat_params,
            flat_results,
            indirect_params,
            indirect_result,
            params_layout,
            result_layout,
            requires_memory,
            requires_realloc,
            post_return_allowed: direction == CanonicalCallDirection::Lift && !function.async_,
            post_return_recommended: direction == CanonicalCallDirection::Lift
                && !function.async_
                && result_cleanup,
            memory: self.config.memory,
            string_encoding: self.config.string_encoding,
        })
    }

    /// Checks a host value against its fully resolved WIT type.
    ///
    /// # Errors
    ///
    /// Returns a path-aware mismatch or configured resource-limit diagnostic.
    pub fn validate_value(
        self,
        ty: WitType,
        value: &CanonicalValue,
    ) -> Result<(), CanonicalAbiError> {
        self.validate_value_at(ty, value, "$", 0)
    }

    fn definition(self, id: WitTypeId) -> Result<&'a WitTypeDefinitionKind, CanonicalAbiError> {
        self.document
            .types
            .get(id.0)
            .map(|definition| &definition.kind)
            .ok_or_else(|| {
                CanonicalAbiError::new(
                    CanonicalAbiErrorKind::InvalidType,
                    format!("type id {} is outside the resolved arena", id.0),
                )
            })
    }

    fn check_depth(self, depth: u32) -> Result<(), CanonicalAbiError> {
        if depth > self.config.max_depth {
            Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::Depth,
                format!("type/value nesting exceeds {}", self.config.max_depth),
            ))
        } else {
            Ok(())
        }
    }

    #[allow(clippy::too_many_lines)]
    fn layout_at(self, ty: WitType, depth: u32) -> Result<CanonicalLayout, CanonicalAbiError> {
        self.check_depth(depth)?;
        let ptr = self.config.memory.pointer_size();
        let scalar = match ty {
            WitType::Bool | WitType::U8 | WitType::S8 => Some((1, 1)),
            WitType::U16 | WitType::S16 => Some((2, 2)),
            WitType::U32 | WitType::S32 | WitType::F32 | WitType::Char | WitType::ErrorContext => {
                Some((4, 4))
            }
            WitType::U64 | WitType::S64 | WitType::F64 => Some((8, 8)),
            WitType::String => Some((ptr * 2, ptr)),
            WitType::Id(_) => None,
        };
        if let Some((size, align)) = scalar {
            return Ok(CanonicalLayout::scalar(size, align));
        }
        let WitType::Id(id) = ty else { unreachable!() };
        match self.definition(id)? {
            WitTypeDefinitionKind::Record(fields) => self.record_layout_at(
                &fields.iter().map(|field| field.ty).collect::<Vec<_>>(),
                depth + 1,
            ),
            WitTypeDefinitionKind::Tuple(types) => self.record_layout_at(types, depth + 1),
            WitTypeDefinitionKind::FixedLengthList(element, length) => {
                let element = self.layout_at(*element, depth + 1)?;
                let size = element
                    .size
                    .checked_mul(u64::from(*length))
                    .ok_or_else(size_overflow)?;
                Self::checked_layout(CanonicalLayout {
                    size,
                    align: element.align,
                    field_offsets: (0..*length)
                        .map(|index| element.size * u64::from(index))
                        .collect(),
                    payload_offset: None,
                    discriminant_size: None,
                })
            }
            WitTypeDefinitionKind::Variant(cases) => self.variant_layout(cases, depth + 1),
            WitTypeDefinitionKind::Enum(cases) => self.variant_layout(
                &cases
                    .iter()
                    .map(|name| WitCase {
                        name: name.clone(),
                        ty: None,
                    })
                    .collect::<Vec<_>>(),
                depth + 1,
            ),
            WitTypeDefinitionKind::Option(payload) => self.variant_layout(
                &[
                    WitCase {
                        name: "none".into(),
                        ty: None,
                    },
                    WitCase {
                        name: "some".into(),
                        ty: Some(*payload),
                    },
                ],
                depth + 1,
            ),
            WitTypeDefinitionKind::Result { ok, err } => self.variant_layout(
                &[
                    WitCase {
                        name: "ok".into(),
                        ty: *ok,
                    },
                    WitCase {
                        name: "error".into(),
                        ty: *err,
                    },
                ],
                depth + 1,
            ),
            WitTypeDefinitionKind::Flags(labels) => {
                let count = labels.len();
                let (size, align) = if count <= 8 {
                    (1, 1)
                } else if count <= 16 {
                    (2, 2)
                } else {
                    (((count as u64).div_ceil(32)) * 4, 4)
                };
                Ok(CanonicalLayout::scalar(size, align))
            }
            WitTypeDefinitionKind::List(_) | WitTypeDefinitionKind::Map(_, _) => {
                Ok(CanonicalLayout::scalar(ptr * 2, ptr))
            }
            WitTypeDefinitionKind::Own(_)
            | WitTypeDefinitionKind::Borrow(_)
            | WitTypeDefinitionKind::Future(_)
            | WitTypeDefinitionKind::Stream(_) => Ok(CanonicalLayout::scalar(4, 4)),
            WitTypeDefinitionKind::Alias(alias) => self.layout_at(*alias, depth + 1),
            WitTypeDefinitionKind::Resource => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::ResourceType,
                format!(
                    "raw resource type {} has no Canonical ABI value layout",
                    id.0
                ),
            )),
            _ => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::InvalidType,
                "unsupported future WIT type definition",
            )),
        }
    }

    fn record_layout(self, types: &[WitType]) -> Result<CanonicalLayout, CanonicalAbiError> {
        self.record_layout_at(types, 0)
    }

    fn record_layout_at(
        self,
        types: &[WitType],
        depth: u32,
    ) -> Result<CanonicalLayout, CanonicalAbiError> {
        self.check_depth(depth)?;
        let mut size = 0_u64;
        let mut align = 1_u64;
        let mut offsets = Vec::with_capacity(types.len());
        for ty in types {
            let field = self.layout_at(*ty, depth + 1)?;
            size = align_to(size, field.align)?;
            offsets.push(size);
            size = size.checked_add(field.size).ok_or_else(size_overflow)?;
            align = align.max(field.align);
        }
        size = align_to(size, align)?;
        Self::checked_layout(CanonicalLayout {
            size,
            align,
            field_offsets: offsets,
            payload_offset: None,
            discriminant_size: None,
        })
    }

    fn variant_layout(
        self,
        cases: &[WitCase],
        depth: u32,
    ) -> Result<CanonicalLayout, CanonicalAbiError> {
        if cases.is_empty() || cases.len() > u32::MAX as usize {
            return Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::InvalidType,
                "variant case count must be in 1..2^32",
            ));
        }
        let discriminant = discriminant_size(cases.len());
        let mut payload_size = 0_u64;
        let mut payload_align = 1_u64;
        for case in cases {
            if let Some(ty) = case.ty {
                let layout = self.layout_at(ty, depth + 1)?;
                payload_size = payload_size.max(layout.size);
                payload_align = payload_align.max(layout.align);
            }
        }
        let payload_offset = align_to(u64::from(discriminant), payload_align)?;
        let align = u64::from(discriminant).max(payload_align);
        let size = align_to(
            payload_offset
                .checked_add(payload_size)
                .ok_or_else(size_overflow)?,
            align,
        )?;
        Self::checked_layout(CanonicalLayout {
            size,
            align,
            field_offsets: Vec::new(),
            payload_offset: Some(payload_offset),
            discriminant_size: Some(discriminant),
        })
    }

    fn checked_layout(layout: CanonicalLayout) -> Result<CanonicalLayout, CanonicalAbiError> {
        if layout.size >= MAX_ELEMENT_SIZE {
            Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::Size,
                format!(
                    "element size {} reaches the Canonical ABI limit {}",
                    layout.size, MAX_ELEMENT_SIZE
                ),
            ))
        } else {
            Ok(layout)
        }
    }

    fn flatten_types(self, types: &[WitType]) -> Result<Vec<CanonicalCoreType>, CanonicalAbiError> {
        let mut flat = Vec::new();
        for ty in types {
            self.extend_flat(&mut flat, self.flatten_at(*ty, 0)?)?;
        }
        Ok(flat)
    }

    fn flatten_at(
        self,
        ty: WitType,
        depth: u32,
    ) -> Result<Vec<CanonicalCoreType>, CanonicalAbiError> {
        self.check_depth(depth)?;
        let ptr = self.config.memory.pointer_type();
        let primitive = match ty {
            WitType::Bool
            | WitType::U8
            | WitType::U16
            | WitType::U32
            | WitType::S8
            | WitType::S16
            | WitType::S32
            | WitType::Char
            | WitType::ErrorContext => Some(vec![CanonicalCoreType::I32]),
            WitType::U64 | WitType::S64 => Some(vec![CanonicalCoreType::I64]),
            WitType::F32 => Some(vec![CanonicalCoreType::F32]),
            WitType::F64 => Some(vec![CanonicalCoreType::F64]),
            WitType::String => Some(vec![ptr, ptr]),
            WitType::Id(_) => None,
        };
        if let Some(flat) = primitive {
            return Ok(flat);
        }
        let WitType::Id(id) = ty else { unreachable!() };
        match self.definition(id)? {
            WitTypeDefinitionKind::Record(fields) => {
                self.flatten_types_at(fields.iter().map(|field| field.ty), depth + 1)
            }
            WitTypeDefinitionKind::Tuple(types) => {
                self.flatten_types_at(types.iter().copied(), depth + 1)
            }
            WitTypeDefinitionKind::FixedLengthList(element, length) => {
                let element = self.flatten_at(*element, depth + 1)?;
                let total = element
                    .len()
                    .checked_mul(*length as usize)
                    .ok_or_else(flatten_limit)?;
                if total > self.config.max_flat_types {
                    return Err(flatten_limit());
                }
                let mut flat = Vec::with_capacity(total);
                for _ in 0..*length {
                    flat.extend_from_slice(&element);
                }
                Ok(flat)
            }
            WitTypeDefinitionKind::Variant(cases) => self.flatten_variant(cases, depth + 1),
            WitTypeDefinitionKind::Option(payload) => self.flatten_variant(
                &[
                    WitCase {
                        name: "none".into(),
                        ty: None,
                    },
                    WitCase {
                        name: "some".into(),
                        ty: Some(*payload),
                    },
                ],
                depth + 1,
            ),
            WitTypeDefinitionKind::Result { ok, err } => self.flatten_variant(
                &[
                    WitCase {
                        name: "ok".into(),
                        ty: *ok,
                    },
                    WitCase {
                        name: "error".into(),
                        ty: *err,
                    },
                ],
                depth + 1,
            ),
            WitTypeDefinitionKind::Flags(labels) => {
                let count = labels.len().div_ceil(32);
                if count > self.config.max_flat_types {
                    return Err(flatten_limit());
                }
                Ok(vec![CanonicalCoreType::I32; count])
            }
            WitTypeDefinitionKind::List(_) | WitTypeDefinitionKind::Map(_, _) => Ok(vec![ptr, ptr]),
            WitTypeDefinitionKind::Enum(_)
            | WitTypeDefinitionKind::Own(_)
            | WitTypeDefinitionKind::Borrow(_)
            | WitTypeDefinitionKind::Future(_)
            | WitTypeDefinitionKind::Stream(_) => Ok(vec![CanonicalCoreType::I32]),
            WitTypeDefinitionKind::Alias(alias) => self.flatten_at(*alias, depth + 1),
            WitTypeDefinitionKind::Resource => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::ResourceType,
                format!("raw resource type {} cannot be flattened", id.0),
            )),
            _ => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::InvalidType,
                "unsupported future WIT type definition",
            )),
        }
    }

    fn flatten_types_at(
        self,
        types: impl IntoIterator<Item = WitType>,
        depth: u32,
    ) -> Result<Vec<CanonicalCoreType>, CanonicalAbiError> {
        let mut flat = Vec::new();
        for ty in types {
            self.extend_flat(&mut flat, self.flatten_at(ty, depth + 1)?)?;
        }
        Ok(flat)
    }

    fn flatten_variant(
        self,
        cases: &[WitCase],
        depth: u32,
    ) -> Result<Vec<CanonicalCoreType>, CanonicalAbiError> {
        let mut payload = Vec::<CanonicalCoreType>::new();
        for case in cases {
            if let Some(ty) = case.ty {
                for (index, core) in self.flatten_at(ty, depth + 1)?.into_iter().enumerate() {
                    if let Some(existing) = payload.get_mut(index) {
                        *existing = join(*existing, core);
                    } else {
                        payload.push(core);
                    }
                }
            }
        }
        let mut flat = vec![CanonicalCoreType::I32];
        self.extend_flat(&mut flat, payload)?;
        Ok(flat)
    }

    fn extend_flat(
        self,
        destination: &mut Vec<CanonicalCoreType>,
        source: Vec<CanonicalCoreType>,
    ) -> Result<(), CanonicalAbiError> {
        if destination.len().saturating_add(source.len()) > self.config.max_flat_types {
            return Err(flatten_limit());
        }
        destination.extend(source);
        Ok(())
    }

    fn contains_dynamic(self, ty: WitType, depth: u32) -> Result<bool, CanonicalAbiError> {
        self.check_depth(depth)?;
        let WitType::Id(id) = ty else {
            return Ok(ty == WitType::String);
        };
        match self.definition(id)? {
            WitTypeDefinitionKind::List(_) | WitTypeDefinitionKind::Map(_, _) => Ok(true),
            WitTypeDefinitionKind::Record(fields) => {
                fields.iter().try_fold(false, |found, field| {
                    Ok(found || self.contains_dynamic(field.ty, depth + 1)?)
                })
            }
            WitTypeDefinitionKind::Tuple(types) => types.iter().try_fold(false, |found, ty| {
                Ok(found || self.contains_dynamic(*ty, depth + 1)?)
            }),
            WitTypeDefinitionKind::Variant(cases) => {
                for ty in cases.iter().filter_map(|case| case.ty) {
                    if self.contains_dynamic(ty, depth + 1)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            WitTypeDefinitionKind::Option(ty)
            | WitTypeDefinitionKind::FixedLengthList(ty, _)
            | WitTypeDefinitionKind::Alias(ty) => self.contains_dynamic(*ty, depth + 1),
            WitTypeDefinitionKind::Result { ok, err } => {
                for ty in [ok, err].into_iter().flatten() {
                    if self.contains_dynamic(*ty, depth + 1)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            WitTypeDefinitionKind::Resource => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::ResourceType,
                format!("raw resource type {} is not a value", id.0),
            )),
            _ => Ok(false),
        }
    }

    fn contains_cleanup(self, ty: WitType, depth: u32) -> Result<bool, CanonicalAbiError> {
        self.check_depth(depth)?;
        if ty == WitType::String {
            return Ok(true);
        }
        let WitType::Id(id) = ty else {
            return Ok(false);
        };
        match self.definition(id)? {
            WitTypeDefinitionKind::List(_)
            | WitTypeDefinitionKind::Map(_, _)
            | WitTypeDefinitionKind::Own(_)
            | WitTypeDefinitionKind::Future(_)
            | WitTypeDefinitionKind::Stream(_) => Ok(true),
            WitTypeDefinitionKind::Record(fields) => {
                fields.iter().try_fold(false, |found, field| {
                    Ok(found || self.contains_cleanup(field.ty, depth + 1)?)
                })
            }
            WitTypeDefinitionKind::Tuple(types) => types.iter().try_fold(false, |found, ty| {
                Ok(found || self.contains_cleanup(*ty, depth + 1)?)
            }),
            WitTypeDefinitionKind::Variant(cases) => {
                for ty in cases.iter().filter_map(|case| case.ty) {
                    if self.contains_cleanup(ty, depth + 1)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            WitTypeDefinitionKind::Option(ty)
            | WitTypeDefinitionKind::FixedLengthList(ty, _)
            | WitTypeDefinitionKind::Alias(ty) => self.contains_cleanup(*ty, depth + 1),
            WitTypeDefinitionKind::Result { ok, err } => {
                for ty in [ok, err].into_iter().flatten() {
                    if self.contains_cleanup(*ty, depth + 1)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            WitTypeDefinitionKind::Resource => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::ResourceType,
                format!("raw resource type {} is not a value", id.0),
            )),
            _ => Ok(false),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn validate_value_at(
        self,
        ty: WitType,
        value: &CanonicalValue,
        path: &str,
        depth: u32,
    ) -> Result<(), CanonicalAbiError> {
        self.check_depth(depth)?;
        let primitive_matches = matches!(
            (ty, value),
            (WitType::Bool, CanonicalValue::Bool(_))
                | (WitType::U8, CanonicalValue::U8(_))
                | (WitType::U16, CanonicalValue::U16(_))
                | (WitType::U32, CanonicalValue::U32(_))
                | (WitType::U64, CanonicalValue::U64(_))
                | (WitType::S8, CanonicalValue::S8(_))
                | (WitType::S16, CanonicalValue::S16(_))
                | (WitType::S32, CanonicalValue::S32(_))
                | (WitType::S64, CanonicalValue::S64(_))
                | (WitType::F32, CanonicalValue::F32(_))
                | (WitType::F64, CanonicalValue::F64(_))
                | (WitType::Char, CanonicalValue::Char(_))
                | (WitType::ErrorContext, CanonicalValue::ErrorContext(_))
        );
        if primitive_matches {
            return Ok(());
        }
        if ty == WitType::String {
            if let CanonicalValue::String(string) = value {
                if string.len() as u64 > self.config.max_string_bytes {
                    return Err(self.value_error(
                        CanonicalAbiErrorKind::Limit,
                        path,
                        format!("string has {} UTF-8 bytes", string.len()),
                    ));
                }
                return Ok(());
            }
            return Err(self.type_mismatch(path, ty, value));
        }
        let WitType::Id(id) = ty else {
            return Err(self.type_mismatch(path, ty, value));
        };
        match (self.definition(id)?, value) {
            (WitTypeDefinitionKind::Alias(alias), value) => {
                self.validate_value_at(*alias, value, path, depth + 1)
            }
            (WitTypeDefinitionKind::Record(fields), CanonicalValue::Record(values)) => {
                if fields.len() != values.len() {
                    return Err(self.value_error(
                        CanonicalAbiErrorKind::TypeMismatch,
                        path,
                        format!(
                            "record expects {} fields, got {}",
                            fields.len(),
                            values.len()
                        ),
                    ));
                }
                for (field, (name, value)) in fields.iter().zip(values) {
                    if field.name != *name {
                        return Err(self.value_error(
                            CanonicalAbiErrorKind::TypeMismatch,
                            path,
                            format!("record field `{}` appeared as `{name}`", field.name),
                        ));
                    }
                    self.validate_value_at(
                        field.ty,
                        value,
                        &format!("{path}.{}", field.name),
                        depth + 1,
                    )?;
                }
                Ok(())
            }
            (WitTypeDefinitionKind::Tuple(types), CanonicalValue::Tuple(values)) => {
                self.validate_sequence(types, values, path, depth)
            }
            (WitTypeDefinitionKind::Variant(cases), CanonicalValue::Variant { case, payload }) => {
                let selected = cases
                    .iter()
                    .find(|candidate| candidate.name == *case)
                    .ok_or_else(|| {
                        self.value_error(
                            CanonicalAbiErrorKind::TypeMismatch,
                            path,
                            format!("unknown variant case `{case}`"),
                        )
                    })?;
                self.validate_optional_payload(selected.ty, payload.as_deref(), path, depth)
            }
            (WitTypeDefinitionKind::Enum(cases), CanonicalValue::Enum(case)) => {
                if cases.contains(case) {
                    Ok(())
                } else {
                    Err(self.value_error(
                        CanonicalAbiErrorKind::TypeMismatch,
                        path,
                        format!("unknown enum case `{case}`"),
                    ))
                }
            }
            (WitTypeDefinitionKind::Option(payload_ty), CanonicalValue::Option(payload)) => {
                match payload {
                    Some(payload) => self.validate_value_at(
                        *payload_ty,
                        payload,
                        &format!("{path}.some"),
                        depth + 1,
                    ),
                    None => Ok(()),
                }
            }
            (
                WitTypeDefinitionKind::Result { ok, err },
                CanonicalValue::Result { ok: is_ok, payload },
            ) => {
                let payload_ty = if *is_ok { *ok } else { *err };
                self.validate_optional_payload(payload_ty, payload.as_deref(), path, depth)
            }
            (WitTypeDefinitionKind::List(element), CanonicalValue::List(values)) => {
                self.validate_list(*element, None, values, path, depth)
            }
            (
                WitTypeDefinitionKind::FixedLengthList(element, length),
                CanonicalValue::List(values),
            ) => self.validate_list(*element, Some(u64::from(*length)), values, path, depth),
            (WitTypeDefinitionKind::Map(key, item), CanonicalValue::Map(entries)) => {
                self.check_list_limit(entries.len(), None, path)?;
                for (index, (key_value, item_value)) in entries.iter().enumerate() {
                    self.validate_value_at(
                        *key,
                        key_value,
                        &format!("{path}[{index}].0"),
                        depth + 1,
                    )?;
                    self.validate_value_at(
                        *item,
                        item_value,
                        &format!("{path}[{index}].1"),
                        depth + 1,
                    )?;
                }
                Ok(())
            }
            (WitTypeDefinitionKind::Flags(labels), CanonicalValue::Flags(set)) => {
                let mut unique = HashSet::with_capacity(set.len());
                for flag in set {
                    if !labels.contains(flag) || !unique.insert(flag) {
                        return Err(self.value_error(
                            CanonicalAbiErrorKind::TypeMismatch,
                            path,
                            format!("unknown or duplicate flag `{flag}`"),
                        ));
                    }
                }
                Ok(())
            }
            (WitTypeDefinitionKind::Own(_), CanonicalValue::Own(_))
            | (WitTypeDefinitionKind::Borrow(_), CanonicalValue::Borrow(_))
            | (WitTypeDefinitionKind::Future(_), CanonicalValue::Future(_))
            | (WitTypeDefinitionKind::Stream(_), CanonicalValue::Stream(_)) => Ok(()),
            (WitTypeDefinitionKind::Resource, _) => Err(CanonicalAbiError::new(
                CanonicalAbiErrorKind::ResourceType,
                format!("raw resource type {} cannot carry a value", id.0),
            )),
            _ => Err(self.type_mismatch(path, ty, value)),
        }
    }

    fn validate_sequence(
        self,
        types: &[WitType],
        values: &[CanonicalValue],
        path: &str,
        depth: u32,
    ) -> Result<(), CanonicalAbiError> {
        if types.len() != values.len() {
            return Err(self.value_error(
                CanonicalAbiErrorKind::TypeMismatch,
                path,
                format!(
                    "tuple expects {} elements, got {}",
                    types.len(),
                    values.len()
                ),
            ));
        }
        for (index, (ty, value)) in types.iter().zip(values).enumerate() {
            self.validate_value_at(*ty, value, &format!("{path}[{index}]"), depth + 1)?;
        }
        Ok(())
    }

    fn validate_list(
        self,
        element: WitType,
        exact: Option<u64>,
        values: &[CanonicalValue],
        path: &str,
        depth: u32,
    ) -> Result<(), CanonicalAbiError> {
        self.check_list_limit(values.len(), exact, path)?;
        for (index, value) in values.iter().enumerate() {
            self.validate_value_at(element, value, &format!("{path}[{index}]"), depth + 1)?;
        }
        Ok(())
    }

    fn check_list_limit(
        self,
        length: usize,
        exact: Option<u64>,
        path: &str,
    ) -> Result<(), CanonicalAbiError> {
        let length = length as u64;
        if exact.is_some_and(|exact| exact != length) {
            return Err(self.value_error(
                CanonicalAbiErrorKind::TypeMismatch,
                path,
                format!(
                    "fixed list expects {} elements, got {length}",
                    exact.unwrap_or(0)
                ),
            ));
        }
        if length > self.config.max_list_elements {
            return Err(self.value_error(
                CanonicalAbiErrorKind::Limit,
                path,
                format!("list has {length} elements"),
            ));
        }
        Ok(())
    }

    fn validate_optional_payload(
        self,
        ty: Option<WitType>,
        value: Option<&CanonicalValue>,
        path: &str,
        depth: u32,
    ) -> Result<(), CanonicalAbiError> {
        match (ty, value) {
            (Some(ty), Some(value)) => self.validate_value_at(ty, value, path, depth + 1),
            (None, None) => Ok(()),
            (Some(_), None) => Err(self.value_error(
                CanonicalAbiErrorKind::TypeMismatch,
                path,
                "selected case requires a payload",
            )),
            (None, Some(_)) => Err(self.value_error(
                CanonicalAbiErrorKind::TypeMismatch,
                path,
                "selected case does not accept a payload",
            )),
        }
    }

    fn type_mismatch(self, path: &str, ty: WitType, value: &CanonicalValue) -> CanonicalAbiError {
        self.value_error(
            CanonicalAbiErrorKind::TypeMismatch,
            path,
            format!("expected {}, got {}", ty.as_str(), value.kind()),
        )
    }

    #[allow(clippy::unused_self)]
    fn value_error(
        self,
        kind: CanonicalAbiErrorKind,
        path: &str,
        message: impl fmt::Display,
    ) -> CanonicalAbiError {
        CanonicalAbiError::new(kind, format!("{path}: {message}"))
    }
}

impl CanonicalValue {
    fn kind(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::U8(_) => "u8",
            Self::U16(_) => "u16",
            Self::U32(_) => "u32",
            Self::U64(_) => "u64",
            Self::S8(_) => "s8",
            Self::S16(_) => "s16",
            Self::S32(_) => "s32",
            Self::S64(_) => "s64",
            Self::F32(_) => "f32",
            Self::F64(_) => "f64",
            Self::Char(_) => "char",
            Self::String(_) => "string",
            Self::Record(_) => "record",
            Self::Tuple(_) => "tuple",
            Self::Variant { .. } => "variant",
            Self::Enum(_) => "enum",
            Self::Option(_) => "option",
            Self::Result { .. } => "result",
            Self::List(_) => "list",
            Self::Map(_) => "map",
            Self::Flags(_) => "flags",
            Self::Own(_) => "own",
            Self::Borrow(_) => "borrow",
            Self::Future(_) => "future",
            Self::Stream(_) => "stream",
            Self::ErrorContext(_) => "error-context",
        }
    }
}

fn join(left: CanonicalCoreType, right: CanonicalCoreType) -> CanonicalCoreType {
    use CanonicalCoreType::{F32, I32, I64};
    if left == right {
        left
    } else if matches!((left, right), (I32, F32) | (F32, I32)) {
        I32
    } else {
        I64
    }
}

fn discriminant_size(case_count: usize) -> u8 {
    if case_count <= 256 {
        1
    } else if case_count <= 65_536 {
        2
    } else {
        4
    }
}

fn align_to(value: u64, align: u64) -> Result<u64, CanonicalAbiError> {
    value
        .checked_add(align - 1)
        .map(|value| value & !(align - 1))
        .ok_or_else(size_overflow)
}

fn size_overflow() -> CanonicalAbiError {
    CanonicalAbiError::new(
        CanonicalAbiErrorKind::Size,
        "canonical element size overflow",
    )
}

fn flatten_limit() -> CanonicalAbiError {
    CanonicalAbiError::new(
        CanonicalAbiErrorKind::Limit,
        "flattened type count exceeds the configured limit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmd_wit::{WitConfig, WitTypeDefinition, WitTypeOwner, parse_wit};

    fn document() -> WitDocument {
        parse_wit(
            "abi.wit",
            r"package test:abi;
                interface api {
                    resource socket;
                    flags permissions { read, write, execute }
                    record request { tag: u8, count: u64, body: string }
                    variant answer { empty, float(f32), wide(u64) }
                    type bytes = list<u8>;
                    type pair = tuple<u32, f64>;
                    send: func(request: request, permissions: permissions) -> result<string, answer>;
                }
                world service { export api; }",
            WitConfig::default(),
        )
        .unwrap()
    }

    fn named(document: &WitDocument, name: &str) -> WitType {
        WitType::Id(
            document
                .types
                .iter()
                .find(|definition| definition.name.as_deref() == Some(name))
                .unwrap()
                .id,
        )
    }

    #[test]
    fn layouts_records_variants_and_memory64_pointers() {
        let document = document();
        let abi = CanonicalAbi::new(&document, CanonicalAbiConfig::default());
        let request = abi.layout(named(&document, "request")).unwrap();
        assert_eq!((request.size, request.align), (24, 8));
        assert_eq!(request.field_offsets, [0, 8, 16]);

        let answer = abi.layout(named(&document, "answer")).unwrap();
        assert_eq!((answer.size, answer.align), (16, 8));
        assert_eq!(answer.payload_offset, Some(8));
        assert_eq!(answer.discriminant_size, Some(1));

        let abi64 = CanonicalAbi::new(
            &document,
            CanonicalAbiConfig {
                memory: CanonicalMemory::Memory64,
                ..CanonicalAbiConfig::default()
            },
        );
        assert_eq!(abi64.layout(WitType::String).unwrap().size, 16);
        assert_eq!(
            abi64.flatten(WitType::String).unwrap(),
            [CanonicalCoreType::I64; 2]
        );
    }

    #[test]
    fn variant_flattening_uses_the_spec_join() {
        let document = document();
        let flat = CanonicalAbi::new(&document, CanonicalAbiConfig::default())
            .flatten(named(&document, "answer"))
            .unwrap();
        assert_eq!(flat, [CanonicalCoreType::I32, CanonicalCoreType::I64]);
    }

    #[test]
    fn call_plan_applies_indirect_thresholds_and_option_requirements() {
        let document = parse_wit(
            "many.wit",
            &format!(
                "package test:many; interface api {{ many: func({}) -> tuple<u64, u64>; }} world w {{ export api; }}",
                (0..17).map(|index| format!("p{index}: u32")).collect::<Vec<_>>().join(", ")
            ),
            WitConfig::default(),
        )
        .unwrap();
        let function = &document.root().unwrap().interfaces[0].functions[0];
        let abi = CanonicalAbi::new(&document, CanonicalAbiConfig::default());
        let lift = abi
            .function_plan(function, CanonicalCallDirection::Lift)
            .unwrap();
        assert!(lift.indirect_params);
        assert!(lift.indirect_result);
        assert_eq!(lift.params, [CanonicalCoreType::I32]);
        assert_eq!(lift.results, [CanonicalCoreType::I32]);
        assert!(lift.requires_memory);
        assert!(lift.requires_realloc);

        let lower = abi
            .function_plan(function, CanonicalCallDirection::Lower)
            .unwrap();
        assert_eq!(
            lower.params,
            [CanonicalCoreType::I32, CanonicalCoreType::I32]
        );
        assert!(lower.results.is_empty());
        assert!(!lower.requires_realloc);
    }

    #[test]
    fn validates_nested_values_and_reports_paths() {
        let document = document();
        let abi = CanonicalAbi::new(&document, CanonicalAbiConfig::default());
        let value = CanonicalValue::Record(vec![
            ("tag".into(), CanonicalValue::U8(1)),
            ("count".into(), CanonicalValue::U64(2)),
            ("body".into(), CanonicalValue::String("hello".into())),
        ]);
        abi.validate_value(named(&document, "request"), &value)
            .unwrap();

        let invalid = CanonicalValue::Record(vec![
            ("tag".into(), CanonicalValue::U8(1)),
            ("count".into(), CanonicalValue::U64(2)),
            ("body".into(), CanonicalValue::U32(3)),
        ]);
        let error = abi
            .validate_value(named(&document, "request"), &invalid)
            .unwrap_err();
        assert_eq!(error.kind(), CanonicalAbiErrorKind::TypeMismatch);
        assert!(error.message().contains("$.body"));
    }

    #[test]
    fn async_lift_only_uses_memory_for_large_or_dynamic_results() {
        let document = document();
        let function = WitFunction {
            external_id: None,
            name: "compute".into(),
            kind: wasmd_wit::WitFunctionKind::Freestanding,
            async_: true,
            resource: None,
            params: Vec::new(),
            result: Some(WitType::U32),
        };
        let plan = CanonicalAbi::new(&document, CanonicalAbiConfig::default())
            .function_plan(&function, CanonicalCallDirection::Lift)
            .unwrap();
        assert!(plan.results.is_empty());
        assert!(!plan.indirect_result);
        assert!(!plan.requires_memory);
    }

    #[test]
    fn wide_flags_and_flatten_limits_are_bounded() {
        let mut document = document();
        let flags = WitTypeId(document.types.len());
        document.types.push(WitTypeDefinition {
            external_id: None,
            id: flags,
            name: Some("wide-flags".into()),
            owner: WitTypeOwner::None,
            kind: WitTypeDefinitionKind::Flags(
                (0..33).map(|index| format!("flag-{index}")).collect(),
            ),
        });
        let fixed = WitTypeId(document.types.len());
        document.types.push(WitTypeDefinition {
            external_id: None,
            id: fixed,
            name: Some("fixed".into()),
            owner: WitTypeOwner::None,
            kind: WitTypeDefinitionKind::FixedLengthList(WitType::U64, 9),
        });

        let abi = CanonicalAbi::new(&document, CanonicalAbiConfig::default());
        assert_eq!(abi.layout(WitType::Id(flags)).unwrap().size, 8);
        assert_eq!(
            abi.flatten(WitType::Id(flags)).unwrap(),
            [CanonicalCoreType::I32, CanonicalCoreType::I32]
        );

        let limited = CanonicalAbi::new(
            &document,
            CanonicalAbiConfig {
                max_flat_types: 8,
                ..CanonicalAbiConfig::default()
            },
        );
        assert_eq!(
            limited.flatten(WitType::Id(fixed)).unwrap_err().kind(),
            CanonicalAbiErrorKind::Limit
        );
    }
}
