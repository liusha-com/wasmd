//! Borrow loans survive nested calls and release only their own owner's lend count.
use super::{
    Arc, CanonicalValue, ComponentExecutionError, ComponentResourceTable, ResourceKind,
    ResourceObject, encode_handle, resource_error,
};

#[derive(Debug)]
pub(super) struct ResourceLoan {
    pub resources: ComponentResourceTable,
    pub owner: u32,
    pub parent: Option<Arc<ResourceLoan>>,
}

impl Drop for ResourceLoan {
    fn drop(&mut self) {
        let mut inner = self
            .resources
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = inner.transient_borrows.get_mut(&self.owner) {
            *count -= 1;
            if *count == 0 {
                inner.transient_borrows.remove(&self.owner);
            }
        }
        drop(inner);
        self.parent.take();
    }
}

pub(super) struct ImportScope {
    resources: ComponentResourceTable,
    previous: u64,
}
impl Drop for ImportScope {
    fn drop(&mut self) {
        self.resources
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .import_scope = self.previous;
    }
}

impl ComponentResourceTable {
    pub(super) fn with_import_scope(
        &self,
        scope: u64,
    ) -> Result<ImportScope, ComponentExecutionError> {
        let previous = std::mem::replace(&mut self.lock()?.import_scope, scope);
        Ok(ImportScope {
            resources: self.clone(),
            previous,
        })
    }

    pub(super) fn check_borrows_ended(&self, scope: u64) -> Result<(), ComponentExecutionError> {
        if self.lock()?.entries.iter().flatten().any(|entry| matches!(entry.kind, ResourceKind::Borrowed { scope: current, .. } if current == scope)) {
            return Err(resource_error("borrow handles still remain at the end of the call"));
        }
        Ok(())
    }

    pub(super) fn collect_loans(
        &self,
        values: &[CanonicalValue],
    ) -> Result<Vec<Arc<ResourceLoan>>, ComponentExecutionError> {
        fn visit(
            table: &ComponentResourceTable,
            value: &CanonicalValue,
            output: &mut Vec<Arc<ResourceLoan>>,
            depth: usize,
        ) -> Result<(), ComponentExecutionError> {
            if depth > 100 {
                return Err(resource_error("borrow argument nesting exceeds limit"));
            }
            match value {
                CanonicalValue::Borrow(handle) => {
                    if let Some(loan) = table
                        .universe
                        .0
                        .lock()
                        .map_err(|_| resource_error("resource transfer registry lock is poisoned"))?
                        .transfers
                        .get(handle)
                        .and_then(|o| o.loan.clone())
                    {
                        output.push(loan);
                    }
                }
                CanonicalValue::List(values) | CanonicalValue::Tuple(values) => {
                    for value in values {
                        visit(table, value, output, depth + 1)?;
                    }
                }
                CanonicalValue::Record(values) => {
                    for (_, value) in values {
                        visit(table, value, output, depth + 1)?;
                    }
                }
                CanonicalValue::Option(value)
                | CanonicalValue::Result { payload: value, .. }
                | CanonicalValue::Variant { payload: value, .. } => {
                    if let Some(value) = value {
                        visit(table, value, output, depth + 1)?;
                    }
                }
                CanonicalValue::Map(values) => {
                    for (key, value) in values {
                        visit(table, key, output, depth + 1)?;
                        visit(table, value, output, depth + 1)?;
                    }
                }
                _ => (),
            }
            Ok(())
        }
        let mut loans = Vec::new();
        for value in values {
            visit(self, value, &mut loans, 0)?;
        }
        Ok(loans)
    }

    pub(super) fn drop_guest_resource(
        &self,
        resource: u32,
        handle: u32,
        allow_import_alias: bool,
    ) -> Result<Option<ResourceObject>, ComponentExecutionError> {
        let index = self.resolve_guest_resource(handle)?;
        let mut inner = self.lock()?;
        let entry = inner
            .entries
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| resource_error("unknown resource handle"))?;
        if entry.kind == ResourceKind::Owned {
            drop(inner);
            return self
                .remove_owned_guest_object(resource, handle, allow_import_alias)
                .map(Some);
        }
        if entry.resource != resource && !allow_import_alias {
            return Err(resource_error("resource handle has the wrong nominal type"));
        }
        let encoded = encode_handle(index, entry.generation)?;
        if inner.transient_borrows.contains_key(&encoded.0) {
            return Err(resource_error("borrow handle is still lent"));
        }
        let retired = inner.entries[index].take();
        inner.generations[index] = inner.generations[index].wrapping_add(1).max(1);
        inner.free.push(index);
        drop(inner);
        self.remove_guest_resource(handle)?;
        drop(retired);
        Ok(None)
    }
}
