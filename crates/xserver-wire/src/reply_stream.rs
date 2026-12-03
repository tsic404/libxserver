use crate::{ByteOrder, WireError, WireResult};

/// Splits concatenated replies using the reply length field. The terminator of
/// a multi-reply stream is a reply like any other; `replies_hint` never
/// delimits it (C-6, C-8).
#[derive(Debug)]
pub struct ReplyStream<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> ReplyStream<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.position)
    }

    pub fn next(&mut self, order: ByteOrder) -> WireResult<Option<&'a [u8]>> {
        let available = &self.bytes[self.position..];
        if available.is_empty() {
            return Ok(None);
        }
        if available.len() < 8 {
            return Err(WireError::bad_length(
                "truncated reply header",
                available.len() as u32,
            ));
        }
        let extra = order.u32([available[4], available[5], available[6], available[7]]) as usize;
        let total = 32usize
            .checked_add(extra * 4)
            .ok_or_else(|| WireError::bad_length("reply length overflow", extra as u32))?;
        if available.len() < total {
            return Err(WireError::bad_length(
                "truncated reply body",
                available.len() as u32,
            ));
        }
        let frame = &available[..total];
        self.position += total;
        Ok(Some(frame))
    }
}
