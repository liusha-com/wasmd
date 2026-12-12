//! WIT package parsing, dependency resolution, and owned type metadata.

#![forbid(unsafe_code)]

use core::fmt;
use std::path::{Path, PathBuf};

/// Resource limits for parsing and retaining resolved WIT packages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WitConfig {
    /// Maximum aggregate bytes across input `.wit` files.
    pub max_source_bytes: u64,
    /// Maximum number of input `.wit` files.
    pub max_files: usize,
    /// Maximum resolved packages, including dependencies.
    pub max_packages: usize,
    /// Maximum resolved interfaces.
    pub max_interfaces: usize,
    /// Maximum resolved worlds.
    pub max_worlds: usize,
    /// Maximum entries in the resolved type arena.
    pub max_types: usize,
    /// Maximum functions across interfaces and worlds.
    pub max_functions: usize,
}

impl Default for WitConfig {
    fn default() -> Self {
        Self {
            max_source_bytes: 16 * 1024 * 1024,
            max_files: 10_000,
            max_packages: 10_000,
            max_interfaces: 100_000,
            max_worlds: 100_000,
            max_types: 1_000_000,
            max_functions: 1_000_000,
        }
    }
}

/// Stable category for a WIT loading failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WitErrorKind {
    /// Filesystem access failed.
    Io,
    /// WIT source syntax is invalid.
    Parse,
    /// Package, dependency, `use`, `include`, name, or type resolution failed.
    Resolve,
    /// A configured resource limit was exceeded.
    Limit,
}

/// Stable WIT diagnostic with optional source path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitError {
    kind: WitErrorKind,
    path: Option<PathBuf>,
    message: String,
}

impl WitError {
    fn new(kind: WitErrorKind, path: Option<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            kind,
            path,
            message: message.into(),
        }
    }

    /// Returns the stable diagnostic category.
    #[must_use]
    pub const fn kind(&self) -> WitErrorKind {
        self.kind
    }

    /// Returns the source path when one is available.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the underlying rendered diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for WitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WIT ")?;
        formatter.write_str(match self.kind {
            WitErrorKind::Io => "I/O",
            WitErrorKind::Parse => "parse",
            WitErrorKind::Resolve => "resolve",
            WitErrorKind::Limit => "limit",
        })?;
        if let Some(path) = &self.path {
            write!(formatter, " error for {}", path.display())?;
        }
        write!(formatter, ": {}", self.message)
    }
}

impl std::error::Error for WitError {}

/// Stable identifier into [`WitDocument::types`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WitTypeId(pub usize);

/// A WIT value type.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum WitType {
    /// Boolean.
    Bool,
    /// Unsigned 8-bit integer.
    U8,
    /// Unsigned 16-bit integer.
    U16,
    /// Unsigned 32-bit integer.
    U32,
    /// Unsigned 64-bit integer.
    U64,
    /// Signed 8-bit integer.
    S8,
    /// Signed 16-bit integer.
    S16,
    /// Signed 32-bit integer.
    S32,
    /// Signed 64-bit integer.
    S64,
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
    /// Reference into the shared resolved type arena.
    Id(WitTypeId),
}

impl WitType {
    /// Returns the WIT spelling, or `id` for a type-arena reference.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::S8 => "s8",
            Self::S16 => "s16",
            Self::S32 => "s32",
            Self::S64 => "s64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Char => "char",
            Self::String => "string",
            Self::ErrorContext => "error-context",
            Self::Id(_) => "id",
        }
    }
}

/// Ownership location for a resolved WIT type.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WitTypeOwner {
    /// Type owned by an interface, named by canonical interface ID.
    Interface(String),
    /// Type owned by a world, named by canonical world ID.
    World(String),
    /// Anonymous structural helper type.
    None,
}

/// One field of a WIT record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitField {
    /// Field name.
    pub name: String,
    /// Field type.
    pub ty: WitType,
}

