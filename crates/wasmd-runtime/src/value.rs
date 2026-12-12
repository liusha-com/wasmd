use crate::pool::GcPool;
use crate::{FunctionHandle, TagHandle};
use std::any::Any;
use std::sync::Arc;
use std::sync::Mutex;
use wasmd_types::{AbstractHeapType, HeapType, NumberType, ReferenceType, TypeIndex, ValueType};

/// An opaque host reference compared by identity.
#[derive(Clone)]
pub struct ExternReference(Arc<dyn Any + Send + Sync>);

impl ExternReference {
    /// Wraps a host value in an opaque WebAssembly `externref`.
    #[must_use]
    pub fn new(value: impl Any + Send + Sync + 'static) -> Self {
        Self(Arc::new(value))
    }

    /// Attempts to borrow the wrapped host value with its concrete type.
    #[must_use]
    pub fn downcast_ref<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

impl core::fmt::Debug for ExternReference {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.debug_tuple("ExternReference").finish()
    }
}

impl PartialEq for ExternReference {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ExternReference {}

/// An identity-bearing reference to a WebAssembly GC object.
#[derive(Clone)]
pub struct GcReference(pub(crate) Arc<GcObject>);

/// The concrete allocation form of a WebAssembly GC reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GcKind {
    /// A structure allocation.
    Struct,
    /// An array allocation.
    Array,
}

impl GcReference {
    /// Returns the module type index carried by the object.
    #[must_use]
    pub fn type_index(&self) -> TypeIndex {
        self.0.type_index
    }

    // Local type indices only have meaning in the allocating module. Keep its
    // canonical identities alive even when the instance has been dropped.
    pub(crate) fn is_subtype_of(&self, expected: &str) -> bool {
        std::iter::once(&self.0.type_index)
            .chain(&self.0.gc_type.supertypes)
            .any(|index| {
                self.0
                    .gc_type
                    .type_ids
                    .get(crate::instance::usize_index(index.as_u32()))
                    .is_some_and(|id| std::ptr::eq(id.as_str(), expected) || id == expected)
            })
    }

    /// Returns whether this reference denotes a structure or an array.
    #[must_use]
    pub fn kind(&self) -> GcKind {
        match &*self
            .0
            .kind
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            GcObjectKind::Struct(_) => GcKind::Struct,
            GcObjectKind::Array(_) => GcKind::Array,
        }
    }
}

impl core::fmt::Debug for GcReference {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("GcReference")
            .field("type_index", &self.type_index())
            .finish()
    }
}

impl PartialEq for GcReference {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for GcReference {}

#[derive(Debug, Default)]
pub(crate) struct GcType {
    pub(crate) type_ids: Arc<[String]>,
    pub(crate) supertypes: Vec<TypeIndex>,
}

#[derive(Debug)]
pub(crate) struct GcObject {
    pub(crate) type_index: TypeIndex,
    pub(crate) gc_type: Arc<GcType>,
    pub(crate) kind: Mutex<GcObjectKind>,
    pub(crate) pool: Option<GcPool>,
    pub(crate) _charge: crate::gc::GcCharge,
}

impl Drop for GcObject {
    fn drop(&mut self) {
        if let Some(pool) = &self.pool {
            let kind = self
                .kind
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let payload = match kind {
                GcObjectKind::Struct(values) | GcObjectKind::Array(values) => {
                    std::mem::take(values)
                }
            };
            pool.recycle_payload(payload);
        }
    }
}

#[derive(Debug)]
pub(crate) enum GcObjectKind {
    Struct(Vec<Value>),
    Array(Vec<Value>),
}

/// An immutable WebAssembly exception reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExceptionReference {
    pub(crate) tag: TagHandle,
    pub(crate) payload: Vec<Value>,
}

impl ExceptionReference {
    /// Returns the exception tag.
    #[must_use]
    pub fn tag(&self) -> &TagHandle {
        &self.tag
    }

    /// Returns the values carried by the exception.
    #[must_use]
    pub fn payload(&self) -> &[Value] {
        &self.payload
    }
}

/// A runtime WebAssembly scalar or reference value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    /// A 32-bit integer bit pattern.
    I32(u32),
    /// A 64-bit integer bit pattern.
    I64(u64),
    /// An IEEE 754 binary32 bit pattern.
    F32(u32),
    /// An IEEE 754 binary64 bit pattern.
    F64(u64),
    /// An exact 128-bit SIMD vector.
    V128([u8; 16]),
    /// A nullable function reference.
    FuncRef(Option<FunctionHandle>),
    /// A nullable opaque host reference.
    ExternRef(Option<ExternReference>),
    /// A nullable exception reference.
    ExnRef(Option<ExceptionReference>),
    /// A nullable structure, array, or general internal reference.
    GcRef(Option<GcReference>),
    /// An unboxed 31-bit integer reference.
    I31(u32),
    /// An external reference embedded in the internal `any` hierarchy.
    AnyExternRef(Option<ExternReference>),
}

