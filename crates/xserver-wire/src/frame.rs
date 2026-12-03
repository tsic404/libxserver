use crate::{ByteOrder, WireError, WireResult};

/// One poll result from the bounded request framer.
#[derive(Debug, PartialEq, Eq)]
pub enum FramePoll<'a> {
    /// A complete frame, exactly the declared length.
    Frame(&'a [u8]),
    /// The header or body is incomplete; feed more bytes.
    Pending,
    /// A zero declared length closes the connection without resynchronization.
    Closed,
}

/// Bounded request framer. Recovery always advances by the declared frame
/// length so the next aligned request can be parsed (C-5).
#[derive(Debug)]
pub struct FrameDecoder {
    buffer: Vec<u8>,
    consumed: usize,
    max_units: u16,
}

impl FrameDecoder {
    pub fn new(max_units: u16) -> Self {
        Self {
            buffer: Vec::new(),
            consumed: 0,
            max_units,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        if self.consumed > 0 {
            self.buffer.drain(..self.consumed);
            self.consumed = 0;
        }
        self.buffer.extend_from_slice(bytes);
    }

    pub fn pending_bytes(&self) -> usize {
        self.buffer.len().saturating_sub(self.consumed)
    }

    pub fn poll(&mut self, order: ByteOrder) -> WireResult<FramePoll<'_>> {
        let available = &self.buffer[self.consumed..];
        if available.len() < 4 {
            return Ok(FramePoll::Pending);
        }
        let units = order.u16([available[2], available[3]]);
        if units == 0 {
            return Ok(FramePoll::Closed);
        }
        let total = units as usize * 4;
        if available.len() < total {
            return Ok(FramePoll::Pending);
        }
        let start = self.consumed;
        self.consumed += total;
        let frame = &self.buffer[start..start + total];
        if units > self.max_units {
            return Err(WireError::bad_length(
                "request exceeds advertised cap",
                units as u32,
            ));
        }
        Ok(FramePoll::Frame(frame))
    }
}
