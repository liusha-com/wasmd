//! Synchronous stream/future copies suspend the explicit Core continuation.

use super::{
    Arc, ComponentExecutionError, ComponentFutureTable, ComponentStreamTable,
    ComponentWaitableSetTable, FunctionHandle, FunctionType, FutureEndKind, Poll, Store,
    StreamEndKind, Trap, Value, component_host_trap, expect_i32, resource_error,
};

#[derive(Clone)]
pub(super) enum CopyEndpoint {
    Future(ComponentFutureTable, u32, FutureEndKind),
    Stream(ComponentStreamTable, u32, StreamEndKind),
}

impl CopyEndpoint {
    fn check_owner(
        &self,
        handle: u32,
        caller: &ComponentWaitableSetTable,
        numeric: bool,
        record: bool,
    ) -> Result<(), ComponentExecutionError> {
        let (pending, owner) = match self {
            Self::Future(table, ty, kind) => {
                let entry = table.entry(handle, *ty, *kind)?;
                let mut state = entry
                    .shared
                    .state
                    .lock()
                    .map_err(|_| resource_error("future state lock is poisoned"))?;
                if record {
                    state.pending_owner = Arc::downgrade(&caller.inner);
                    return Ok(());
                }
                (state.pending.is_some(), state.pending_owner.clone())
            }
            Self::Stream(table, ty, kind) => {
                let entry = table.entry(handle, *ty, *kind)?;
                let mut state = entry
                    .shared
                    .state
                    .lock()
                    .map_err(|_| resource_error("stream state lock is poisoned"))?;
                if record {
                    state.pending_owner = Arc::downgrade(&caller.inner);
                    return Ok(());
                }
                (state.pending.is_some(), state.pending_owner.clone())
            }
        };
        if pending
            && !numeric
            && owner
                .upgrade()
                .is_some_and(|owner| Arc::ptr_eq(&owner, &caller.inner))
        {
            return Err(resource_error(
                "cannot read from and write to intra-component future/stream with non-numeric payload",
            ));
        }
        Ok(())
    }

    fn ready(
        &self,
        store: &mut Store,
        handle: u32,
    ) -> Result<Option<u32>, ComponentExecutionError> {
        match self {
            Self::Future(table, _, _) => table
                .take_ready(handle)
                .map(|status| status.map(super::ComponentFutureStatus::code)),
            Self::Stream(table, _, _) => {
                table.progress_host_read(store, handle)?;
                table.take_ready(handle)
            }
        }
    }

    fn cancel(&self, handle: u32) {
        match self {
            Self::Future(table, ty, kind) => {
                let _ = table.cancel(handle, *ty, *kind);
            }
            Self::Stream(table, ty, kind) => {
                let _ = table.cancel(handle, *ty, *kind);
            }
        }
    }
}

struct CopyWait {
    waitables: ComponentWaitableSetTable,
    endpoint: CopyEndpoint,
    handle: u32,
    pending: bool,
}

impl Drop for CopyWait {
    fn drop(&mut self) {
        if self.pending {
            self.endpoint.cancel(self.handle);
        }
        self.waitables
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sync_waiters
            .remove(&self.handle);
    }
}

