//! Owned, specification-level syntax for WebAssembly components.

#![forbid(unsafe_code)]

/// The pre-standard Component Model binary version and layer bytes.
pub const COMPONENT_VERSION: [u8; 4] = [0x0d, 0x00, 0x01, 0x00];

/// A standard Component Model section identifier.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum ComponentSectionId {
    /// A Core-compatible custom section.
    Custom = 0,
    /// One embedded Core WebAssembly module.
    CoreModule = 1,
    /// Core instance definitions.
    CoreInstance = 2,
    /// Core type definitions.
    CoreType = 3,
    /// One nested component.
    Component = 4,
    /// Component instance definitions.
    Instance = 5,
    /// Alias definitions.
    Alias = 6,
    /// Component type definitions.
    Type = 7,
    /// Canonical definitions, including lift and lower.
    Canonical = 8,
    /// The optional component start definition.
    Start = 9,
    /// Component imports.
    Import = 10,
    /// Component exports.
    Export = 11,
    /// Component value definitions.
    Value = 12,
}

impl ComponentSectionId {
    /// Decodes a standard section byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Custom,
            1 => Self::CoreModule,
            2 => Self::CoreInstance,
            3 => Self::CoreType,
            4 => Self::Component,
            5 => Self::Instance,
            6 => Self::Alias,
            7 => Self::Type,
            8 => Self::Canonical,
            9 => Self::Start,
            10 => Self::Import,
            11 => Self::Export,
            12 => Self::Value,
            _ => return None,
        })
    }

    /// Returns the stable human-readable section name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::CoreModule => "core-module",
            Self::CoreInstance => "core-instance",
            Self::CoreType => "core-type",
            Self::Component => "component",
            Self::Instance => "instance",
            Self::Alias => "alias",
            Self::Type => "type",
            Self::Canonical => "canonical",
            Self::Start => "start",
            Self::Import => "import",
            Self::Export => "export",
            Self::Value => "value",
        }
    }
}

/// One structurally decoded component section.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentSection {
    /// Section kind.
    pub id: ComponentSectionId,
    /// Absolute offset of the section identifier.
    pub offset: usize,
    /// Absolute offset of the section payload.
    pub payload_offset: usize,
    /// Declared payload length in bytes.
    pub size: usize,
    /// UTF-8 custom-section name, when this is a custom section.
    pub custom_name: Option<String>,
    /// Structurally decoded nested component, when this is a component section.
    pub nested: Option<Box<Component>>,
}

/// A structurally decoded WebAssembly component.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Component {
    /// Sections in original binary order.
    pub sections: Vec<ComponentSection>,
}

/// A kind in the Component Model's component-level index spaces.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentExternalKind {
    /// A Core WebAssembly module.
    Module,
    /// A component function.
    Func,
    /// A component value.
    Value,
    /// A component type.
    Type,
    /// A component instance.
    Instance,
    /// A nested component.
    Component,
}

impl ComponentExternalKind {
    /// Returns the syntax name used by the Component Model.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Module => "module",
            Self::Func => "func",
            Self::Value => "value",
            Self::Type => "type",
            Self::Instance => "instance",
            Self::Component => "component",
        }
    }
}

/// A primitive Component Model value type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentPrimitiveType {
    /// Boolean.
    Bool,
    /// Signed 8-bit integer.
    S8,
    /// Unsigned 8-bit integer.
    U8,
    /// Signed 16-bit integer.
    S16,
    /// Unsigned 16-bit integer.
    U16,
    /// Signed 32-bit integer.
    S32,
    /// Unsigned 32-bit integer.
    U32,
    /// Signed 64-bit integer.
    S64,
    /// Unsigned 64-bit integer.
    U64,
    /// Canonicalized 32-bit float.
    F32,
    /// Canonicalized 64-bit float.
    F64,
    /// Unicode scalar value.
    Char,
    /// Unicode string.
    String,
    /// Asynchronous error context.
    ErrorContext,
}

/// A component value type used by an import or export ascription.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentValueType {
    /// A primitive value type.
    Primitive(ComponentPrimitiveType),
    /// An index into the component type index space.
    Type(u32),
}

/// Bounds attached to a component type import.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentTypeBounds {
    /// The imported type must equal the indexed type.
    Eq(u32),
    /// The import introduces a fresh resource identity.
    SubResource,
}

/// A type reference attached to a component import or export.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentTypeRef {
    /// Index of a Core module type in the Core type space.
    Module(u32),
    /// Index of a component function type.
    Func(u32),
    /// A component value type.
    Value(ComponentValueType),
    /// Equality or fresh-resource bounds for a type.
    Type(ComponentTypeBounds),
    /// Index of a component instance type.
    Instance(u32),
    /// Index of a component type.
    Component(u32),
}

