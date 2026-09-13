//! A shared budget across gimli reader clones, splits and repeated section references.
use super::{SourceMapConfig, SourceMapError};
use gimli::{EndianSlice, LittleEndian, Reader, ReaderOffsetId};
use std::{borrow::Cow, cell::RefCell, rc::Rc};

#[derive(Debug)]
pub(super) struct Budget {
    pub config: SourceMapConfig,
    operations: usize,
    bytes: usize,
    pub error: Option<SourceMapError>,
    pub position: (Option<usize>, usize),
}

impl Budget {
    pub fn new(config: SourceMapConfig) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            config,
            operations: 0,
            bytes: 0,
            error: None,
            position: (None, 0),
        }))
    }
}

#[derive(Clone, Debug)]
pub(super) struct Input<'a> {
    inner: EndianSlice<'a, LittleEndian>,
    base: EndianSlice<'a, LittleEndian>,
    section: Option<usize>,
    pub budget: Rc<RefCell<Budget>>,
}

impl<'a> Input<'a> {
    pub fn new(bytes: &'a [u8], section: Option<usize>, budget: Rc<RefCell<Budget>>) -> Self {
        let inner = EndianSlice::new(bytes, LittleEndian);
        Self {
            inner,
            base: inner,
            section,
            budget,
        }
    }

    fn fail(&self, code: &'static str) -> gimli::Error {
        let mut budget = self.budget.borrow_mut();
        budget.error.get_or_insert(SourceMapError {
            code,
            section_index: self.section,
            offset: self.inner.offset_from(self.base),
        });
        gimli::Error::UnexpectedEof(self.inner.offset_id())
    }

    fn charge(&self, bytes: usize) -> gimli::Result<()> {
        let mut budget = self.budget.borrow_mut();
        budget.position = (self.section, self.inner.offset_from(self.base));
        if budget.error.is_some() {
            return Err(gimli::Error::UnexpectedEof(self.inner.offset_id()));
        }
        let ops = budget
            .operations
            .checked_add(1)
            .filter(|n| *n <= budget.config.max_read_operations);
        let scanned = budget
            .bytes
            .checked_add(bytes)
            .filter(|n| *n <= budget.config.max_read_bytes);
        if let (Some(ops), Some(scanned)) = (ops, scanned) {
            budget.operations = ops;
            budget.bytes = scanned;
            Ok(())
        } else {
            drop(budget);
            Err(self.fail("work_limit"))
        }
    }
}

impl Reader for Input<'_> {
    type Endian = LittleEndian;
    type Offset = usize;
    fn endian(&self) -> LittleEndian {
        LittleEndian
    }
    fn len(&self) -> usize {
        self.inner.len()
    }
    fn empty(&mut self) {
        self.inner.empty();
    }
    fn truncate(&mut self, len: usize) -> gimli::Result<()> {
        self.charge(0)?;
        self.inner.truncate(len)
    }
    fn offset_from(&self, base: &Self) -> usize {
        self.inner.offset_from(base.inner)
    }
    fn offset_id(&self) -> ReaderOffsetId {
        self.inner.offset_id()
    }
    fn lookup_offset_id(&self, id: ReaderOffsetId) -> Option<usize> {
        self.inner.lookup_offset_id(id)
    }
    fn find(&self, byte: u8) -> gimli::Result<usize> {
        let (max_string, remaining_work) = {
            let budget = self.budget.borrow();
            (
                budget.config.max_string_bytes,
                budget.config.max_read_bytes.saturating_sub(budget.bytes),
            )
        };
        let limit = self
            .inner
            .len()
            .min(max_string.saturating_add(1))
            .min(remaining_work);
        let position = self.inner.slice()[..limit]
            .iter()
            .position(|value| *value == byte);
        self.charge(position.map_or(limit, |offset| offset + 1))?;
        if let Some(position) = position {
            return Ok(position);
        }
        if limit < self.inner.len() {
            return Err(self.fail(if limit <= max_string {
                "work_limit"
            } else {
                "string_limit"
            }));
        }
        Err(gimli::Error::UnexpectedEof(self.inner.offset_id()))
    }
    fn skip(&mut self, len: usize) -> gimli::Result<()> {
        self.charge(0)?;
        self.inner.skip(len)
    }
    fn split(&mut self, len: usize) -> gimli::Result<Self> {
        self.charge(0)?;
        Ok(Self {
            inner: self.inner.split(len)?,
            base: self.base,
            section: self.section,
            budget: self.budget.clone(),
        })
    }
    fn to_slice(&self) -> gimli::Result<Cow<'_, [u8]>> {
        self.charge(self.len())?;
        self.inner.to_slice()
    }
    fn to_string(&self) -> gimli::Result<Cow<'_, str>> {
        self.charge(self.len())?;
        self.inner.to_string().map(Cow::Borrowed)
    }
    fn to_string_lossy(&self) -> gimli::Result<Cow<'_, str>> {
        self.charge(self.len())?;
        Ok(self.inner.to_string_lossy())
    }
    fn read_slice(&mut self, buf: &mut [u8]) -> gimli::Result<()> {
        self.charge(buf.len())?;
        self.inner.read_slice(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, Input, SourceMapConfig};
    use gimli::Reader;

    #[test]
    fn clones_and_splits_share_work_and_section_relative_offsets() {
        let budget = Budget::new(SourceMapConfig {
            max_read_bytes: 2,
            ..SourceMapConfig::default()
        });
        let mut input = Input::new(&[1, 2, 3, 4], Some(7), budget.clone());
        let mut clone = input.clone();
        assert_eq!(clone.read_u8().unwrap(), 1);
        input.skip(2).unwrap();
        let mut split = input.split(2).unwrap();
        assert_eq!(split.read_u8().unwrap(), 3);
        assert!(split.read_u8().is_err());
        let error = budget.borrow().error.clone().unwrap();
        assert_eq!(
            (error.code, error.section_index, error.offset),
            ("work_limit", Some(7), 3)
        );
        assert!(clone.skip(0).is_err()); // failure is sticky across clones
    }

    #[test]
    fn strings_are_bounded_before_scan_or_copy() {
        let budget = Budget::new(SourceMapConfig {
            max_string_bytes: 2,
            ..SourceMapConfig::default()
        });
        let input = Input::new(b"long-string\0", Some(0), budget.clone());
        assert!(input.find(0).is_err());
        assert_eq!(budget.borrow().bytes, 3);
        assert_eq!(budget.borrow().error.as_ref().unwrap().code, "string_limit");
        let budget = Budget::new(SourceMapConfig {
            max_string_bytes: 2,
            ..SourceMapConfig::default()
        });
        assert_eq!(Input::new(b"ok\0", None, budget).find(0).unwrap(), 2);
    }
}