/// One case of a WIT variant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitCase {
    /// Case name.
    pub name: String,
    /// Optional case payload.
    pub ty: Option<WitType>,
}

/// Fully resolved definition stored in the shared WIT type arena.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum WitTypeDefinitionKind {
    /// Record fields.
    Record(Vec<WitField>),
    /// Nominal resource identity.
    Resource,
    /// Owned resource handle.
    Own(WitTypeId),
    /// Borrowed resource handle.
    Borrow(WitTypeId),
    /// Flag names.
    Flags(Vec<String>),
    /// Tuple elements.
    Tuple(Vec<WitType>),
    /// Variant cases.
    Variant(Vec<WitCase>),
    /// Enumeration cases.
    Enum(Vec<String>),
    /// Optional value.
    Option(WitType),
    /// Result success and error payloads.
    Result {
        /// Success payload.
        ok: Option<WitType>,
        /// Error payload.
        err: Option<WitType>,
    },
    /// Variable-length list.
    List(WitType),
    /// Key/value map.
    Map(WitType, WitType),
    /// Fixed-length list.
    FixedLengthList(WitType, u32),
    /// Future payload.
    Future(Option<WitType>),
    /// Stream payload.
    Stream(Option<WitType>),
    /// Alias to another value type.
    Alias(WitType),
}

impl WitTypeDefinitionKind {
    /// Returns the WIT spelling of this definition form.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Record(_) => "record",
            Self::Resource => "resource",
            Self::Own(_) => "own",
            Self::Borrow(_) => "borrow",
            Self::Flags(_) => "flags",
            Self::Tuple(_) => "tuple",
            Self::Variant(_) => "variant",
            Self::Enum(_) => "enum",
            Self::Option(_) => "option",
            Self::Result { .. } => "result",
            Self::List(_) => "list",
            Self::Map(_, _) => "map",
            Self::FixedLengthList(_, _) => "fixed-length-list",
            Self::Future(_) => "future",
            Self::Stream(_) => "stream",
            Self::Alias(_) => "type",
        }
    }
}

/// One entry in the resolved, topologically ordered WIT type arena.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitTypeDefinition {
    /// Opaque source external-id annotation, if present.
    pub external_id: Option<String>,
    /// Stable arena ID.
    pub id: WitTypeId,
    /// Optional source-level name.
    pub name: Option<String>,
    /// Owning interface/world, if any.
    pub owner: WitTypeOwner,
    /// Fully resolved type form.
    pub kind: WitTypeDefinitionKind,
}

/// WIT function classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WitFunctionKind {
    /// Freestanding interface/world function.
    Freestanding,
    /// Resource method.
    Method,
    /// Static resource function.
    Static,
    /// Resource constructor.
    Constructor,
}

impl WitFunctionKind {
    /// Returns the WIT function classification name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Freestanding => "freestanding",
            Self::Method => "method",
            Self::Static => "static",
            Self::Constructor => "constructor",
        }
    }
}

/// One named function parameter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitParameter {
    /// Parameter name.
    pub name: String,
    /// Parameter type.
    pub ty: WitType,
}

/// Fully resolved WIT function signature.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitFunction {
    /// Opaque source external-id annotation, if present.
    pub external_id: Option<String>,
    /// Function name.
    pub name: String,
    /// Function classification.
    pub kind: WitFunctionKind,
    /// Whether the function uses the asynchronous component ABI.
    pub async_: bool,
    /// Resource type for methods/statics/constructors.
    pub resource: Option<WitTypeId>,
    /// Ordered parameters.
    pub params: Vec<WitParameter>,
    /// Optional result type.
    pub result: Option<WitType>,
}

/// A resolved named type exported from an interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitNamedType {
    /// Exported type name.
    pub name: String,
    /// Shared type-arena ID.
    pub id: WitTypeId,
}

