//! Persistent, bounded host consumers for canonical streams.
use super::{
    CanonicalValue, ComponentExecutionError, ComponentFutureStatus, ComponentFutureTable,
    ComponentHostContext, ComponentStreamTable, FutureEndKind, FutureEndState, PendingStreamCopy,
    Store, StreamEndKind, StreamEntry, async_type_fingerprint, convert_value_to_wit,
    nested_async_type, packed_copy_result, resource_error,
};

type Consume = dyn FnMut(&[Option<CanonicalValue>]) -> Result<(), CanonicalValue> + Send;

pub(super) struct HostConsumer {
    consume: Box<Consume>,
    future: ComponentFutureTable,
    writer: Option<(u32, u32)>,
    reader: u32,
    success: CanonicalValue,
    limit_error: CanonicalValue,
    limit: usize,
    count: usize,
}

impl Drop for HostConsumer {
    fn drop(&mut self) {
        // Abrupt component teardown must not retain a producer/table cycle.
        if let Some((writer, ty)) = self.writer.take() {
            let _ = self.future.remove(writer, ty, FutureEndKind::Writable);
        }
    }
}

impl HostConsumer {
    fn checked_count(&self, length: usize) -> Result<usize, CanonicalValue> {
        self.count
            .checked_add(length)
            .filter(|n| *n <= self.limit)
            .ok_or_else(|| self.limit_error.clone())
    }

    fn batch(&mut self, values: &[Option<CanonicalValue>]) -> Result<(), CanonicalValue> {
        let count = self.checked_count(values.len())?;
        (self.consume)(values)?;
        self.count = count;
        Ok(())
    }

    fn complete(
        &mut self,
        store: &mut Store,
        value: CanonicalValue,
    ) -> Result<(), ComponentExecutionError> {
        let (writer, ty) = self
            .writer
            .ok_or_else(|| resource_error("host stream completion delivered twice"))?;
        self.future.write(store, writer, ty, Some(value), true)?;
        let entry = self.future.entry(writer, ty, FutureEndKind::Writable)?;
        {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("future state lock is poisoned"))?;
            // Host-owned values may stay buffered after their producer closes.
            state.writable = FutureEndState::Done;
            state.writable_dropped = true;
        }
        self.future.remove(writer, ty, FutureEndKind::Writable)?;
        self.writer = None;
        self.future.signal.notify();
        Ok(())
    }
}

impl ComponentHostContext {
    pub(super) fn validate_host_payload(
        &self,
        ty: Option<super::WitType>,
        value: Option<&CanonicalValue>,
    ) -> Result<(), ComponentExecutionError> {
        match (ty, value) {
            (None, None) => Ok(()),
            (Some(ty), Some(value)) => {
                super::CanonicalAbi::new(&self.types.document, super::CanonicalAbiConfig::default())
                    .validate_value(ty, value)
                    .map_err(super::canonical_error)
            }
            _ => Err(resource_error(
                "host async payload presence does not match its type",
            )),
        }
    }
    /// Takes ownership of a readable stream and consumes subsequent batches.
    /// Returns a completion future, resolved on writer close or the first error.
    /// The callback runs cooperatively on the calling Store, without a worker thread.
    /// `success`, `limit_error`, and callback errors must match the future payload type.
    ///
    /// # Errors
    /// Returns an error for an invalid/busy endpoint or a mismatched result type.
    pub fn consume_stream_to_future(
        &self,
        store: &mut Store,
        stream: &CanonicalValue,
        limit: usize,
        success: CanonicalValue,
        limit_error: CanonicalValue,
        consume: impl FnMut(&[Option<CanonicalValue>]) -> Result<(), CanonicalValue> + Send + 'static,
    ) -> Result<CanonicalValue, ComponentExecutionError> {
        let CanonicalValue::Stream(reader) = stream else {
            return Err(resource_error("expected readable stream"));
        };
        let result = self
            .function
            .result
            .ok_or_else(|| resource_error("host stream consumer has no result"))?;
        let index = nested_async_type(&self.types, convert_value_to_wit(result), true, 0)?;
        let payload = self.types.future_payload(index)?;
        self.validate_host_payload(payload, Some(&success))?;
        self.validate_host_payload(payload, Some(&limit_error))?;
        let ty = self
            .futures
            .intern_type(async_type_fingerprint(&self.types, index, true)?)?;
        let pair = self.futures.new_pair(ty)?;
        let consumer = HostConsumer {
            consume: Box::new(consume),
            future: self.futures.clone(),
            writer: Some(((pair >> 32) as u32, ty)),
            reader: *reader,
            success,
            limit_error,
            limit,
            count: 0,
        };
        if let Err(error) = self.streams.attach_consumer(store, *reader, consumer) {
            let _ = self
                .futures
                .remove(pair as u32, ty, FutureEndKind::Readable);
            return Err(error);
        }
        Ok(CanonicalValue::Future(pair as u32))
    }
}

