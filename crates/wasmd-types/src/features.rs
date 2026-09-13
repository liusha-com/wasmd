//! Stable identifiers for WebAssembly Core feature profiles.

/// A WebAssembly Core capability implemented by Wasmd.
/// Experimental subfeatures are named separately from complete proposals.
///
/// Numeric discriminants are stable feature identifiers used by diagnostics,
/// cache metadata, and machine-readable tooling.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum WasmFeature {
    /// Sign-extension operators.
    SignExtension = 0,
    /// Non-trapping float-to-integer conversions.
    SaturatingFloatToInt = 1,
    /// Bulk memory and table operators.
    BulkMemory = 2,
    /// Multiple function and block results.
    MultiValue = 3,
    /// Reference types and reference tables.
    ReferenceTypes = 4,
    /// Fixed-width SIMD operators.
    Simd = 5,
    /// Relaxed SIMD operators.
    RelaxedSimd = 6,
    /// Extended constant expressions.
    ExtendedConst = 7,
    /// Multiple linear memories per module.
    MultiMemory = 8,
    /// 64-bit linear-memory addressing.
    Memory64 = 9,
    /// Tail-call operators.
    TailCall = 10,
    /// Exception handling.
    Exceptions = 11,
    /// Typed function references.
    FunctionReferences = 12,
    /// Garbage-collected reference types.
    Gc = 13,
    /// Shared linear memories (not atomic instructions or thread spawning).
    SharedMemory = 14,
    /// Atomic load/store/RMW/CAS/fence, excluding wait/notify.
    Atomics = 15,
    /// Atomic wait32/wait64/notify (independent opt-in instruction family).
    AtomicWaitNotify = 16,
}

impl WasmFeature {
    /// Every Core proposal represented by this Wasmd release, ordered by its
    /// stable numeric identifier.
    pub const ALL: [Self; 17] = [
        Self::SignExtension,
        Self::SaturatingFloatToInt,
        Self::BulkMemory,
        Self::MultiValue,
        Self::ReferenceTypes,
        Self::Simd,
        Self::RelaxedSimd,
        Self::ExtendedConst,
        Self::MultiMemory,
        Self::Memory64,
        Self::TailCall,
        Self::Exceptions,
        Self::FunctionReferences,
        Self::Gc,
        Self::SharedMemory,
        Self::Atomics,
        Self::AtomicWaitNotify,
    ];

    /// Returns the stable kebab-case feature name used by the CLI and cache
    /// metadata.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignExtension => "sign-extension",
            Self::SaturatingFloatToInt => "saturating-float-to-int",
            Self::BulkMemory => "bulk-memory",
            Self::MultiValue => "multi-value",
            Self::ReferenceTypes => "reference-types",
            Self::Simd => "simd",
            Self::RelaxedSimd => "relaxed-simd",
            Self::ExtendedConst => "extended-const",
            Self::MultiMemory => "multi-memory",
            Self::Memory64 => "memory64",
            Self::TailCall => "tail-call",
            Self::Exceptions => "exceptions",
            Self::FunctionReferences => "function-references",
            Self::Gc => "gc",
            Self::SharedMemory => "shared-memory",
            Self::Atomics => "atomics",
            Self::AtomicWaitNotify => "atomic-wait-notify",
        }
    }

    const fn bit(self) -> u64 {
        1_u64 << self as u8
    }
}

/// A set of enabled WebAssembly Core proposals.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WasmFeatures(u64);

impl WasmFeatures {
    /// A profile with every optional proposal disabled.
    pub const EMPTY: Self = Self(0);

    /// The complete feature profile for Wasmd's locked Core 3.0 baseline.
    pub const CORE_3: Self = Self((1_u64 << 14) - 1);

    /// All represented capabilities, including explicit opt-in extensions.
    /// This is not the default profile or a claim of complete proposal support.
    pub const ALL: Self = Self((1_u64 << WasmFeature::ALL.len()) - 1);

    /// Returns whether a proposal is enabled in this profile.
    #[must_use]
    pub const fn contains(self, feature: WasmFeature) -> bool {
        self.0 & feature.bit() != 0
    }

    /// Returns the stable bit representation used by cache and tooling
    /// formats. Bit positions are the corresponding [`WasmFeature`] IDs.
    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Returns a profile with `feature` enabled.
    #[must_use]
    pub const fn with(self, feature: WasmFeature) -> Self {
        Self(self.0 | feature.bit())
    }

    /// Returns a profile with `feature` disabled.
    #[must_use]
    pub const fn without(self, feature: WasmFeature) -> Self {
        Self(self.0 & !feature.bit())
    }

    /// Iterates over enabled proposals in stable identifier order.
    pub fn iter(self) -> impl Iterator<Item = WasmFeature> {
        WasmFeature::ALL
            .into_iter()
            .filter(move |feature| self.contains(*feature))
    }
}

impl Default for WasmFeatures {
    fn default() -> Self {
        Self::CORE_3
    }
}

#[cfg(test)]
mod tests {
    use super::{WasmFeature, WasmFeatures};

    #[test]
    fn profiles_have_stable_order_and_mutation() {
        let features = WasmFeatures::CORE_3;
        assert_eq!(features.bits(), 0x3fff);
        assert_eq!(features.iter().count(), 14);
        assert!(!features.contains(WasmFeature::SharedMemory));
        assert_eq!(WasmFeatures::default(), features);
        assert!(
            WasmFeature::ALL
                .into_iter()
                .all(|feature| WasmFeatures::ALL.contains(feature))
        );
        let without_gc = features.without(WasmFeature::Gc);
        assert!(!without_gc.contains(WasmFeature::Gc));
        assert_eq!(without_gc.with(WasmFeature::Gc), features);
        assert_eq!(WasmFeatures::EMPTY.iter().count(), 0);
        assert_eq!(
            features.iter().map(WasmFeature::as_str).collect::<Vec<_>>(),
            [
                "sign-extension",
                "saturating-float-to-int",
                "bulk-memory",
                "multi-value",
                "reference-types",
                "simd",
                "relaxed-simd",
                "extended-const",
                "multi-memory",
                "memory64",
                "tail-call",
                "exceptions",
                "function-references",
                "gc",
            ]
        );
    }
}
