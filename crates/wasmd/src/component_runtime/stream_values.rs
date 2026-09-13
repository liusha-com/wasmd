//! A parked guest write retains its buffer, not ownership of unconsumed resources.
use super::{
    CanonicalAbi, CanonicalValue, ComponentExecutionError, PendingStreamRead,
    ResourceTransferDirection, canonical_error, canonical_range, load_value, require_memory,
    transfer_resource_value,
};

#[derive(Clone)]
pub(super) enum StreamValues {
    Host(Vec<Option<CanonicalValue>>),
    Guest(PendingStreamRead),
}

impl From<Vec<Option<CanonicalValue>>> for StreamValues {
    fn from(values: Vec<Option<CanonicalValue>>) -> Self {
        Self::Host(values)
    }
}

impl From<Option<CanonicalValue>> for StreamValues {
    fn from(value: Option<CanonicalValue>) -> Self {
        Self::Host(vec![value])
    }
}

impl StreamValues {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Host(values) => values.len(),
            Self::Guest(buffer) => buffer.capacity as usize,
        }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn prefix(
        &self,
        count: usize,
    ) -> Result<Vec<Option<CanonicalValue>>, ComponentExecutionError> {
        if count > self.len() {
            return Err(canonical_range("stream progress"));
        }
        let Self::Guest(buffer) = self else {
            let Self::Host(values) = self else {
                unreachable!()
            };
            return Ok(values[..count].to_vec());
        };
        let Some(payload) = buffer.payload else {
            return Ok(vec![None; count]);
        };
        let memory = require_memory(&buffer.options)?;
        let stride = CanonicalAbi::new(&buffer.context.document, buffer.options.config)
            .layout(payload)
            .map_err(canonical_error)?
            .size;
        (0..count)
            .map(|index| {
                let value = load_value(
                    &buffer.context,
                    &buffer.options,
                    memory,
                    buffer.pointer + stride * index as u64,
                    payload,
                )?;
                transfer_resource_value(
                    &buffer.context,
                    &buffer.resources,
                    payload,
                    &value,
                    ResourceTransferDirection::GuestToComponent,
                )
                .map(Some)
            })
            .collect()
    }

    pub(super) fn suffix(mut self, count: usize) -> Result<Self, ComponentExecutionError> {
        if count > self.len() {
            return Err(canonical_range("stream progress"));
        }
        match &mut self {
            Self::Host(values) => {
                values.drain(..count);
            }
            Self::Guest(buffer) => {
                if let Some(payload) = buffer.payload {
                    let stride = CanonicalAbi::new(&buffer.context.document, buffer.options.config)
                        .layout(payload)
                        .map_err(canonical_error)?
                        .size;
                    buffer.pointer = buffer
                        .pointer
                        .checked_add(
                            stride
                                .checked_mul(count as u64)
                                .ok_or_else(|| canonical_range("stream progress"))?,
                        )
                        .ok_or_else(|| canonical_range("stream progress"))?;
                }
                buffer.capacity -= count as u32;
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ComponentLinker, Engine};
    use super::*;

    #[test]
    fn future_moves_a_resource_only_when_the_peer_reads_it() {
        let engine = Engine::default();
        let component = engine
            .compile_component(
                wasmd_text::encode(include_str!(
                    "../../../../examples/component/resource-future.wat"
                ))
                .unwrap(),
            )
            .unwrap();
        let mut store = engine.new_store();
        store.set_fuel(100_000);
        let instance = engine
            .instantiate_component(&component, &ComponentLinker::new(), &mut store)
            .unwrap();
        assert_eq!(
            instance.invoke(&mut store, "run", &[]).unwrap(),
            Some(CanonicalValue::U32(42))
        );
        assert!(
            instance
                .invoke(&mut store, "old", &[])
                .unwrap_err()
                .to_string()
                .contains("unknown handle index 3")
        );
        assert_eq!(instance.futures().live_handle_count().unwrap(), 0);
    }
}