/// One resolved WIT interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitInterface {
    /// Local interface name.
    pub name: String,
    /// Package-qualified Component Model interface name.
    pub canonical_name: String,
    /// Exported types, including resolved `use` aliases.
    pub types: Vec<WitNamedType>,
    /// Exported functions.
    pub functions: Vec<WitFunction>,
    /// Canonical names of directly used interfaces.
    pub dependencies: Vec<String>,
}

/// Kind of item imported or exported by a WIT world.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WitWorldItemKind {
    /// Package-qualified interface.
    Interface(String),
    /// Bare component function.
    Function(WitFunction),
    /// Exported type.
    Type(WitTypeId),
}

/// One elaborated import or export in a WIT world.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitWorldItem {
    /// Opaque external-id annotation on this import/export.
    pub external_id: Option<String>,
    /// Plain or canonical Component Model external name.
    pub name: String,
    /// Resolved item kind.
    pub kind: WitWorldItemKind,
}

/// One resolved WIT world after all `include` statements are elaborated.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitWorld {
    /// Local world name.
    pub name: String,
    /// Package-qualified world ID.
    pub canonical_name: String,
    /// Fully elaborated imports.
    pub imports: Vec<WitWorldItem>,
    /// Fully elaborated exports.
    pub exports: Vec<WitWorldItem>,
}

/// One resolved WIT package.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitPackage {
    /// Canonical `namespace:name@version` package name.
    pub name: String,
    /// Namespace portion.
    pub namespace: String,
    /// Package-name portion.
    pub package: String,
    /// Optional full semantic version.
    pub version: Option<String>,
    /// Whether this is the requested root package.
    pub root: bool,
    /// Direct package dependencies in deterministic name order.
    pub dependencies: Vec<String>,
    /// Interfaces defined by this package.
    pub interfaces: Vec<WitInterface>,
    /// Worlds defined by this package.
    pub worlds: Vec<WitWorld>,
}

/// A fully parsed and dependency-resolved WIT package graph.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WitDocument {
    /// Root package name.
    pub root_package: String,
    /// Packages in dependency-first topological order.
    pub packages: Vec<WitPackage>,
    /// Shared type arena; references use [`WitTypeId`].
    pub types: Vec<WitTypeDefinition>,
    /// Deterministically ordered source paths used during resolution.
    pub sources: Vec<PathBuf>,
}

impl WitDocument {
    /// Finds a resolved package by canonical name.
    #[must_use]
    pub fn package(&self, name: &str) -> Option<&WitPackage> {
        self.packages.iter().find(|package| package.name == name)
    }

    /// Returns the requested root package, if the public graph was not mutated.
    #[must_use]
    pub fn root(&self) -> Option<&WitPackage> {
        self.packages.iter().find(|package| package.root)
    }
}

/// Parses and resolves one in-memory WIT package.
///
/// # Errors
///
/// Returns a stable syntax, resolution, or resource-limit diagnostic.
pub fn parse_wit(
    source_name: impl AsRef<Path>,
    source: &str,
    config: WitConfig,
) -> Result<WitDocument, WitError> {
    let path = source_name.as_ref();
    if source.len() as u64 > config.max_source_bytes {
        return Err(limit_error(
            path,
            "source bytes",
            source.len() as u64,
            config.max_source_bytes,
        ));
    }
    let mut resolve = wit_parser::Resolve::new();
    let root = resolve
        .push_source(&path.display().to_string(), source)
        .map_err(|error| parser_error(path, &error))?;
    build_document(&resolve, root, vec![path.to_path_buf()], config, path)
}

/// Resolves in-memory packages in dependency-first order, with stable features only.
/// The last package is the root. Each source contains one complete package.
///
/// # Errors
/// Returns a parse, dependency-resolution, or aggregate resource-limit error.
pub fn parse_wit_packages(
    packages: &[(&str, &str)],
    config: WitConfig,
) -> Result<WitDocument, WitError> {
    parse_wit_packages_with_features(packages, config, &[])
}

