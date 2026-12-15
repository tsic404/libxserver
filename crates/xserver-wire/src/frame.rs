use crate::{ByteOrder, WireError, WireResult};
/// Maximum length one BIG-REQUESTS frame may declare, in four-byte units
/// (4 MiB including both headers, X01).
pub const BIG_REQUESTS_MAX_UNITS: u32 = 1_048_576;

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
/// One poll result from the connection setup framer. The setup request is
/// bounded by its two authentication lengths rather than by a request length
/// field (C-4).
#[derive(Debug, PartialEq, Eq)]
pub enum SetupPoll<'a> {
    Frame(&'a [u8]),
    Pending,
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

    /// First `count` unconsumed bytes, for header inspection before `poll`.
    pub fn peek(&self, count: usize) -> &[u8] {
        let end = (self.consumed + count).min(self.buffer.len());
        &self.buffer[self.consumed..end]
    }

    /// Poll the initial connection setup frame: the fixed 12-byte header plus
    /// two independently padded authentication fields (C-4).
    pub fn poll_setup(&mut self) -> WireResult<SetupPoll<'_>> {
        let available = &self.buffer[self.consumed..];
        if available.len() < 12 {
            return Ok(SetupPoll::Pending);
        }
        let order = match available[0] {
            b'l' => ByteOrder::Little,
            b'B' => ByteOrder::Big,
            _ => return Err(WireError::bad_request("setup byte-order byte")),
        };
        let name_len = order.u16([available[6], available[7]]) as usize;
        let data_len = order.u16([available[8], available[9]]) as usize;
        let total = 12 + name_len.div_ceil(4) * 4 + data_len.div_ceil(4) * 4;
        if total > self.max_units as usize * 4 {
            return Err(WireError::bad_length("setup exceeds cap", total as u32));
        }
        if available.len() < total {
            return Ok(SetupPoll::Pending);
        }
        let start = self.consumed;
        self.consumed += total;
        Ok(SetupPoll::Frame(&self.buffer[start..start + total]))
    }

    /// Poll one request frame with the default 16-bit length rule.
    pub fn poll(&mut self, order: ByteOrder) -> WireResult<FramePoll<'_>> {
        self.poll_with_big_requests(order, false)
    }

    /// Poll one request frame.  After BIG-REQUESTS `Enable` the caller passes
    /// `big_requests = true`: a zero 16-bit length then names the next
    /// `CARD32` as the total length including both headers (X01).
    pub fn poll_with_big_requests(
        &mut self,
        order: ByteOrder,
        big_requests: bool,
    ) -> WireResult<FramePoll<'_>> {
        let available = &self.buffer[self.consumed..];
        if available.len() < 4 {
            return Ok(FramePoll::Pending);
        }
        let units = order.u16([available[2], available[3]]);
        if units == 0 {
            if !big_requests {
                return Ok(FramePoll::Closed);
            }
            if available.len() < 8 {
                return Ok(FramePoll::Pending);
            }
            let total_units = order.u32([available[4], available[5], available[6], available[7]]);
            // A length below the two headers cannot be a frame and one above
            // the fixed cap cannot be served; both close the connection
            // instead of guessing a boundary (X01).  The available bytes are
            // consumed so a caller that polls again never re-hits this frame.
            if total_units < 2 || total_units > BIG_REQUESTS_MAX_UNITS {
                self.consumed = self.buffer.len();
                return Ok(FramePoll::Closed);
            }
            let total = total_units as usize * 4;
            if available.len() < total {
                return Ok(FramePoll::Pending);
            }
            let start = self.consumed;
            self.consumed += total;
            return Ok(FramePoll::Frame(&self.buffer[start..start + total]));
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
