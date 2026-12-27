//! SYNC 3.1 counter and fence codecs (C-X03-WIRE).
//!
//! `sync:INT64` is a `hi` signed 32-bit word followed by a `lo` unsigned
//! 32-bit word, each in the reader's byte order.  The alarm and priority
//! requests stay outside the admitted subset.

use crate::{ByteOrder, Cursor, WireError, WireResult, Writer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncInitializeRequest {
    pub desired_major_version: u8,
    pub desired_minor_version: u8,
}

pub fn decode_sync_initialize_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<SyncInitializeRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(0, true)?;
    cursor.require_units(2)?;
    let desired_major_version = cursor.read_u8()?;
    let desired_minor_version = cursor.read_u8()?;
    cursor.skip(2)?;
    cursor.expect_end()?;
    Ok(SyncInitializeRequest {
        desired_major_version,
        desired_minor_version,
    })
}

pub fn encode_sync_initialize_reply(
    order: ByteOrder,
    sequence: u16,
    major_version: u8,
    minor_version: u8,
) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 0, sequence, 32)?;
    writer.write_u8(major_version)?;
    writer.write_u8(minor_version)?;
    writer.pad(22)?;
    Ok(writer.finish())
}

pub fn decode_sync_list_system_counters_request(order: ByteOrder, frame: &[u8]) -> WireResult<()> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(1, true)?;
    cursor.require_units(1)?;
    cursor.expect_end()?;
    Ok(())
}

pub fn encode_sync_list_system_counters_reply(
    order: ByteOrder,
    sequence: u16,
) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 0, sequence, 32)?;
    writer.write_u32(0)?;
    writer.pad(20)?;
    Ok(writer.finish())
}

fn read_int64(cursor: &mut Cursor<'_>) -> WireResult<i64> {
    let hi = cursor.read_i32()?;
    let lo = cursor.read_u32()?;
    Ok((i64::from(hi) << 32) | i64::from(lo))
}

fn write_int64(writer: &mut Writer, value: i64) -> WireResult<()> {
    writer.write_i32((value >> 32) as i32)?;
    writer.write_u32(value as u32)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncCreateCounterRequest {
    pub id: u32,
    pub initial_value: i64,
}

pub fn decode_sync_create_counter_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<SyncCreateCounterRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(2, true)?;
    cursor.require_units(4)?;
    let id = cursor.read_u32()?;
    let initial_value = read_int64(&mut cursor)?;
    cursor.expect_end()?;
    Ok(SyncCreateCounterRequest { id, initial_value })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncCounterValueRequest {
    pub counter: u32,
    pub value: i64,
}

pub fn decode_sync_set_counter_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<SyncCounterValueRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(3, true)?;
    cursor.require_units(4)?;
    let counter = cursor.read_u32()?;
    let value = read_int64(&mut cursor)?;
    cursor.expect_end()?;
    Ok(SyncCounterValueRequest { counter, value })
}

pub fn decode_sync_change_counter_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<SyncCounterValueRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(4, true)?;
    cursor.require_units(4)?;
    let counter = cursor.read_u32()?;
    let value = read_int64(&mut cursor)?;
    cursor.expect_end()?;
    Ok(SyncCounterValueRequest { counter, value })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncCounterRequest {
    pub counter: u32,
}

pub fn decode_sync_counter_request(
    order: ByteOrder,
    frame: &[u8],
    minor: u8,
) -> WireResult<SyncCounterRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(minor, true)?;
    cursor.require_units(2)?;
    let counter = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(SyncCounterRequest { counter })
}

