//! Canonical post-return and realloc calls may not leave the component instance.
use super::{
    Arc, ComponentExecutionError, ComponentTaskState, CoreContinuation, FunctionHandle, Mutex,
    Poll, Store, Trap, resource_error,
};

pub(super) struct Guard {
    task: Arc<Mutex<ComponentTaskState>>,
    previous: (bool, [u64; 2]),
    previous_store: Option<Arc<()>>,
}

impl Guard {
    pub(super) fn enter(
        task: Arc<Mutex<ComponentTaskState>>,
        store: &Store,
        context: Option<[u64; 2]>,
    ) -> Result<Self, ComponentExecutionError> {
        let mut state = task
            .lock()
            .map_err(|_| resource_error("task state lock is poisoned"))?;
        if state.active_on_other_store(store) {
            return Err(resource_error("cannot enter component instance"));
        }
        let previous_store = state.active_store.replace(store.continuation_identity());
        let previous = (state.may_not_leave, state.context);
        state.may_not_leave = true;
        if let Some(context) = context {
            state.context = context;
        }
        drop(state);
        Ok(Self {
            task,
            previous,
            previous_store,
        })
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut state = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.may_not_leave = self.previous.0;
        state.context = self.previous.1;
        state.active_store = self.previous_store.take();
    }
}

pub(super) fn guard(
    function: FunctionHandle,
    task: Arc<Mutex<ComponentTaskState>>,
) -> FunctionHandle {
    FunctionHandle::host_resumable(function.function_type().clone(), move |arguments| {
        let task = task.clone();
        let mut core = CoreContinuation::new(function.clone(), arguments);
        Box::new(move |store| {
            if task.lock().is_ok_and(|task| task.may_not_leave) {
                return Poll::Ready(Err(Trap::Host("cannot leave component instance".into())));
            }
            match &mut core {
                Ok(core) => core.resume(store),
                Err(error) => Poll::Ready(Err(error.clone())),
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_return_preserves_the_active_store_and_context_until_it_finishes() {
        let task = Arc::new(Mutex::new(ComponentTaskState::default()));
        let store = Store::default();
        let other = Store::default();
        let outer = Guard::enter(task.clone(), &store, Some([7, 0])).unwrap();
        assert!(Guard::enter(task.clone(), &other, Some([42, 0])).is_err());
        {
            let _nested = Guard::enter(task.clone(), &store, Some([3, 0])).unwrap();
            assert_eq!(task.lock().unwrap().context, [3, 0]);
        }
        assert_eq!(task.lock().unwrap().context, [7, 0]);
        assert!(Guard::enter(task.clone(), &other, None).is_err());
        drop(outer);
        assert!(Guard::enter(task, &other, None).is_ok());
    }
}
