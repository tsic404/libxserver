//! Hand-written X11 semantics that deliberately live outside the generated
//! codecs (C-3). Generated codecs only order slots by bit; this module decides
//! whether a request's values and slot count are admissible.

use crate::generated::core::CW_MASK_DEFINED;
use crate::{WireError, WireResult};

/// `ChangeWindowAttributes` slot policy (C-7).
///
/// The frame is the complete request including its four-byte header. An
/// undefined mask bit is a value error; for a defined mask, a slot count that
/// differs from the set-bit count is a length error.
pub fn validate_change_window_attributes(frame_len: usize, value_mask: u32) -> WireResult<()> {
    if frame_len < 12 {
        return Err(WireError::bad_length(
            "ChangeWindowAttributes prefix",
            frame_len as u32,
        ));
    }
    let body = frame_len - 12;
    if !body.is_multiple_of(4) {
        return Err(WireError::bad_length(
            "ChangeWindowAttributes slots",
            body as u32,
        ));
    }
    let slots = (body / 4) as u32;
    let undefined = value_mask & !CW_MASK_DEFINED;
    if undefined != 0 {
        return Err(WireError::bad_value(
            "ChangeWindowAttributes undefined mask bit",
            value_mask,
        ));
    }
    if slots != value_mask.count_ones() {
        return Err(WireError::bad_length(
            "ChangeWindowAttributes slot count",
            slots,
        ));
    }
    Ok(())
}

/// Sequence numbers start at one and advance once per complete frame, carrying
/// the low 16 bits on the wire (C-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sequence(u16);

impl Sequence {
    pub fn new(start: u16) -> Self {
        Self(start)
    }

    pub fn current(self) -> u16 {
        self.0
    }

    pub fn advance(&mut self) -> u16 {
        let value = self.0;
        self.0 = self.0.wrapping_add(1);
        value
    }
}

/// X11 error codes used by the G1 wire proof.
pub const ERROR_CODE_BAD_VALUE: u8 = 2;
pub const ERROR_CODE_BAD_LENGTH: u8 = 16;

/// Encode a 32-byte X11 error envelope.
pub fn encode_error(
    order: crate::ByteOrder,
    code: u8,
    sequence: u16,
    bad_value: u32,
    major_opcode: u8,
    minor_opcode: u16,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 0;
    bytes[1] = code;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(bad_value));
    bytes[8..10].copy_from_slice(&order.put_u16(minor_opcode));
    bytes[10] = major_opcode;
    bytes
}
