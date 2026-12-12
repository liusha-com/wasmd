use crate::async_executor::drive_host_future;
use crate::instance::{
    Caller, FunctionHandle, FunctionKind, HostFuture, InstanceInner, usize_index,
    value_matches_type,
};
use crate::pool::Reservation;
use crate::value::GcObjectKind;
use crate::{ExceptionReference, GcKind, GcReference, Store, Trap, Value};
use std::sync::Arc;
use wasmd_types::{
    AbstractHeapType, BlockType, CatchClause, CompositeType, FieldType, FunctionType, HeapType,
    IndexType, Instruction, MemoryArgument, ReferenceType, Signedness, StorageType, SubType,
    TypeIndex, ValueType,
};

pub(crate) mod continuation;

enum Flow {
    Continue,
    Branch {
        depth: u32,
        values: Vec<Value>,
    },
    Return(Vec<Value>),
    TailCall {
        function: FunctionHandle,
        arguments: Vec<Value>,
    },
}

#[derive(Clone, Copy)]
struct Label {
    arity: usize,
}

pub(crate) struct Frame {
    locals: Vec<Value>,
    stack: Vec<Value>,
    labels: Vec<Label>,
    result_arity: usize,
    max_stack: usize,
    reservation: Option<Arc<Reservation>>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        if let Some(reservation) = &self.reservation {
            reservation.recycle_operand(std::mem::take(&mut self.locals));
            reservation.recycle_operand(std::mem::take(&mut self.stack));
        }
    }
}

pub(crate) fn invoke_function(
    function: &FunctionHandle,
    store: &mut Store,
    arguments: &[Value],
) -> Result<Vec<Value>, Trap> {
    store.publish_backtrace(None);
    let mut call = continuation::CoreContinuation::new(function.clone(), arguments.to_vec())?;
    loop {
        match call.resume(store) {
            std::task::Poll::Ready(result) => return result,
            std::task::Poll::Pending => {
                if let Err(trap) = call.block_on_atomic_wait(store) {
                    return Err(call.abort_with_trap(store, trap));
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn invoke_function_ast(
    function: &FunctionHandle,
    store: &mut Store,
    arguments: &[Value],
) -> Result<Vec<Value>, Trap> {
    invoke_function_with_caller(function, store, arguments, None)
}

fn invoke_function_with_caller(
    function: &FunctionHandle,
    store: &mut Store,
    arguments: &[Value],
    caller: Option<Arc<InstanceInner>>,
) -> Result<Vec<Value>, Trap> {
    check_values(arguments, &function.function_type().parameters)?;
    store.enter_call()?;
    let result = invoke_entered(function, store, arguments, caller);
    store.exit_call();
    result
}

#[allow(clippy::too_many_lines)]
fn invoke_entered(
    function: &FunctionHandle,
    store: &mut Store,
    arguments: &[Value],
    mut caller_instance: Option<Arc<InstanceInner>>,
) -> Result<Vec<Value>, Trap> {
    let mut current = function.clone();
    let mut arguments = arguments.to_vec();
    loop {
        store.consume_fuel()?;
        match current.kind() {
            FunctionKind::Host(callback) => {
                let results =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(&arguments)))
                        .map_err(|_| Trap::Host("host function panicked".into()))??;
                check_values(&results, &current.function_type().results)?;
                return Ok(results);
            }
            FunctionKind::HostWithCaller(callback) => {
                let caller = Caller::from_instance(caller_instance.clone());
                let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(&caller, &arguments)
                }))
                .map_err(|_| Trap::Host("host function panicked".into()))??;
                check_values(&results, &current.function_type().results)?;
                return Ok(results);
            }
            FunctionKind::HostWithStore(callback) => {
                let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(store, &arguments)
                }))
                .map_err(|_| Trap::Host("store-aware host function panicked".into()))??;
                check_values(&results, &current.function_type().results)?;
                return Ok(results);
            }
            FunctionKind::HostResumable(callback) => {
                let mut operation = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(arguments.clone())
                }))
                .map_err(|_| Trap::Host("resumable host factory panicked".into()))?;
                loop {
                    store.check_interrupt()?;
                    let result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(store)))
                            .map_err(|_| Trap::Host("resumable host function panicked".into()))?;
                    if let std::task::Poll::Ready(results) = result {
                        let results = results?;
                        check_values(&results, &current.function_type().results)?;
                        return Ok(results);
                    }
                    std::thread::yield_now();
                }
            }
            FunctionKind::HostAsync(callback) => {
                return invoke_async_host(
                    store,
                    &current.function_type().results,
                    || callback(arguments.clone()),
                    "async host function panicked",
                );
            }
            FunctionKind::HostAsyncWithCaller(callback) => {
                let caller = Caller::from_instance(caller_instance.clone());
                return invoke_async_host(
                    store,
                    &current.function_type().results,
                    || callback(caller, arguments.clone()),
                    "async caller host function panicked",
                );
            }
            FunctionKind::Defined {
                instance,
                reference_function,
                ..
            } => {
                let body = reference_function.as_ref().ok_or_else(|| {
                    Trap::Host("AST reference interpreter is unavailable in production".into())
                })?;
                let instance = instance
                    .upgrade()
                    .ok_or_else(|| Trap::Host("function instance was dropped".into()))?;
                caller_instance = Some(instance.clone());
                let mut locals = std::mem::take(&mut arguments);
                let local_count = body.locals.iter().try_fold(0_usize, |count, declaration| {
                    usize::try_from(declaration.count)
                        .ok()
                        .and_then(|additional| count.checked_add(additional))
                });
                let Some(local_count) = local_count else {
                    return Err(Trap::ValueStackExhausted);
                };
                if locals.len().saturating_add(local_count) > store.config().max_value_stack {
                    return Err(Trap::ValueStackExhausted);
                }
                locals
                    .try_reserve_exact(local_count)
                    .map_err(|_| Trap::ValueStackExhausted)?;
                for declaration in &body.locals {
                    let value = Value::default_for(declaration.value_type)
                        .ok_or_else(|| Trap::Host("unsupported local type".into()))?;
                    for _ in 0..declaration.count {
                        locals.push(value.clone());
                    }
                }
                let result_arity = current.function_type().results.len();
                let reservation = current.reservation();
                if let Some(recycled) = reservation
                    .as_ref()
                    .and_then(|reservation| reservation.take_operand(locals.len()))
                {
                    let values = std::mem::replace(&mut locals, recycled);
                    locals.extend(values);
                }
                let mut labels = Vec::with_capacity(4);
                labels.push(Label {
                    arity: result_arity,
                });
                let mut frame = Frame {
                    locals,
                    stack: reservation
                        .as_ref()
                        .and_then(|reservation| {
                            reservation.take_operand(16.min(store.config().max_value_stack))
                        })
                        .unwrap_or_else(|| {
                            Vec::with_capacity(16.min(store.config().max_value_stack))
                        }),
                    labels,
                    result_arity,
                    max_stack: store.config().max_value_stack,
                    reservation,
                };
                let flow = execute_sequence(&body.body, &instance, store, &mut frame)?;
                let results = match flow {
                    Flow::Continue => frame.take_top(result_arity)?,
                    Flow::Branch { depth: 0, values } | Flow::Return(values) => values,
                    Flow::Branch { .. } => {
                        return Err(Trap::Host("branch escaped function".into()));
                    }
                    Flow::TailCall {
                        function,
                        arguments: tail_arguments,
                    } => {
                        current = function;
                        arguments = tail_arguments;
                        continue;
                    }
                };
                check_values(&results, &current.function_type().results)?;
                return Ok(results);
            }
        }
    }
}

fn invoke_async_host(
    store: &mut Store,
    expected_results: &[wasmd_types::ValueType],
    create_future: impl FnOnce() -> HostFuture,
    panic_message: &'static str,
) -> Result<Vec<Value>, Trap> {
    if !store.async_execution_enabled() {
        return Err(Trap::AsyncRequired);
    }
    let mut future = std::panic::catch_unwind(std::panic::AssertUnwindSafe(create_future))
        .map_err(|_| Trap::Host(panic_message.into()))?;
    let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        drive_host_future(store, future.as_mut())
    }))
    .map_err(|_| Trap::Host(panic_message.into()))??;
    check_values(&results, expected_results)?;
    Ok(results)
}

fn execute_sequence(
    instructions: &[Instruction],
    instance: &Arc<InstanceInner>,
    store: &mut Store,
    frame: &mut Frame,
) -> Result<Flow, Trap> {
    for instruction in instructions {
        store.consume_fuel()?;
        let flow = execute_instruction(instruction, instance, store, frame)?;
        if !matches!(flow, Flow::Continue) {
            return Ok(flow);
        }
    }
    Ok(Flow::Continue)
}

