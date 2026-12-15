//! Explicit guest call/control stacks. Suspension never unwinds guest state.

use super::{
    Arc, CatchClause, ExceptionReference, Flow, Frame, FunctionHandle, FunctionKind, InstanceInner,
    Instruction, Label, Store, Trap, Value, check_values, execute_instruction, function_type,
    indirect_function, invoke_entered, match_exception, type_trap, usize_index,
};
use crate::ObservedOperation;
use crate::bytecode::{CompiledFunction, ControlKind, Opcode};
use crate::observer::ExecutionObservation;
use crate::{BacktraceConfig, BacktraceFrame, BacktraceFrameKind, HostContinuation, WasmBacktrace};
use std::task::Poll;

enum Activation {
    Enter {
        function: FunctionHandle,
        arguments: Vec<Value>,
        caller: Option<Arc<InstanceInner>>,
    },
    Wasm(Box<WasmFrame>),
    Host {
        function: FunctionHandle,
        operation: HostContinuation,
    },
}

impl Activation {
    fn trace_frame(&self) -> BacktraceFrame {
        match self {
            Self::Wasm(frame) => BacktraceFrame {
                location: frame.function.location(frame.last_pc),
                kind: BacktraceFrameKind::Wasm,
            },
            Self::Enter { function, .. } => trace_function(function),
            Self::Host { .. } => BacktraceFrame {
                location: None,
                kind: BacktraceFrameKind::Host,
            },
        }
    }
}

fn trace_function(function: &FunctionHandle) -> BacktraceFrame {
    let location = function.location(None);
    let kind = if location.is_some() {
        BacktraceFrameKind::Wasm
    } else {
        BacktraceFrameKind::Host
    };
    BacktraceFrame { location, kind }
}

struct Control {
    start: usize,
    pc: usize,
    end: usize,
    height: usize,
    results: usize,
    is_loop: bool,
    catches: Vec<CatchClause>,
}

struct WasmFrame {
    // Separate from next control PC, which advances before calls and suspension.
    last_pc: Option<u32>,
    atomic_wait: Option<crate::instance::atomics::AtomicWait>,
    function: FunctionHandle,
    instance: Arc<InstanceInner>,
    values: Frame,
    controls: Vec<Control>,
    bytecode: Arc<CompiledFunction>,
    native_instructions: crate::NativeInstructions,
}

/// An owned, single-use, resumable Core WebAssembly call.
///
/// Function locals, operand values, branches, exception handlers and nested calls
/// survive `Pending`. The caller supplies the same Store on every resume; the
/// continuation never copies its fuel, GC state or cancellation budget. Dropping
/// it releases retained host operations and guest frames without executing them.
/// This is not a `Future`: the component scheduler decides when to resume it.
pub struct CoreContinuation {
    observation: Option<ExecutionObservation>,
    host_observation: Option<ExecutionObservation>,
    capture_config: Option<BacktraceConfig>,
    trap_trace: Option<WasmBacktrace>,
    // Enter/native/host activations are popped before executing fallible host work.
    active_trace: Option<BacktraceFrame>,
    frames: Vec<Activation>,
    finished: bool,
    // Function handles use weak instance references; retain the entry instance.
    entry: Option<Arc<InstanceInner>>,
    store_identity: Option<Arc<()>>,
}

impl CoreContinuation {
    /// Explicit bounded snapshot of this continuation's live activations, innermost first.
    /// Includes opaque host boundaries, not host stack frames or separate reentrant calls.
    #[must_use]
    pub fn backtrace(&self, config: BacktraceConfig) -> WasmBacktrace {
        WasmBacktrace::capture(
            config,
            self.frames
                .len()
                .saturating_add(usize::from(self.active_trace.is_some())),
            self.active_trace
                .iter()
                .cloned()
                .chain(self.frames.iter().rev().map(Activation::trace_frame)),
        )
    }

    /// Trap-time diagnostic retained after guest frames are released, when Store capture was enabled.
    /// Pending/successful polls and invalid resumes clear it. Does not change the typed Trap result.
    #[must_use]
    pub const fn trap_backtrace(&self) -> Option<&WasmBacktrace> {
        self.trap_trace.as_ref()
    }

