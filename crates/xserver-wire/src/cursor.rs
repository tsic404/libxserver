use crate::{ByteOrder, WireError, WireResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestHeader {
    /// Byte 0: major opcode.
    pub opcode: u8,
    /// Byte 1: data byte for core requests, minor opcode for extensions.
    pub data: u8,
    /// Bytes 2-3: total length in four-byte units.
    pub units: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyHeader {
    /// Byte 1: the reply data byte.
    pub data: u8,
    pub sequence: u16,
    /// Four-byte units beyond the first 32 bytes.
    pub extra_units: u32,
    /// Total bytes of this reply, header included.
    pub total: usize,
}

/// Bounded reader over one X11 frame in the client's byte order.
#[derive(Clone, Debug)]
pub struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
    order: ByteOrder,
}

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8], order: ByteOrder) -> Self {
        Self {
            bytes,
            position: 0,
            order,
        }
    }

    pub fn order(&self) -> ByteOrder {
        self.order
    }

    pub fn frame_len(&self) -> usize {
        self.bytes.len()
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.position)
    }

    /// The unconsumed bytes of the frame.
    pub fn remaining_bytes(&self) -> &'a [u8] {
        &self.bytes[self.position..]
    }

    fn need(&self, count: usize, detail: &'static str) -> WireResult<()> {
        if self.remaining() < count {
            return Err(WireError::bad_length(detail, self.bytes.len() as u32));
        }
        Ok(())
    }

    pub fn skip(&mut self, count: usize) -> WireResult<()> {
        self.need(count, "truncated frame")?;
        self.position += count;
        Ok(())
    }

    /// Padding between four-byte units. Request padding may be nonzero.
    pub fn align4(&mut self) -> WireResult<()> {
        let pad = (4 - (self.position % 4)) % 4;
        self.skip(pad)
    }

    pub fn read_exact(&mut self, out: &mut [u8]) -> WireResult<()> {
        self.need(out.len(), "truncated list")?;
        out.copy_from_slice(&self.bytes[self.position..self.position + out.len()]);
        self.position += out.len();
        Ok(())
    }

    pub fn read_u8(&mut self) -> WireResult<u8> {
        self.need(1, "truncated CARD8")?;
        let value = self.bytes[self.position];
        self.position += 1;
        Ok(value)
    }

    pub fn read_u16(&mut self) -> WireResult<u16> {
        self.need(2, "truncated CARD16")?;
        let bytes = [self.bytes[self.position], self.bytes[self.position + 1]];
        self.position += 2;
        Ok(self.order.u16(bytes))
    }

    pub fn read_u32(&mut self) -> WireResult<u32> {
        self.need(4, "truncated CARD32")?;
        let bytes = [
            self.bytes[self.position],
            self.bytes[self.position + 1],
            self.bytes[self.position + 2],
            self.bytes[self.position + 3],
        ];
        self.position += 4;
        Ok(self.order.u32(bytes))
    }

    pub fn read_i16(&mut self) -> WireResult<i16> {
        Ok(self.read_u16()? as i16)
    }

    pub fn read_i32(&mut self) -> WireResult<i32> {
        Ok(self.read_u32()? as i32)
    }

    pub fn read_u64(&mut self) -> WireResult<u64> {
        self.need(8, "truncated 64-bit field")?;
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&self.bytes[self.position..self.position + 8]);
        self.position += 8;
        Ok(self.order.u64(bytes))
    }

    pub fn read_i64(&mut self) -> WireResult<i64> {
        Ok(self.read_u64()? as i64)
    }

    /// Read the core/extension request header and position the cursor at the body.
    pub fn request_header(
        &mut self,
        expected_opcode: u8,
        extension: bool,
    ) -> WireResult<RequestHeader> {
        if self.bytes.len() < 4 {
            return Err(WireError::bad_length(
                "request shorter than header",
                self.bytes.len() as u32,
            ));
        }
        let opcode = self.bytes[0];
        let data = self.bytes[1];
        let units = self.order.u16([self.bytes[2], self.bytes[3]]);
        let actual = if extension { data } else { opcode };
        if actual != expected_opcode {
            return Err(WireError::bad_request(
                "request opcode does not match selected definition",
            ));
        }
        // After BIG-REQUESTS `Enable`, a zero 16-bit length means the next
        // CARD32 is the total length including both headers; the request
        // fields then start after that word (X01).
        self.position = if units == 0 {
            if self.bytes.len() < 8 {
                return Err(WireError::bad_length(
                    "truncated BIG-REQUESTS length",
                    self.bytes.len() as u32,
                ));
            }
            8
        } else {
            4
        };
        Ok(RequestHeader {
            opcode,
            data,
            units,
        })
    }

    pub fn declared_units(&self) -> WireResult<u16> {
        if self.bytes.len() < 4 {
            return Err(WireError::bad_length(
                "request shorter than header",
                self.bytes.len() as u32,
            ));
        }
        Ok(self.order.u16([self.bytes[2], self.bytes[3]]))
    }

    /// Declared length in units, following the BIG-REQUESTS CARD32 form when
    /// the 16-bit field is zero (X01).
    fn declared_units_wide(&self) -> WireResult<u32> {
        let units = self.declared_units()?;
        if units != 0 {
            return Ok(u32::from(units));
        }
        if self.bytes.len() < 8 {
            return Err(WireError::bad_length(
                "truncated BIG-REQUESTS length",
                self.bytes.len() as u32,
            ));
        }
        Ok(self
            .order
            .u32([self.bytes[4], self.bytes[5], self.bytes[6], self.bytes[7]]))
    }

    /// Require the declared length and the bounded frame to describe exactly
    /// `units` four-byte units.
    pub fn require_units(&self, units: usize) -> WireResult<()> {
        let declared = self.declared_units_wide()? as usize;
        if declared != units {
            return Err(WireError::bad_length(
                "declared request length",
                declared as u32,
            ));
        }
        if self.bytes.len() != units * 4 {
            return Err(WireError::bad_length(
                "request frame length",
                self.bytes.len() as u32,
            ));
        }
        Ok(())
    }

    /// Require the bounded frame to contain exactly the declared units.
    pub fn require_frame_matches_header(&self, _units: u16) -> WireResult<()> {
        if self.bytes.len() != self.declared_units_wide()? as usize * 4 {
            return Err(WireError::bad_length(
                "request frame length",
                self.bytes.len() as u32,
            ));
        }
        Ok(())
    }

    pub fn require_min_len(&self, bytes: usize) -> WireResult<()> {
        if self.bytes.len() < bytes {
            return Err(WireError::bad_length(
                "truncated frame",
                self.bytes.len() as u32,
            ));
        }
        Ok(())
    }

    /// Parse a reply envelope, validate its declared total, and position the
    /// cursor at byte 8. The reply data byte is returned separately.
    pub fn reply_header(&mut self) -> WireResult<ReplyHeader> {
        self.require_min_len(32)?;
        if self.bytes[0] != 1 {
            return Err(WireError::bad_request("reply type is not 1"));
        }
        let data = self.bytes[1];
        let sequence = self.order.u16([self.bytes[2], self.bytes[3]]);
        let extra_units =
            self.order
                .u32([self.bytes[4], self.bytes[5], self.bytes[6], self.bytes[7]]);
        let total = 32usize
            .checked_add(extra_units as usize * 4)
            .ok_or_else(|| WireError::bad_length("reply length overflow", extra_units))?;
        if self.bytes.len() != total {
            return Err(WireError::bad_length(
                "reply total length",
                self.bytes.len() as u32,
            ));
        }
        self.position = 8;
        Ok(ReplyHeader {
            data,
            sequence,
            extra_units,
            total,
        })
    }

    pub fn expect_end(&self) -> WireResult<()> {
        if self.position != self.bytes.len() {
            return Err(WireError::bad_length(
                "unused bytes in frame",
                self.remaining() as u32,
            ));
        }
        Ok(())
    }
}