#[allow(clippy::too_many_lines)]
fn execute_instruction(
    instruction: &Instruction,
    instance: &Arc<InstanceInner>,
    store: &mut Store,
    frame: &mut Frame,
) -> Result<Flow, Trap> {
    match instruction {
        Instruction::Simple(opcode) => execute_simple(opcode.byte(), frame),
        Instruction::Block(block_type, body) => {
            execute_block(*block_type, body, false, instance, store, frame)
        }
        Instruction::Loop(block_type, body) => {
            execute_block(*block_type, body, true, instance, store, frame)
        }
        Instruction::If {
            block_type,
            then_instructions,
            else_instructions,
        } => {
            let condition = frame.pop_i32()?;
            let selected = if condition == 0 {
                else_instructions
            } else {
                then_instructions
            };
            execute_block(*block_type, selected, false, instance, store, frame)
        }
        Instruction::Branch(label) => frame.branch(label.as_u32()),
        Instruction::BranchIf(label) => {
            let condition = frame.pop_i32()?;
            if condition == 0 {
                Ok(Flow::Continue)
            } else {
                frame.branch(label.as_u32())
            }
        }
        Instruction::BranchTable { targets, default } => {
            let selector = frame.pop_i32()?;
            let target = targets
                .get(usize_index(selector))
                .copied()
                .unwrap_or(*default);
            frame.branch(target.as_u32())
        }
        Instruction::Call(index) => {
            let function = instance
                .functions
                .get(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated function index missing".into()))?;
            call(function, instance, store, frame)?;
            Ok(Flow::Continue)
        }
        Instruction::CallReference(type_index) => {
            let Value::FuncRef(Some(function)) = frame.pop()? else {
                return Err(Trap::NullReference);
            };
            function_type(instance, *type_index)?;
            if !function.is_subtype_of(&instance.type_ids[usize_index(type_index.as_u32())]) {
                return Err(Trap::IndirectCallTypeMismatch);
            }
            call(&function, instance, store, frame)?;
            Ok(Flow::Continue)
        }
        Instruction::CallIndirect {
            type_index,
            table_index,
        } => {
            let function = indirect_function(*type_index, *table_index, instance, frame)?;
            call(&function, instance, store, frame)?;
            Ok(Flow::Continue)
        }
        Instruction::ReturnCall(index) => {
            let function = instance
                .functions
                .get(usize_index(index.as_u32()))
                .cloned()
                .ok_or_else(|| Trap::Host("validated function index missing".into()))?;
            let arguments = frame.take_top(function.function_type().parameters.len())?;
            Ok(Flow::TailCall {
                function,
                arguments,
            })
        }
        Instruction::ReturnCallIndirect {
            type_index,
            table_index,
        } => {
            let function = indirect_function(*type_index, *table_index, instance, frame)?;
            let arguments = frame.take_top(function.function_type().parameters.len())?;
            Ok(Flow::TailCall {
                function,
                arguments,
            })
        }
        Instruction::ReturnCallReference(type_index) => {
            let Value::FuncRef(Some(function)) = frame.pop()? else {
                return Err(Trap::UndefinedElement);
            };
            instance
                .types
                .get(usize_index(type_index.as_u32()))
                .and_then(SubType::as_function)
                .ok_or(Trap::IndirectCallTypeMismatch)?;
            if !function.is_subtype_of(&instance.type_ids[usize_index(type_index.as_u32())]) {
                return Err(Trap::IndirectCallTypeMismatch);
            }
            let arguments = frame.take_top(function.function_type().parameters.len())?;
            Ok(Flow::TailCall {
                function,
                arguments,
            })
        }
        Instruction::Throw(index) => {
            let tag = instance
                .tags
                .get(usize_index(index.as_u32()))
                .cloned()
                .ok_or_else(|| Trap::Host("validated tag index missing".into()))?;
            let payload = frame.take_top(tag.tag_type().parameters.len())?;
            Err(Trap::UncaughtException(ExceptionReference { tag, payload }))
        }
        Instruction::ThrowReference => {
            let Value::ExnRef(Some(exception)) = frame.pop()? else {
                return Err(Trap::Host("null exception reference".into()));
            };
            Err(Trap::UncaughtException(exception))
        }
        Instruction::TryTable {
            block_type,
            catches,
            body,
        } => execute_try_table(*block_type, catches, body, instance, store, frame),
        Instruction::LocalGet(index) => {
            let value = frame
                .locals
                .get(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated local index missing".into()))?
                .clone();
            frame.push(value)?;
            Ok(Flow::Continue)
        }
        Instruction::LocalSet(index) => {
            let value = frame.pop()?;
            let local = frame
                .locals
                .get_mut(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated local index missing".into()))?;
            *local = value;
            Ok(Flow::Continue)
        }
        Instruction::LocalTee(index) => {
            let value = frame.pop()?;
            let local = frame
                .locals
                .get_mut(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated local index missing".into()))?;
            *local = value.clone();
            frame.push(value)?;
            Ok(Flow::Continue)
        }
        Instruction::TypedSelect(_) => {
            let condition = frame.pop_i32()?;
            let right = frame.pop()?;
            let left = frame.pop()?;
            frame.push(if condition == 0 { right } else { left })?;
            Ok(Flow::Continue)
        }
        Instruction::GlobalGet(index) => {
            let value = instance
                .globals
                .get(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated global index missing".into()))?
                .get()?;
            frame.push(value)?;
            Ok(Flow::Continue)
        }
        Instruction::GlobalSet(index) => {
            let value = frame.pop()?;
            instance
                .globals
                .get(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated global index missing".into()))?
                .set(value)?;
            Ok(Flow::Continue)
        }
        Instruction::TableGet(index) => {
            let table = instance
                .tables
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let element = pop_address(frame, table.index_type()?)?;
            let value = table.get(element)?;
            frame.push(value)?;
            Ok(Flow::Continue)
        }
        Instruction::TableSet(index) => {
            let value = frame.pop()?;
            let table = instance
                .tables
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let element = pop_address(frame, table.index_type()?)?;
            table.set(element, value)?;
            Ok(Flow::Continue)
        }
        Instruction::MemoryAccess { opcode, argument } => {
            execute_memory(*opcode, *argument, instance, frame)?;
            Ok(Flow::Continue)
        }
        Instruction::AtomicMemory { opcode, argument } => {
            execute_atomic_memory(*opcode, *argument, instance, frame)?;
            Ok(Flow::Continue)
        }
        Instruction::AtomicFence => {
            crate::instance::atomics::fence()?;
            Ok(Flow::Continue)
        }
        Instruction::AtomicWait { wide, argument } => {
            let wait = start_atomic_wait(*wide, *argument, instance, frame)?;
            wait.block(store)?;
            let std::task::Poll::Ready(value) = wait.poll()? else {
                unreachable!()
            };
            frame.push(Value::I32(value))?;
            Ok(Flow::Continue)
        }
        Instruction::AtomicNotify(argument) => {
            let memory = instance
                .memories
                .get(usize_index(argument.memory.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            let count = frame.pop_i32()?;
            let base = pop_address(frame, memory.index_type()?)?;
            frame.push(Value::I32(memory.atomic_notify(
                base,
                argument.offset,
                count,
            )?))?;
            Ok(Flow::Continue)
        }
        Instruction::MemorySize(index) => {
            let memory = instance
                .memories
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            push_address(frame, memory.index_type()?, memory.size()?)?;
            Ok(Flow::Continue)
        }
        Instruction::MemoryGrow(index) => {
            let memory = instance
                .memories
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            let index_type = memory.index_type()?;
            let delta = pop_address(frame, index_type)?;
            let result = memory.grow(delta)?.unwrap_or(u64::MAX);
            push_address(frame, index_type, result)?;
            Ok(Flow::Continue)
        }
        Instruction::MemoryCopy {
            destination,
            source,
        } => {
            let destination = instance
                .memories
                .get(usize_index(destination.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            let source = instance
                .memories
                .get(usize_index(source.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            let destination_type = destination.index_type()?;
            let source_type = source.index_type()?;
            let length_type = if destination_type == IndexType::I64 && source_type == IndexType::I64
            {
                IndexType::I64
            } else {
                IndexType::I32
            };
            let length = pop_address(frame, length_type)?;
            let source_offset = pop_address(frame, source_type)?;
            let destination_offset = pop_address(frame, destination_type)?;
            destination.copy_from(destination_offset, source, source_offset, length)?;
            Ok(Flow::Continue)
        }
        Instruction::MemoryFill(index) => {
            let memory = instance
                .memories
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            let index_type = memory.index_type()?;
            let length = pop_address(frame, index_type)?;
            let value = frame.pop_i32()?.to_le_bytes()[0];
            let destination = pop_address(frame, index_type)?;
            memory.fill(destination, value, length)?;
            Ok(Flow::Continue)
        }
        Instruction::MemoryInit { data, memory } => {
            let length = frame.pop_i32()?;
            let source = frame.pop_i32()?;
            let memory_handle = instance
                .memories
                .get(usize_index(memory.as_u32()))
                .ok_or(Trap::MemoryOutOfBounds)?;
            let destination = pop_address(frame, memory_handle.index_type()?)?;
            let bytes = {
                let segments = instance
                    .data
                    .lock()
                    .map_err(|_| Trap::Host("data segment lock poisoned".into()))?;
                let segment: &[u8] = segments
                    .get(usize_index(data.as_u32()))
                    .and_then(Option::as_ref)
                    .map_or(&[], Vec::as_slice);
                let range =
                    checked_range(source, length, segment.len()).ok_or(Trap::MemoryOutOfBounds)?;
                segment[range].to_vec()
            };
            memory_handle.write(
                usize::try_from(destination).map_err(|_| Trap::MemoryOutOfBounds)?,
                &bytes,
            )?;
            Ok(Flow::Continue)
        }
        Instruction::DataDrop(index) => {
            let mut segments = instance
                .data
                .lock()
                .map_err(|_| Trap::Host("data segment lock poisoned".into()))?;
            *segments
                .get_mut(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated data index missing".into()))? = None;
            Ok(Flow::Continue)
        }
        Instruction::TableCopy {
            destination,
            source,
        } => {
            let destination = instance
                .tables
                .get(usize_index(destination.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let source = instance
                .tables
                .get(usize_index(source.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let destination_type = destination.index_type()?;
            let source_type = source.index_type()?;
            let length_type = if destination_type == IndexType::I64 && source_type == IndexType::I64
            {
                IndexType::I64
            } else {
                IndexType::I32
            };
            let length = pop_address(frame, length_type)?;
            let source_offset = pop_address(frame, source_type)?;
            let destination_offset = pop_address(frame, destination_type)?;
            destination.copy_from(destination_offset, source, source_offset, length)?;
            Ok(Flow::Continue)
        }
        Instruction::TableFill(index) => {
            let table = instance
                .tables
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let index_type = table.index_type()?;
            let length = pop_address(frame, index_type)?;
            let value = frame.pop()?;
            let destination = pop_address(frame, index_type)?;
            table.fill(destination, value, length)?;
            Ok(Flow::Continue)
        }
        Instruction::TableGrow(index) => {
            let table = instance
                .tables
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let index_type = table.index_type()?;
            let delta = pop_address(frame, index_type)?;
            let value = frame.pop()?;
            let result = table.grow(delta, value)?.unwrap_or(u64::MAX);
            push_address(frame, index_type, result)?;
            Ok(Flow::Continue)
        }
        Instruction::TableSize(index) => {
            let table = instance
                .tables
                .get(usize_index(index.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            push_address(frame, table.index_type()?, table.size()?)?;
            Ok(Flow::Continue)
        }
        Instruction::TableInit { element, table } => {
            let table = instance
                .tables
                .get(usize_index(table.as_u32()))
                .ok_or(Trap::TableOutOfBounds)?;
            let index_type = table.index_type()?;
            let length = u64::from(frame.pop_i32()?);
            let source = u64::from(frame.pop_i32()?);
            let destination = pop_address(frame, index_type)?;
            let values = {
                let segments = instance
                    .elements
                    .lock()
                    .map_err(|_| Trap::Host("element segment lock poisoned".into()))?;
                let segment: &[Value] = segments
                    .get(usize_index(element.as_u32()))
                    .and_then(Option::as_ref)
                    .map_or(&[], Vec::as_slice);
                let range = checked_range_u64(source, length, segment.len())
                    .ok_or(Trap::TableOutOfBounds)?;
                segment[range].to_vec()
            };
            let end = destination
                .checked_add(length)
                .ok_or(Trap::TableOutOfBounds)?;
            if end > table.size()? {
                return Err(Trap::TableOutOfBounds);
            }
            for (offset, value) in values.into_iter().enumerate() {
                table.set(
                    destination
                        .checked_add(u64::try_from(offset).map_err(|_| Trap::TableOutOfBounds)?)
                        .ok_or(Trap::TableOutOfBounds)?,
                    value,
                )?;
            }
            Ok(Flow::Continue)
        }
        Instruction::ElementDrop(index) => {
            let mut segments = instance
                .elements
                .lock()
                .map_err(|_| Trap::Host("element segment lock poisoned".into()))?;
            *segments
                .get_mut(usize_index(index.as_u32()))
                .ok_or_else(|| Trap::Host("validated element index missing".into()))? = None;
            Ok(Flow::Continue)
        }
        Instruction::TruncateSaturating(opcode) => {
            execute_saturating_conversion(*opcode, frame)?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceNull(HeapType::Abstract(AbstractHeapType::Func)) => {
            frame.push(Value::FuncRef(None))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceNull(HeapType::Abstract(AbstractHeapType::Extern)) => {
            frame.push(Value::ExternRef(None))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceNull(HeapType::Abstract(AbstractHeapType::Exn)) => {
            frame.push(Value::ExnRef(None))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceNull(_) => {
            frame.push(Value::GcRef(None))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceIsNull => {
            let value = frame.pop()?;
            frame.push(Value::I32(u32::from(value.is_null_reference())))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceFunction(index) => {
            let function = instance
                .functions
                .get(usize_index(index.as_u32()))
                .cloned()
                .ok_or(Trap::UndefinedElement)?;
            frame.push(Value::FuncRef(Some(function)))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceEqual => {
            let right = frame.pop()?;
            let left = frame.pop()?;
            frame.push(Value::I32(u32::from(reference_equal(&left, &right))))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceAsNonNull => {
            let value = frame.pop()?;
            if value.is_null_reference() {
                return Err(Trap::NullReference);
            }
            frame.push(value)?;
            Ok(Flow::Continue)
        }
        Instruction::BranchOnNull(label) => {
            let value = frame.pop()?;
            if value.is_null_reference() {
                frame.branch(label.as_u32())
            } else {
                frame.push(value)?;
                Ok(Flow::Continue)
            }
        }
        Instruction::BranchOnNonNull(label) => {
            let value = frame.pop()?;
            if value.is_null_reference() {
                Ok(Flow::Continue)
            } else {
                frame.push(value)?;
                frame.branch(label.as_u32())
            }
        }
        Instruction::ReferenceTest(target) => {
            let value = frame.pop()?;
            frame.push(Value::I32(u32::from(reference_matches(
                &value, *target, instance,
            ))))?;
            Ok(Flow::Continue)
        }
        Instruction::ReferenceCast(target) => {
            let value = frame.pop()?;
            if !reference_matches(&value, *target, instance) {
                return Err(Trap::CastFailure);
            }
            frame.push(value)?;
            Ok(Flow::Continue)
        }
        Instruction::BranchOnCast {
            label,
            target,
            on_failure,
            ..
        } => {
            let value = frame.pop()?;
            let matched = reference_matches(&value, *target, instance);
            frame.push(value)?;
            if matched == *on_failure {
                Ok(Flow::Continue)
            } else {
                frame.branch(label.as_u32())
            }
        }
        Instruction::StructNew(type_index) => {
            let fields = struct_fields(instance, *type_index)?;
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Struct,
                fields.len(),
                |values| {
                    let start = frame
                        .stack
                        .len()
                        .checked_sub(fields.len())
                        .ok_or_else(type_trap)?;
                    values.extend(
                        frame
                            .stack
                            .drain(start..)
                            .zip(fields)
                            .map(|(value, field)| pack_value(value, field.storage_type)),
                    );
                    Ok(())
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::StructNewDefault(type_index) => {
            let fields = struct_fields(instance, *type_index)?;
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Struct,
                fields.len(),
                |values| {
                    for field in fields {
                        values.push(default_storage(field.storage_type)?);
                    }
                    Ok(())
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::StructGet {
            type_index,
            field_index,
            signedness,
        } => {
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Struct(values) = &*kind else {
                return Err(Trap::CastFailure);
            };
            let value = values
                .get(usize_index(*field_index))
                .cloned()
                .ok_or(Trap::ArrayOutOfBounds)?;
            frame.push(unpack_value(value, *signedness))?;
            Ok(Flow::Continue)
        }
        Instruction::StructSet {
            type_index,
            field_index,
        } => {
            let value = frame.pop()?;
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let field = struct_fields(instance, *type_index)?
                .get(usize_index(*field_index))
                .ok_or(Trap::ArrayOutOfBounds)?;
            let mut kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Struct(values) = &mut *kind else {
                return Err(Trap::CastFailure);
            };
            values[usize_index(*field_index)] = pack_value(value, field.storage_type);
            Ok(Flow::Continue)
        }
        Instruction::ArrayNew(type_index) => {
            let length = usize_index(frame.pop_i32()?);
            let value = frame.pop()?;
            let field = array_field(instance, *type_index)?;
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Array,
                length,
                |values| {
                    values.resize(length, pack_value(value, field.storage_type));
                    Ok(())
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::ArrayNewDefault(type_index) => {
            let length = usize_index(frame.pop_i32()?);
            let value = default_storage(array_field(instance, *type_index)?.storage_type)?;
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Array,
                length,
                |values| {
                    values.resize(length, value);
                    Ok(())
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::ArrayNewFixed { type_index, length } => {
            let field = array_field(instance, *type_index)?;
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Array,
                usize_index(*length),
                |values| {
                    let start = frame
                        .stack
                        .len()
                        .checked_sub(usize_index(*length))
                        .ok_or_else(type_trap)?;
                    values.extend(
                        frame
                            .stack
                            .drain(start..)
                            .map(|value| pack_value(value, field.storage_type)),
                    );
                    Ok(())
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::ArrayGet {
            type_index,
            signedness,
        } => {
            let index = usize_index(frame.pop_i32()?);
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &*kind else {
                return Err(Trap::CastFailure);
            };
            frame.push(unpack_value(
                values.get(index).cloned().ok_or(Trap::ArrayOutOfBounds)?,
                *signedness,
            ))?;
            Ok(Flow::Continue)
        }
        Instruction::ArraySet(type_index) => {
            let value = frame.pop()?;
            let index = usize_index(frame.pop_i32()?);
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let field = array_field(instance, *type_index)?;
            let mut kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &mut *kind else {
                return Err(Trap::CastFailure);
            };
            let slot = values.get_mut(index).ok_or(Trap::ArrayOutOfBounds)?;
            *slot = pack_value(value, field.storage_type);
            Ok(Flow::Continue)
        }
        Instruction::ArrayLength => {
            let reference = pop_gc(frame)?;
            let kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &*kind else {
                return Err(Trap::CastFailure);
            };
            frame.push(Value::I32(u32::try_from(values.len()).unwrap_or(u32::MAX)))?;
            Ok(Flow::Continue)
        }
        Instruction::ArrayFill(type_index) => {
            let length = usize_index(frame.pop_i32()?);
            let value = frame.pop()?;
            let start = usize_index(frame.pop_i32()?);
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let field = array_field(instance, *type_index)?;
            let mut kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &mut *kind else {
                return Err(Trap::CastFailure);
            };
            let range = checked_gc_range(start, length, values.len())?;
            values[range].fill(pack_value(value, field.storage_type));
            Ok(Flow::Continue)
        }
        Instruction::ArrayCopy {
            destination,
            source,
        } => execute_array_copy(*destination, *source, instance, frame),
        Instruction::ArrayNewData { type_index, data } => {
            let length = usize_index(frame.pop_i32()?);
            let offset = usize_index(frame.pop_i32()?);
            let field = array_field(instance, *type_index)?;
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Array,
                length,
                |values| {
                    array_values_from_data(
                        instance,
                        data.as_u32(),
                        offset,
                        length,
                        field.storage_type,
                        values,
                    )
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::ArrayNewElement {
            type_index,
            element,
        } => {
            let length = usize_index(frame.pop_i32()?);
            let offset = usize_index(frame.pop_i32()?);
            let reference = store.allocate_gc(
                *type_index,
                gc_supertypes(instance, *type_index),
                GcKind::Array,
                length,
                |values| {
                    array_values_from_element(instance, element.as_u32(), offset, length, values)
                },
            )?;
            frame.push(Value::GcRef(Some(reference)))?;
            Ok(Flow::Continue)
        }
        Instruction::ArrayInitData { type_index, data } => {
            let length = usize_index(frame.pop_i32()?);
            let source = usize_index(frame.pop_i32()?);
            let destination = usize_index(frame.pop_i32()?);
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let field = array_field(instance, *type_index)?;
            let mut copied = Vec::new();
            array_values_from_data(
                instance,
                data.as_u32(),
                source,
                length,
                field.storage_type,
                &mut copied,
            )?;
            let mut kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &mut *kind else {
                return Err(Trap::CastFailure);
            };
            let range = checked_gc_range(destination, length, values.len())?;
            values[range].clone_from_slice(&copied);
            Ok(Flow::Continue)
        }
        Instruction::ArrayInitElement {
            type_index,
            element,
        } => {
            let length = usize_index(frame.pop_i32()?);
            let source = usize_index(frame.pop_i32()?);
            let destination = usize_index(frame.pop_i32()?);
            let reference = pop_gc(frame)?;
            ensure_gc_type(&reference, *type_index, instance)?;
            let mut copied = Vec::new();
            array_values_from_element(instance, element.as_u32(), source, length, &mut copied)?;
            let mut kind = reference
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &mut *kind else {
                return Err(Trap::CastFailure);
            };
            let range = checked_gc_range(destination, length, values.len())?;
            values[range].clone_from_slice(&copied);
            Ok(Flow::Continue)
        }
        Instruction::ReferenceI31 => {
            let value = frame.pop_i32()? & 0x7fff_ffff;
            frame.push(Value::I31(value))?;
            Ok(Flow::Continue)
        }
        Instruction::I31Get(signedness) => {
            let Value::I31(value) = frame.pop()? else {
                return Err(Trap::NullReference);
            };
            let value = if *signedness == Signedness::Signed && value & 0x4000_0000 != 0 {
                value | 0x8000_0000
            } else {
                value
            };
            frame.push(Value::I32(value))?;
            Ok(Flow::Continue)
        }
        Instruction::AnyConvertExtern => {
            let Value::ExternRef(value) = frame.pop()? else {
                return Err(Trap::CastFailure);
            };
            frame.push(match value {
                Some(reference) => reference
                    .downcast_ref::<Value>()
                    .cloned()
                    .unwrap_or(Value::AnyExternRef(Some(reference))),
                None => Value::GcRef(None),
            })?;
            Ok(Flow::Continue)
        }
        Instruction::ExternConvertAny => {
            let value = match frame.pop()? {
                Value::AnyExternRef(value) => value,
                value if value.is_null_reference() => None,
                value => Some(crate::ExternReference::new(value)),
            };
            frame.push(Value::ExternRef(value))?;
            Ok(Flow::Continue)
        }
        Instruction::I32Constant(value) => {
            frame.push(Value::from_i32(*value))?;
            Ok(Flow::Continue)
        }
        Instruction::I64Constant(value) => {
            frame.push(Value::from_i64(*value))?;
            Ok(Flow::Continue)
        }
        Instruction::F32Constant(value) => {
            frame.push(Value::F32(*value))?;
            Ok(Flow::Continue)
        }
        Instruction::F64Constant(value) => {
            frame.push(Value::F64(*value))?;
            Ok(Flow::Continue)
        }
        Instruction::Vector { opcode, immediate } => {
            crate::simd::execute(*opcode, immediate, instance, frame)?;
            Ok(Flow::Continue)
        }
        _ => Err(Trap::Host("unsupported post-MVP instruction".into())),
    }
}

fn execute_block(
    block_type: BlockType,
    body: &[Instruction],
    is_loop: bool,
    instance: &Arc<InstanceInner>,
    store: &mut Store,
    frame: &mut Frame,
) -> Result<Flow, Trap> {
    let signature = block_signature(block_type, instance)?;
    let result_arity = signature.results.len();
    let parameter_arity = signature.parameters.len();
    let height = frame
        .stack
        .len()
        .checked_sub(parameter_arity)
        .ok_or_else(type_trap)?;
    let label_arity = if is_loop {
        parameter_arity
    } else {
        result_arity
    };
    loop {
        frame.labels.push(Label { arity: label_arity });
        let flow = execute_sequence(body, instance, store, frame)?;
        frame.labels.pop();
        match flow {
            Flow::Continue => {
                let results = frame.take_top(result_arity)?;
                frame.stack.truncate(height);
                frame.push_values(&results)?;
                return Ok(Flow::Continue);
            }
            Flow::Branch { depth: 0, values } if is_loop => {
                frame.stack.truncate(height);
                frame.push_values(&values)?;
            }
            Flow::Branch { depth: 0, values } => {
                frame.stack.truncate(height);
                frame.push_values(&values)?;
                return Ok(Flow::Continue);
            }
            Flow::Branch { depth, values } => {
                frame.stack.truncate(height);
                return Ok(Flow::Branch {
                    depth: depth - 1,
                    values,
                });
            }
            Flow::Return(values) => return Ok(Flow::Return(values)),
            Flow::TailCall {
                function,
                arguments,
            } => {
                return Ok(Flow::TailCall {
                    function,
                    arguments,
                });
            }
        }
    }
}

fn function_type(instance: &InstanceInner, index: TypeIndex) -> Result<&FunctionType, Trap> {
    instance
        .types
        .get(usize_index(index.as_u32()))
        .and_then(SubType::as_function)
        .ok_or_else(|| Trap::Host("validated function type missing".into()))
}

fn struct_fields(instance: &InstanceInner, index: TypeIndex) -> Result<&[FieldType], Trap> {
    match instance
        .types
        .get(usize_index(index.as_u32()))
        .map(|subtype| &subtype.composite_type)
    {
        Some(CompositeType::Struct(fields)) => Ok(fields),
        _ => Err(Trap::Host("validated structure type missing".into())),
    }
}

fn array_field(instance: &InstanceInner, index: TypeIndex) -> Result<FieldType, Trap> {
    match instance
        .types
        .get(usize_index(index.as_u32()))
        .map(|subtype| &subtype.composite_type)
    {
        Some(CompositeType::Array(field)) => Ok(*field),
        _ => Err(Trap::Host("validated array type missing".into())),
    }
}

fn pop_gc(frame: &mut Frame) -> Result<GcReference, Trap> {
    match frame.pop()? {
        Value::GcRef(Some(reference)) => Ok(reference),
        Value::GcRef(None) => Err(Trap::NullReference),
        _ => Err(Trap::CastFailure),
    }
}

fn ensure_gc_type(
    reference: &GcReference,
    expected: TypeIndex,
    instance: &InstanceInner,
) -> Result<(), Trap> {
    if concrete_subtype(instance, reference.type_index(), expected) {
        Ok(())
    } else {
        Err(Trap::CastFailure)
    }
}

fn concrete_subtype(instance: &InstanceInner, actual: TypeIndex, expected: TypeIndex) -> bool {
    if actual == expected
        || instance.type_ids.get(usize_index(actual.as_u32()))
            == instance.type_ids.get(usize_index(expected.as_u32()))
    {
        return true;
    }
    let mut work = vec![actual];
    let mut seen = std::collections::HashSet::new();
    while let Some(index) = work.pop() {
        if instance.type_ids.get(usize_index(index.as_u32()))
            == instance.type_ids.get(usize_index(expected.as_u32()))
        {
            return true;
        }
        if seen.insert(index.as_u32()) {
            if let Some(subtype) = instance.types.get(usize_index(index.as_u32())) {
                work.extend(subtype.supertypes.iter().copied());
            }
        }
    }
    false
}

fn gc_supertypes(instance: &InstanceInner, actual: TypeIndex) -> Vec<TypeIndex> {
    let mut result = Vec::new();
    let mut work = vec![actual];
    let mut seen = std::collections::HashSet::new();
    while let Some(index) = work.pop() {
        if seen.insert(index.as_u32()) {
            if index != actual {
                result.push(index);
            }
            if let Some(subtype) = instance.types.get(usize_index(index.as_u32())) {
                work.extend(subtype.supertypes.iter().copied());
            }
        }
    }
    result
}

fn reference_matches(value: &Value, target: ReferenceType, instance: &InstanceInner) -> bool {
    if value.is_null_reference() {
        return target.is_nullable();
    }
    match target.heap_type() {
        HeapType::Concrete(expected) => match value {
            Value::GcRef(Some(reference)) => {
                concrete_subtype(instance, reference.type_index(), expected)
            }
            Value::FuncRef(Some(function)) => {
                function_type(instance, expected).is_ok()
                    && instance
                        .type_ids
                        .get(usize_index(expected.as_u32()))
                        .is_some_and(|expected| function.is_subtype_of(expected))
            }
            _ => false,
        },
        HeapType::Abstract(target) => match value {
            Value::I31(_) => matches!(
                target,
                AbstractHeapType::I31 | AbstractHeapType::Eq | AbstractHeapType::Any
            ),
            Value::GcRef(Some(reference)) => match instance
                .types
                .get(usize_index(reference.type_index().as_u32()))
                .map(|subtype| &subtype.composite_type)
            {
                Some(CompositeType::Struct(_)) => matches!(
                    target,
                    AbstractHeapType::Struct | AbstractHeapType::Eq | AbstractHeapType::Any
                ),
                Some(CompositeType::Array(_)) => matches!(
                    target,
                    AbstractHeapType::Array | AbstractHeapType::Eq | AbstractHeapType::Any
                ),
                _ => false,
            },
            Value::FuncRef(Some(_)) => target == AbstractHeapType::Func,
            Value::ExternRef(Some(_)) => target == AbstractHeapType::Extern,
            Value::ExnRef(Some(_)) => target == AbstractHeapType::Exn,
            Value::AnyExternRef(Some(_)) => target == AbstractHeapType::Any,
            _ => false,
        },
    }
}

fn reference_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::GcRef(left), Value::GcRef(right)) => left == right,
        (Value::I31(left), Value::I31(right)) => left == right,
        (Value::FuncRef(left), Value::FuncRef(right)) => left == right,
        (Value::ExternRef(left), Value::ExternRef(right))
        | (Value::AnyExternRef(left), Value::AnyExternRef(right)) => left == right,
        (left, right) if left.is_null_reference() && right.is_null_reference() => true,
        _ => false,
    }
}

fn default_storage(storage: StorageType) -> Result<Value, Trap> {
    match storage {
        StorageType::I8 | StorageType::I16 => Ok(Value::I32(0)),
        StorageType::Value(value_type) => Value::default_for(value_type)
            .ok_or_else(|| Trap::Host("non-defaultable GC field".into())),
    }
}

fn pack_value(value: Value, storage: StorageType) -> Value {
    match (value, storage) {
        (Value::I32(value), StorageType::I8) => Value::I32(value & 0xff),
        (Value::I32(value), StorageType::I16) => Value::I32(value & 0xffff),
        (value, _) => value,
    }
}

fn unpack_value(value: Value, signedness: Option<Signedness>) -> Value {
    match (value, signedness) {
        (Value::I32(value), Some(Signedness::Signed)) if value <= 0xff => {
            let signed = i32::from(i8::from_le_bytes([value.to_le_bytes()[0]]));
            Value::I32(u32::from_ne_bytes(signed.to_ne_bytes()))
        }
        (Value::I32(value), Some(Signedness::Signed)) => {
            let bytes = value.to_le_bytes();
            let signed = i32::from(i16::from_le_bytes([bytes[0], bytes[1]]));
            Value::I32(u32::from_ne_bytes(signed.to_ne_bytes()))
        }
        (value, _) => value,
    }
}

fn checked_gc_range(
    start: usize,
    length: usize,
    total: usize,
) -> Result<core::ops::Range<usize>, Trap> {
    let end = start.checked_add(length).ok_or(Trap::ArrayOutOfBounds)?;
    if end <= total {
        Ok(start..end)
    } else {
        Err(Trap::ArrayOutOfBounds)
    }
}

fn execute_array_copy(
    destination_type: TypeIndex,
    source_type: TypeIndex,
    instance: &InstanceInner,
    frame: &mut Frame,
) -> Result<Flow, Trap> {
    let length = usize_index(frame.pop_i32()?);
    let source_start = usize_index(frame.pop_i32()?);
    let source = pop_gc(frame)?;
    let destination_start = usize_index(frame.pop_i32()?);
    let destination = pop_gc(frame)?;
    ensure_gc_type(&source, source_type, instance)?;
    ensure_gc_type(&destination, destination_type, instance)?;
    if source == destination {
        let mut kind = destination
            .0
            .kind
            .lock()
            .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
        let GcObjectKind::Array(values) = &mut *kind else {
            return Err(Trap::CastFailure);
        };
        let source_range = checked_gc_range(source_start, length, values.len())?;
        let destination_range = checked_gc_range(destination_start, length, values.len())?;
        let copied = values[source_range].to_vec();
        values[destination_range].clone_from_slice(&copied);
    } else {
        let copied = {
            let kind = source
                .0
                .kind
                .lock()
                .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
            let GcObjectKind::Array(values) = &*kind else {
                return Err(Trap::CastFailure);
            };
            values[checked_gc_range(source_start, length, values.len())?].to_vec()
        };
        let mut kind = destination
            .0
            .kind
            .lock()
            .map_err(|_| Trap::Host("GC object lock poisoned".into()))?;
        let GcObjectKind::Array(values) = &mut *kind else {
            return Err(Trap::CastFailure);
        };
        let range = checked_gc_range(destination_start, length, values.len())?;
        values[range].clone_from_slice(&copied);
    }
    Ok(Flow::Continue)
}

fn array_values_from_data(
    instance: &InstanceInner,
    data_index: u32,
    offset: usize,
    length: usize,
    storage: StorageType,
    output: &mut Vec<Value>,
) -> Result<(), Trap> {
    let segments = instance
        .data
        .lock()
        .map_err(|_| Trap::Host("data segment lock poisoned".into()))?;
    let bytes = segments
        .get(usize_index(data_index))
        .and_then(Option::as_ref)
        .map_or(&[][..], Vec::as_slice);
    let width = match storage {
        StorageType::I8 => 1,
        StorageType::I16 => 2,
        StorageType::Value(ValueType::Number(
            wasmd_types::NumberType::I32 | wasmd_types::NumberType::F32,
        )) => 4,
        StorageType::Value(ValueType::Number(
            wasmd_types::NumberType::I64 | wasmd_types::NumberType::F64,
        )) => 8,
        StorageType::Value(_) => {
            return Err(Trap::Host("array.new_data requires numeric storage".into()));
        }
    };
    let byte_length = length.checked_mul(width).ok_or(Trap::MemoryOutOfBounds)?;
    let range =
        checked_gc_range(offset, byte_length, bytes.len()).map_err(|_| Trap::MemoryOutOfBounds)?;
    output
        .try_reserve_exact(length)
        .map_err(|_| Trap::GcAllocationFailed)?;
    for chunk in bytes[range].chunks_exact(width) {
        output.push(match storage {
            StorageType::I8 => Value::I32(u32::from(chunk[0])),
            StorageType::I16 => Value::I32(u32::from(u16::from_le_bytes([chunk[0], chunk[1]]))),
            StorageType::Value(ValueType::Number(wasmd_types::NumberType::I32)) => Value::I32(
                u32::from_le_bytes(chunk.try_into().map_err(|_| Trap::MemoryOutOfBounds)?),
            ),
            StorageType::Value(ValueType::Number(wasmd_types::NumberType::F32)) => Value::F32(
                u32::from_le_bytes(chunk.try_into().map_err(|_| Trap::MemoryOutOfBounds)?),
            ),
            StorageType::Value(ValueType::Number(wasmd_types::NumberType::I64)) => Value::I64(
                u64::from_le_bytes(chunk.try_into().map_err(|_| Trap::MemoryOutOfBounds)?),
            ),
            StorageType::Value(ValueType::Number(wasmd_types::NumberType::F64)) => Value::F64(
                u64::from_le_bytes(chunk.try_into().map_err(|_| Trap::MemoryOutOfBounds)?),
            ),
            StorageType::Value(_) => {
                return Err(Trap::Host("array.new_data requires numeric storage".into()));
            }
        });
    }
    Ok(())
}

fn array_values_from_element(
    instance: &InstanceInner,
    element_index: u32,
    offset: usize,
    length: usize,
    output: &mut Vec<Value>,
) -> Result<(), Trap> {
    let segments = instance
        .elements
        .lock()
        .map_err(|_| Trap::Host("element segment lock poisoned".into()))?;
    let values = segments
        .get(usize_index(element_index))
        .and_then(Option::as_ref)
        .map_or(&[][..], Vec::as_slice);
    let range =
        checked_gc_range(offset, length, values.len()).map_err(|_| Trap::TableOutOfBounds)?;
    output
        .try_reserve_exact(length)
        .map_err(|_| Trap::GcAllocationFailed)?;
    output.extend_from_slice(&values[range]);
    Ok(())
}

fn execute_try_table(
    block_type: BlockType,
    catches: &[CatchClause],
    body: &[Instruction],
    instance: &Arc<InstanceInner>,
    store: &mut Store,
    frame: &mut Frame,
) -> Result<Flow, Trap> {
    let signature = block_signature(block_type, instance)?;
    let result_arity = signature.results.len();
    let height = frame
        .stack
        .len()
        .checked_sub(signature.parameters.len())
        .ok_or_else(type_trap)?;
    frame.labels.push(Label {
        arity: result_arity,
    });
    let execution = execute_sequence(body, instance, store, frame);
    frame.labels.pop();
    match execution {
        Ok(Flow::Continue) => {
            let results = frame.take_top(result_arity)?;
            frame.stack.truncate(height);
            frame.push_values(&results)?;
            Ok(Flow::Continue)
        }
        Ok(Flow::Branch { depth: 0, values }) => {
            frame.stack.truncate(height);
            frame.push_values(&values)?;
            Ok(Flow::Continue)
        }
        Ok(Flow::Branch { depth, values }) => {
            frame.stack.truncate(height);
            Ok(Flow::Branch {
                depth: depth - 1,
                values,
            })
        }
        Ok(flow @ (Flow::Return(_) | Flow::TailCall { .. })) => Ok(flow),
        Err(Trap::UncaughtException(exception)) => {
            frame.stack.truncate(height);
            let Some((depth, values)) = match_exception(catches, &exception, instance) else {
                return Err(Trap::UncaughtException(exception));
            };
            Ok(Flow::Branch { depth, values })
        }
        Err(trap) => Err(trap),
    }
}

fn match_exception(
    catches: &[CatchClause],
    exception: &ExceptionReference,
    instance: &InstanceInner,
) -> Option<(u32, Vec<Value>)> {
    for catch in catches {
        match *catch {
            CatchClause::Catch { tag, label } | CatchClause::CatchRef { tag, label }
                if instance
                    .tags
                    .get(usize_index(tag.as_u32()))
                    .is_some_and(|candidate| candidate == exception.tag()) =>
            {
                let mut values = exception.payload().to_vec();
                if matches!(catch, CatchClause::CatchRef { .. }) {
                    values.push(Value::ExnRef(Some(exception.clone())));
                }
                return Some((label.as_u32(), values));
            }
            CatchClause::CatchAll { label } => return Some((label.as_u32(), Vec::new())),
            CatchClause::CatchAllRef { label } => {
                return Some((label.as_u32(), vec![Value::ExnRef(Some(exception.clone()))]));
            }
            CatchClause::Catch { .. } | CatchClause::CatchRef { .. } => {}
        }
    }
    None
}

fn indirect_function(
    type_index: wasmd_types::TypeIndex,
    table_index: wasmd_types::TableIndex,
    instance: &InstanceInner,
    frame: &mut Frame,
) -> Result<FunctionHandle, Trap> {
    let table = instance
        .tables
        .get(usize_index(table_index.as_u32()))
        .ok_or(Trap::TableOutOfBounds)?;
    let element_index = pop_address(frame, table.index_type()?)?;
    let Value::FuncRef(Some(function)) = table.get(element_index)? else {
        return Err(Trap::UndefinedElement);
    };
    instance
        .types
        .get(usize_index(type_index.as_u32()))
        .and_then(SubType::as_function)
        .ok_or(Trap::IndirectCallTypeMismatch)?;
    if !function.is_subtype_of(&instance.type_ids[usize_index(type_index.as_u32())]) {
        return Err(Trap::IndirectCallTypeMismatch);
    }
    Ok(function)
}

fn call(
    function: &FunctionHandle,
    instance: &Arc<InstanceInner>,
    store: &mut Store,
    frame: &mut Frame,
) -> Result<(), Trap> {
    let arguments = frame.take_top(function.function_type().parameters.len())?;
    let results = invoke_function_with_caller(function, store, &arguments, Some(instance.clone()))?;
    frame.push_values(&results)
}

fn execute_simple(opcode: u8, frame: &mut Frame) -> Result<Flow, Trap> {
    match opcode {
        0x00 => Err(Trap::Unreachable),
        0x01 => Ok(Flow::Continue),
        0x0f => Ok(Flow::Return(frame.take_top(frame.result_arity)?)),
        0x1a => {
            frame.pop()?;
            Ok(Flow::Continue)
        }
        0x1b => {
            let condition = frame.pop_i32()?;
            let right = frame.pop()?;
            let left = frame.pop()?;
            frame.push(if condition == 0 { right } else { left })?;
            Ok(Flow::Continue)
        }
        _ => {
            execute_numeric(opcode, frame)?;
            Ok(Flow::Continue)
        }
    }
}

#[allow(clippy::too_many_lines)]
#[allow(clippy::cast_possible_truncation)]
fn execute_numeric(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    match opcode {
        0x45 => unary_i32(frame, |a| u32::from(a == 0)),
        0x46..=0x4f => compare_i32(opcode, frame),
        0x50 => {
            let a = frame.pop_i64()?;
            frame.push(Value::I32(u32::from(a == 0)))
        }
        0x51..=0x5a => compare_i64(opcode, frame),
        0x5b..=0x60 => compare_f32(opcode, frame),
        0x61..=0x66 => compare_f64(opcode, frame),
        0x67 => unary_i32(frame, u32::leading_zeros),
        0x68 => unary_i32(frame, u32::trailing_zeros),
        0x69 => unary_i32(frame, u32::count_ones),
        0x6a => binary_i32(frame, u32::wrapping_add),
        0x6b => binary_i32(frame, u32::wrapping_sub),
        0x6c => binary_i32(frame, u32::wrapping_mul),
        0x6d => div_i32_s(frame),
        0x6e => div_i32_u(frame),
        0x6f => rem_i32_s(frame),
        0x70 => rem_i32_u(frame),
        0x71 => binary_i32(frame, |a, b| a & b),
        0x72 => binary_i32(frame, |a, b| a | b),
        0x73 => binary_i32(frame, |a, b| a ^ b),
        0x74 => binary_i32(frame, |a, b| a.wrapping_shl(b & 31)),
        0x75 => binary_i32(frame, |a, b| i32_bits(signed_i32(a) >> (b & 31))),
        0x76 => binary_i32(frame, |a, b| a >> (b & 31)),
        0x77 => binary_i32(frame, u32::rotate_left),
        0x78 => binary_i32(frame, u32::rotate_right),
        0x79 => unary_i64(frame, |a| u64::from(a.leading_zeros())),
        0x7a => unary_i64(frame, |a| u64::from(a.trailing_zeros())),
        0x7b => unary_i64(frame, |a| u64::from(a.count_ones())),
        0x7c => binary_i64(frame, u64::wrapping_add),
        0x7d => binary_i64(frame, u64::wrapping_sub),
        0x7e => binary_i64(frame, u64::wrapping_mul),
        0x7f => div_i64_s(frame),
        0x80 => div_i64_u(frame),
        0x81 => rem_i64_s(frame),
        0x82 => rem_i64_u(frame),
        0x83 => binary_i64(frame, |a, b| a & b),
        0x84 => binary_i64(frame, |a, b| a | b),
        0x85 => binary_i64(frame, |a, b| a ^ b),
        0x86 => binary_i64(frame, |a, b| {
            a.wrapping_shl(u32::try_from(b & 63).unwrap_or(0))
        }),
        0x87 => binary_i64(frame, |a, b| i64_bits(signed_i64(a) >> (b & 63))),
        0x88 => binary_i64(frame, |a, b| a >> (b & 63)),
        0x89 => binary_i64(frame, |a, b| {
            a.rotate_left(u32::try_from(b & 63).unwrap_or(0))
        }),
        0x8a => binary_i64(frame, |a, b| {
            a.rotate_right(u32::try_from(b & 63).unwrap_or(0))
        }),
        0x8b..=0x98 => numeric_f32(opcode, frame),
        0x99..=0xa6 => numeric_f64(opcode, frame),
        0xa7 => {
            let value = frame.pop_i64()?;
            frame.push(Value::I32(
                u32::try_from(value & u64::from(u32::MAX)).unwrap_or(0),
            ))
        }
        0xa8 => trunc_f32_to_i32(frame, true),
        0xa9 => trunc_f32_to_i32(frame, false),
        0xaa => trunc_f64_to_i32(frame, true),
        0xab => trunc_f64_to_i32(frame, false),
        0xac => unary_i32_to_i64(frame, |a| i64_bits(i64::from(signed_i32(a)))),
        0xad => unary_i32_to_i64(frame, u64::from),
        0xae => trunc_f32_to_i64(frame, true),
        0xaf => trunc_f32_to_i64(frame, false),
        0xb0 => trunc_f64_to_i64(frame, true),
        0xb1 => trunc_f64_to_i64(frame, false),
        0xb2 => convert_i32_to_f32(frame, true),
        0xb3 => convert_i32_to_f32(frame, false),
        0xb4 => convert_i64_to_f32(frame, true),
        0xb5 => convert_i64_to_f32(frame, false),
        0xb6 => {
            let value = frame.pop_f64()?;
            frame.push(Value::from_f32(value as f32))
        }
        0xb7 => convert_i32_to_f64(frame, true),
        0xb8 => convert_i32_to_f64(frame, false),
        0xb9 => convert_i64_to_f64(frame, true),
        0xba => convert_i64_to_f64(frame, false),
        0xbb => {
            let value = frame.pop_f32()?;
            frame.push(Value::from_f64(f64::from(value)))
        }
        0xbc => {
            let Value::F32(bits) = frame.pop()? else {
                return Err(type_trap());
            };
            frame.push(Value::I32(bits))
        }
        0xbd => {
            let Value::F64(bits) = frame.pop()? else {
                return Err(type_trap());
            };
            frame.push(Value::I64(bits))
        }
        0xbe => {
            let Value::I32(bits) = frame.pop()? else {
                return Err(type_trap());
            };
            frame.push(Value::F32(bits))
        }
        0xbf => {
            let Value::I64(bits) = frame.pop()? else {
                return Err(type_trap());
            };
            frame.push(Value::F64(bits))
        }
        0xc0 => unary_i32(frame, |value| {
            i32_bits(i32::from(i8::from_le_bytes([value.to_le_bytes()[0]])))
        }),
        0xc1 => unary_i32(frame, |value| {
            i32_bits(i32::from(i16::from_le_bytes(
                value.to_le_bytes()[..2].try_into().unwrap_or([0; 2]),
            )))
        }),
        0xc2 => unary_i64(frame, |value| {
            i64_bits(i64::from(i8::from_le_bytes([value.to_le_bytes()[0]])))
        }),
        0xc3 => unary_i64(frame, |value| {
            i64_bits(i64::from(i16::from_le_bytes(
                value.to_le_bytes()[..2].try_into().unwrap_or([0; 2]),
            )))
        }),
        0xc4 => unary_i64(frame, |value| {
            i64_bits(i64::from(i32::from_le_bytes(
                value.to_le_bytes()[..4].try_into().unwrap_or([0; 4]),
            )))
        }),
        _ => Err(Trap::Host(format!(
            "unsupported numeric opcode 0x{opcode:02x}"
        ))),
    }
}

#[allow(clippy::match_same_arms)]
fn execute_memory(
    opcode: u8,
    argument: MemoryArgument,
    instance: &InstanceInner,
    frame: &mut Frame,
) -> Result<(), Trap> {
    let memory = instance
        .memories
        .get(usize_index(argument.memory.as_u32()))
        .ok_or(Trap::MemoryOutOfBounds)?;
    let index_type = memory.index_type()?;
    if opcode >= 0x36 {
        let value = frame.pop()?;
        let address = effective_address(pop_address(frame, index_type)?, argument.offset)?;
        let bytes: Vec<u8> = match (opcode, value) {
            (0x36, Value::I32(value)) => value.to_le_bytes().to_vec(),
            (0x37, Value::I64(value)) => value.to_le_bytes().to_vec(),
            (0x38, Value::F32(value)) => value.to_le_bytes().to_vec(),
            (0x39, Value::F64(value)) => value.to_le_bytes().to_vec(),
            (0x3a, Value::I32(value)) => vec![value.to_le_bytes()[0]],
            (0x3b, Value::I32(value)) => value.to_le_bytes()[..2].to_vec(),
            (0x3c, Value::I64(value)) => vec![value.to_le_bytes()[0]],
            (0x3d, Value::I64(value)) => value.to_le_bytes()[..2].to_vec(),
            (0x3e, Value::I64(value)) => value.to_le_bytes()[..4].to_vec(),
            _ => return Err(type_trap()),
        };
        memory.write(address, &bytes)
    } else {
        let address = effective_address(pop_address(frame, index_type)?, argument.offset)?;
        let (length, signed) = load_shape(opcode);
        let mut bytes = [0_u8; 8];
        memory.read(address, &mut bytes[..length])?;
        let value = match opcode {
            0x28 => Value::I32(u32::from_le_bytes(
                bytes[..4].try_into().map_err(|_| type_trap())?,
            )),
            0x29 => Value::I64(u64::from_le_bytes(bytes)),
            0x2a => Value::F32(u32::from_le_bytes(
                bytes[..4].try_into().map_err(|_| type_trap())?,
            )),
            0x2b => Value::F64(u64::from_le_bytes(bytes)),
            0x2c..=0x2f => Value::I32(extend_to_u32(bytes, length, signed)),
            0x30..=0x35 => Value::I64(extend_to_u64(bytes, length, signed)),
            _ => return Err(type_trap()),
        };
        frame.push(value)
    }
}

fn start_atomic_wait(
    wide: bool,
    argument: MemoryArgument,
    instance: &InstanceInner,
    frame: &mut Frame,
) -> Result<crate::instance::atomics::AtomicWait, Trap> {
    let memory = instance
        .memories
        .get(usize_index(argument.memory.as_u32()))
        .ok_or(Trap::MemoryOutOfBounds)?;
    let timeout = i64::from_le_bytes(frame.pop_i64()?.to_le_bytes());
    let expected = if wide {
        frame.pop_i64()?
    } else {
        u64::from(frame.pop_i32()?)
    };
    let base = pop_address(frame, memory.index_type()?)?;
    memory.atomic_wait(wide, base, argument.offset, expected, timeout)
}

fn execute_atomic_memory(
    opcode: wasmd_types::AtomicOpcode,
    argument: MemoryArgument,
    instance: &InstanceInner,
    frame: &mut Frame,
) -> Result<(), Trap> {
    use wasmd_types::{AtomicOperation, NumberType};
    let memory = instance
        .memories
        .get(usize_index(argument.memory.as_u32()))
        .ok_or(Trap::MemoryOutOfBounds)?;
    let mut pop_integer = || match (opcode.value_type(), frame.pop()?) {
        (ValueType::Number(NumberType::I32), Value::I32(value)) => Ok(u64::from(value)),
        (ValueType::Number(NumberType::I64), Value::I64(value)) => Ok(value),
        _ => Err(type_trap()),
    };
    let value = if opcode.operation() == AtomicOperation::Load {
        0
    } else {
        pop_integer()?
    };
    let expected = if opcode.operation() == AtomicOperation::CompareExchange {
        pop_integer()?
    } else {
        0
    };
    let base = pop_address(frame, memory.index_type()?)?;
    let old = memory.atomic_access(opcode, base, argument.offset, value, expected)?;
    if opcode.operation() != AtomicOperation::Store {
        frame.push(match opcode.value_type() {
            ValueType::Number(NumberType::I32) => {
                Value::I32(u32::try_from(old).map_err(|_| type_trap())?)
            }
            _ => Value::I64(old),
        })?;
    }
    Ok(())
}

#[allow(clippy::match_same_arms)]
fn load_shape(opcode: u8) -> (usize, bool) {
    match opcode {
        0x28 | 0x2a => (4, false),
        0x29 | 0x2b => (8, false),
        0x2c | 0x30 => (1, true),
        0x2d | 0x31 => (1, false),
        0x2e | 0x32 => (2, true),
        0x2f | 0x33 => (2, false),
        0x34 => (4, true),
        0x35 => (4, false),
        _ => (0, false),
    }
}

fn extend_to_u32(bytes: [u8; 8], length: usize, signed: bool) -> u32 {
    let mut value = 0_u32;
    for (index, byte) in bytes[..length].iter().enumerate() {
        value |= u32::from(*byte) << (index * 8);
    }
    if signed && bytes[length - 1] & 0x80 != 0 {
        value |= u32::MAX << (length * 8);
    }
    value
}

fn extend_to_u64(bytes: [u8; 8], length: usize, signed: bool) -> u64 {
    let mut value = 0_u64;
    for (index, byte) in bytes[..length].iter().enumerate() {
        value |= u64::from(*byte) << (index * 8);
    }
    if signed && length < 8 && bytes[length - 1] & 0x80 != 0 {
        value |= u64::MAX << (length * 8);
    }
    value
}

fn effective_address(address: u64, offset: u64) -> Result<usize, Trap> {
    let effective = address.checked_add(offset).ok_or(Trap::MemoryOutOfBounds)?;
    usize::try_from(effective).map_err(|_| Trap::MemoryOutOfBounds)
}

fn pop_address(frame: &mut Frame, index_type: IndexType) -> Result<u64, Trap> {
    match index_type {
        IndexType::I32 => frame.pop_i32().map(u64::from),
        IndexType::I64 => frame.pop_i64(),
    }
}

fn push_address(frame: &mut Frame, index_type: IndexType, value: u64) -> Result<(), Trap> {
    match index_type {
        IndexType::I32 => frame.push(Value::I32(u32::try_from(value).unwrap_or(u32::MAX))),
        IndexType::I64 => frame.push(Value::I64(value)),
    }
}

impl Frame {
    pub(crate) fn push(&mut self, value: Value) -> Result<(), Trap> {
        if self.stack.len() >= self.max_stack {
            return Err(Trap::ValueStackExhausted);
        }
        self.stack.push(value);
        Ok(())
    }

    fn push_values(&mut self, values: &[Value]) -> Result<(), Trap> {
        for value in values {
            self.push(value.clone())?;
        }
        Ok(())
    }

    pub(crate) fn pop(&mut self) -> Result<Value, Trap> {
        self.stack.pop().ok_or_else(type_trap)
    }

    pub(crate) fn pop_i32(&mut self) -> Result<u32, Trap> {
        let Value::I32(value) = self.pop()? else {
            return Err(type_trap());
        };
        Ok(value)
    }

    pub(crate) fn pop_i64(&mut self) -> Result<u64, Trap> {
        let Value::I64(value) = self.pop()? else {
            return Err(type_trap());
        };
        Ok(value)
    }

    pub(crate) fn pop_f32(&mut self) -> Result<f32, Trap> {
        let Value::F32(value) = self.pop()? else {
            return Err(type_trap());
        };
        Ok(f32::from_bits(value))
    }

    pub(crate) fn pop_f64(&mut self) -> Result<f64, Trap> {
        let Value::F64(value) = self.pop()? else {
            return Err(type_trap());
        };
        Ok(f64::from_bits(value))
    }

    fn take_top(&mut self, count: usize) -> Result<Vec<Value>, Trap> {
        let start = self.stack.len().checked_sub(count).ok_or_else(type_trap)?;
        Ok(self.stack.split_off(start))
    }

    fn branch(&mut self, depth: u32) -> Result<Flow, Trap> {
        let depth_index = usize_index(depth);
        let label_index = self
            .labels
            .len()
            .checked_sub(depth_index + 1)
            .ok_or_else(type_trap)?;
        let values = self.take_top(self.labels[label_index].arity)?;
        Ok(Flow::Branch { depth, values })
    }
}

fn block_signature(block_type: BlockType, instance: &InstanceInner) -> Result<FunctionType, Trap> {
    match block_type {
        BlockType::Empty => Ok(FunctionType {
            parameters: Vec::new(),
            results: Vec::new(),
        }),
        BlockType::Value(value_type) => Ok(FunctionType {
            parameters: Vec::new(),
            results: vec![value_type],
        }),
        BlockType::Type(index) => instance
            .types
            .get(usize_index(index.as_u32()))
            .and_then(SubType::as_function)
            .cloned()
            .ok_or_else(|| Trap::Host("validated block type missing".into())),
    }
}

fn check_values(values: &[Value], types: &[ValueType]) -> Result<(), Trap> {
    if values.len() != types.len()
        || values
            .iter()
            .zip(types)
            .any(|(value, value_type)| !value_matches_type(value, *value_type))
    {
        return Err(Trap::Host("function value type mismatch".into()));
    }
    Ok(())
}

fn unary_i32(frame: &mut Frame, operation: impl FnOnce(u32) -> u32) -> Result<(), Trap> {
    let value = frame.pop_i32()?;
    frame.push(Value::I32(operation(value)))
}

fn unary_i64(frame: &mut Frame, operation: impl FnOnce(u64) -> u64) -> Result<(), Trap> {
    let value = frame.pop_i64()?;
    frame.push(Value::I64(operation(value)))
}

fn unary_i32_to_i64(frame: &mut Frame, operation: impl FnOnce(u32) -> u64) -> Result<(), Trap> {
    let value = frame.pop_i32()?;
    frame.push(Value::I64(operation(value)))
}

fn binary_i32(frame: &mut Frame, operation: impl FnOnce(u32, u32) -> u32) -> Result<(), Trap> {
    let right = frame.pop_i32()?;
    let left = frame.pop_i32()?;
    frame.push(Value::I32(operation(left, right)))
}

fn binary_i64(frame: &mut Frame, operation: impl FnOnce(u64, u64) -> u64) -> Result<(), Trap> {
    let right = frame.pop_i64()?;
    let left = frame.pop_i64()?;
    frame.push(Value::I64(operation(left, right)))
}

fn compare_i32(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_i32()?;
    let left = frame.pop_i32()?;
    let result = match opcode {
        0x46 => left == right,
        0x47 => left != right,
        0x48 => signed_i32(left) < signed_i32(right),
        0x49 => left < right,
        0x4a => signed_i32(left) > signed_i32(right),
        0x4b => left > right,
        0x4c => signed_i32(left) <= signed_i32(right),
        0x4d => left <= right,
        0x4e => signed_i32(left) >= signed_i32(right),
        _ => left >= right,
    };
    frame.push(Value::I32(u32::from(result)))
}

fn compare_i64(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_i64()?;
    let left = frame.pop_i64()?;
    let result = match opcode {
        0x51 => left == right,
        0x52 => left != right,
        0x53 => signed_i64(left) < signed_i64(right),
        0x54 => left < right,
        0x55 => signed_i64(left) > signed_i64(right),
        0x56 => left > right,
        0x57 => signed_i64(left) <= signed_i64(right),
        0x58 => left <= right,
        0x59 => signed_i64(left) >= signed_i64(right),
        _ => left >= right,
    };
    frame.push(Value::I32(u32::from(result)))
}

#[allow(clippy::float_cmp)]
fn compare_f32(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_f32()?;
    let left = frame.pop_f32()?;
    let result = match opcode {
        0x5b => left == right,
        0x5c => left != right,
        0x5d => left < right,
        0x5e => left > right,
        0x5f => left <= right,
        _ => left >= right,
    };
    frame.push(Value::I32(u32::from(result)))
}

#[allow(clippy::float_cmp)]
fn compare_f64(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_f64()?;
    let left = frame.pop_f64()?;
    let result = match opcode {
        0x61 => left == right,
        0x62 => left != right,
        0x63 => left < right,
        0x64 => left > right,
        0x65 => left <= right,
        _ => left >= right,
    };
    frame.push(Value::I32(u32::from(result)))
}

fn div_i32_s(frame: &mut Frame) -> Result<(), Trap> {
    let right = signed_i32(frame.pop_i32()?);
    let left = signed_i32(frame.pop_i32()?);
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    let result = left.checked_div(right).ok_or(Trap::IntegerOverflow)?;
    frame.push(Value::I32(i32_bits(result)))
}

fn div_i32_u(frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_i32()?;
    let left = frame.pop_i32()?;
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    frame.push(Value::I32(left / right))
}

fn rem_i32_s(frame: &mut Frame) -> Result<(), Trap> {
    let right = signed_i32(frame.pop_i32()?);
    let left = signed_i32(frame.pop_i32()?);
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    let result = if left == i32::MIN && right == -1 {
        0
    } else {
        left % right
    };
    frame.push(Value::I32(i32_bits(result)))
}

fn rem_i32_u(frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_i32()?;
    let left = frame.pop_i32()?;
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    frame.push(Value::I32(left % right))
}

fn div_i64_s(frame: &mut Frame) -> Result<(), Trap> {
    let right = signed_i64(frame.pop_i64()?);
    let left = signed_i64(frame.pop_i64()?);
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    let result = left.checked_div(right).ok_or(Trap::IntegerOverflow)?;
    frame.push(Value::I64(i64_bits(result)))
}

fn div_i64_u(frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_i64()?;
    let left = frame.pop_i64()?;
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    frame.push(Value::I64(left / right))
}

fn rem_i64_s(frame: &mut Frame) -> Result<(), Trap> {
    let right = signed_i64(frame.pop_i64()?);
    let left = signed_i64(frame.pop_i64()?);
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    let result = if left == i64::MIN && right == -1 {
        0
    } else {
        left % right
    };
    frame.push(Value::I64(i64_bits(result)))
}

fn rem_i64_u(frame: &mut Frame) -> Result<(), Trap> {
    let right = frame.pop_i64()?;
    let left = frame.pop_i64()?;
    if right == 0 {
        return Err(Trap::IntegerDivisionByZero);
    }
    frame.push(Value::I64(left % right))
}

fn numeric_f32(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    if opcode <= 0x91 {
        let value = frame.pop_f32()?;
        let result = match opcode {
            0x8b => value.abs(),
            0x8c => -value,
            // Host rounding functions can return a signaling NaN unchanged.
            // Only abs and neg above must preserve its payload bit for bit.
            _ if value.is_nan() => f32::NAN,
            0x8d => value.ceil(),
            0x8e => value.floor(),
            0x8f => value.trunc(),
            0x90 => value.round_ties_even(),
            _ => value.sqrt(),
        };
        frame.push(Value::from_f32(result))
    } else {
        let right = frame.pop_f32()?;
        let left = frame.pop_f32()?;
        let result = match opcode {
            0x92 => left + right,
            0x93 => left - right,
            0x94 => left * right,
            0x95 => left / right,
            0x96 => min_f32(left, right),
            0x97 => max_f32(left, right),
            _ => left.copysign(right),
        };
        frame.push(Value::from_f32(result))
    }
}

fn numeric_f64(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    if opcode <= 0x9f {
        let value = frame.pop_f64()?;
        let result = match opcode {
            0x99 => value.abs(),
            0x9a => -value,
            _ if value.is_nan() => f64::NAN,
            0x9b => value.ceil(),
            0x9c => value.floor(),
            0x9d => value.trunc(),
            0x9e => value.round_ties_even(),
            _ => value.sqrt(),
        };
        frame.push(Value::from_f64(result))
    } else {
        let right = frame.pop_f64()?;
        let left = frame.pop_f64()?;
        let result = match opcode {
            0xa0 => left + right,
            0xa1 => left - right,
            0xa2 => left * right,
            0xa3 => left / right,
            0xa4 => min_f64(left, right),
            0xa5 => max_f64(left, right),
            _ => left.copysign(right),
        };
        frame.push(Value::from_f64(result))
    }
}

#[allow(clippy::float_cmp)]
fn min_f32(left: f32, right: f32) -> f32 {
    if left.is_nan() || right.is_nan() {
        left + right
    } else if left == right {
        f32::from_bits(left.to_bits() | right.to_bits())
    } else if left < right {
        left
    } else {
        right
    }
}

#[allow(clippy::float_cmp)]
fn max_f32(left: f32, right: f32) -> f32 {
    if left.is_nan() || right.is_nan() {
        left + right
    } else if left == right {
        f32::from_bits(left.to_bits() & right.to_bits())
    } else if left > right {
        left
    } else {
        right
    }
}

#[allow(clippy::float_cmp)]
fn min_f64(left: f64, right: f64) -> f64 {
    if left.is_nan() || right.is_nan() {
        left + right
    } else if left == right {
        f64::from_bits(left.to_bits() | right.to_bits())
    } else if left < right {
        left
    } else {
        right
    }
}

#[allow(clippy::float_cmp)]
fn max_f64(left: f64, right: f64) -> f64 {
    if left.is_nan() || right.is_nan() {
        left + right
    } else if left == right {
        f64::from_bits(left.to_bits() & right.to_bits())
    } else if left > right {
        left
    } else {
        right
    }
}

fn trunc_f32_to_i32(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = f64::from(frame.pop_f32()?);
    let bits =
        u32::try_from(trunc_to_u64(value, 32, signed)?).map_err(|_| Trap::IntegerOverflow)?;
    frame.push(Value::I32(bits))
}

fn execute_saturating_conversion(opcode: u8, frame: &mut Frame) -> Result<(), Trap> {
    match opcode {
        0 => {
            let value = f64::from(frame.pop_f32()?);
            frame.push(Value::I32(
                u32::try_from(saturating_to_u64(value, 32, true)).unwrap_or(0),
            ))
        }
        1 => {
            let value = f64::from(frame.pop_f32()?);
            frame.push(Value::I32(
                u32::try_from(saturating_to_u64(value, 32, false)).unwrap_or(0),
            ))
        }
        2 => {
            let value = frame.pop_f64()?;
            frame.push(Value::I32(
                u32::try_from(saturating_to_u64(value, 32, true)).unwrap_or(0),
            ))
        }
        3 => {
            let value = frame.pop_f64()?;
            frame.push(Value::I32(
                u32::try_from(saturating_to_u64(value, 32, false)).unwrap_or(0),
            ))
        }
        4 => {
            let value = f64::from(frame.pop_f32()?);
            frame.push(Value::I64(saturating_to_u64(value, 64, true)))
        }
        5 => {
            let value = f64::from(frame.pop_f32()?);
            frame.push(Value::I64(saturating_to_u64(value, 64, false)))
        }
        6 => {
            let value = frame.pop_f64()?;
            frame.push(Value::I64(saturating_to_u64(value, 64, true)))
        }
        7 => {
            let value = frame.pop_f64()?;
            frame.push(Value::I64(saturating_to_u64(value, 64, false)))
        }
        _ => Err(Trap::Host("invalid saturating conversion".into())),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn saturating_to_u64(value: f64, bits: u32, signed: bool) -> u64 {
    if value.is_nan() {
        return 0;
    }
    if signed {
        if bits == 32 {
            let truncated = value.trunc().clamp(-2_147_483_648.0, 2_147_483_647.0);
            u64::from(i32_bits(truncated as i32))
        } else {
            let truncated = value
                .trunc()
                .clamp(-9_223_372_036_854_775_808.0, 9_223_372_036_854_775_808.0);
            i64_bits(truncated as i64)
        }
    } else {
        let maximum = if bits == 32 {
            4_294_967_295.0
        } else {
            18_446_744_073_709_551_615.0
        };
        value.trunc().clamp(0.0, maximum) as u64
    }
}

fn trunc_f64_to_i32(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = frame.pop_f64()?;
    let bits =
        u32::try_from(trunc_to_u64(value, 32, signed)?).map_err(|_| Trap::IntegerOverflow)?;
    frame.push(Value::I32(bits))
}

fn trunc_f32_to_i64(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = f64::from(frame.pop_f32()?);
    frame.push(Value::I64(trunc_to_u64(value, 64, signed)?))
}

fn trunc_f64_to_i64(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = frame.pop_f64()?;
    frame.push(Value::I64(trunc_to_u64(value, 64, signed)?))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn trunc_to_u64(value: f64, bits: u32, signed: bool) -> Result<u64, Trap> {
    if value.is_nan() {
        return Err(Trap::InvalidConversionToInteger);
    }
    let truncated = value.trunc();
    if signed {
        let minimum = if bits == 32 {
            -2_147_483_648.0
        } else {
            -9_223_372_036_854_775_808.0
        };
        let maximum = if bits == 32 {
            2_147_483_648.0
        } else {
            9_223_372_036_854_775_808.0
        };
        if truncated < minimum || truncated >= maximum {
            return Err(Trap::IntegerOverflow);
        }
        if bits == 32 {
            Ok(u64::from(i32_bits(truncated as i32)))
        } else {
            Ok(i64_bits(truncated as i64))
        }
    } else {
        let maximum = if bits == 32 {
            4_294_967_296.0
        } else {
            18_446_744_073_709_551_616.0
        };
        if truncated < 0.0 || truncated >= maximum {
            return Err(Trap::IntegerOverflow);
        }
        Ok(truncated as u64)
    }
}

#[allow(clippy::cast_precision_loss)]
fn convert_i32_to_f32(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = frame.pop_i32()?;
    let result = if signed {
        signed_i32(value) as f32
    } else {
        value as f32
    };
    frame.push(Value::from_f32(result))
}

#[allow(clippy::cast_precision_loss)]
fn convert_i64_to_f32(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = frame.pop_i64()?;
    let result = if signed {
        signed_i64(value) as f32
    } else {
        value as f32
    };
    frame.push(Value::from_f32(result))
}

fn convert_i32_to_f64(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = frame.pop_i32()?;
    let result = if signed {
        f64::from(signed_i32(value))
    } else {
        f64::from(value)
    };
    frame.push(Value::from_f64(result))
}

#[allow(clippy::cast_precision_loss)]
fn convert_i64_to_f64(frame: &mut Frame, signed: bool) -> Result<(), Trap> {
    let value = frame.pop_i64()?;
    let result = if signed {
        signed_i64(value) as f64
    } else {
        value as f64
    };
    frame.push(Value::from_f64(result))
}

fn signed_i32(value: u32) -> i32 {
    i32::from_ne_bytes(value.to_ne_bytes())
}

fn i32_bits(value: i32) -> u32 {
    u32::from_ne_bytes(value.to_ne_bytes())
}

fn signed_i64(value: u64) -> i64 {
    i64::from_ne_bytes(value.to_ne_bytes())
}

fn i64_bits(value: i64) -> u64 {
    u64::from_ne_bytes(value.to_ne_bytes())
}

fn type_trap() -> Trap {
    Trap::Host("validated operand stack invariant violated".into())
}

fn checked_range(start: u32, length: u32, total: usize) -> Option<core::ops::Range<usize>> {
    let start = usize::try_from(start).ok()?;
    let length = usize::try_from(length).ok()?;
    let end = start.checked_add(length)?;
    (end <= total).then_some(start..end)
}

fn checked_range_u64(start: u64, length: u64, total: usize) -> Option<core::ops::Range<usize>> {
    let start = usize::try_from(start).ok()?;
    let length = usize::try_from(length).ok()?;
    let end = start.checked_add(length)?;
    (end <= total).then_some(start..end)
}
