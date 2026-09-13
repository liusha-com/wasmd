use crate::ReferenceType;

/// The address width of a memory or table.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IndexType {
    /// 32-bit indices.
    I32,
    /// 64-bit indices, as introduced by memory64/table64.
    I64,
}

/// Minimum and optional maximum limits for a memory or table.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Limits {
    /// The minimum number of elements or pages.
    pub min: u64,
    /// The optional maximum number of elements or pages.
    pub max: Option<u64>,
}

impl Limits {
    /// Creates limits when the maximum is not smaller than the minimum.
    #[must_use]
    pub const fn new(min: u64, max: Option<u64>) -> Option<Self> {
        match max {
            Some(maximum) if maximum < min => None,
            _ => Some(Self { min, max }),
        }
    }
}

/// A linear-memory type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MemoryType {
    /// Memory page limits.
    pub limits: Limits,
    /// Address width.
    pub index_type: IndexType,
    /// Whether memory is shared between threads.
    pub shared: bool,
    /// Optional custom page-size exponent when that profile is enabled.
    pub page_size_log2: Option<u8>,
}

/// A table type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TableType {
    /// Table element limits.
    pub limits: Limits,
    /// Table index width.
    pub index_type: IndexType,
    /// Reference type stored in the table.
    pub element_type: ReferenceType,
}

/// Global mutability.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Mutability {
    /// The global cannot be changed after initialization.
    Constant,
    /// The global may be changed by `global.set`.
    Variable,
}

/// A global type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GlobalType {
    /// The global's value type.
    pub value_type: crate::ValueType,
    /// Whether the global is mutable.
    pub mutability: Mutability,
}

#[cfg(test)]
mod tests {
    use super::Limits;

    #[test]
    fn limits_reject_an_inverted_range() {
        assert_eq!(Limits::new(2, Some(1)), None);
        assert_eq!(
            Limits::new(2, Some(2)),
            Some(Limits {
                min: 2,
                max: Some(2)
            })
        );
    }
}
