//! Component-local guest indices are separate from runtime endpoint identities.

use super::{ComponentExecutionError, ComponentWaitableSetTable, resource_error};
use std::collections::HashMap;

const RESOURCE_TAG: u32 = 0x1000_0000;

impl super::ComponentResourceTable {
    fn guest_table(&self) -> Result<Option<ComponentWaitableSetTable>, ComponentExecutionError> {
        Ok(self
            .lock()?
            .guest_table
            .upgrade()
            .map(|inner| ComponentWaitableSetTable { inner }))
    }

    pub(super) fn expose_guest_resource(
        &self,
        index: usize,
    ) -> Result<u32, ComponentExecutionError> {
        let handle =
            u32::try_from(index + 1).map_err(|_| resource_error("resource index overflow"))?;
        if let Some(table) = self.guest_table()? {
            table.expose(RESOURCE_TAG | handle)
        } else {
            Ok(handle)
        }
    }

    pub(super) fn resolve_guest_resource(
        &self,
        local: u32,
    ) -> Result<usize, ComponentExecutionError> {
        let handle = if let Some(table) = self.guest_table()? {
            let handle = table.resolve(local)?;
            if handle & 0xfff0_0000 != RESOURCE_TAG {
                return Err(resource_error("handle is not a resource"));
            }
            handle & !RESOURCE_TAG
        } else {
            local
        };
        super::guest_handle_index(handle)
    }

    pub(super) fn remove_guest_resource(&self, local: u32) -> Result<(), ComponentExecutionError> {
        if let Some(table) = self.guest_table()? {
            table.remove_guest(local)?;
        }
        Ok(())
    }

    pub(super) fn forget_guest_resource_index(
        &self,
        index: usize,
    ) -> Result<(), ComponentExecutionError> {
        if let Some(table) = self.guest_table()? {
            let handle = RESOURCE_TAG
                | u32::try_from(index + 1)
                    .map_err(|_| resource_error("resource index overflow"))?;
            let local = table
                .inner
                .lock()
                .map_err(|_| resource_error("component handle table lock is poisoned"))?
                .guest
                .reverse
                .get(&handle)
                .copied();
            if let Some(local) = local {
                table.remove_guest(local)?;
            }
        }
        Ok(())
    }
}

pub(super) fn guest_handle_function(
    ty: super::FunctionType,
    table: ComponentWaitableSetTable,
    remove: bool,
    callback: impl Fn(&[super::Value]) -> Result<Vec<super::Value>, super::Trap> + Send + Sync + 'static,
) -> super::FunctionHandle {
    guest_handle_store_function(ty, table, remove, move |_, arguments| callback(arguments))
}

pub(super) fn guest_handle_store_function(
    ty: super::FunctionType,
    table: ComponentWaitableSetTable,
    remove: bool,
    callback: impl Fn(&mut super::Store, &[super::Value]) -> Result<Vec<super::Value>, super::Trap>
    + Send
    + Sync
    + 'static,
) -> super::FunctionHandle {
    super::FunctionHandle::host_with_store(ty, move |store, arguments| {
        let local = super::expect_i32(arguments.first())?;
        let handle = table.resolve(local).map_err(super::component_host_trap)?;
        let mut arguments = arguments.to_vec();
        arguments[0] = super::Value::I32(handle);
        let result = callback(store, &arguments)?;
        if remove {
            table
                .remove_guest(local)
                .map_err(super::component_host_trap)?;
        }
        Ok(result)
    })
}

pub(super) fn guest_cancel_function(
    ty: super::FunctionType,
    table: ComponentWaitableSetTable,
    async_: bool,
    callback: impl Fn(&[super::Value]) -> Result<Vec<super::Value>, super::Trap> + Send + Sync + 'static,
) -> super::FunctionHandle {
    guest_handle_function(ty, table.clone(), false, move |arguments| {
        let handle = super::expect_i32(arguments.first())?;
        let inner = table.inner.lock().map_err(|_| {
            super::component_host_trap(resource_error("component handle table lock is poisoned"))
        })?;
        if inner.sync_waiters.contains(&handle) {
            return Err(super::component_host_trap(resource_error(
                "cannot cancel a copy with a synchronous waiter",
            )));
        }
        if !async_ && inner.sets.values().any(|members| members.contains(&handle)) {
            return Err(super::component_host_trap(resource_error(
                "waitable cannot be used synchronously while added to a waitable set",
            )));
        }
        drop(inner);
        callback(arguments)
    })
}

#[derive(Clone, Default)]
pub(super) struct GuestHandles {
    next: u32,
    free: Vec<u32>,
    values: HashMap<u32, u32>,
    reverse: HashMap<u32, u32>,
}

impl super::ComponentResourceTable {
    pub(super) fn snapshot_guest_handles(
        &self,
    ) -> Result<Option<GuestHandles>, ComponentExecutionError> {
        let Some(table) = self.guest_table()? else {
            return Ok(None);
        };
        let snapshot = table
            .inner
            .lock()
            .map_err(|_| resource_error("component handle table lock is poisoned"))?
            .guest
            .clone();
        Ok(Some(snapshot))
    }