impl ComponentTypeRef {
    /// Returns the external kind represented by this type reference.
    #[must_use]
    pub const fn kind(self) -> ComponentExternalKind {
        match self {
            Self::Module(_) => ComponentExternalKind::Module,
            Self::Func(_) => ComponentExternalKind::Func,
            Self::Value(_) => ComponentExternalKind::Value,
            Self::Type(_) => ComponentExternalKind::Type,
            Self::Instance(_) => ComponentExternalKind::Instance,
            Self::Component(_) => ComponentExternalKind::Component,
        }
    }
}

/// An owned Component Model external name and its proposal attributes.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ComponentExternName {
    /// Canonical external name.
    pub name: String,
    /// Optional implemented interface name.
    pub implements: Option<String>,
    /// Optional semantic-version suffix.
    pub version_suffix: Option<String>,
    /// Optional external identity.
    pub external_id: Option<String>,
}

/// A fully decoded and type-validated component import.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentImport {
    /// Import name and attributes.
    pub name: ComponentExternName,
    /// Validated type reference.
    pub ty: ComponentTypeRef,
}

/// A fully decoded and type-validated component export.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentExport {
    /// Export name and attributes.
    pub name: ComponentExternName,
    /// Exported index-space kind.
    pub kind: ComponentExternalKind,
    /// Index in the corresponding kind-specific index space.
    pub index: u32,
    /// Optional validated type ascription.
    pub ty: Option<ComponentTypeRef>,
}

/// The broad form of one decoded component type definition.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ComponentTypeDefinitionKind {
    /// A record, variant, list, tuple, flags, enum, option, result, own, borrow,
    /// future, stream, or other defined value type.
    Defined,
    /// A component function type.
    Func,
    /// A nested component signature.
    Component,
    /// A component instance signature.
    Instance,
    /// A fresh resource type.
    Resource,
}

/// Fully owned component defined-value type used by Canonical ABI execution.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComponentDefinedType {
    /// Primitive value type.
    Primitive(ComponentPrimitiveType),
    /// Named record fields.
    Record(Vec<(String, ComponentValueType)>),
    /// Named variant cases with optional payloads.
    Variant(Vec<(String, Option<ComponentValueType>)>),
    /// Variable-length list.
    List(ComponentValueType),
    /// Key/value map.
    Map(ComponentValueType, ComponentValueType),
    /// Fixed-length list.
    FixedLengthList(ComponentValueType, u32),
    /// Positional tuple.
    Tuple(Vec<ComponentValueType>),
    /// Packed flags.
    Flags(Vec<String>),
    /// Enumeration cases.
    Enum(Vec<String>),
    /// Optional value.
    Option(ComponentValueType),
    /// Success/error result payloads.
    Result {
        /// Success payload.
        ok: Option<ComponentValueType>,
        /// Error payload.
        err: Option<ComponentValueType>,
    },
    /// Owned resource handle.
    Own(u32),
    /// Borrowed resource handle.
    Borrow(u32),
    /// Future handle.
    Future(Option<ComponentValueType>),
    /// Stream handle.
    Stream(Option<ComponentValueType>),
}

/// Fully owned component function type.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentFunctionType {
    /// Whether the function declares the async effect. The canonical adapter's
    /// explicit `async` option independently selects its Core ABI.
    pub async_: bool,
    /// Ordered named parameters.
    pub params: Vec<(String, ComponentValueType)>,
    /// Optional single result value.
    pub result: Option<ComponentValueType>,
}

/// Executable form of one component type-space definition.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComponentTypeDefinition {
    /// Intermediate value projection, materialized after the binary index space is read.
    ImportedValueAlias {
        /// Imported instance index.
        instance_index: u32,
        /// Type index in that instance's signature.
        type_index: u32,
    },
    /// A Canonical ABI value type.
    Defined(ComponentDefinedType),
    /// A component function signature.
    Func(ComponentFunctionType),
    /// A nested component signature.
    Component,
    /// A component instance signature, including nominal equivalence groups
    /// for its exported resource types.
    Instance {
        /// Instance-local component type space used by imported host instances.
        types: Vec<ComponentTypeDefinition>,
        /// Export name and instance-type-local resource equivalence group.
        resource_exports: Vec<(String, u32)>,
        /// Exported type projections retained for Canonical ABI aliases.
        type_exports: Vec<(String, u32, ComponentTypeDefinition)>,
        /// Export name and instance-local component function type index.
        function_exports: Vec<(String, u32)>,
    },
    /// A type projected from an enclosing component type space.
    OuterAlias {
        /// Number of enclosing scopes traversed.
        count: u32,
        /// Type index in the selected outer scope.
        index: u32,
    },
    /// A nominal resource and optional Core destructor function index.
    Resource {
        /// Core destructor function index.
        destructor: Option<u32>,
        /// Stable nominal origin within this component instance.
        identity: ComponentResourceIdentity,
        /// Whether this component defines the representation rather than importing it.
        defined: bool,
    },
}

