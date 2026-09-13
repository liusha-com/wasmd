//! WebAssembly Core validation.
//!
//! Validation consumes the syntax tree produced by `wasmd-binary` (or built
//! by an embedder) and proves its indices, types, limits, constant expressions,
//! and instruction stacks are well formed before execution.

#![forbid(unsafe_code)]

mod error;
mod validator;

pub use error::{IndexSpace, ValidationContext, ValidationError, ValidationErrorKind};
pub use validator::{
    ValidatedModule, required_features, validate_module, validate_module_with_features,
};