    pub(super) fn restore_guest_handles(&self, snapshot: Option<GuestHandles>) {
        let Some(snapshot) = snapshot else { return };
        let Ok(Some(table)) = self.guest_table() else {
            return;
        };
        if let Ok(mut inner) = table.inner.lock() {
            inner.guest = snapshot;
        }
    }
}

impl ComponentWaitableSetTable {
    pub(super) fn expose(&self, handle: u32) -> Result<u32, ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("component handle table lock is poisoned"))?;
        let table = &mut inner.guest;
        if let Some(index) = table.reverse.get(&handle) {
            return Ok(*index);
        }
        if table.values.len() >= 65_536 {
            return Err(resource_error("component handle table is full"));
        }
        let index = if let Some(index) = table.free.pop() {
            index
        } else {
            table.next = table
                .next
                .checked_add(1)
                .filter(|n| *n < 0x1000_0000)
                .ok_or_else(|| resource_error("component handle table is full"))?;
            table.next
        };
        table.values.insert(index, handle);
        table.reverse.insert(handle, index);
        Ok(index)
    }

    pub(super) fn resolve(&self, index: u32) -> Result<u32, ComponentExecutionError> {
        self.inner
            .lock()
            .map_err(|_| resource_error("component handle table lock is poisoned"))?
            .guest
            .values
            .get(&index)
            .copied()
            .ok_or_else(|| resource_error(format!("unknown handle index {index}")))
    }

    pub(super) fn remove_guest(&self, index: u32) -> Result<u32, ComponentExecutionError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| resource_error("component handle table lock is poisoned"))?;
        let table = &mut inner.guest;
        let handle = table
            .values
            .remove(&index)
            .ok_or_else(|| resource_error(format!("unknown handle index {index}")))?;
        table.reverse.remove(&handle);
        table.free.push(index);
        Ok(handle)
    }

    pub(super) fn expose_pair(&self, pair: u64) -> Result<u64, ComponentExecutionError> {
        let reader = self.expose(pair as u32)?;
        match self.expose((pair >> 32) as u32) {
            Ok(writer) => Ok(u64::from(reader) | (u64::from(writer) << 32)),
            Err(error) => {
                self.remove_guest(reader)?;
                Err(error)
            }
        }
    }

    pub(super) fn expose_subtask(&self, packed: u32) -> Result<u32, ComponentExecutionError> {
        if packed == 2 {
            return Ok(2);
        }
        self.expose(packed >> 4)
            .map(|handle| (handle << 4) | (packed & 15))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_poll_overwrites_both_event_words_and_checks_the_pointer() {
        use super::super::{CanonicalValue, ComponentLinker, Engine};
        let engine = Engine::default();
        let component = engine.compile_component(wasmd_text::encode(r#"(component
          (core module $Mem (memory (export "mem") 1)) (core instance $mem (instantiate $Mem))
          (core func $new (canon waitable-set.new))
          (core func $drop (canon waitable-set.drop))
          (core func $poll (canon waitable-set.poll (memory (core memory $mem "mem"))))
          (core module $M
            (import "" "mem" (memory 1))
            (import "" "new" (func $new (result i32)))
            (import "" "drop" (func $drop (param i32)))
            (import "" "poll" (func $poll (param i32 i32) (result i32)))
            (func (export "run") (param $ptr i32) (result i64) (local $set i32)
              (i64.store (i32.const 0) (i64.const -1))
              (local.set $set (call $new))
              (if (call $poll (local.get $set) (local.get $ptr)) (then unreachable))
              (call $drop (local.get $set))
              (i64.load (i32.const 0))))
          (core instance $m (instantiate $M (with "" (instance (export "mem" (memory $mem "mem")) (export "new" (func $new)) (export "drop" (func $drop)) (export "poll" (func $poll))))))
          (func (export "run") (param "ptr" u32) (result u64) (canon lift (core func $m "run"))))"#).unwrap()).unwrap();
        let mut store = engine.new_store();
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance
                .invoke(&mut store, "run", &[CanonicalValue::U32(0)])
                .unwrap(),
            Some(CanonicalValue::U64(0))
        );
        assert!(
            instance
                .invoke(&mut store, "run", &[CanonicalValue::U32(65536)])
                .is_err()
        );
    }

    #[test]
    fn component_indices_share_one_space_and_transfer_without_aliasing_instances() {
        let source = ComponentWaitableSetTable::default();
        let target = ComponentWaitableSetTable::default();
        let pair = source.expose_pair(0x0400_0002_0400_0001).unwrap();
        assert_eq!(pair as u32, 1);
        assert_eq!((pair >> 32) as u32, 2);
        let set = source.new_set().unwrap();
        assert_eq!(source.expose(set).unwrap(), 3);
        assert_eq!(source.expose_subtask(0xc000_0011).unwrap(), 0x41);
        let transferred = source.remove_guest(1).unwrap();
        assert!(source.resolve(1).is_err());
        assert_eq!(target.expose(transferred).unwrap(), 1);
        assert_eq!(source.expose(0x0400_0003).unwrap(), 1);
        assert_ne!(source.resolve(1).unwrap(), target.resolve(1).unwrap());
        assert_eq!(source.resolve(2).unwrap(), 0x0400_0002);
        assert!(source.resolve(0).is_err());
        assert_eq!(source.expose_subtask(2).unwrap(), 2);
    }
}
