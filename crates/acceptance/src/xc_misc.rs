//! Independent XC-MISC request builders and reply readers (C-34, C-35).
//!
//! Expected field offsets come from the XC-MISC 1.1 wire layout; these
//! helpers never call libxserver's generated codecs.

use crate::wirebytes::{Order, Raw};

pub fn get_version_request(
    order: Order,
    major: u8,
    client_major: u16,
    client_minor: u16,
) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(0)
        .u16(order, 2)
        .u16(order, client_major)
        .u16(order, client_minor)
        .done()
}

pub fn get_range_request(order: Order, major: u8) -> Vec<u8> {
    Raw::new().u8(major).u8(1).u16(order, 1).done()
}

pub fn get_list_request(order: Order, major: u8, count: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(2)
        .u16(order, 2)
        .u32(order, count)
        .done()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XidRange {
    pub start: u32,
    pub count: u32,
}

pub fn parse_version(order: Order, reply: &[u8]) -> Result<(u16, u16), String> {
    if reply.len() != 32 || reply[0] != 1 || reply[1] != 0 {
        return Err(format!(
            "{order:?} GetVersion reply shape len {} type {} pad {}",
            reply.len(),
            reply[0],
            reply[1]
        ));
    }
    if order.u32(&reply[4..8]) != 0 {
        return Err(format!("{order:?} GetVersion reply length"));
    }
    Ok((order.u16(&reply[8..10]), order.u16(&reply[10..12])))
}

pub fn parse_range(order: Order, reply: &[u8]) -> Result<XidRange, String> {
    if reply.len() != 32 || reply[0] != 1 || reply[1] != 0 {
        return Err(format!(
            "{order:?} GetXIDRange reply shape len {} type {} pad {}",
            reply.len(),
            reply[0],
            reply[1]
        ));
    }
    if order.u32(&reply[4..8]) != 0 {
        return Err(format!("{order:?} GetXIDRange reply length"));
    }
    Ok(XidRange {
        start: order.u32(&reply[8..12]),
        count: order.u32(&reply[12..16]),
    })
}

pub fn parse_list(order: Order, reply: &[u8]) -> Result<Vec<u32>, String> {
    if reply.len() < 32 || reply[0] != 1 || reply[1] != 0 {
        return Err(format!(
            "{order:?} GetXIDList reply shape len {} type {} pad {}",
            reply.len(),
            reply[0],
            reply[1]
        ));
    }
    let ids_len = order.u32(&reply[8..12]) as usize;
    let units = order.u32(&reply[4..8]) as usize;
    if ids_len != units {
        return Err(format!(
            "{order:?} GetXIDList ids_len {ids_len} differs from reply units {units}"
        ));
    }
    if reply.len() != 32 + ids_len * 4 {
        return Err(format!(
            "{order:?} GetXIDList frame len {} for {ids_len} IDs",
            reply.len()
        ));
    }
    if reply[12..32].iter().any(|byte| *byte != 0) {
        return Err(format!("{order:?} GetXIDList reply padding"));
    }
    let mut ids = Vec::with_capacity(ids_len);
    for index in 0..ids_len {
        let offset = 32 + index * 4;
        ids.push(order.u32(&reply[offset..offset + 4]));
    }
    Ok(ids)
}

pub fn create_window(order: Order, wid: u32, parent: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(1)
        .u8(0)
        .u16(order, 8)
        .u32(order, wid)
        .u32(order, parent)
        .i16(order, 0)
        .i16(order, 0)
        .u16(order, width)
        .u16(order, height)
        .u16(order, 0)
        .u16(order, 1)
        .u32(order, 0)
        .u32(order, 0)
        .done()
}

pub fn map_window(order: Order, wid: u32) -> Vec<u8> {
    Raw::new().u8(8).u8(0).u16(order, 2).u32(order, wid).done()
}

pub fn destroy_window(order: Order, wid: u32) -> Vec<u8> {
    Raw::new().u8(4).u8(0).u16(order, 2).u32(order, wid).done()
}

pub fn create_pixmap(order: Order, pid: u32, drawable: u32, width: u16, height: u16) -> Vec<u8> {
    Raw::new()
        .u8(53)
        .u8(24)
        .u16(order, 4)
        .u32(order, pid)
        .u32(order, drawable)
        .u16(order, width)
        .u16(order, height)
        .done()
}

pub fn free_pixmap(order: Order, pid: u32) -> Vec<u8> {
    Raw::new().u8(54).u8(0).u16(order, 2).u32(order, pid).done()
}

pub fn create_gc(order: Order, cid: u32, drawable: u32) -> Vec<u8> {
    Raw::new()
        .u8(55)
        .u8(0)
        .u16(order, 4)
        .u32(order, cid)
        .u32(order, drawable)
        .u32(order, 0)
        .done()
}

pub fn free_gc(order: Order, cid: u32) -> Vec<u8> {
    Raw::new().u8(60).u8(0).u16(order, 2).u32(order, cid).done()
}

pub fn get_geometry(order: Order, drawable: u32) -> Vec<u8> {
    Raw::new()
        .u8(14)
        .u8(0)
        .u16(order, 2)
        .u32(order, drawable)
        .done()
}