pub(super) fn resumable_copy_function(
    ty: FunctionType,
    async_: bool,
    waitables: ComponentWaitableSetTable,
    endpoint: CopyEndpoint,
    payload: Option<super::WitType>,
    start: impl Fn(&mut Store, &[Value]) -> Result<u32, Trap> + Send + Sync + 'static,
) -> FunctionHandle {
    let start = Arc::new(start);
    FunctionHandle::host_resumable(ty, move |values| {
        let (start, waitables, endpoint) = (start.clone(), waitables.clone(), endpoint.clone());
        let mut wait: Option<CopyWait> = None;
        Box::new(move |store| {
            let result = (|| {
                let handle = waitables
                    .resolve(expect_i32(values.first())?)
                    .map_err(component_host_trap)?;
                if wait.is_none() {
                    let numeric = matches!(
                        payload,
                        None | Some(
                            super::WitType::U8
                                | super::WitType::U16
                                | super::WitType::U32
                                | super::WitType::U64
                                | super::WitType::S8
                                | super::WitType::S16
                                | super::WitType::S32
                                | super::WitType::S64
                                | super::WitType::F32
                                | super::WitType::F64
                        )
                    );
                    endpoint
                        .check_owner(handle, &waitables, numeric, false)
                        .map_err(component_host_trap)?;
                    if !async_ {
                        let mut inner = waitables.inner.lock().map_err(|_| {
                            component_host_trap(resource_error(
                                "waitable-set table lock is poisoned",
                            ))
                        })?;
                        if inner.sets.values().any(|members| members.contains(&handle)) {
                            return Err(component_host_trap(resource_error(
                                "waitable cannot be used synchronously while added to a waitable set",
                            )));
                        }
                        if !inner.sync_waiters.insert(handle) {
                            return Err(component_host_trap(resource_error(
                                "waitable already has a synchronous waiter",
                            )));
                        }
                        wait = Some(CopyWait {
                            waitables: waitables.clone(),
                            endpoint: endpoint.clone(),
                            handle,
                            pending: false,
                        });
                    }
                    let mut core = values.clone();
                    core[0] = Value::I32(handle);
                    let status = start(store, &core)?;
                    if status == u32::MAX {
                        endpoint
                            .check_owner(handle, &waitables, numeric, true)
                            .map_err(component_host_trap)?;
                    }
                    if async_ || status != u32::MAX {
                        return Ok(Some(status));
                    }
                    wait.as_mut().expect("synchronous waiter").pending = true;
                    return Ok(None);
                }
                waitables
                    .progress_subtasks(store)
                    .map_err(component_host_trap)?;
                let result = endpoint.ready(store, handle).map_err(component_host_trap)?;
                if result.is_some() {
                    wait.as_mut().expect("synchronous waiter").pending = false;
                }
                Ok(result)
            })();
            match result {
                Ok(None) => Poll::Pending,
                Ok(Some(status)) => {
                    wait = None;
                    Poll::Ready(Ok(vec![Value::I32(status)]))
                }
                Err(trap) => {
                    wait = None;
                    Poll::Ready(Err(trap))
                }
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        AdapterOptions, CanonicalAbiConfig, Engine, PendingFutureRead, TypeContext,
    };
    use super::*;

    #[test]
    fn dropping_a_suspended_sync_copy_reclaims_buffer_and_waiter() {
        let engine = Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode("(component)").unwrap())
            .unwrap();
        let context = Arc::new(TypeContext::new(&component, &[]).unwrap());
        let futures = ComponentFutureTable::default();
        let table = ComponentWaitableSetTable::default();
        let pair = futures.new_pair(0).unwrap();
        let reader = pair as u32;
        let guest = table.expose(reader).unwrap();
        let options = AdapterOptions {
            config: CanonicalAbiConfig::default(),
            memory: None,
            realloc: None,
            post_return: None,
            callback: None,
            waitables: Arc::downgrade(&table.inner),
            futures: Arc::downgrade(&futures.inner),
            streams: std::sync::Weak::new(),
        };
        let source = futures.clone();
        let function = resumable_copy_function(
            FunctionType {
                parameters: vec![wasmd_types::ValueType::Number(wasmd_types::NumberType::I32)],
                results: vec![wasmd_types::ValueType::Number(wasmd_types::NumberType::I32)],
            },
            false,
            table.clone(),
            CopyEndpoint::Future(futures.clone(), 0, FutureEndKind::Readable),
            None,
            move |store, values| {
                source
                    .read(
                        store,
                        expect_i32(values.first())?,
                        0,
                        PendingFutureRead {
                            resources: super::super::ComponentResourceTable::default(),
                            context: context.clone(),
                            options: options.clone(),
                            memory: None,
                            pointer: 0,
                            payload: None,
                        },
                        true,
                    )
                    .map(super::super::ComponentFutureStatus::code)
                    .map_err(component_host_trap)
            },
        );
        let mut store = engine.new_store();
        let mut core =
            wasmd_runtime::CoreContinuation::new(function, vec![Value::I32(guest)]).unwrap();
        assert!(core.resume(&mut store).is_pending());
        let set = table.new_set().unwrap();
        assert!(
            table
                .join(reader, set)
                .unwrap_err()
                .to_string()
                .contains("synchronous waiter")
        );
        assert!(table.inner.lock().unwrap().sync_waiters.contains(&reader));
        for async_ in [false, true] {
            let cancel = super::super::handles::guest_cancel_function(
                FunctionType {
                    parameters: vec![wasmd_types::ValueType::Number(wasmd_types::NumberType::I32)],
                    results: vec![],
                },
                table.clone(),
                async_,
                |_| panic!("a synchronous wait must be rejected before cancellation"),
            );
            assert!(
                cancel
                    .call(&mut store, &[Value::I32(guest)])
                    .unwrap_err()
                    .to_string()
                    .contains("synchronous waiter")
            );
        }
        drop(core);
        assert!(table.inner.lock().unwrap().sync_waiters.is_empty());
        assert!(
            futures
                .entry_any(reader)
                .unwrap()
                .shared
                .state
                .lock()
                .unwrap()
                .pending
                .is_none()
        );
        table.join(reader, set).unwrap();
    }

    #[test]
    fn empty_typed_copy_buffers_check_pointer_and_unit_buffers_enforce_element_limits() {
        use super::super::{WitType, validate_copy_buffer};
        use wasmd_types::{IndexType, Limits, MemoryType};

        let engine = Engine::default();
        let component = engine
            .compile_component(wasmd_text::encode("(component)").unwrap())
            .unwrap();
        let context = TypeContext::new(&component, &[]).unwrap();
        let options = AdapterOptions {
            config: CanonicalAbiConfig {
                max_list_elements: 4,
                ..CanonicalAbiConfig::default()
            },
            memory: Some(
                wasmd_runtime::MemoryHandle::new(
                    MemoryType {
                        limits: Limits::new(1, Some(1)).unwrap(),
                        index_type: IndexType::I32,
                        shared: false,
                        page_size_log2: None,
                    },
                    &engine.new_store(),
                )
                .unwrap(),
            ),
            realloc: None,
            post_return: None,
            callback: None,
            waitables: std::sync::Weak::new(),
            futures: std::sync::Weak::new(),
            streams: std::sync::Weak::new(),
        };
        let typed = |pointer, length| {
            validate_copy_buffer(&context, &options, Some(WitType::U32), pointer, length)
        };
        typed(65_536, 0).unwrap();
        assert!(typed(65_536, 1).is_err());
        assert!(typed(65_540, 0).is_err());
        assert!(typed(2, 0).is_err());
        validate_copy_buffer(&context, &options, None, u64::MAX, 0).unwrap();
        assert!(
            validate_copy_buffer(&context, &options, None, 0, 5)
                .unwrap_err()
                .to_string()
                .contains("element limit")
        );
    }
}