/// Resolves in-memory packages in dependency-first order with the named WIT
/// `@unstable` features enabled. The last package is the root.
///
/// # Errors
/// Returns a parse, dependency-resolution, or aggregate resource-limit error.
pub fn parse_wit_packages_with_features(
    packages: &[(&str, &str)],
    config: WitConfig,
    features: &[&str],
) -> Result<WitDocument, WitError> {
    let path = Path::new("embedded-packages.wit");
    let bytes = packages
        .iter()
        .try_fold(0_u64, |total, (_, source)| {
            total.checked_add(source.len() as u64)
        })
        .unwrap_or(u64::MAX);
    if packages.len() > config.max_files || bytes > config.max_source_bytes {
        return Err(WitError::new(
            WitErrorKind::Limit,
            Some(path.into()),
            "embedded WIT source limit exceeded",
        ));
    }
    let mut resolve = wit_parser::Resolve::new();
    resolve
        .features
        .extend(features.iter().map(|s| (*s).to_owned()));
    let mut root = None;
    let mut sources = Vec::new();
    for (name, source) in packages {
        root = Some(
            resolve
                .push_source(name, source)
                .map_err(|error| parser_error(Path::new(name), &error))?,
        );
        sources.push(PathBuf::from(name));
    }
    let root = root.ok_or_else(|| {
        WitError::new(
            WitErrorKind::Parse,
            Some(path.into()),
            "no WIT packages supplied",
        )
    })?;
    build_document(&resolve, root, sources, config, path)
}

/// Loads a `.wit` file or package directory with a conventional `deps/`
/// directory and resolves the complete package graph.
///
/// # Errors
///
/// Returns a stable I/O, syntax, dependency-resolution, or limit diagnostic.
pub fn load_wit(path: impl AsRef<Path>, config: WitConfig) -> Result<WitDocument, WitError> {
    let path = path.as_ref();
    let mut scan = SourceScan::default();
    scan_sources(path, 0, &mut scan).map_err(|error| {
        WitError::new(
            WitErrorKind::Io,
            Some(path.to_path_buf()),
            error.to_string(),
        )
    })?;
    if scan.files > config.max_files {
        return Err(limit_error(
            path,
            "source files",
            scan.files as u64,
            config.max_files as u64,
        ));
    }
    if scan.bytes > config.max_source_bytes {
        return Err(limit_error(
            path,
            "source bytes",
            scan.bytes,
            config.max_source_bytes,
        ));
    }

    let mut resolve = wit_parser::Resolve::new();
    let (root, source_map) = resolve
        .push_path(path)
        .map_err(|error| parser_error(path, &error))?;
    let mut sources = source_map
        .paths()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    sources.sort();
    sources.dedup();
    build_document(&resolve, root, sources, config, path)
}

#[derive(Default)]
struct SourceScan {
    files: usize,
    bytes: u64,
}

fn scan_sources(path: &Path, depth: u8, scan: &mut SourceScan) -> std::io::Result<()> {
    if depth > 4 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "WIT dependency directory nesting exceeds four levels",
        ));
    }
    let metadata = path.metadata()?;
    if metadata.is_file() {
        if path.extension().is_some_and(|extension| extension == "wit") {
            scan.files = scan.files.saturating_add(1);
            scan.bytes = scan.bytes.saturating_add(metadata.len());
        }
        return Ok(());
    }
    let mut entries = path.read_dir()?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let entry_path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            scan_sources(&entry_path, depth.saturating_add(1), scan)?;
        } else if entry_path
            .extension()
            .is_some_and(|extension| extension == "wit")
        {
            let metadata = entry.metadata()?;
            scan.files = scan.files.saturating_add(1);
            scan.bytes = scan.bytes.saturating_add(metadata.len());
        }
    }
    Ok(())
}