/// Origin retained for nominal resource aliases in one component.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ComponentResourceIdentity {
    /// A directly defined or imported type-space entry.
    Index(u32),
    /// A type projected from a component instance export.
    InstanceExport {
        /// Component instance index.
        instance_index: u32,
        /// Export name.
        name: String,
    },
    /// A resource projected from an imported instance signature. `group`
    /// preserves `eq` aliases exported under different names.
    ImportedInstance {
        /// Instance index in the importing component.
        instance_index: u32,
        /// Equivalence group within the instance type.
        group: u32,
    },
    /// A type projected from an enclosing component scope.
    Outer {
        /// Number of scopes traversed.
        count: u32,
        /// Type index in that scope.
        index: u32,
    },
}

/// Core external kind used by component aliases and synthetic instances.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentCoreExternalKind {
    /// Core function.
    Func,
    /// Core table.
    Table,
    /// Core memory.
    Memory,
    /// Core global.
    Global,
    /// Core exception tag.
    Tag,
}

/// One named Core external used to build a synthetic Core instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentCoreExport {
    /// Export name.
    pub name: String,
    /// Core external kind.
    pub kind: ComponentCoreExternalKind,
    /// Index in the matching Core external index space.
    pub index: u32,
}

/// Executable Core instance definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComponentCoreInstanceDefinition {
    /// Instantiate an embedded/imported Core module.
    Instantiate {
        /// Core module index.
        module_index: u32,
        /// Named Core instance arguments.
        args: Vec<(String, u32)>,
    },
    /// Assemble an instance from existing Core externals.
    FromExports(Vec<ComponentCoreExport>),
}

/// One argument supplied while instantiating a nested component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentInstantiationArg {
    /// Import name in the nested component.
    pub name: String,
    /// Component external index-space kind.
    pub kind: ComponentExternalKind,
    /// Index in the matching external index space.
    pub index: u32,
}

/// One named component external used to build a synthetic component instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentInstanceExport {
    /// Export name.
    pub name: String,
    /// Component external index-space kind.
    pub kind: ComponentExternalKind,
    /// Index in the matching external index space.
    pub index: u32,
}

/// Executable component instance definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComponentInstanceDefinition {
    /// Instantiate an embedded, imported, or aliased component.
    Instantiate {
        /// Component index.
        component_index: u32,
        /// Named component arguments.
        args: Vec<ComponentInstantiationArg>,
    },
    /// Assemble an instance from existing component externals.
    FromExports(Vec<ComponentInstanceExport>),
}

/// Typed kind used by an outer alias.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentOuterAliasKind {
    /// Core module index space.
    CoreModule,
    /// Core type index space.
    CoreType,
    /// Component type index space.
    Type,
    /// Nested component index space.
    Component,
}

/// Executable alias definition.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComponentAliasDefinition {
    /// Alias a component-instance export.
    InstanceExport {
        /// Component external kind.
        kind: ComponentExternalKind,
        /// Component instance index.
        instance_index: u32,
        /// Export name.
        name: String,
    },
    /// Alias a Core-instance export.
    CoreInstanceExport {
        /// Core external kind.
        kind: ComponentCoreExternalKind,
        /// Core instance index.
        instance_index: u32,
        /// Export name.
        name: String,
    },
    /// Alias an item from an enclosing component; retained for nested execution.
    Outer {
        /// Aliased outer index space.
        kind: ComponentOuterAliasKind,
        /// Number of enclosing scopes traversed.
        count: u32,
        /// Index in the selected outer space.
        index: u32,
    },
}

/// One Canonical ABI option retained for execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentCanonicalOption {
    /// UTF-8 strings.
    Utf8,
    /// UTF-16 strings.
    Utf16,
    /// Compact UTF-16 strings.
    CompactUtf16,
    /// Core memory index.
    Memory(u32),
    /// Core realloc function index.
    Realloc(u32),
    /// Core post-return function index.
    PostReturn(u32),
    /// Async ABI.
    Async,
    /// Async callback Core function index.
    Callback(u32),
    /// Explicit Core function type index.
    CoreType(u32),
    /// Canonical GC ABI.
    Gc,
}