impl ComponentStreamTable {
    fn attach_consumer(
        &self,
        store: &mut Store,
        reader: u32,
        mut consumer: HostConsumer,
    ) -> Result<(), ComponentExecutionError> {
        let entry = self.entry_any(reader)?;
        if entry.kind != StreamEndKind::Readable {
            return Err(resource_error("host consumer requires readable stream"));
        }
        let (pending, closed) = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?;
            if state.readable != FutureEndState::Idle || state.consumer.is_some() {
                return Err(resource_error("cannot consume busy stream"));
            }
            if matches!(state.pending, Some(PendingStreamCopy::Read(_))) {
                return Err(resource_error(
                    "cannot consume a stream with a pending read",
                ));
            }
            (state.pending.take(), state.writable_dropped)
        };
        let initial_error = consumer.batch(&[]).err();
        let error = if let Some(PendingStreamCopy::Write(values)) = pending {
            let count = values.len();
            // Reject capabilities/quotas before lifting the guest buffer: its
            // resources must remain owned by the producer when progress is zero.
            let preflight =
                initial_error.map_or_else(|| consumer.checked_count(count).map(|_| ()), Err);
            let result = match preflight {
                Ok(()) => consumer.batch(&values.prefix(count)?),
                Err(error) => Err(error),
            };
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?;
            if !state.writable_dropped {
                let status = if result.is_ok() {
                    state.writable_progress = state
                        .writable_progress
                        .checked_add(
                            u32::try_from(count)
                                .map_err(|_| super::canonical_range("stream progress"))?,
                        )
                        .ok_or_else(|| super::canonical_range("stream progress"))?;
                    ComponentFutureStatus::Completed
                } else {
                    ComponentFutureStatus::Dropped
                };
                state.writable_event = Some(packed_copy_result(status, state.writable_progress)?);
            }
            self.signal.notify();
            result.err()
        } else {
            initial_error
        };
        if error.is_some() || closed {
            let value = error.unwrap_or_else(|| consumer.success.clone());
            consumer.complete(store, value)?;
            self.drop_end(reader, entry.ty, StreamEndKind::Readable)?;
        } else {
            entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?
                .consumer = Some(consumer);
        }
        Ok(())
    }

    pub(super) fn write_to_consumer(
        &self,
        store: &mut Store,
        entry: &StreamEntry,
        values: &super::StreamValues,
    ) -> Result<Option<u32>, ComponentExecutionError> {
        let consumer = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?;
            if state.writable != FutureEndState::Idle {
                return Ok(None);
            }
            let consumer = state.consumer.take();
            if consumer.is_some() {
                state.writable = FutureEndState::Copying;
            }
            consumer
        };
        let Some(mut consumer) = consumer else {
            return Ok(None);
        };
        let result = match consumer.checked_count(values.len()) {
            Ok(_) => consumer.batch(&values.prefix(values.len())?),
            Err(error) => Err(error),
        };
        if let Err(value) = result {
            consumer.complete(store, value)?;
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?;
            state.readable_dropped = true;
            state.writable = FutureEndState::Done;
            drop(state);
            self.remove(consumer.reader, entry.ty, StreamEndKind::Readable)?;
            return packed_copy_result(ComponentFutureStatus::Dropped, 0).map(Some);
        }
        let mut state = entry
            .shared
            .state
            .lock()
            .map_err(|_| resource_error("stream state lock is poisoned"))?;
        state.writable = FutureEndState::Idle;
        state.consumer = Some(consumer);
        packed_copy_result(ComponentFutureStatus::Completed, values.len() as u32).map(Some)
    }

    pub(super) fn close_host_consumer(
        &self,
        store: &mut Store,
        writer: u32,
        ty: u32,
    ) -> Result<(), ComponentExecutionError> {
        let entry = self.entry(writer, ty, StreamEndKind::Writable)?;
        let consumer = {
            let mut state = entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?;
            if state.writable == FutureEndState::Copying {
                return Err(resource_error("cannot drop busy stream"));
            }
            state.consumer.take()
        };
        if let Some(mut consumer) = consumer {
            consumer.complete(store, consumer.success.clone())?;
            entry
                .shared
                .state
                .lock()
                .map_err(|_| resource_error("stream state lock is poisoned"))?
                .readable_dropped = true;
            self.remove(consumer.reader, ty, StreamEndKind::Readable)?;
        }
        Ok(())
    }
}
