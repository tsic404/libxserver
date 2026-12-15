//! MIT-SHM `shm_fd` tier codecs (X04).
//!
//! The two requests carry a file descriptor outside the byte stream: the
//! descriptor travels as `SCM_RIGHTS` alongside the request's first byte and
//! is therefore never part of the wire layout here (X04).  Only the remaining
//! fields are encoded and decoded.

use crate::{ByteOrder, WireError, WireResult};

/// `AttachFd` (minor 6): `shmseg`, then `read_only` as a `BOOL` plus padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachFdRequest {
    pub shmseg: u32,
    pub read_only: bool,
}

pub fn decode_attach_fd_request(order: ByteOrder, frame: &[u8]) -> WireResult<AttachFdRequest> {
    if frame.len() != 12 {
        return Err(WireError::bad_length(
            "AttachFd frame length",
            frame.len() as u32,
        ));
    }
    if frame[0] == 0 || frame[1] != 6 {
        return Err(WireError::bad_request("AttachFd opcode"));
    }
    if order.u16([frame[2], frame[3]]) != 3 {
        return Err(WireError::bad_length(
            "AttachFd declared length",
            u32::from(order.u16([frame[2], frame[3]])),
        ));
    }
    let read_only = match frame[8] {
        0 => false,
        1 => true,
        other => return Err(WireError::bad_value("AttachFd read_only", u32::from(other))),
    };
    Ok(AttachFdRequest {
        shmseg: order.u32([frame[4], frame[5], frame[6], frame[7]]),
        read_only,
    })
}

/// `CreateSegment` (minor 7): `shmseg`, `size`, then `read_only` and padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateSegmentRequest {
    pub shmseg: u32,
    pub size: u32,
    pub read_only: bool,
}

pub fn decode_create_segment_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<CreateSegmentRequest> {
    if frame.len() != 16 {
        return Err(WireError::bad_length(
            "CreateSegment frame length",
            frame.len() as u32,
        ));
    }
    if frame[0] == 0 || frame[1] != 7 {
        return Err(WireError::bad_request("CreateSegment opcode"));
    }
    if order.u16([frame[2], frame[3]]) != 4 {
        return Err(WireError::bad_length(
            "CreateSegment declared length",
            u32::from(order.u16([frame[2], frame[3]])),
        ));
    }
    let read_only = match frame[12] {
        0 => false,
        1 => true,
        other => {
            return Err(WireError::bad_value(
                "CreateSegment read_only",
                u32::from(other),
            ))
        }
    };
    Ok(CreateSegmentRequest {
        shmseg: order.u32([frame[4], frame[5], frame[6], frame[7]]),
        size: order.u32([frame[8], frame[9], frame[10], frame[11]]),
        read_only,
    })
}

/// `CreateSegment` reply: one descriptor follows the envelope as `SCM_RIGHTS`,
/// so the reply body only reports `nfd` (X04).
pub fn encode_create_segment_reply(order: ByteOrder, sequence: u16) -> Vec<u8> {
    let mut reply = vec![0u8; 32];
    reply[0] = 1;
    reply[2..4].copy_from_slice(&order.put_u16(sequence));
    reply[8] = 1; // nfd
    reply
}
