//! Independent expected-byte construction for acceptance records. These
//! helpers encode X11 fields with the standard library's byte-order
//! conversions; they never call the libxserver codecs.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Le,
    Be,
}

#[derive(Debug, Default)]
pub struct Raw {
    bytes: Vec<u8>,
}

impl Raw {
    pub fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    pub fn u8(mut self, value: u8) -> Self {
        self.bytes.push(value);
        self
    }

    pub fn u16(mut self, order: Order, value: u16) -> Self {
        self.bytes.extend_from_slice(&match order {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        });
        self
    }

    pub fn u32(mut self, order: Order, value: u32) -> Self {
        self.bytes.extend_from_slice(&match order {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        });
        self
    }

    pub fn i16(self, order: Order, value: i16) -> Self {
        self.u16(order, value as u16)
    }

    pub fn pad(mut self, count: usize) -> Self {
        self.bytes.extend(std::iter::repeat_n(0u8, count));
        self
    }

    pub fn fill(mut self, value: u8, count: usize) -> Self {
        self.bytes.extend(std::iter::repeat_n(value, count));
        self
    }

    pub fn raw(mut self, bytes: &[u8]) -> Self {
        self.bytes.extend_from_slice(bytes);
        self
    }

    pub fn done(self) -> Vec<u8> {
        self.bytes
    }
}

impl Order {
    pub fn wire(self) -> xserver_wire::ByteOrder {
        match self {
            Order::Le => xserver_wire::ByteOrder::Little,
            Order::Be => xserver_wire::ByteOrder::Big,
        }
    }
}
