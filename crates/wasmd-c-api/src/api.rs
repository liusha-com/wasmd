#![forbid(unsafe_code)]
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicU64, Ordering},
};
use wasmd::{
    Config, DecoderConfig, Engine, ExecutionBackend, Extern, Func, FunctionType, Instance, Linker,
    Memory, Module, NumberType, RuntimeConfig, Store, Trap, Value, ValueType,
};

/// Fixed numeric status codes; C declarations use `uint32_t`, not a platform enum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Status {
    /// Operation completed.
    Ok = 0,
    /// Invalid pointer shape, count, encoding, or numeric argument.
    Argument = 1,
    /// Unknown, wrong-kind, stale, or foreign-thread handle.
    Handle = 2,
    /// Handles belong to different engines or stores.
    Owner = 3,
    /// An API boundary limit was exceeded.
    Limit = 4,
    /// Module decode, validation, or preparation failed.
    Compile = 5,
    /// Import linking or initialization failed.
    Link = 6,
    /// Guest execution trapped (not fuel exhaustion).
    Trap = 7,
    /// Guest execution exhausted its finite fuel.
    Fuel = 8,
    /// Backend, value kind, or operation is outside this ABI subset.
    Unsupported = 9,
    /// Output capacity is too small; invocation has not started.
    Buffer = 10,
    /// Reentrant access to this thread's registry.
    Busy = 11,
    /// Rust unwind caught; this thread's execution registry is quarantined.
    Panic = 12,
    /// Registry quarantined or unavailable; release remains permitted.
    Poisoned = 13,
}
impl Status {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Argument => "invalid argument or buffer shape",
            Self::Handle => "invalid, stale, wrong-kind or foreign-thread handle",
            Self::Owner => "handle ownership mismatch",
            Self::Limit => "C API limit exceeded",
            Self::Compile => "Core module compilation failed",
            Self::Link => "link or initialization failed",
            Self::Trap => "guest trapped",
            Self::Fuel => "guest fuel exhausted",
            Self::Unsupported => "operation outside enabled C API subset",
            Self::Buffer => "output buffer too small; no invocation performed",
            Self::Busy => "reentrant C API access",
            Self::Panic => "Rust panic caught; thread quarantined",
            Self::Poisoned => "C API thread registry unavailable or quarantined",
        }
    }
}
/// Plain numeric wire value. Tags: 1=i32, 2=i64, 3=f32, 4=f64; reserved must be zero.
/// Bits are unsigned bit patterns; i32/f32 use low 32 bits with upper bits zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct CValue {
    /// Fixed integer tag, deliberately not a Rust enum at the foreign boundary.
    pub tag: u32,
    /// Must be zero; no implicit struct-version extension.
    pub reserved: u32,
    /// Integer/IEEE-754 bit pattern, not a float-to-integer conversion.
    pub bits: u64,
}
impl CValue {
    pub(crate) fn decode(self) -> Result<Value> {
        if self.reserved != 0 {
            return Err(Status::Argument);
        }
        match self.tag {
            1 => Ok(Value::I32(
                u32::try_from(self.bits).map_err(|_| Status::Argument)?,
            )),
            2 => Ok(Value::I64(self.bits)),
            3 => Ok(Value::F32(
                u32::try_from(self.bits).map_err(|_| Status::Argument)?,
            )),
            4 => Ok(Value::F64(self.bits)),
            _ => Err(Status::Unsupported),
        }
    }
    pub(crate) fn encode(value: &Value) -> Result<Self> {
        let (tag, bits) = match value {
            Value::I32(v) => (1, u64::from(*v)),
            Value::I64(v) => (2, *v),
            Value::F32(v) => (3, u64::from(*v)),
            Value::F64(v) => (4, *v),
            _ => return Err(Status::Unsupported),
        };
        Ok(Self {
            tag,
            reserved: 0,
            bits,
        })
    }
}
pub const MAX_HANDLES: usize = 256;
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_VALUES: usize = 256;
type Result<T> = std::result::Result<T, Status>;
enum Object {
    Engine(Engine),
    Module {
        owner: u64,
        module: Module,
    },
    Store {
        owner: u64,
        engine: Engine,
        store: Box<Store>,
        hosts: BTreeMap<(String, String), Func>,
    },
    Instance {
        owner: u64,
        instance: Instance,
    },
}
#[derive(Default)]
pub struct Registry {
    objects: BTreeMap<u64, Object>,
}
thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
    static QUARANTINED: Cell<bool> = const { Cell::new(false) };
    static LAST: Cell<Status> = const { Cell::new(Status::Ok) };
}
static NEXT: AtomicU64 = AtomicU64::new(1);
pub fn last() -> Status {
    LAST.try_with(Cell::get).unwrap_or(Status::Poisoned)
}
pub fn boundary(release: bool, f: impl FnOnce(&mut Registry) -> Result<()>) -> u32 {
    let status = match catch_unwind(AssertUnwindSafe(|| {
        if !release && QUARANTINED.try_with(Cell::get).unwrap_or(true) {
            return Err(Status::Poisoned);
        }
        REGISTRY
            .try_with(|state| {
                let mut state = state.try_borrow_mut().map_err(|_| Status::Busy)?;
                f(&mut state)
            })
            .unwrap_or(Err(Status::Poisoned))
    })) {
        Ok(Ok(())) => Status::Ok,
        Ok(Err(error)) => error,
        Err(payload) => {
            let _ = QUARANTINED.try_with(|flag| flag.set(true));
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                // A hostile panic payload destructor cannot unwind across the ABI.
                std::mem::forget(secondary);
            }
            Status::Panic
        }
    };
    let _ = LAST.try_with(|last| last.set(status));
    status as u32
}
impl Registry {
    fn room(&self) -> Result<()> {
        if self.objects.len() >= MAX_HANDLES {
            Err(Status::Limit)
        } else {
            Ok(())
        }
    }
    fn insert(&mut self, object: Object) -> Result<u64> {
        self.room()?;
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Status::Limit)?;
        self.objects.insert(id, object);
        Ok(id)
    }
    pub fn engine(&mut self, backend: u32) -> Result<u64> {
        self.engine_limits(backend, 256, 128, 65536)
    }
    pub fn engine_limits(
        &mut self,
        backend: u32,
        pages: u32,
        depth: u32,
        stack: u32,
    ) -> Result<u64> {
        self.room()?;
        if pages > 256 || depth == 0 || depth > 128 || stack == 0 || stack > 65536 {
            return Err(Status::Argument);
        }
        let backend = match backend {
            0 => ExecutionBackend::Interpreter,
            #[cfg(feature = "cranelift")]
            1 => ExecutionBackend::Cranelift,
            _ => return Err(Status::Unsupported),
        };
        let config = Config::new()
            .with_execution_backend(backend)
            .with_decoder_config(DecoderConfig {
                max_nesting_depth: 64,
                ..DecoderConfig::default()
            })
            .with_runtime_config(RuntimeConfig {
                max_call_depth: depth,
                max_value_stack: stack as usize,
                max_memory_pages: pages,
                max_memory_waiters: 64,
                max_table_elements: 65536,
                max_gc_objects: 65536,
                max_gc_bytes: 16 * 1024 * 1024,
            });
        self.insert(Object::Engine(Engine::new(&config)))
    }
    pub fn compile(&mut self, engine: u64, bytes: &[u8]) -> Result<u64> {
        self.room()?;
        let Some(Object::Engine(e)) = self.objects.get(&engine) else {
            return Err(Status::Handle);
        };
        let module = e.compile(bytes).map_err(|_| Status::Compile)?;
        self.insert(Object::Module {
            owner: engine,
            module,
        })
    }
    pub fn store(&mut self, engine: u64, fuel: u64) -> Result<u64> {
        self.room()?;
        let Some(Object::Engine(e)) = self.objects.get(&engine) else {
            return Err(Status::Handle);
        };
        let mut store = e.new_store();
        store.set_fuel(fuel);
        self.insert(Object::Store {
            owner: engine,
            engine: e.clone(),
            store: Box::new(store),
            hosts: BTreeMap::new(),
        })
    }
    pub fn fuel(&mut self, id: u64, fuel: u64) -> Result<()> {
        let Some(Object::Store { store, .. }) = self.objects.get_mut(&id) else {
            return Err(Status::Handle);
        };
        store.set_fuel(fuel);
        Ok(())
    }
    pub fn instantiate(&mut self, module: u64, store: u64) -> Result<u64> {
        self.instantiate_linked(module, store, false)
    }
    pub fn instantiate_linked(
        &mut self,
        module: u64,
        store: u64,
        use_imports: bool,
    ) -> Result<u64> {
        self.room()?; // Reserve capacity before any guest start side effect.
        let Some(Object::Module { owner, module }) = self.objects.get(&module) else {
            return Err(Status::Handle);
        };
        let (owner, module) = (*owner, module.clone());
        let Some(Object::Store {
            owner: store_owner,
            engine,
            store: state,
            hosts,
        }) = self.objects.get_mut(&store)
        else {
            return Err(Status::Handle);
        };
        if owner != *store_owner {
            return Err(Status::Owner);
        }
        let mut linker = Linker::new();
        if use_imports {
            for ((namespace, name), func) in hosts.iter() {
                linker.define(namespace, name, Extern::Function(func.clone()));
            }
        }
        let instance = engine
            .instantiate(&module, &linker, state)
            .map_err(|_| Status::Link)?;
        self.insert(Object::Instance {
            owner: store,
            instance,
        })
    }
    pub fn signature(
        &self,
        instance: u64,
        store: u64,
        name: &str,
        args: &[CValue],
    ) -> Result<usize> {
        let Some(Object::Instance { owner, instance }) = self.objects.get(&instance) else {
            return Err(Status::Handle);
        };
        if !matches!(self.objects.get(&store), Some(Object::Store { .. })) {
            return Err(Status::Handle);
        }
        if *owner != store {
            return Err(Status::Owner);
        }
        let Some(Extern::Function(function)) = instance.export(name) else {
            return Err(Status::Argument);
        };
        let signature = function.function_type();
        if signature.parameters.len() != args.len() {
            return Err(Status::Argument);
        }
        for (kind, arg) in signature.parameters.iter().zip(args) {
            let tag = tag(*kind)?;
            arg.decode()?;
            if arg.tag != tag {
                return Err(Status::Argument);
            }
        }
        for kind in &signature.results {
            tag(*kind)?;
        }
        if signature.results.len() > MAX_VALUES {
            return Err(Status::Limit);
        }
        Ok(signature.results.len())
    }
    pub fn invoke(
        &mut self,
        instance: u64,
        store: u64,
        name: &str,
        args: &[CValue],
    ) -> Result<Vec<CValue>> {
        let Some(Object::Instance { instance, .. }) = self.objects.get(&instance) else {
            return Err(Status::Handle);
        };
        let instance = instance.clone();
        let Some(Object::Store { store, .. }) = self.objects.get_mut(&store) else {
            return Err(Status::Handle);
        };
        let args = args
            .iter()
            .map(|v| v.decode())
            .collect::<Result<Vec<_>>>()?;
        instance
            .invoke(store, name, &args)
            .map_err(|e| {
                if e == Trap::OutOfFuel {
                    Status::Fuel
                } else {
                    Status::Trap
                }
            })?
            .iter()
            .map(CValue::encode)
            .collect()
    }
    pub fn release(&mut self, handle: u64) -> Result<()> {
        if handle == 0 {
            return Ok(());
        }
        self.objects.remove(&handle).map(drop).ok_or(Status::Handle)
    }

    pub fn define_host(
        &mut self,
        store: u64,
        namespace: String,
        name: String,
        func: Func,
    ) -> Result<()> {
        self.host_slot(store, &namespace, &name)?;
        let Some(Object::Store { hosts, .. }) = self.objects.get_mut(&store) else {
            return Err(Status::Handle);
        };
        hosts.insert((namespace, name), func);
        Ok(())
    }
    pub fn host_slot(&self, store: u64, namespace: &str, name: &str) -> Result<()> {
        let Some(Object::Store { hosts, .. }) = self.objects.get(&store) else {
            return Err(Status::Handle);
        };
        if hosts
            .keys()
            .any(|(ns, field)| ns == namespace && field == name)
        {
            return Err(Status::Argument);
        }
        if hosts.len() >= 64 {
            return Err(Status::Limit);
        }
        Ok(())
    }
    fn export(&self, instance: u64, store: u64, name: &str) -> Result<Extern> {
        let Some(Object::Instance { owner, instance }) = self.objects.get(&instance) else {
            return Err(Status::Handle);
        };
        if !matches!(self.objects.get(&store), Some(Object::Store { .. })) {
            return Err(Status::Handle);
        }
        if *owner != store {
            return Err(Status::Owner);
        }
        instance.export(name).ok_or(Status::Argument)
    }
    pub fn types(&self, instance: u64, store: u64, name: &str) -> Result<(Vec<u32>, Vec<u32>)> {
        let Extern::Function(func) = self.export(instance, store, name)? else {
            return Err(Status::Argument);
        };
        let ty = func.function_type();
        if ty.parameters.len() > MAX_VALUES || ty.results.len() > MAX_VALUES {
            return Err(Status::Limit);
        }
        Ok((
            ty.parameters
                .iter()
                .map(|v| tag(*v))
                .collect::<Result<_>>()?,
            ty.results.iter().map(|v| tag(*v)).collect::<Result<_>>()?,
        ))
    }
    pub fn memory(&self, instance: u64, store: u64, name: &str) -> Result<Memory> {
        let Extern::Memory(memory) = self.export(instance, store, name)? else {
            return Err(Status::Argument);
        };
        Ok(memory)
    }
}
pub fn function_type(params: &[u32], results: &[u32]) -> Result<FunctionType> {
    fn kind(tag: u32) -> Result<ValueType> {
        Ok(ValueType::Number(match tag {
            1 => NumberType::I32,
            2 => NumberType::I64,
            3 => NumberType::F32,
            4 => NumberType::F64,
            _ => return Err(Status::Unsupported),
        }))
    }
    Ok(FunctionType {
        parameters: params.iter().copied().map(kind).collect::<Result<_>>()?,
        results: results.iter().copied().map(kind).collect::<Result<_>>()?,
    })
}
fn tag(kind: ValueType) -> Result<u32> {
    match kind {
        ValueType::Number(NumberType::I32) => Ok(1),
        ValueType::Number(NumberType::I64) => Ok(2),
        ValueType::Number(NumberType::F32) => Ok(3),
        ValueType::Number(NumberType::F64) => Ok(4),
        _ => Err(Status::Unsupported),
    }
}
