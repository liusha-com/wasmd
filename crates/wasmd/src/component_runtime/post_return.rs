//! Post-return retains thread context but may not leave the component instance.
use super::{
    Arc, ComponentExecutionError, ComponentTaskState, CoreContinuation, FunctionHandle, Mutex,
    Poll, Trap, resource_error,
};

pub(super) struct Guard {
    task: Arc<Mutex<ComponentTaskState>>,
    previous: (bool, [u64; 2]),
}

impl Guard {
    pub(super) fn enter(
        task: Arc<Mutex<ComponentTaskState>>,
        context: Option<[u64; 2]>,
    ) -> Result<Self, ComponentExecutionError> {
        let mut state = task
            .lock()
            .map_err(|_| resource_error("task state lock is poisoned"))?;
        let previous = (state.in_post_return, state.context);
        state.in_post_return = true;
        if let Some(context) = context {
            state.context = context;
        }
        drop(state);
        Ok(Self { task, previous })
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut state = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.in_post_return = self.previous.0;
        state.context = self.previous.1;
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
            if task.lock().is_ok_and(|task| task.in_post_return) {
                return Poll::Ready(Err(Trap::Host("cannot leave component instance".into())));
            }
            match &mut core {
                Ok(core) => core.resume(store),
                Err(error) => Poll::Ready(Err(error.clone())),
            }
        })
    })
}