fn build_document(
    resolve: &wit_parser::Resolve,
    root: wit_parser::PackageId,
    sources: Vec<PathBuf>,
    config: WitConfig,
    path: &Path,
) -> Result<WitDocument, WitError> {
    enforce_resolve_limits(resolve, config, path)?;
    let root_package = resolve.packages[root].name.to_string();
    let types = resolve
        .types
        .iter()
        .map(|(id, ty)| WitTypeDefinition {
            external_id: ty.external_id.clone(),
            id: WitTypeId(id.index()),
            name: ty.name.clone(),
            owner: convert_owner(resolve, ty.owner),
            kind: convert_type_definition(&ty.kind),
        })
        .collect();
    let packages = resolve
        .topological_packages()
        .into_iter()
        .map(|id| convert_package(resolve, id, id == root))
        .collect();
    Ok(WitDocument {
        root_package,
        packages,
        types,
        sources,
    })
}

fn enforce_resolve_limits(
    resolve: &wit_parser::Resolve,
    config: WitConfig,
    path: &Path,
) -> Result<(), WitError> {
    let checks = [
        ("packages", resolve.packages.len(), config.max_packages),
        (
            "interfaces",
            resolve.interfaces.len(),
            config.max_interfaces,
        ),
        ("worlds", resolve.worlds.len(), config.max_worlds),
        ("types", resolve.types.len(), config.max_types),
    ];
    for (subject, actual, limit) in checks {
        if actual > limit {
            return Err(limit_error(path, subject, actual as u64, limit as u64));
        }
    }
    let functions = resolve
        .interfaces
        .iter()
        .map(|(_, interface)| interface.functions.len())
        .chain(resolve.worlds.iter().map(|(_, world)| {
            world
                .imports
                .values()
                .chain(world.exports.values())
                .filter(|item| matches!(item, wit_parser::WorldItem::Function(_)))
                .count()
        }))
        .sum::<usize>();
    if functions > config.max_functions {
        return Err(limit_error(
            path,
            "functions",
            functions as u64,
            config.max_functions as u64,
        ));
    }
    Ok(())
}

fn convert_package(
    resolve: &wit_parser::Resolve,
    id: wit_parser::PackageId,
    root: bool,
) -> WitPackage {
    let package = &resolve.packages[id];
    let mut dependencies = resolve
        .package_direct_deps(id)
        .map(|dependency| resolve.packages[dependency].name.to_string())
        .collect::<Vec<_>>();
    dependencies.sort();
    dependencies.dedup();
    WitPackage {
        name: package.name.to_string(),
        namespace: package.name.namespace.clone(),
        package: package.name.name.clone(),
        version: package.name.version.as_ref().map(ToString::to_string),
        root,
        dependencies,
        interfaces: package
            .interfaces
            .iter()
            .map(|(name, interface)| convert_interface(resolve, name, *interface))
            .collect(),
        worlds: package
            .worlds
            .iter()
            .map(|(name, world)| convert_world(resolve, id, name, *world))
            .collect(),
    }
}

fn convert_interface(
    resolve: &wit_parser::Resolve,
    name: &str,
    id: wit_parser::InterfaceId,
) -> WitInterface {
    let interface = &resolve.interfaces[id];
    let mut dependencies = resolve
        .interface_direct_deps(id)
        .filter_map(|dependency| resolve.id_of(dependency))
        .collect::<Vec<_>>();
    dependencies.sort();
    dependencies.dedup();
    WitInterface {
        name: name.to_owned(),
        canonical_name: resolve.id_of(id).unwrap_or_else(|| name.to_owned()),
        types: interface
            .types
            .iter()
            .map(|(name, id)| WitNamedType {
                name: name.clone(),
                id: WitTypeId(id.index()),
            })
            .collect(),
        functions: interface.functions.values().map(convert_function).collect(),
        dependencies,
    }
}