    pub(crate) fn abort_with_trap(&mut self, store: &mut Store, trap: Trap) -> Trap {
        self.trap_trace = self.capture_config.map(|config| {
            self.backtrace(config)
                .with_origin(crate::BacktraceOrigin::Trap)
        });
        self.finished = true;
        self.frames.clear();
        self.entry = None;
        self.active_trace = None;
        store.publish_backtrace(self.trap_trace.clone());
        self.finish_observation(store, Some(&trap));
        trap
    }

    fn finish_host_observation(&mut self, error: Option<&Trap>) {
        if let Some(observation) = self.host_observation.take() {
            observation.finish(ObservedOperation::HostCall, error, None);
        }
    }

    fn finish_observation(&mut self, store: &Store, error: Option<&Trap>) {
        self.finish_host_observation(error);
        if let Some(observation) = self.observation.take() {
            observation.finish(ObservedOperation::Call, error, store.fuel());
        }
    }

    /// Returns the innermost live Wasm coordinate, skipping host-only activations.
    /// Before entry it is function-only. While suspended it identifies the caller's
    /// call instruction or the pending atomic wait, not the following instruction.
    /// Completed/trapped continuations return `None`; trap capture is a separate API.
    /// Tail-replaced frames and host/native machine PCs are never fabricated.
    #[must_use]
    pub fn location(&self) -> Option<crate::CoreLocation> {
        self.frames
            .iter()
            .rev()
            .find_map(|activation| match activation {
                Activation::Enter { function, .. } => function.location(None),
                Activation::Wasm(frame) => frame.function.location(frame.last_pc),
                Activation::Host { .. } => None,
            })
    }

    /// Park only synchronous callers; resumable callers retain control of scheduling.
    pub(crate) fn block_on_atomic_wait(&self, store: &Store) -> Result<(), Trap> {
        if let Some(Activation::Wasm(frame)) = self.frames.last() {
            if let Some(wait) = &frame.atomic_wait {
                return wait.block(store);
            }
        }
        std::thread::yield_now();
        Ok(())
    }

    /// Creates a call without executing guest code.
    ///
    /// # Errors
    /// Returns a trap if argument types do not match or the instance was dropped.
    pub fn new(function: FunctionHandle, arguments: Vec<Value>) -> Result<Self, Trap> {
        check_values(
            &arguments,
            &function.function_type().parameters,
            Some(&function),
        )?;
        let entry = if let FunctionKind::Defined { instance, .. } = function.kind() {
            Some(
                instance
                    .upgrade()
                    .ok_or_else(|| Trap::Host("function instance was dropped".into()))?,
            )
        } else {
            None
        };
        Ok(Self {
            observation: None,
            host_observation: None,
            capture_config: None,
            trap_trace: None,
            active_trace: None,
            frames: vec![Activation::Enter {
                function,
                arguments,
                caller: None,
            }],
            finished: false,
            entry,
            store_identity: None,
        })
    }

    /// Executes until a host operation or atomic wait suspends, the call returns, or it traps.
    /// Atomic waits return `Pending` without parking the scheduler's thread. Resume
    /// again to observe notification, timeout or cancellation; like resumable host
    /// operations, this interface is caller-driven and does not register a `Waker`.
    /// Suspended call depth is uncharged between polls, and restored on resume.
    /// Traps terminally release the continuation; completed calls cannot restart.
    pub fn resume(&mut self, store: &mut Store) -> Poll<Result<Vec<Value>, Trap>> {
        store.publish_backtrace(None);
        self.trap_trace = None;
        self.active_trace = None;
        self.capture_config = store.backtrace_config();
        if self.finished {
            return Poll::Ready(Err(Trap::Host(
                "Core continuation already completed".into(),
            )));
        }
        let identity = store.continuation_identity();
        if self
            .store_identity
            .as_ref()
            .is_some_and(|bound| !Arc::ptr_eq(bound, &identity))
        {
            self.finished = true;
            // API misuse is not an execution trap on either Store. Abandon without
            // running callbacks against a foreign Store or manufacturing completion.
            self.observation = None;
            self.host_observation = None;
            self.frames.clear();
            self.entry = None;
            return Poll::Ready(Err(Trap::Host(
                "Core continuation resumed with a different Store".into(),
            )));
        }
        if self.store_identity.is_none() {
            self.observation = ExecutionObservation::start(store.observer());
        }
        self.store_identity = Some(identity);
        let result = store.with_restored_call_depth(|store| {
            for _ in &self.frames {
                if let Err(trap) = store.enter_call() {
                    return Poll::Ready(Err(trap));
                }
            }
            self.run(store)
        });
        if matches!(result, Poll::Ready(Err(_))) && self.trap_trace.is_none() {
            self.trap_trace = self.capture_config.map(|config| {
                self.backtrace(config)
                    .with_origin(crate::BacktraceOrigin::Trap)
            });
        }
        // A nested host reentry may have published its own result. This poll owns its result.
        store.publish_backtrace(self.trap_trace.clone());
        self.active_trace = None;
        if result.is_ready() {
            self.finished = true;
            self.frames.clear();
            self.entry = None;
            if let Poll::Ready(result) = &result {
                self.finish_observation(store, result.as_ref().err());
            }
        }
        result
    }

