//! Cursor over the bytes a pool worker receives; every shortfall is a `PoolProtocol` error.

use crate::ConvertError;

pub(crate) fn protocol(reason: &'static str) -> ConvertError {
    ConvertError::PoolProtocol { reason }
}

pub(crate) struct Input<'a>(pub(crate) &'a [u8]);

impl<'a> Input<'a> {
    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], ConvertError> {
        if self.0.len() < count {
            return Err(protocol("truncated bytes"));
        }
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        Ok(head)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, ConvertError> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u64(&mut self) -> Result<u64, ConvertError> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().expect("eight bytes"),
        ))
    }

    pub(crate) fn f64(&mut self) -> Result<f64, ConvertError> {
        self.u64().map(f64::from_bits)
    }

    /// A `u64` length that fits `usize`.
    pub(crate) fn len(&mut self) -> Result<usize, ConvertError> {
        usize::try_from(self.u64()?).map_err(|_| ConvertError::SizeOverflow)
    }

    pub(crate) fn finish(&self) -> Result<(), ConvertError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(protocol("trailing bytes"))
        }
    }
}

pub(crate) fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}