fn convert_world(
    resolve: &wit_parser::Resolve,
    package: wit_parser::PackageId,
    name: &str,
    id: wit_parser::WorldId,
) -> WitWorld {
    let world = &resolve.worlds[id];
    WitWorld {
        name: name.to_owned(),
        canonical_name: resolve.id_of_name(package, name),
        imports: world
            .imports
            .iter()
            .map(|(name, item)| convert_world_item(resolve, name, item))
            .collect(),
        exports: world
            .exports
            .iter()
            .map(|(name, item)| convert_world_item(resolve, name, item))
            .collect(),
    }
}

fn convert_world_item(
    resolve: &wit_parser::Resolve,
    key: &wit_parser::WorldKey,
    item: &wit_parser::WorldItem,
) -> WitWorldItem {
    let name = resolve.name_world_key(key);
    let kind = match item {
        wit_parser::WorldItem::Interface { id, .. } => {
            WitWorldItemKind::Interface(resolve.id_of(*id).unwrap_or_else(|| name.clone()))
        }
        wit_parser::WorldItem::Function(function) => {
            WitWorldItemKind::Function(convert_function(function))
        }
        wit_parser::WorldItem::Type { id, .. } => WitWorldItemKind::Type(WitTypeId(id.index())),
    };
    let external_id = match item {
        wit_parser::WorldItem::Interface { external_id, .. } => external_id.clone(),
        wit_parser::WorldItem::Function(function) => function.external_id.clone(),
        wit_parser::WorldItem::Type { id, .. } => resolve.types[*id].external_id.clone(),
    };
    WitWorldItem {
        external_id,
        name,
        kind,
    }
}

fn convert_function(function: &wit_parser::Function) -> WitFunction {
    let kind = match function.kind {
        wit_parser::FunctionKind::Freestanding | wit_parser::FunctionKind::AsyncFreestanding => {
            WitFunctionKind::Freestanding
        }
        wit_parser::FunctionKind::Method(_) | wit_parser::FunctionKind::AsyncMethod(_) => {
            WitFunctionKind::Method
        }
        wit_parser::FunctionKind::Static(_) | wit_parser::FunctionKind::AsyncStatic(_) => {
            WitFunctionKind::Static
        }
        wit_parser::FunctionKind::Constructor(_) => WitFunctionKind::Constructor,
    };
    WitFunction {
        external_id: function.external_id.clone(),
        name: function.name.clone(),
        kind,
        async_: function.kind.is_async(),
        resource: function.kind.resource().map(|id| WitTypeId(id.index())),
        params: function
            .params
            .iter()
            .map(|param| WitParameter {
                name: param.name.clone(),
                ty: convert_type(param.ty),
            })
            .collect(),
        result: function.result.map(convert_type),
    }
}

fn convert_owner(resolve: &wit_parser::Resolve, owner: wit_parser::TypeOwner) -> WitTypeOwner {
    match owner {
        wit_parser::TypeOwner::Interface(id) => WitTypeOwner::Interface(
            resolve
                .id_of(id)
                .unwrap_or_else(|| format!("anonymous-interface-{}", id.index())),
        ),
        wit_parser::TypeOwner::World(id) => {
            let world = &resolve.worlds[id];
            let name = world.package.map_or_else(
                || world.name.clone(),
                |package| resolve.id_of_name(package, &world.name),
            );
            WitTypeOwner::World(name)
        }
        wit_parser::TypeOwner::None => WitTypeOwner::None,
    }
}