    fn run(&mut self, store: &mut Store) -> Poll<Result<Vec<Value>, Trap>> {
        loop {
            self.active_trace = None;
            let outcome = self.step(store);
            if let Err(trap) = &outcome {
                self.finish_host_observation(Some(trap));
            }
            match outcome {
                Ok(Step::Continue) => {}
                Ok(Step::Pending) => return Poll::Pending,
                Ok(Step::Return(values)) => return Poll::Ready(Ok(values)),
                Err(Trap::UncaughtException(exception)) => {
                    // Preserve the throw site before destructive exception unwind. Caught
                    // exceptions are control flow and must not leave a trap diagnostic.
                    let trace = self.capture_config.map(|config| {
                        self.backtrace(config)
                            .with_origin(crate::BacktraceOrigin::Exception)
                    });
                    self.active_trace = None;
                    match self.unwind_exception(store, exception) {
                        Ok(Step::Return(values)) => return Poll::Ready(Ok(values)),
                        Ok(_) => {}
                        Err(trap) => {
                            self.trap_trace = trace;
                            return Poll::Ready(Err(trap));
                        }
                    }
                }
                Err(trap) => return Poll::Ready(Err(trap)),
            }
        }
    }

    fn return_values(&mut self, store: &mut Store, values: Vec<Value>) -> Result<Step, Trap> {
        // A completed callee is no longer active if transferring results traps in its caller.
        self.active_trace = None;
        store.exit_call();
        if let Some(Activation::Wasm(parent)) = self.frames.last_mut() {
            parent.values.push_values(&values)?;
            Ok(Step::Continue)
        } else if self.frames.is_empty() {
            Ok(Step::Return(values))
        } else {
            Err(Trap::Host("invalid Core continuation return frame".into()))
        }
    }

