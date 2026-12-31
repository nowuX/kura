//! A bounded view over the file being read.

use std::io::{self, BufReader, Read, Seek, SeekFrom};

use super::ReadError;

/// Most elements (segments, chunks) read from one file; past it the file is unreadable.
const MAX_ELEMENTS: u32 = 10_000;

/// Reads a file front to back, knowing its length, so a declared size can be
/// checked against what is really there before anything is allocated or skipped.
pub(super) struct Source<R> {
    inner: BufReader<R>,
    len: u64,
    position: u64,
    elements: u32,
}

impl<R: Read + Seek> Source<R> {
    pub(super) fn new(mut inner: R) -> Result<Self, ReadError> {
        let len = inner.seek(SeekFrom::End(0))?;
        inner.seek(SeekFrom::Start(0))?;
        Ok(Self {
            inner: BufReader::new(inner),
            len,
            position: 0,
            elements: 0,
        })
    }

    /// Goes back to the start, to parse a file whose signature was just read.
    pub(super) fn rewind(&mut self) -> Result<(), ReadError> {
        self.inner.rewind()?;
        self.position = 0;
        Ok(())
    }

    /// Goes to `position`, from the start of the file.
    pub(super) fn seek(&mut self, position: u64) -> Result<(), ReadError> {
        if position > self.len {
            return Err(ReadError::Malformed("block larger than the file"));
        }
        self.inner.seek(SeekFrom::Start(position))?;
        self.position = position;
        Ok(())
    }

    pub(super) fn position(&self) -> u64 {
        self.position
    }

    pub(super) fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn remaining(&self) -> u64 {
        self.len.saturating_sub(self.position)
    }

    pub(super) fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ReadError> {
        let mut buffer = [0; N];
        self.fill(&mut buffer)?;
        Ok(buffer)
    }

    /// Reads the next bytes without moving past them.
    pub(super) fn peek_array<const N: usize>(&mut self) -> Result<[u8; N], ReadError> {
        let bytes = self.read_array()?;
        let back = i64::try_from(N).expect("a small array length fits in i64");
        self.inner.seek_relative(-back)?;
        self.position -= u64::try_from(N).expect("a small array length fits in u64");
        Ok(bytes)
    }

    pub(super) fn read_u8(&mut self) -> Result<u8, ReadError> {
        Ok(self.read_array::<1>()?[0])
    }

    /// Reads `len` bytes, refusing first when they exceed `cap` or what is left
    /// of the file, so a declared size never decides an allocation.
    pub(super) fn read_vec(&mut self, len: u64, cap: usize) -> Result<Vec<u8>, ReadError> {
        if len > self.remaining() {
            return Err(ReadError::Malformed("block larger than the file"));
        }
        let len = usize::try_from(len)
            .ok()
            .filter(|&len| len <= cap)
            .ok_or(ReadError::Malformed("metadata block over its size cap"))?;
        let mut buffer = vec![0; len];
        self.fill(&mut buffer)?;
        Ok(buffer)
    }

    /// Skips `len` bytes without reading them.
    pub(super) fn skip(&mut self, len: u64) -> Result<(), ReadError> {
        if len > self.remaining() {
            return Err(ReadError::Malformed("block larger than the file"));
        }
        let offset =
            i64::try_from(len).map_err(|_| ReadError::Malformed("block larger than the file"))?;
        self.inner.seek_relative(offset)?;
        self.position = self.position.saturating_add(len);
        Ok(())
    }

    /// Counts one more element read; the file is unreadable past the cap.
    pub(super) fn count_element(&mut self) -> Result<(), ReadError> {
        self.elements += 1;
        if self.elements > MAX_ELEMENTS {
            Err(ReadError::Malformed("too many elements"))
        } else {
            Ok(())
        }
    }

    /// Whether more elements were counted than the cap allows.
    pub(super) fn over_element_cap(&self) -> bool {
        self.elements > MAX_ELEMENTS
    }

    fn fill(&mut self, buffer: &mut [u8]) -> Result<(), ReadError> {
        match self.inner.read_exact(buffer) {
            Ok(()) => {
                let read = u64::try_from(buffer.len()).expect("a buffer length fits in u64");
                self.position = self.position.saturating_add(read);
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                Err(ReadError::Malformed("truncated file"))
            }
            Err(error) => Err(ReadError::Io(error)),
        }
    }
}
