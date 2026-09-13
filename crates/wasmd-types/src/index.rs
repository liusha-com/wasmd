use core::fmt;

macro_rules! define_indices {
    ($($name:ident => $description:literal),+ $(,)?) => {
        $(
            #[doc = $description]
            #[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
            #[repr(transparent)]
            pub struct $name(u32);

            impl $name {
                /// Creates an index from its binary `u32` representation.
                #[must_use]
                pub const fn new(value: u32) -> Self {
                    Self(value)
                }

                /// Returns the binary `u32` representation.
                #[must_use]
                pub const fn as_u32(self) -> u32 {
                    self.0
                }
            }

            impl From<u32> for $name {
                fn from(value: u32) -> Self {
                    Self::new(value)
                }
            }

            impl From<$name> for u32 {
                fn from(value: $name) -> Self {
                    value.as_u32()
                }
            }

            impl fmt::Display for $name {
                fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    self.0.fmt(formatter)
                }
            }
        )+
    };
}

define_indices! {
    TypeIndex => "An index into the module type index space.",
    FunctionIndex => "An index into the module function index space.",
    TableIndex => "An index into the module table index space.",
    MemoryIndex => "An index into the module memory index space.",
    GlobalIndex => "An index into the module global index space.",
    ElementIndex => "An index into the module element-segment index space.",
    DataIndex => "An index into the module data-segment index space.",
    LocalIndex => "An index into a function's local index space.",
    LabelIndex => "A relative index into the current control stack.",
    TagIndex => "An index into the module tag index space.",
}

#[cfg(test)]
mod tests {
    use super::FunctionIndex;

    #[test]
    fn typed_indices_round_trip_without_casts() {
        let index = FunctionIndex::new(42);
        assert_eq!(index.as_u32(), 42);
        assert_eq!(u32::from(index), 42);
        assert_eq!(index.to_string(), "42");
    }
}