    #[allow(clippy::too_many_lines)]
    fn step(&mut self, store: &mut Store) -> Result<Step, Trap> {
        let activation = self.frames.pop().expect("live continuation has a frame");
        match activation {
            Activation::Enter {
                function,
                arguments,
                caller,
            } => {
                self.active_trace = self.capture_config.map(|_| trace_function(&function));
                match function.kind() {
                    FunctionKind::Defined {
                        instance,
                        bytecode,
                        native,
                        native_instructions,
                        ..
                    } => {
                        let bytecode = bytecode.clone();
                        let native = native.clone();
                        let native_instructions = native_instructions.clone();
                        store.consume_fuel()?;
                        let instance = instance
                            .upgrade()
                            .ok_or_else(|| Trap::Host("function instance was dropped".into()))?;
                        // Conservative upper bound on operand height. Fall back when fuel or
                        // stack limits could trap partway through, preserving trap priority.
                        let metered = native.as_ref().is_some_and(|native| native.metered);
                        let native_allowed = (metered || store.native_execution_allowed())
                            && bytecode.code.len() <= 32
                            && bytecode.code.len() <= store.config().max_value_stack
                            && arguments.len() <= store.config().max_value_stack
                            && (metered
                                || store.fuel().is_none_or(|fuel| {
                                    fuel >= u64::try_from(bytecode.code.len()).unwrap_or(u64::MAX)
                                }));
                        if let Some(native) = native.filter(|_| native_allowed) {
                            if let Some(frame) = &mut self.active_trace {
                                frame.kind = BacktraceFrameKind::Native;
                            }
                            let instruction_fuel =
                                u64::try_from(bytecode.code.len()).map_err(|_| Trap::OutOfFuel)?;
                            if !metered {
                                store.consume_fuel_batch(instruction_fuel)?;
                            }
                            let results =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    native.call(store, &arguments)
                                }))
                                .map_err(|_| Trap::Host("native function panicked".into()))??;
                            check_values(
                                &results,
                                &function.function_type().results,
                                Some(&function),
                            )?;
                            return self.return_values(store, results);
                        }
                        let mut locals = arguments;
                        let count = bytecode
                            .locals
                            .iter()
                            .try_fold(locals.len(), |count, declaration| {
                                count.checked_add(usize_index(declaration.count))
                            })
                            .ok_or(Trap::ValueStackExhausted)?;
                        if count > store.config().max_value_stack {
                            return Err(Trap::ValueStackExhausted);
                        }
                        locals
                            .try_reserve_exact(count - locals.len())
                            .map_err(|_| Trap::ValueStackExhausted)?;
                        for declaration in &bytecode.locals {
                            let value =
                                Value::default_for(declaration.value_type).ok_or_else(type_trap)?;
                            locals
                                .extend(std::iter::repeat_n(value, usize_index(declaration.count)));
                        }
                        let results = function.function_type().results.len();
                        let reservation = function.reservation();
                        if let Some(recycled) = reservation
                            .as_ref()
                            .and_then(|reservation| reservation.take_operand(locals.len()))
                        {
                            let values = std::mem::replace(&mut locals, recycled);
                            locals.extend(values);
                        }
                        self.frames.push(Activation::Wasm(Box::new(WasmFrame {
                            last_pc: None,
                            atomic_wait: None,
                            function,
                            instance,
                            values: Frame {
                                locals,
                                stack: reservation
                                    .as_ref()
                                    .and_then(|reservation| reservation.take_operand(0))
                                    .unwrap_or_default(),
                                labels: vec![Label { arity: results }],
                                result_arity: results,
                                max_stack: store.config().max_value_stack,
                                reservation: reservation.clone(),
                            },
                            controls: vec![Control {
                                start: 0,
                                pc: 0,
                                end: bytecode.code.len(),
                                height: 0,
                                results,
                                is_loop: false,
                                catches: Vec::new(),
                            }],
                            bytecode,
                            native_instructions,
                        })));
                        Ok(Step::Continue)
                    }
                    FunctionKind::HostResumable(factory) => {
                        self.host_observation = ExecutionObservation::start(store.observer());
                        store.consume_fuel()?;
                        let operation =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                factory(arguments)
                            }))
                            .map_err(|_| Trap::Host("resumable host factory panicked".into()))?;
                        self.frames.push(Activation::Host {
                            function,
                            operation,
                        });
                        Ok(Step::Continue)
                    }
                    _ => {
                        // Ordinary synchronous hosts retain their established caller, panic,
                        // fuel and async-Future semantics. They cannot suspend this stack.
                        self.host_observation = ExecutionObservation::start(store.observer());
                        let result = invoke_entered(&function, store, &arguments, caller);
                        self.finish_host_observation(result.as_ref().err());
                        match result {
                            Ok(values) => self.return_values(store, values),
                            Err(trap) => {
                                store.exit_call();
                                Err(trap)
                            }
                        }
                    }
                }
            }
            Activation::Host {
                function,
                mut operation,
            } => {
                self.active_trace = self.capture_config.map(|_| trace_function(&function));
                store.check_interrupt()?;
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(store)))
                        .map_err(|_| Trap::Host("resumable host function panicked".into()))?;
                match result {
                    Poll::Pending => {
                        self.frames.push(Activation::Host {
                            function,
                            operation,
                        });
                        Ok(Step::Pending)
                    }
                    Poll::Ready(Ok(values)) => {
                        check_values(&values, &function.function_type().results, Some(&function))?;
                        self.finish_host_observation(None);
                        self.return_values(store, values)
                    }
                    Poll::Ready(Err(trap)) => {
                        store.exit_call();
                        Err(trap)
                    }
                }
            }
            // Keep the activation local until execution leaves this frame.
            // WasmFrame::step still checks interrupts and fuel for each instruction.
            Activation::Wasm(mut frame) => loop {
                match frame.step(store) {
                    Ok(WasmStep::Continue) => {}
                    Ok(WasmStep::Pending) => {
                        self.frames.push(Activation::Wasm(frame));
                        break Ok(Step::Pending);
                    }
                    Ok(WasmStep::Return(values)) => {
                        if let Err(trap) = check_values(
                            &values,
                            &frame.function.function_type().results,
                            Some(&frame.function),
                        ) {
                            self.frames.push(Activation::Wasm(frame));
                            return Err(trap);
                        }
                        break self.return_values(store, values);
                    }
                    Ok(WasmStep::Call {
                        function,
                        arguments,
                        tail,
                    }) => {
                        if let Err(trap) = check_values(
                            &arguments,
                            &function.function_type().parameters,
                            Some(&function),
                        ) {
                            self.frames.push(Activation::Wasm(frame));
                            return Err(trap);
                        }
                        let caller = Some(frame.instance.clone());
                        if !tail {
                            self.frames.push(Activation::Wasm(frame));
                            store.enter_call()?;
                        }
                        self.frames.push(Activation::Enter {
                            function,
                            arguments,
                            caller,
                        });
                        break Ok(Step::Continue);
                    }
                    Err(trap) => {
                        // Keep the faulting frame's handlers available to exception unwind.
                        self.frames.push(Activation::Wasm(frame));
                        break Err(trap);
                    }
                }
            },
        }
    }

    fn unwind_exception(
        &mut self,
        store: &mut Store,
        exception: ExceptionReference,
    ) -> Result<Step, Trap> {
        while let Some(activation) = self.frames.pop() {
            let Activation::Wasm(mut frame) = activation else {
                return Err(Trap::Host("invalid exception continuation frame".into()));
            };
            while let Some(control) = frame.controls.pop() {
                frame.values.labels.pop();
                frame.values.stack.truncate(control.height);
                if let Some((depth, values)) =
                    match_exception(&control.catches, &exception, &frame.instance)
                {
                    match frame.branch(depth, values)? {
                        WasmStep::Continue => self.frames.push(Activation::Wasm(frame)),
                        WasmStep::Return(values) => {
                            // A catch label may target the function label.
                            return self.return_values(store, values);
                        }
                        WasmStep::Call { .. } | WasmStep::Pending => unreachable!(),
                    }
                    return Ok(Step::Continue);
                }
            }
            store.exit_call();
        }
        Err(Trap::UncaughtException(exception))
    }
}

