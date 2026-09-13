use crate::TypeIndex;

/// A scalar numeric value type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NumberType {
    /// A 32-bit integer.
    I32,
    /// A 64-bit integer.
    I64,
    /// An IEEE 754 binary32 value.
    F32,
    /// An IEEE 754 binary64 value.
    F64,
}

/// A vector value type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum VectorType {
    /// A 128-bit SIMD vector.
    V128,
}

/// One of the abstract heap types defined by Core 3.0.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AbstractHeapType {
    /// The top type for internal references.
    Any,
    /// References supporting equality.
    Eq,
    /// Signed 31-bit immediate references.
    I31,
    /// Structure references.
    Struct,
    /// Array references.
    Array,
    /// The top type for function references.
    Func,
    /// The top type for exception references.
    Exn,
    /// The top type for external references.
    Extern,
    /// The bottom type for internal references.
    None,
    /// The bottom type for function references.
    NoFunc,
    /// The bottom type for exception references.
    NoExn,
    /// The bottom type for external references.
    NoExtern,
}

/// A heap type, either abstract or referring to a module-defined recursive type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum HeapType {
    /// A built-in abstract heap type.
    Abstract(AbstractHeapType),
    /// A concrete type in the module type index space.
    Concrete(TypeIndex),
}

/// A nullable or non-nullable reference type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ReferenceType {
    nullable: bool,
    heap_type: HeapType,
}

impl ReferenceType {
    /// Creates a reference type.
    #[must_use]
    pub const fn new(nullable: bool, heap_type: HeapType) -> Self {
        Self {
            nullable,
            heap_type,
        }
    }

    /// Returns whether the reference admits null.
    #[must_use]
    pub const fn is_nullable(self) -> bool {
        self.nullable
    }

    /// Returns the referenced heap type.
    #[must_use]
    pub const fn heap_type(self) -> HeapType {
        self.heap_type
    }

    /// The nullable `funcref` abbreviation.
    pub const FUNC_REF: Self = Self::new(true, HeapType::Abstract(AbstractHeapType::Func));

    /// The nullable `externref` abbreviation.
    pub const EXTERN_REF: Self = Self::new(true, HeapType::Abstract(AbstractHeapType::Extern));

    /// The nullable `exnref` abbreviation.
    pub const EXN_REF: Self = Self::new(true, HeapType::Abstract(AbstractHeapType::Exn));
}

/// A WebAssembly value type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ValueType {
    /// A scalar number.
    Number(NumberType),
    /// A SIMD vector.
    Vector(VectorType),
    /// A reference.
    Reference(ReferenceType),
}

#[cfg(test)]
mod tests {
    use super::{AbstractHeapType, HeapType, ReferenceType};

    #[test]
    fn standard_reference_abbreviations_are_nullable() {
        assert!(ReferenceType::FUNC_REF.is_nullable());
        assert_eq!(
            ReferenceType::EXTERN_REF.heap_type(),
            HeapType::Abstract(AbstractHeapType::Extern)
        );
    }
}
