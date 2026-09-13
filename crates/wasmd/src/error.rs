use core::fmt;

/// Stable high-level failure category.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// WebAssembly text processing failed.
    Text,
    /// Binary decoding failed.
    Decode,
    /// Component Model binary decoding failed.
    ComponentDecode,
    /// Component Model type validation failed.
    ComponentValidation,
    /// WIT package parsing or dependency resolution failed.
    Wit,
    /// Core validation failed.
    Validation,
    /// The selected execution backend failed to compile validated code.
    Backend,
    /// A serialized cache was corrupt or incompatible.
    Cache,
    /// Linking or instantiation failed.
    Instantiation,
}

/// High-level API error with a stable category and diagnostic text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

/// High-level API result.
pub type Result<T> = core::result::Result<T, Error>;

impl Error {
    pub(crate) fn text(error: &wasmd_text::TextError) -> Self {
        Self::new(ErrorKind::Text, error.to_string())
    }
    pub(crate) fn decode(error: &wasmd_binary::DecodeError) -> Self {
        Self::new(ErrorKind::Decode, error.to_string())
    }
    pub(crate) fn component_decode(error: &wasmd_component_binary::ComponentDecodeError) -> Self {
        Self::new(ErrorKind::ComponentDecode, error.to_string())
    }
    pub(crate) fn component_validation(
        error: &wasmd_component_validation::ComponentValidationError,
    ) -> Self {
        Self::new(ErrorKind::ComponentValidation, error.to_string())
    }
    pub(crate) fn component_validation_message(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::ComponentValidation, message)
    }
    pub(crate) fn wit(error: &wasmd_wit::WitError) -> Self {
        Self::new(ErrorKind::Wit, error.to_string())
    }
    pub(crate) fn validation(error: &wasmd_validation::ValidationError) -> Self {
        Self::new(ErrorKind::Validation, error.to_string())
    }
    pub(crate) fn validation_message(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Validation, message)
    }
    #[cfg(feature = "cranelift")]
    pub(crate) fn backend(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Backend, message)
    }
    pub(crate) fn instantiate(error: &wasmd_runtime::InstantiationError) -> Self {
        Self::new(ErrorKind::Instantiation, error.to_string())
    }
    pub(crate) fn cache(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Cache, message)
    }
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Returns the stable error category.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Returns the human-readable diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