fn convert_type_definition(kind: &wit_parser::TypeDefKind) -> WitTypeDefinitionKind {
    match kind {
        wit_parser::TypeDefKind::Record(record) => WitTypeDefinitionKind::Record(
            record
                .fields
                .iter()
                .map(|field| WitField {
                    name: field.name.clone(),
                    ty: convert_type(field.ty),
                })
                .collect(),
        ),
        wit_parser::TypeDefKind::Resource => WitTypeDefinitionKind::Resource,
        wit_parser::TypeDefKind::Handle(wit_parser::Handle::Own(id)) => {
            WitTypeDefinitionKind::Own(WitTypeId(id.index()))
        }
        wit_parser::TypeDefKind::Handle(wit_parser::Handle::Borrow(id)) => {
            WitTypeDefinitionKind::Borrow(WitTypeId(id.index()))
        }
        wit_parser::TypeDefKind::Flags(flags) => {
            WitTypeDefinitionKind::Flags(flags.flags.iter().map(|flag| flag.name.clone()).collect())
        }
        wit_parser::TypeDefKind::Tuple(tuple) => {
            WitTypeDefinitionKind::Tuple(tuple.types.iter().copied().map(convert_type).collect())
        }
        wit_parser::TypeDefKind::Variant(variant) => WitTypeDefinitionKind::Variant(
            variant
                .cases
                .iter()
                .map(|case| WitCase {
                    name: case.name.clone(),
                    ty: case.ty.map(convert_type),
                })
                .collect(),
        ),
        wit_parser::TypeDefKind::Enum(enumeration) => WitTypeDefinitionKind::Enum(
            enumeration
                .cases
                .iter()
                .map(|case| case.name.clone())
                .collect(),
        ),
        wit_parser::TypeDefKind::Option(ty) => WitTypeDefinitionKind::Option(convert_type(*ty)),
        wit_parser::TypeDefKind::Result(result) => WitTypeDefinitionKind::Result {
            ok: result.ok.map(convert_type),
            err: result.err.map(convert_type),
        },
        wit_parser::TypeDefKind::List(ty) => WitTypeDefinitionKind::List(convert_type(*ty)),
        wit_parser::TypeDefKind::Map(key, value) => {
            WitTypeDefinitionKind::Map(convert_type(*key), convert_type(*value))
        }
        wit_parser::TypeDefKind::FixedLengthList(ty, size) => {
            WitTypeDefinitionKind::FixedLengthList(convert_type(*ty), *size)
        }
        wit_parser::TypeDefKind::Future(ty) => WitTypeDefinitionKind::Future(ty.map(convert_type)),
        wit_parser::TypeDefKind::Stream(ty) => WitTypeDefinitionKind::Stream(ty.map(convert_type)),
        wit_parser::TypeDefKind::Type(ty) => WitTypeDefinitionKind::Alias(convert_type(*ty)),
        wit_parser::TypeDefKind::Unknown => {
            unreachable!("unknown types cannot remain in a resolved WIT graph")
        }
    }
}

fn convert_type(ty: wit_parser::Type) -> WitType {
    match ty {
        wit_parser::Type::Bool => WitType::Bool,
        wit_parser::Type::U8 => WitType::U8,
        wit_parser::Type::U16 => WitType::U16,
        wit_parser::Type::U32 => WitType::U32,
        wit_parser::Type::U64 => WitType::U64,
        wit_parser::Type::S8 => WitType::S8,
        wit_parser::Type::S16 => WitType::S16,
        wit_parser::Type::S32 => WitType::S32,
        wit_parser::Type::S64 => WitType::S64,
        wit_parser::Type::F32 => WitType::F32,
        wit_parser::Type::F64 => WitType::F64,
        wit_parser::Type::Char => WitType::Char,
        wit_parser::Type::String => WitType::String,
        wit_parser::Type::ErrorContext => WitType::ErrorContext,
        wit_parser::Type::Id(id) => WitType::Id(WitTypeId(id.index())),
    }
}

fn parser_error(path: &Path, error: &anyhow::Error) -> WitError {
    let kind = if error.downcast_ref::<wit_parser::ParseError>().is_some() {
        WitErrorKind::Parse
    } else {
        WitErrorKind::Resolve
    };
    WitError::new(kind, Some(path.to_path_buf()), format!("{error:#}"))
}