enum Step {
    Continue,
    Pending,
    Return(Vec<Value>),
}
enum WasmStep {
    Pending,
    Continue,
    Return(Vec<Value>),
    Call {
        function: FunctionHandle,
        arguments: Vec<Value>,
        tail: bool,
    },
}

impl WasmFrame {
    fn branch(&mut self, depth: u32, values: Vec<Value>) -> Result<WasmStep, Trap> {
        for _ in 0..depth {
            self.controls.pop().ok_or_else(type_trap)?;
            self.values.labels.pop();
        }
        let target = self.controls.last_mut().ok_or_else(type_trap)?;
        self.values.stack.truncate(target.height);
        self.values.push_values(&values)?;
        if target.is_loop {
            target.pc = target.start;
        } else {
            self.controls.pop();
            self.values.labels.pop();
            if self.controls.is_empty() {
                return Ok(WasmStep::Return(values));
            }
        }
        Ok(WasmStep::Continue)
    }

    #[allow(clippy::too_many_lines)]
    fn step(&mut self, store: &mut Store) -> Result<WasmStep, Trap> {
        if let Some(wait) = &self.atomic_wait {
            store.check_interrupt()?;
            match wait.poll()? {
                Poll::Pending => return Ok(WasmStep::Pending),
                Poll::Ready(value) => {
                    self.values.push(Value::I32(value))?;
                    self.atomic_wait = None;
                    return Ok(WasmStep::Continue);
                }
            }
        }
        let control = self.controls.last().expect("control frame");
        if control.pc == control.end {
            let control = self.controls.pop().expect("control frame");
            self.values.labels.pop();
            let values = self.values.take_top(control.results)?;
            self.values.stack.truncate(control.height);
            if self.controls.is_empty() {
                return Ok(WasmStep::Return(values));
            }
            self.values.push_values(&values)?;
            return Ok(WasmStep::Continue);
        }
        let pc = control.pc;
        self.last_pc = Some(u32::try_from(pc).map_err(|_| type_trap())?);
        store.consume_fuel()?;
        let bytecode = &self.bytecode;
        let cell = bytecode.code[pc];
        if cell.opcode() == Opcode::Control {
            let metadata = bytecode.control(cell);
            let is_loop = metadata.kind == ControlKind::Loop;
            let range = if metadata.kind == ControlKind::If && self.values.pop_i32()? == 0 {
                metadata.alternate
            } else {
                metadata.primary
            };
            let parameters = usize::try_from(metadata.parameters).map_err(|_| type_trap())?;
            let results = usize::try_from(metadata.results).map_err(|_| type_trap())?;
            let height = self
                .values
                .stack
                .len()
                .checked_sub(parameters)
                .ok_or_else(type_trap)?;
            let control = self.controls.last_mut().expect("control frame");
            control.pc = usize::try_from(metadata.alternate.end).map_err(|_| type_trap())?;
            self.values.labels.push(Label {
                arity: if is_loop { parameters } else { results },
            });
            self.controls.push(Control {
                start: usize::try_from(range.start).map_err(|_| type_trap())?,
                pc: usize::try_from(range.start).map_err(|_| type_trap())?,
                end: usize::try_from(range.end).map_err(|_| type_trap())?,
                height,
                results,
                is_loop,
                catches: metadata.catches.to_vec(),
            });
            return Ok(WasmStep::Continue);
        }
        let instruction = bytecode.instruction(cell);
        if let Instruction::AtomicWait { wide, argument } = instruction {
            self.controls.last_mut().expect("control frame").pc += 1;
            let wait =
                super::start_atomic_wait(*wide, *argument, &self.instance, &mut self.values)?;
            return match wait.poll()? {
                Poll::Ready(value) => {
                    self.values.push(Value::I32(value))?;
                    Ok(WasmStep::Continue)
                }
                Poll::Pending => {
                    self.atomic_wait = Some(wait);
                    Ok(WasmStep::Pending)
                }
            };
        }
        self.controls.last_mut().expect("control frame").pc += 1;
        if let Some(native) = self.native_instructions.get(instruction) {
            let right = self.values.pop()?;
            let left = self.values.pop()?;
            let expected = left.value_type();
            let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                native.call(store, &[left, right])
            }))
            .map_err(|_| Trap::Host("native instruction panicked".into()))??;
            check_values(&results, &[expected], None)?;
            self.values.push_values(&results)?;
            return Ok(WasmStep::Continue);
        }
        let function = match instruction {
            Instruction::Call(index) => Some(
                self.instance
                    .functions
                    .get(usize_index(index.as_u32()))
                    .cloned()
                    .ok_or_else(type_trap)?,
            ),
            Instruction::CallIndirect {
                type_index,
                table_index,
            } => Some(indirect_function(
                *type_index,
                *table_index,
                &self.instance,
                &mut self.values,
            )?),
            Instruction::CallReference(ty) => {
                let Value::FuncRef(Some(function)) = self.values.pop()? else {
                    return Err(Trap::NullReference);
                };
                function_type(&self.instance, *ty)?;
                if !function.is_subtype_of(&self.instance.type_ids[usize_index(ty.as_u32())]) {
                    return Err(Trap::IndirectCallTypeMismatch);
                }
                Some(function)
            }
            _ => None,
        };
        if let Some(function) = function {
            let arguments = self
                .values
                .take_top(function.function_type().parameters.len())?;
            return Ok(WasmStep::Call {
                function,
                arguments,
                tail: false,
            });
        }
        match execute_instruction(instruction, &self.instance, store, &mut self.values)? {
            Flow::Continue => Ok(WasmStep::Continue),
            Flow::Return(values) => Ok(WasmStep::Return(values)),
            Flow::Branch { depth, values } => self.branch(depth, values),
            Flow::TailCall {
                function,
                arguments,
            } => Ok(WasmStep::Call {
                function,
                arguments,
                tail: true,
            }),
        }
    }
}
