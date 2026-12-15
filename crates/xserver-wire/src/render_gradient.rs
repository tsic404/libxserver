//! RENDER `CreateLinearGradient` (34) request codec (C-62, C-64, C-70).
//!
//! The flat generator emits requests whose body is a fixed record or a single
//! primitive list. The gradient request carries a `POINTFIX` pair, a counted
//! stop-position array followed by a counted color array, so its codec lives
//! here, written from the locked `render.xml` and the 0.11 protocol text.
//!
//! The declared stop count is checked against the frame before any allocation:
//! a count that does not match the payload is `BadLength`, never a large
//! reservation (C-5, C-25).

use crate::generated::extension::COLOR;
use crate::{ByteOrder, Cursor, WireError, WireResult};

/// Bytes of one `FIXED` stop position.
const STOP_FIXED_BYTES: usize = 4;
/// Bytes of one `COLOR` stop color.
const STOP_COLOR_BYTES: usize = 8;
/// Bytes one stop occupies across both parallel arrays.
const STOP_BYTES: usize = STOP_FIXED_BYTES + STOP_COLOR_BYTES;
/// Units of the fixed prefix: header, Picture, two `POINTFIX`, stop count.
const FIXED_PREFIX_UNITS: usize = 7;

/// One gradient stop: a signed 16.16 position and four 16-bit channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinearGradientStop {
    pub position: i32,
    pub color: COLOR,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateLinearGradientRequest {
    pub picture: u32,
    /// First endpoint in 16.16 source coordinates.
    pub p1: (i32, i32),
    /// Second endpoint in 16.16 source coordinates.
    pub p2: (i32, i32),
    /// Stop positions and colors in wire order; any count is decoded here and
    /// the admitted two-stop subset is decided by the handler (C-64, C-70).
    pub stops: Vec<LinearGradientStop>,
}

pub fn decode_create_linear_gradient_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<CreateLinearGradientRequest> {
    let mut c = Cursor::new(frame, order);
    let header = c.request_header(34, true)?;
    c.require_frame_matches_header(header.units)?;
    if (header.units as usize) < FIXED_PREFIX_UNITS {
        return Err(WireError::bad_length(
            "linear gradient prefix",
            header.units as u32,
        ));
    }
    let picture = c.read_u32()?;
    let p1 = (c.read_i32()?, c.read_i32()?);
    let p2 = (c.read_i32()?, c.read_i32()?);
    let num_stops = c.read_u32()? as usize;
    let remaining = c.remaining();
    let expected = num_stops.checked_mul(STOP_BYTES);
    if expected != Some(remaining) {
        return Err(WireError::bad_length("gradient stops", remaining as u32));
    }
    let mut positions = Vec::with_capacity(num_stops);
    for _ in 0..num_stops {
        positions.push(c.read_i32()?);
    }
    let mut stops = Vec::with_capacity(num_stops);
    for position in positions {
        let color = COLOR {
            red: c.read_u16()?,
            green: c.read_u16()?,
            blue: c.read_u16()?,
            alpha: c.read_u16()?,
        };
        stops.push(LinearGradientStop { position, color });
    }
    c.expect_end()?;
    Ok(CreateLinearGradientRequest {
        picture,
        p1,
        p2,
        stops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WireErrorKind;

    fn put_u16(bytes: &mut Vec<u8>, order: ByteOrder, value: u16) {
        bytes.extend_from_slice(&match order {
            ByteOrder::Little => value.to_le_bytes(),
            ByteOrder::Big => value.to_be_bytes(),
        });
    }

    fn put_u32(bytes: &mut Vec<u8>, order: ByteOrder, value: u32) {
        bytes.extend_from_slice(&match order {
            ByteOrder::Little => value.to_le_bytes(),
            ByteOrder::Big => value.to_be_bytes(),
        });
    }

    fn frame(order: ByteOrder, minor: u8, body: &[u8]) -> Vec<u8> {
        let units = (4 + body.len()) / 4;
        let mut bytes = vec![0x80, minor];
        put_u16(&mut bytes, order, units as u16);
        bytes.extend_from_slice(body);
        bytes
    }

    fn prefix(order: ByteOrder, picture: u32, stops: u32) -> Vec<u8> {
        let mut body = Vec::new();
        put_u32(&mut body, order, picture);
        for value in [0i32, 32768, 131072, 32768] {
            put_u32(&mut body, order, value as u32);
        }
        put_u32(&mut body, order, stops);
        body
    }

    #[test]
    fn gradient_codec__decodes_parallel_stop_arrays_in_both_byte_orders() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let mut body = prefix(order, 0x1234_5678, 2);
            for position in [0i32, 65536] {
                put_u32(&mut body, order, position as u32);
            }
            for (red, green, blue, alpha) in [
                (0x1111, 0x2222, 0x3333, 0x4444),
                (0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD),
            ] {
                for channel in [red, green, blue, alpha] {
                    put_u16(&mut body, order, channel);
                }
            }
            let request = decode_create_linear_gradient_request(order, &frame(order, 34, &body))
                .expect("valid gradient frame");
            assert_eq!(request.picture, 0x1234_5678);
            assert_eq!(request.p1, (0, 32768));
            assert_eq!(request.p2, (131072, 32768));
            assert_eq!(request.stops.len(), 2);
            assert_eq!(request.stops[1].position, 65536);
            assert_eq!(request.stops[1].color.red, 0xAAAA);
            assert_eq!(request.stops[1].color.alpha, 0xDDDD);
        }
    }

    #[test]
    fn gradient_codec__rejects_mismatched_counts_before_allocation() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            // Two declared stops with only one stop of payload.
            let mut body = prefix(order, 1, 2);
            put_u32(&mut body, order, 0);
            put_u32(&mut body, order, 65536);
            for channel in [1u16, 2, 3, 4] {
                put_u16(&mut body, order, channel);
            }
            let error = decode_create_linear_gradient_request(order, &frame(order, 34, &body))
                .expect_err("short stop payload");
            assert_eq!(error.kind, WireErrorKind::BadLength);

            // A huge declared count with no payload is a length error, not a
            // reservation.
            let body = prefix(order, 1, u32::MAX);
            let error = decode_create_linear_gradient_request(order, &frame(order, 34, &body))
                .expect_err("unbacked stop count");
            assert_eq!(error.kind, WireErrorKind::BadLength);

            // A frame shorter than the fixed prefix.
            let mut short = Vec::new();
            put_u32(&mut short, order, 1);
            let error = decode_create_linear_gradient_request(order, &frame(order, 34, &short))
                .expect_err("short prefix");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }
}