fn limit_error(path: &Path, subject: &str, actual: u64, limit: u64) -> WitError {
    WitError::new(
        WitErrorKind::Limit,
        Some(path.to_path_buf()),
        format!("{subject} {actual} exceeds configured limit {limit}"),
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{
        WitConfig, WitErrorKind, WitTypeDefinitionKind, WitWorldItemKind, load_wit, parse_wit,
    };

    #[test]
    fn parses_versioned_interfaces_worlds_includes_and_types() {
        let document = parse_wit(
            "demo.wit",
            r"
                package acme:demo@1.2.3;

                interface api {
                    record request { path: string, body: list<u8> }
                    variant response { ok(string), not-found }
                    flags permissions { read, write }
                    resource connection {
                        constructor();
                        send: func(request: request) -> result<response, string>;
                    }
                    handle: func(request: request) -> result<response, string>;
                }

                world base {
                    import api;
                    export health: func() -> bool;
                }

                world command {
                    include base;
                }
            ",
            WitConfig::default(),
        )
        .unwrap();
        assert_eq!(document.root_package, "acme:demo@1.2.3");
        let root = document.root().unwrap();
        assert_eq!(root.version.as_deref(), Some("1.2.3"));
        assert_eq!(root.interfaces[0].name, "api");
        assert_eq!(root.interfaces[0].canonical_name, "acme:demo/api@1.2.3");
        assert_eq!(root.worlds[1].name, "command");
        assert_eq!(root.worlds[1].imports.len(), 1);
        assert_eq!(root.worlds[1].exports.len(), 1);
        assert!(matches!(
            root.worlds[1].imports[0].kind,
            WitWorldItemKind::Interface(_)
        ));
        assert!(
            document
                .types
                .iter()
                .any(|ty| matches!(ty.kind, WitTypeDefinitionKind::Record(_)))
        );
        assert!(
            document
                .types
                .iter()
                .any(|ty| matches!(ty.kind, WitTypeDefinitionKind::Resource))
        );
    }

    #[test]
    fn resolves_dependency_directories_and_use_aliases() {
        let root = std::env::temp_dir().join(format!("wasmd-wit-{}", std::process::id()));
        let dependency = root.join("deps").join("types");
        fs::create_dir_all(&dependency).unwrap();
        fs::write(
            dependency.join("types.wit"),
            "package acme:types@1.0.0; interface types { record item { id: u64 } }",
        )
        .unwrap();
        fs::write(
            root.join("app.wit"),
            r"
                package acme:app@2.0.0;
                interface api {
                    use acme:types/types@1.0.0.{item};
                    process: func(value: item) -> item;
                }
                world app { export api; }
            ",
        )
        .unwrap();

        let document = load_wit(&root, WitConfig::default()).unwrap();
        assert_eq!(
            document
                .packages
                .iter()
                .map(|package| package.name.as_str())
                .collect::<Vec<_>>(),
            ["acme:types@1.0.0", "acme:app@2.0.0"]
        );
        assert_eq!(document.root().unwrap().dependencies, ["acme:types@1.0.0"]);
        assert_eq!(
            document.root().unwrap().interfaces[0].dependencies,
            ["acme:types/types@1.0.0"]
        );
        assert_eq!(document.sources.len(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn diagnostics_distinguish_parse_resolve_and_limits() {
        let parse = parse_wit("bad.wit", "package broken", WitConfig::default()).unwrap_err();
        assert_eq!(parse.kind(), WitErrorKind::Parse);

        let resolve = parse_wit(
            "missing.wit",
            "package acme:app; interface api { use acme:missing/types.{item}; }",
            WitConfig::default(),
        )
        .unwrap_err();
        assert_eq!(resolve.kind(), WitErrorKind::Resolve);

        let limit = parse_wit(
            "large.wit",
            "package acme:app; world app {}",
            WitConfig {
                max_source_bytes: 1,
                ..WitConfig::default()
            },
        )
        .unwrap_err();
        assert_eq!(limit.kind(), WitErrorKind::Limit);
    }
}
