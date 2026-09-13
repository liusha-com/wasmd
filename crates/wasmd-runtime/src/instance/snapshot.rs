//! Sealed, process-local initialization images. No host state or GC object enters an image.
use super::{
    Arc, DataMode, ElementMode, Instance, InstancePre, InstantiationError, Instruction, Module,
    Store, Trap, Value, poisoned,
};

/// Bounds the logical memory, table, global and segment payload retained by an image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SnapshotConfig {
    /// Maximum payload bytes, checked before allocating the source instance. Excludes code/metadata
    /// and allocator overhead; this is not a process heap limit.
    pub max_bytes: u64,
}

/// Snapshot eligibility, size, integrity or runtime-policy failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    /// The module needs external state, start execution or unsupported initializer references.
    Unsupported(&'static str),
    /// The checked image payload exceeds the configured limit or overflows.
    LimitExceeded,
    /// An internal image shape or reference does not match its bound plan.
    InvalidImage,
    /// Initialization or restoration failed under the supplied Store policy.
    Instantiation(InstantiationError),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(reason) => write!(f, "snapshot unsupported: {reason}"),
            Self::LimitExceeded => f.write_str("snapshot payload exceeds byte limit"),
            Self::InvalidImage => f.write_str("snapshot does not match its bound plan"),
            Self::Instantiation(error) => write!(f, "snapshot instantiation failed: {error}"),
        }
    }
}

impl std::error::Error for SnapshotError {}

impl From<InstantiationError> for SnapshotError {
    fn from(error: InstantiationError) -> Self {
        Self::Instantiation(error)
    }
}

impl From<Trap> for SnapshotError {
    fn from(error: Trap) -> Self {
        Self::Instantiation(error.into())
    }
}

/// Immutable initialized Core state bound to one retained plan and backend.
///
/// Clones share the same image identity. Restore creates fresh functions, tags, globals, tables
/// and segment-drop state, sharing only memory backing until its first write/growth. Images are
/// process-local, have no deserialization API, and cannot capture an already exposed live instance.
#[derive(Clone, Debug)]
pub struct InstanceSnapshot(Arc<SnapshotData>);

#[derive(Debug)]
pub(super) struct SnapshotData {
    plan: InstancePre,
    pub(super) memories: Vec<Arc<Vec<u8>>>,
    tables: Vec<Vec<ImageValue>>,
    globals: Vec<ImageValue>,
    elements: Vec<Option<Vec<ImageValue>>>,
    data: Vec<Option<Vec<u8>>>,
    payload_bytes: u64,
}

#[derive(Clone, Debug)]
enum ImageValue {
    // Only scalars, i31 and null references are admitted here. Non-null funcs use indices.
    Plain(Value),
    Function(usize),
}

impl ImageValue {
    fn capture(value: Value, instance: &Instance) -> Result<Self, SnapshotError> {
        match value {
            Value::FuncRef(Some(function)) => instance
                .0
                .functions
                .iter()
                .position(|candidate| candidate == &function)
                .map(Self::Function)
                .ok_or(SnapshotError::InvalidImage),
            Value::GcRef(Some(_))
            | Value::ExternRef(Some(_))
            | Value::ExnRef(Some(_))
            | Value::AnyExternRef(Some(_)) => {
                Err(SnapshotError::Unsupported("reference-bearing initializer"))
            }
            value => Ok(Self::Plain(value)),
        }
    }

    fn restore(&self, instance: &Instance) -> Result<Value, InstantiationError> {
        match self {
            Self::Function(index) => instance
                .0
                .functions
                .get(*index)
                .cloned()
                .map(|function| Value::FuncRef(Some(function)))
                .ok_or_else(|| {
                    InstantiationError::InvalidValidatedModule("snapshot function index".into())
                }),
            Self::Plain(value) => Ok(value.clone()),
        }
    }
}