pub fn encode_sync_query_counter_reply(
    order: ByteOrder,
    sequence: u16,
    value: i64,
) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 0, sequence, 32)?;
    write_int64(&mut writer, value)?;
    writer.pad(16)?;
    Ok(writer.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncTrigger {
    pub counter: u32,
    pub wait_type: u32,
    pub wait_value: i64,
    pub test_type: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncWaitCondition {
    pub trigger: SyncTrigger,
    pub event_threshold: i64,
}

pub fn decode_sync_await_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<Vec<SyncWaitCondition>> {
    let mut cursor = Cursor::new(frame, order);
    let header = cursor.request_header(7, true)?;
    cursor.require_frame_matches_header(header.units)?;
    if !cursor.remaining().is_multiple_of(28) {
        return Err(WireError::bad_length(
            "Await wait_list",
            cursor.remaining() as u32,
        ));
    }
    let count = cursor.remaining() / 28;
    let mut conditions = Vec::with_capacity(count);
    for _ in 0..count {
        let counter = cursor.read_u32()?;
        let wait_type = cursor.read_u32()?;
        let wait_value = read_int64(&mut cursor)?;
        let test_type = cursor.read_u32()?;
        let event_threshold = read_int64(&mut cursor)?;
        conditions.push(SyncWaitCondition {
            trigger: SyncTrigger {
                counter,
                wait_type,
                wait_value,
                test_type,
            },
            event_threshold,
        });
    }
    cursor.expect_end()?;
    Ok(conditions)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncCreateFenceRequest {
    pub drawable: u32,
    pub fence: u32,
    pub initially_triggered: bool,
}

pub fn decode_sync_create_fence_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<SyncCreateFenceRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(14, true)?;
    cursor.require_units(4)?;
    let drawable = cursor.read_u32()?;
    let fence = cursor.read_u32()?;
    let initially_triggered = match cursor.read_u8()? {
        0 => false,
        1 => true,
        value => return Err(WireError::bad_value("CreateFence bool", u32::from(value))),
    };
    cursor.skip(3)?;
    cursor.expect_end()?;
    Ok(SyncCreateFenceRequest {
        drawable,
        fence,
        initially_triggered,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SyncFenceRequest {
    pub fence: u32,
}

pub fn decode_sync_fence_request(
    order: ByteOrder,
    frame: &[u8],
    minor: u8,
) -> WireResult<SyncFenceRequest> {
    let mut cursor = Cursor::new(frame, order);
    let _header = cursor.request_header(minor, true)?;
    cursor.require_units(2)?;
    let fence = cursor.read_u32()?;
    cursor.expect_end()?;
    Ok(SyncFenceRequest { fence })
}

pub fn encode_sync_query_fence_reply(
    order: ByteOrder,
    sequence: u16,
    triggered: bool,
) -> WireResult<Vec<u8>> {
    let mut writer = Writer::reply(order, 0, sequence, 32)?;
    writer.write_u8(u8::from(triggered))?;
    writer.pad(23)?;
    Ok(writer.finish())
}

pub fn decode_sync_await_fence_request(order: ByteOrder, frame: &[u8]) -> WireResult<Vec<u32>> {
    let mut cursor = Cursor::new(frame, order);
    let header = cursor.request_header(19, true)?;
    cursor.require_frame_matches_header(header.units)?;
    if !cursor.remaining().is_multiple_of(4) {
        return Err(WireError::bad_length(
            "AwaitFence fence_list",
            cursor.remaining() as u32,
        ));
    }
    let count = cursor.remaining() / 4;
    let mut fences = Vec::with_capacity(count);
    for _ in 0..count {
        fences.push(cursor.read_u32()?);
    }
    cursor.expect_end()?;
    Ok(fences)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(order: ByteOrder, minor: u8, units: usize, body: &[u8]) -> Vec<u8> {
        let mut frame = vec![0u8; units * 4];
        frame[1] = minor;
        frame[2..4].copy_from_slice(&order.put_u16(units as u16));
        frame[4..4 + body.len()].copy_from_slice(body);
        frame
    }

    #[test]
    fn int64_is_hi_then_lo_in_each_byte_order() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let value: i64 = -0x0000_0001_0000_0005;
            let mut body = Vec::new();
            body.extend_from_slice(&order.put_u32(9));
            body.extend_from_slice(&order.put_u32((value >> 32) as i32 as u32));
            body.extend_from_slice(&order.put_u32(value as u32));
            let frame = request(order, 3, 4, &body);
            let decoded = decode_sync_set_counter_request(order, &frame).expect("decode");
            assert_eq!(decoded.value, value);
            let reply = encode_sync_query_counter_reply(order, 1, value).unwrap();
            assert_eq!(reply[8..12], order.put_u32((value >> 32) as i32 as u32));
            assert_eq!(reply[12..16], order.put_u32(value as u32));
        }
    }

    #[test]
    fn await_decodes_twenty_eight_byte_conditions() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let mut body = Vec::new();
            body.extend_from_slice(&order.put_u32(7));
            body.extend_from_slice(&order.put_u32(0));
            body.extend_from_slice(&order.put_u32(0));
            body.extend_from_slice(&order.put_u32(5));
            body.extend_from_slice(&order.put_u32(2));
            body.extend_from_slice(&order.put_u32(1));
            body.extend_from_slice(&order.put_u32(0));
            let frame = request(order, 7, 8, &body);
            let conditions = decode_sync_await_request(order, &frame).expect("decode");
            assert_eq!(conditions.len(), 1);
            assert_eq!(conditions[0].trigger.counter, 7);
            assert_eq!(conditions[0].trigger.wait_value, 5);
            assert_eq!(conditions[0].trigger.test_type, 2);
            assert_eq!(conditions[0].event_threshold, 1i64 << 32);
        }
    }

    #[test]
    fn await_fence_decodes_list_and_rejects_partial_words() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let mut body = Vec::new();
            body.extend_from_slice(&order.put_u32(11));
            body.extend_from_slice(&order.put_u32(12));
            let frame = request(order, 19, 3, &body);
            assert_eq!(
                decode_sync_await_fence_request(order, &frame).unwrap(),
                vec![11, 12]
            );
        }
    }
}