/// Core scalar type accepted by Component Model task-local context slots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentContextType {
    /// A 32-bit slot.
    I32,
    /// A 64-bit slot.
    I64,
}

/// Executable Canonical definition.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ComponentCanonicalDefinition {
    /// Lift a Core function into the component function space.
    Lift {
        /// Core function index.
        core_func_index: u32,
        /// Component function type index.
        type_index: u32,
        /// Validated canonical options.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Lower a component function into the Core function space.
    Lower {
        /// Component function index.
        func_index: u32,
        /// Validated canonical options.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Create an owned handle from an `i32` representation.
    ResourceNew {
        /// Resource type index.
        resource: u32,
    },
    /// Drop an owned resource handle.
    ResourceDrop {
        /// Resource type index.
        resource: u32,
    },
    /// Return the `i32` representation behind a resource handle.
    ResourceRep {
        /// Resource type index.
        resource: u32,
    },
    /// Increment the instance backpressure counter.
    BackpressureInc,
    /// Decrement the instance backpressure counter.
    BackpressureDec,
    /// Publish the current asynchronous task result.
    TaskReturn {
        /// Optional component result value type.
        result: Option<ComponentValueType>,
        /// Canonical lowering options for the result.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Acknowledge cancellation of the current task.
    TaskCancel,
    /// Read a task-local context slot.
    ContextGet {
        /// Core scalar type stored in the slot.
        ty: ComponentContextType,
        /// Context slot index.
        slot: u32,
    },
    /// Write a task-local context slot.
    ContextSet {
        /// Core scalar type stored in the slot.
        ty: ComponentContextType,
        /// Context slot index.
        slot: u32,
    },
    /// Cooperatively yield the current task.
    ThreadYield {
        /// Whether cancellation may be observed while yielding.
        cancellable: bool,
    },
    /// Return the current cooperative thread's instance-local index.
    ThreadIndex,
    /// Create an initially suspended cooperative thread.
    ThreadNewIndirect {
        /// Validated Core start-function type index.
        func_ty_index: u32,
        /// Core funcref table index.
        table_index: u32,
    },
    /// Make a suspended thread eligible for scheduling.
    ThreadResumeLater,
    /// Suspend, optionally switching to another thread.
    ThreadSwitch {
        /// Whether the current thread remains ready instead of suspended.
        yield_: bool,
        /// Whether to take a target thread argument.
        target: bool,
        /// Whether the target must be ready rather than suspended.
        promote: bool,
        /// Whether this suspension can deliver cancellation.
        cancellable: bool,
    },
    /// Drop a completed subtask handle.
    SubtaskDrop,
    /// Request cancellation of a subtask handle.
    SubtaskCancel {
        /// Whether cancellation uses the asynchronous status form.
        async_: bool,
    },
    /// Create the readable and writable ends of a future.
    FutureNew {
        /// Future defined-type index.
        ty: u32,
    },
    /// Read the single value carried by a future.
    FutureRead {
        /// Future defined-type index.
        ty: u32,
        /// Canonical memory and concurrency options.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Write the single value carried by a future.
    FutureWrite {
        /// Future defined-type index.
        ty: u32,
        /// Canonical memory and concurrency options.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Cancel a pending future read.
    FutureCancelRead {
        /// Future defined-type index.
        ty: u32,
        /// Whether cancellation uses the asynchronous canonical form.
        async_: bool,
    },
    /// Cancel a pending future write.
    FutureCancelWrite {
        /// Future defined-type index.
        ty: u32,
        /// Whether cancellation uses the asynchronous canonical form.
        async_: bool,
    },
    /// Drop a future's readable end.
    FutureDropReadable {
        /// Future defined-type index.
        ty: u32,
    },
    /// Drop a future's writable end.
    FutureDropWritable {
        /// Future defined-type index.
        ty: u32,
    },
    /// Create the readable and writable ends of a stream.
    StreamNew {
        /// Stream defined-type index.
        ty: u32,
    },
    /// Read a batch of values from a stream.
    StreamRead {
        /// Stream defined-type index.
        ty: u32,
        /// Canonical memory and concurrency options.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Write a batch of values to a stream.
    StreamWrite {
        /// Stream defined-type index.
        ty: u32,
        /// Canonical memory and concurrency options.
        options: Vec<ComponentCanonicalOption>,
    },
    /// Cancel a pending stream read.
    StreamCancelRead {
        /// Stream defined-type index.
        ty: u32,
        /// Whether cancellation uses the asynchronous canonical form.
        async_: bool,
    },
    /// Cancel a pending stream write.
    StreamCancelWrite {
        /// Stream defined-type index.
        ty: u32,
        /// Whether cancellation uses the asynchronous canonical form.
        async_: bool,
    },
    /// Drop a stream's readable end.
    StreamDropReadable {
        /// Stream defined-type index.
        ty: u32,
    },
    /// Drop a stream's writable end.
    StreamDropWritable {
        /// Stream defined-type index.
        ty: u32,
    },
    /// Create a waitable set.
    WaitableSetNew,
    /// Wait for an event in a waitable set.
    WaitableSetWait {
        /// Whether task cancellation is reported as an event.
        cancellable: bool,
        /// Core memory receiving the event payload.
        memory: u32,
    },
    /// Poll for an event in a waitable set.
    WaitableSetPoll {
        /// Whether task cancellation is reported as an event.
        cancellable: bool,
        /// Core memory receiving the event payload.
        memory: u32,
    },
    /// Drop a waitable set.
    WaitableSetDrop,
    /// Add a waitable to a set, or remove it when the set handle is zero.
    WaitableJoin,
    /// A validated canonical intrinsic not executed by the synchronous M15.5 path.
    Unsupported {
        /// Debug name retained from the validated operator.
        name: String,
    },
}

/// One executable definition in original component section order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentInitializer {
    /// Define one embedded Core module in section order.
    CoreModule(usize),
    /// Execute a Core instance definition.
    CoreInstance(usize),
    /// Define one nested component in section order.
    Component(usize),
    /// Execute a component instance definition.
    ComponentInstance(usize),
    /// Execute an alias definition.
    Alias(usize),
    /// Execute a canonical definition.
    Canonical(usize),
    /// Alias one exported item back into its component index space.
    Export(usize),
}

/// Owned instruction graph required to instantiate a validated component.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ComponentExecutable {
    /// Names and exact local type indices of imported component types.
    pub imported_types: Vec<(String, u32)>,
    /// Full type-space definitions in index order.
    pub types: Vec<ComponentTypeDefinition>,
    /// Core instance definitions in index order after imports.
    pub core_instances: Vec<ComponentCoreInstanceDefinition>,
    /// Component instance definitions in index order after imports.
    pub instances: Vec<ComponentInstanceDefinition>,
    /// Alias definitions in section order.
    pub aliases: Vec<ComponentAliasDefinition>,
    /// Canonical definitions in section order.
    pub canonicals: Vec<ComponentCanonicalDefinition>,
    /// Runtime-affecting definitions in original component order.
    pub initializers: Vec<ComponentInitializer>,
}

/// A validated Component Model start definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentStart {
    /// Component function index.
    pub func_index: u32,
    /// Component value indices passed to the start function.
    pub arguments: Vec<u32>,
    /// Number of result values introduced by the start function.
    pub results: u32,
}

/// Counts of all definition entries decoded from one component level.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ComponentDefinitionCounts {
    /// Embedded Core modules.
    pub core_modules: usize,
    /// Core instance definitions.
    pub core_instances: usize,
    /// Core type definitions.
    pub core_types: usize,
    /// Nested component definitions.
    pub components: usize,
    /// Component instance definitions.
    pub instances: usize,
    /// Alias definitions.
    pub aliases: usize,
    /// Component type definitions.
    pub types: usize,
    /// Canonical definitions.
    pub canonical_functions: usize,
    /// Imports.
    pub imports: usize,
    /// Exports.
    pub exports: usize,
}

/// Type-validated component metadata exposed by the wasmd embedding API.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ValidatedComponentMetadata {
    /// Fully decoded imports.
    pub imports: Vec<ComponentImport>,
    /// Fully decoded exports.
    pub exports: Vec<ComponentExport>,
    /// Component type definition forms, in index order.
    pub type_definitions: Vec<ComponentTypeDefinitionKind>,
    /// Optional start definition.
    pub start: Option<ComponentStart>,
    /// Definition counts for every standard top-level section.
    pub counts: ComponentDefinitionCounts,
    /// Fully owned, validated execution graph.
    pub executable: ComponentExecutable,
}

impl Component {
    /// Counts top-level sections of one kind.
    #[must_use]
    pub fn section_count(&self, id: ComponentSectionId) -> usize {
        self.sections
            .iter()
            .filter(|section| section.id == id)
            .count()
    }

    /// Returns the number of nested components below this component.
    #[must_use]
    pub fn nested_component_count(&self) -> usize {
        self.sections
            .iter()
            .filter_map(|section| section.nested.as_deref())
            .map(|component| 1 + component.nested_component_count())
            .sum()
    }
}