impl InstancePre {
    /// Captures initialization in a private temporary Store under the supplied Store's policy.
    /// No imports or start function are allowed; GC-allocating initializers are rejected before
    /// evaluation. The caller's fuel, GC roots and failed-instance list are untouched.
    ///
    /// # Errors
    /// Rejects unsupported modules, oversized payloads, interruption or invalid initialization.
    pub fn snapshot(
        &self,
        store: &Store,
        config: SnapshotConfig,
    ) -> Result<InstanceSnapshot, SnapshotError> {
        let module = self.0.prepared.module();
        check_eligibility(module)?;
        let payload_bytes = payload_size(module).ok_or(SnapshotError::LimitExceeded)?;
        if payload_bytes > config.max_bytes {
            return Err(SnapshotError::LimitExceeded);
        }
        store.check_interrupt()?;
        let mut temporary = Store::new(store.config());
        let instance = self.instantiate(&mut temporary)?;
        let capture_values = |values: &[Value]| {
            values
                .iter()
                .cloned()
                .map(|value| ImageValue::capture(value, &instance))
                .collect::<Result<Vec<_>, _>>()
        };
        let memories = instance
            .0
            .memories
            .iter()
            .map(|memory| {
                memory
                    .0
                    .lock()
                    .map(|memory| memory.bytes.clone())
                    .map_err(|_| SnapshotError::from(poisoned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let tables = instance
            .0
            .tables
            .iter()
            .map(|table| capture_values(&table.0.lock().map_err(|_| poisoned())?.elements))
            .collect::<Result<Vec<_>, _>>()?;
        let globals = instance
            .0
            .globals
            .iter()
            .map(|global| ImageValue::capture(global.get()?, &instance))
            .collect::<Result<Vec<_>, _>>()?;
        let elements = instance
            .0
            .elements
            .lock()
            .map_err(|_| poisoned())?
            .iter()
            .map(|element| element.as_deref().map(capture_values).transpose())
            .collect::<Result<Vec<_>, _>>()?;
        let data = instance.0.data.lock().map_err(|_| poisoned())?.clone();
        Ok(InstanceSnapshot(Arc::new(SnapshotData {
            plan: self.clone(),
            memories,
            tables,
            globals,
            elements,
            data,
            payload_bytes,
        })))
    }
}

impl InstanceSnapshot {
    /// Tests immutable image identity; clones have the same identity, separate captures do not.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Logical payload charged at capture, including all source segments conservatively.
    #[must_use]
    pub fn payload_bytes(&self) -> u64 {
        self.0.payload_bytes
    }

    /// Restores fresh state without reevaluating constant expressions or applying active segments.
    /// Memory detaches at whole-buffer granularity on first mutation, with checked allocation.
    ///
    /// # Errors
    /// Rejects invalid image shape, Store memory/table policy or interruption before restoration.
    pub fn restore(&self, store: &mut Store) -> Result<Instance, SnapshotError> {
        self.restore_reserved(store, None)
    }

    pub(crate) fn restore_reserved(
        &self,
        store: &mut Store,
        reservation: Option<Arc<crate::pool::Reservation>>,
    ) -> Result<Instance, SnapshotError> {
        self.0.validate()?;
        store.check_interrupt()?;
        let module = self.0.plan.0.prepared.module();
        if module
            .memories
            .iter()
            .any(|memory| memory.limits.min > u64::from(store.config().max_memory_pages))
            || module
                .tables
                .iter()
                .any(|table| table.limits.min > u64::from(store.config().max_table_elements))
        {
            return Err(InstantiationError::ResourceLimit(
                "snapshot minimum exceeds Store policy".into(),
            )
            .into());
        }
        Instance::instantiate_linked(&self.0.plan.0, store, reservation, Some(&self.0))
            .map_err(Into::into)
    }
}

impl SnapshotData {
    fn validate(&self) -> Result<(), SnapshotError> {
        let module = self.plan.0.prepared.module();
        if self.memories.len() != module.memories.len()
            || self.tables.len() != module.tables.len()
            || self.globals.len() != module.globals.len()
            || self.elements.len() != module.elements.len()
            || self.data.len() != module.data.len()
            || Some(self.payload_bytes) != payload_size(module)
            || self
                .memories
                .iter()
                .zip(&module.memories)
                .any(|(bytes, ty)| {
                    u64::try_from(bytes.len()).ok() != ty.limits.min.checked_mul(65_536)
                })
            || self
                .tables
                .iter()
                .zip(&module.tables)
                .any(|(values, ty)| u64::try_from(values.len()).ok() != Some(ty.limits.min))
        {
            return Err(SnapshotError::InvalidImage);
        }
        for value in self
            .globals
            .iter()
            .chain(self.tables.iter().flatten())
            .chain(self.elements.iter().flatten().flatten())
        {
            match value {
                ImageValue::Function(index) if *index >= module.functions.len() => {
                    return Err(SnapshotError::InvalidImage);
                }
                ImageValue::Plain(
                    Value::FuncRef(Some(_))
                    | Value::GcRef(Some(_))
                    | Value::ExternRef(Some(_))
                    | Value::ExnRef(Some(_))
                    | Value::AnyExternRef(Some(_)),
                ) => return Err(SnapshotError::InvalidImage),
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn initialize(&self, instance: &Instance) -> Result<(), InstantiationError> {
        for (global, value) in instance.0.globals.iter().zip(&self.globals) {
            global.initialize(value.restore(instance)?)?;
        }
        for (table, values) in instance.0.tables.iter().zip(&self.tables) {
            let mut table = table.0.lock().map_err(|_| poisoned())?;
            for (slot, value) in table.elements.iter_mut().zip(values) {
                *slot = value.restore(instance)?;
            }
        }
        *instance.0.elements.lock().map_err(|_| poisoned())? = self
            .elements
            .iter()
            .map(|values| {
                values
                    .as_ref()
                    .map(|values| values.iter().map(|value| value.restore(instance)).collect())
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        instance
            .0
            .data
            .lock()
            .map_err(|_| poisoned())?
            .clone_from(&self.data);
        Ok(())
    }
}

fn check_eligibility(module: &Module) -> Result<(), SnapshotError> {
    if module
        .memories
        .iter()
        .any(|memory| memory.shared || memory.page_size_log2.is_some())
    {
        return Err(SnapshotError::Unsupported(
            "shared memory or custom page size",
        ));
    }
    if !module.imports.is_empty() {
        return Err(SnapshotError::Unsupported("imports require external state"));
    }
    if module.start.is_some() {
        return Err(SnapshotError::Unsupported(
            "start functions require execution",
        ));
    }
    let mut expressions: Vec<&[Instruction]> = module
        .globals
        .iter()
        .map(|g| g.initializer.as_slice())
        .collect();
    expressions.extend(
        module
            .table_initializers
            .iter()
            .flatten()
            .map(Vec::as_slice),
    );
    for element in &module.elements {
        expressions.extend(element.initializers.iter().map(Vec::as_slice));
        if let ElementMode::Active { offset, .. } = &element.mode {
            expressions.push(offset);
        }
    }
    for data in &module.data {
        if let DataMode::Active { offset, .. } = &data.mode {
            expressions.push(offset);
        }
    }
    for instruction in expressions.into_iter().flatten() {
        if !matches!(
            instruction,
            Instruction::I32Constant(_)
                | Instruction::I64Constant(_)
                | Instruction::F32Constant(_)
                | Instruction::F64Constant(_)
                | Instruction::Vector { .. }
                | Instruction::GlobalGet(_)
                | Instruction::ReferenceNull(_)
                | Instruction::ReferenceFunction(_)
                | Instruction::ReferenceI31
                | Instruction::Simple(_)
        ) {
            return Err(SnapshotError::Unsupported("GC or conversion initializer"));
        }
    }
    Ok(())
}

fn payload_size(module: &Module) -> Option<u64> {
    let slot = u64::try_from(std::mem::size_of::<ImageValue>()).ok()?;
    let mut bytes = u64::try_from(module.globals.len())
        .ok()?
        .checked_mul(slot)?;
    for memory in &module.memories {
        bytes = bytes.checked_add(memory.limits.min.checked_mul(65_536)?)?;
    }
    for table in &module.tables {
        bytes = bytes.checked_add(table.limits.min.checked_mul(slot)?)?;
    }
    for element in &module.elements {
        bytes = bytes.checked_add(
            u64::try_from(element.initializers.len())
                .ok()?
                .checked_mul(slot)?,
        )?;
    }
    for data in &module.data {
        bytes = bytes.checked_add(u64::try_from(data.bytes.len()).ok()?)?;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Linker, PreparedModule};
    use wasmd_types::{IndexType, Limits, MemoryType};
    use wasmd_validation::ValidatedModule;

    fn image() -> InstanceSnapshot {
        let module = Module {
            memories: vec![MemoryType {
                limits: Limits::new(1, Some(2)).unwrap(),
                index_type: IndexType::I32,
                shared: false,
                page_size_log2: None,
            }],
            ..Module::default()
        };
        let prepared = PreparedModule::new(ValidatedModule::new(module).unwrap()).unwrap();
        InstancePre::new(prepared, &Linker::new())
            .unwrap()
            .snapshot(&Store::default(), SnapshotConfig { max_bytes: 65536 })
            .unwrap()
    }

    #[test]
    fn memory_backing_is_shared_until_successful_mutation() {
        let image = image();
        let instance = image.restore(&mut Store::default()).unwrap();
        let memory = &instance.0.memories[0];
        let shared = || Arc::ptr_eq(&image.0.memories[0], &memory.0.lock().unwrap().bytes);
        assert!(shared());
        memory.write(65536, &[]).unwrap();
        assert_eq!(memory.write(65536, &[1]), Err(Trap::MemoryOutOfBounds));
        assert_eq!(memory.grow(0).unwrap(), Some(1));
        assert_eq!(memory.grow(2).unwrap(), None);
        assert!(shared());
        memory.write(0, &[17]).unwrap();
        assert!(!shared());
        assert_eq!(image.0.memories[0][0], 0);
        assert_eq!(memory.grow(1).unwrap(), Some(1));
        let mut bytes = [1];
        memory.read(65536, &mut bytes).unwrap();
        assert_eq!(bytes, [0]);
    }

    #[test]
    fn corrupt_image_shape_and_capacity_are_rejected_before_restore() {
        for corrupt in 0..3 {
            let mut image = image();
            let data = Arc::get_mut(&mut image.0).unwrap();
            match corrupt {
                0 => data.memories.clear(),
                1 => data.memories[0] = Arc::new(vec![0]),
                _ => data.payload_bytes = 0,
            }
            assert_eq!(
                image.restore(&mut Store::default()).unwrap_err(),
                SnapshotError::InvalidImage
            );
        }
    }
}
