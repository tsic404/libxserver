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

    pub fn u64(mut self, order: Order, value: u64) -> Self {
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
    pub fn u64(self, bytes: &[u8]) -> u64 {
        let array: [u8; 8] = bytes[..8].try_into().expect("8-byte field");
        match self {
            Order::Le => u64::from_le_bytes(array),
            Order::Be => u64::from_be_bytes(array),
        }
    }

    pub fn put_u16(self, value: u16) -> [u8; 2] {
        match self {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        }
    }

    pub fn put_u32(self, value: u32) -> [u8; 4] {
        match self {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        }
    }

    pub fn put_u64(self, value: u64) -> [u8; 8] {
        match self {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        }
    }

    pub fn wire(self) -> xserver_wire::ByteOrder {
        match self {
            Order::Le => xserver_wire::ByteOrder::Little,
            Order::Be => xserver_wire::ByteOrder::Big,
        }
    }
}
