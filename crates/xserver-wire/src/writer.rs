use crate::{ByteOrder, WireError, WireResult};

/// Bounded writer for one reply envelope.
#[derive(Debug)]
pub struct Writer {
    bytes: Vec<u8>,
    position: usize,
    order: ByteOrder,
}

impl Writer {
    /// Start a reply with `total` bytes, writing type, data byte, sequence, and
    /// the four-byte-unit length beyond the first 32 bytes.
    pub fn reply(order: ByteOrder, data: u8, sequence: u16, total: usize) -> WireResult<Self> {
        if total < 32 || !(total - 32).is_multiple_of(4) {
            return Err(WireError::bad_length("reply total", total as u32));
        }
        let mut bytes = vec![0u8; total];
        bytes[0] = 1;
        bytes[1] = data;
        bytes[2..4].copy_from_slice(&order.put_u16(sequence));
        let extra = ((total - 32) / 4) as u32;
        bytes[4..8].copy_from_slice(&order.put_u32(extra));
        Ok(Self {
            bytes,
            position: 8,
            order,
        })
    }

    pub fn position(&self) -> usize {
        self.position
    }

    fn need(&self, count: usize) -> WireResult<()> {
        if self.position + count > self.bytes.len() {
            return Err(WireError::bad_length(
                "reply write overflow",
                self.bytes.len() as u32,
            ));
        }
        Ok(())
    }

    pub fn write_u8(&mut self, value: u8) -> WireResult<()> {
        self.need(1)?;
        self.bytes[self.position] = value;
        self.position += 1;
        Ok(())
    }

    pub fn write_u16(&mut self, value: u16) -> WireResult<()> {
        self.need(2)?;
        self.bytes[self.position..self.position + 2].copy_from_slice(&self.order.put_u16(value));
        self.position += 2;
        Ok(())
    }

    pub fn write_u32(&mut self, value: u32) -> WireResult<()> {
        self.need(4)?;
        self.bytes[self.position..self.position + 4].copy_from_slice(&self.order.put_u32(value));
        self.position += 4;
        Ok(())
    }

    pub fn write_i16(&mut self, value: i16) -> WireResult<()> {
        self.write_u16(value as u16)
    }

    pub fn write_i32(&mut self, value: i32) -> WireResult<()> {
        self.write_u32(value as u32)
    }

    pub fn write_u64(&mut self, value: u64) -> WireResult<()> {
        self.need(8)?;
        self.bytes[self.position..self.position + 8].copy_from_slice(&self.order.put_u64(value));
        self.position += 8;
        Ok(())
    }

    pub fn write_i64(&mut self, value: i64) -> WireResult<()> {
        self.write_u64(value as u64)
    }

    /// Write zero padding. Unused outbound bytes are zero (C-6).
    pub fn pad(&mut self, count: usize) -> WireResult<()> {
        self.need(count)?;
        self.position += count;
        Ok(())
    }

    pub fn write_bytes(&mut self, value: &[u8]) -> WireResult<()> {
        self.need(value.len())?;
        self.bytes[self.position..self.position + value.len()].copy_from_slice(value);
        self.position += value.len();
        Ok(())
    }

    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}