impl Value {
    /// Returns the corresponding Core value type.
    #[must_use]
    pub fn value_type(&self) -> ValueType {
        match self {
            Self::I32(_) => ValueType::Number(NumberType::I32),
            Self::I64(_) => ValueType::Number(NumberType::I64),
            Self::F32(_) => ValueType::Number(NumberType::F32),
            Self::F64(_) => ValueType::Number(NumberType::F64),
            Self::V128(_) => ValueType::Vector(wasmd_types::VectorType::V128),
            Self::FuncRef(_) => ValueType::Reference(ReferenceType::FUNC_REF),
            Self::ExternRef(_) => ValueType::Reference(ReferenceType::EXTERN_REF),
            Self::ExnRef(_) => ValueType::Reference(ReferenceType::EXN_REF),
            Self::GcRef(Some(reference)) => ValueType::Reference(ReferenceType::new(
                false,
                HeapType::Concrete(reference.type_index()),
            )),
            Self::GcRef(None) => ValueType::Reference(ReferenceType::new(
                true,
                HeapType::Abstract(AbstractHeapType::None),
            )),
            Self::I31(_) => ValueType::Reference(ReferenceType::new(
                false,
                HeapType::Abstract(AbstractHeapType::I31),
            )),
            Self::AnyExternRef(_) => ValueType::Reference(ReferenceType::new(
                true,
                HeapType::Abstract(AbstractHeapType::Any),
            )),
        }
    }

    /// Returns whether this is a null reference.
    #[must_use]
    pub const fn is_null_reference(&self) -> bool {
        matches!(
            self,
            Self::FuncRef(None)
                | Self::ExternRef(None)
                | Self::ExnRef(None)
                | Self::GcRef(None)
                | Self::AnyExternRef(None)
        )
    }

    /// Creates an `i32` value.
    #[must_use]
    pub const fn from_i32(value: i32) -> Self {
        Self::I32(u32::from_ne_bytes(value.to_ne_bytes()))
    }

    /// Creates an `i64` value.
    #[must_use]
    pub const fn from_i64(value: i64) -> Self {
        Self::I64(u64::from_ne_bytes(value.to_ne_bytes()))
    }

    /// Creates an `f32` value while preserving its bits.
    #[must_use]
    pub const fn from_f32(value: f32) -> Self {
        Self::F32(value.to_bits())
    }

    /// Creates an `f64` value while preserving its bits.
    #[must_use]
    pub const fn from_f64(value: f64) -> Self {
        Self::F64(value.to_bits())
    }

    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn default_for(value_type: ValueType) -> Option<Self> {
        match value_type {
            ValueType::Number(NumberType::I32) => Some(Self::I32(0)),
            ValueType::Number(NumberType::I64) => Some(Self::I64(0)),
            ValueType::Number(NumberType::F32) => Some(Self::F32(0)),
            ValueType::Number(NumberType::F64) => Some(Self::F64(0)),
            ValueType::Vector(wasmd_types::VectorType::V128) => Some(Self::V128([0; 16])),
            ValueType::Reference(reference) if reference == ReferenceType::FUNC_REF => {
                Some(Self::FuncRef(None))
            }
            ValueType::Reference(reference) if reference == ReferenceType::EXTERN_REF => {
                Some(Self::ExternRef(None))
            }
            ValueType::Reference(reference) if reference == ReferenceType::EXN_REF => {
                Some(Self::ExnRef(None))
            }
            ValueType::Reference(reference) => match reference.heap_type() {
                HeapType::Abstract(AbstractHeapType::Extern | AbstractHeapType::NoExtern) => {
                    Some(Self::ExternRef(None))
                }
                HeapType::Abstract(AbstractHeapType::Func | AbstractHeapType::NoFunc) => {
                    Some(Self::FuncRef(None))
                }
                HeapType::Abstract(AbstractHeapType::Exn | AbstractHeapType::NoExn) => {
                    Some(Self::ExnRef(None))
                }
                HeapType::Abstract(_) | HeapType::Concrete(_) => Some(Self::GcRef(None)),
            },
        }
    }
}
