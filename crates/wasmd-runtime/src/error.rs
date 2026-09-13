use core::fmt;

/// A WebAssembly execution trap.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Trap {
    /// The `unreachable` instruction executed.
    Unreachable,
    /// Integer division or remainder used zero as divisor.
    IntegerDivisionByZero,
    /// A signed division or integer conversion overflowed.
    IntegerOverflow,
    /// A NaN was converted to an integer.
    InvalidConversionToInteger,
    /// A linear-memory access was outside the current bounds.
    MemoryOutOfBounds,
    /// An atomic effective address is not naturally aligned.
    UnalignedAtomic,
    /// An atomic wait attempted to use an unshared memory.
    AtomicWaitUnshared,
    /// The memory creator's atomic waiter limit was exhausted.
    AtomicWaitersExhausted,
    /// A table access was outside the current bounds.
    TableOutOfBounds,
    /// An indirect call selected an uninitialized element.
    UndefinedElement,
    /// An indirect call selected a function of the wrong type.
    IndirectCallTypeMismatch,
    /// The configured call-depth limit was exhausted.
    CallStackExhausted,
    /// The configured operand-stack limit was exhausted.
    ValueStackExhausted,
    /// The store ran out of execution fuel.
    OutOfFuel,
    /// An asynchronous host function was called through the synchronous Store API.
    AsyncRequired,
    /// Execution was cooperatively cancelled through the store handle.
    Cancelled,
    /// The engine epoch reached this store's configured deadline.
    EpochDeadlineReached,
    /// A WASI guest requested process termination.
    ProcessExit(u32),
    /// A WASI guest raised a process signal.
    ProcessSignal(u8),
    /// The configured GC object limit was exhausted.
    GcHeapExhausted,
    /// The configured logical GC byte limit was exhausted.
    GcBytesExhausted,
    /// The host could not reserve a GC payload or tracking allocation.
    GcAllocationFailed,
    /// A null reference was dereferenced or cast to non-null.
    NullReference,
    /// A GC array access was outside its bounds.
    ArrayOutOfBounds,
    /// A runtime reference cast failed.
    CastFailure,
    /// A WebAssembly exception escaped without a matching handler.
    UncaughtException(crate::ExceptionReference),
    /// A host function failed.
    Host(String),
}

impl fmt::Display for Trap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable => write!(formatter, "unreachable executed"),
            Self::IntegerDivisionByZero => write!(formatter, "integer divide by zero"),
            Self::IntegerOverflow => write!(formatter, "integer overflow"),
            Self::InvalidConversionToInteger => write!(formatter, "invalid conversion to integer"),
            Self::MemoryOutOfBounds => write!(formatter, "out of bounds memory access"),
            Self::UnalignedAtomic => write!(formatter, "unaligned atomic"),
            Self::AtomicWaitUnshared => write!(formatter, "atomic wait on unshared memory"),
            Self::AtomicWaitersExhausted => write!(formatter, "atomic waiter limit exhausted"),
            Self::TableOutOfBounds => write!(formatter, "out of bounds table access"),
            Self::UndefinedElement => write!(formatter, "undefined table element"),
            Self::IndirectCallTypeMismatch => write!(formatter, "indirect call type mismatch"),
            Self::CallStackExhausted => write!(formatter, "call stack exhausted"),
            Self::ValueStackExhausted => write!(formatter, "value stack exhausted"),
            Self::OutOfFuel => write!(formatter, "execution fuel exhausted"),
            Self::AsyncRequired => write!(
                formatter,
                "asynchronous host function requires AsyncExecutor"
            ),
            Self::Cancelled => write!(formatter, "execution cancelled"),
            Self::EpochDeadlineReached => write!(formatter, "epoch deadline reached"),
            Self::ProcessExit(status) => write!(formatter, "process exited with status {status}"),
            Self::ProcessSignal(signal) => write!(formatter, "process raised signal {signal}"),
            Self::GcHeapExhausted => write!(formatter, "GC heap object limit exhausted"),
            Self::GcBytesExhausted => write!(formatter, "GC heap byte limit exhausted"),
            Self::GcAllocationFailed => write!(formatter, "GC allocation failed"),
            Self::NullReference => write!(formatter, "null reference"),
            Self::ArrayOutOfBounds => write!(formatter, "out of bounds array access"),
            Self::CastFailure => write!(formatter, "reference cast failed"),
            Self::UncaughtException(exception) => write!(
                formatter,
                "uncaught WebAssembly exception with {} payload values",
                exception.payload().len()
            ),
            Self::Host(message) => write!(formatter, "host trap: {message}"),
        }
    }
}

impl std::error::Error for Trap {}

/// A module-linking or instantiation failure.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum InstantiationError {
    /// An import was not defined in the linker.
    MissingImport {
        /// Import module name.
        module: String,
        /// Import field name.
        name: String,
    },
    /// An import exists but does not match its declared external type.
    IncompatibleImport {
        /// Import module name.
        module: String,
        /// Import field name.
        name: String,
    },
    /// Initial memory or table allocation exceeds store policy.
    ResourceLimit(String),
    /// An initializer or start function trapped.
    Trap(Trap),
    /// A validated Core 1.0 invariant was unexpectedly absent.
    InvalidValidatedModule(String),
}

impl fmt::Display for InstantiationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingImport { module, name } => {
                write!(formatter, "missing import {module}.{name}")
            }
            Self::IncompatibleImport { module, name } => {
                write!(formatter, "incompatible import {module}.{name}")
            }
            Self::ResourceLimit(message) => write!(formatter, "resource limit: {message}"),
            Self::Trap(trap) => write!(formatter, "instantiation trapped: {trap}"),
            Self::InvalidValidatedModule(message) => {
                write!(formatter, "invalid validated module: {message}")
            }
        }
    }
}

impl std::error::Error for InstantiationError {}

impl From<Trap> for InstantiationError {
    fn from(value: Trap) -> Self {
        Self::Trap(value)
    }
}
