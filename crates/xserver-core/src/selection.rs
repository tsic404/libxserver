//! Core selection conversion routing (C-164).
//!
//! Ownership itself lives in `server.rs` (C-140, C-163); this module only
//! routes `ConvertSelection` to the recorded owner.  Selection payloads never
//! enter the server: the request becomes one `SelectionRequest` and the owner
//! answers through an ordinary property plus `SelectionNotify` (C-49, C-143,
//! C-144).

use xserver_wire::generated::core::{decode_convert_selection_request, ERROR_ATOM, ERROR_WINDOW};
use xserver_wire::ByteOrder;

use crate::server::{ClientId, ClientState, Server};

impl Server {
    /// `ConvertSelection` (24): route one `SelectionRequest` to the live
    /// owner, or answer an unowned selection with property `None` (C-164).
    pub(crate) fn convert_selection(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_convert_selection_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 24, 0, error);
                return;
            }
        };
        if !self.atoms.is_defined(request.selection) {
            self.send_error(id, ERROR_ATOM, sequence, request.selection, 24, 0);
            return;
        }
        if !self.atoms.is_defined(request.target) {
            self.send_error(id, ERROR_ATOM, sequence, request.target, 24, 0);
            return;
        }
        if !self.windows.contains_key(&request.requestor) {
            self.send_error(id, ERROR_WINDOW, sequence, request.requestor, 24, 0);
            return;
        }
        let owner = self
            .selection_owners
            .get(&request.selection)
            .map(|owner| owner.window)
            .unwrap_or(0);
        if let Some(owner_client) = self.selection_window_client(owner) {
            self.send_event(owner_client, Some((id, sequence)), |order, seq| {
                selection_request_event(
                    order,
                    seq,
                    request.time,
                    owner,
                    request.requestor,
                    request.selection,
                    request.target,
                    request.property,
                )
            });
            return;
        }
        // An unowned selection is answered, not rejected (C-164).
        if let Some(requestor_client) = self.selection_window_client(request.requestor) {
            self.send_event(requestor_client, Some((id, sequence)), |order, seq| {
                selection_notify_event(
                    order,
                    seq,
                    request.time,
                    request.requestor,
                    request.selection,
                    request.target,
                    0,
                )
            });
        }
    }

    /// A client `SendEvent` carrying `SelectionNotify`: the owner's handshake
    /// answer to `ConvertSelection` (C-164).  Re-encode the fields in each
    /// recipient's byte order and sequence (C-6, C-144).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_synthetic_selection_notify(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        destination: u32,
        event_mask: u32,
        propagate: bool,
        payload: &[u8],
    ) {
        let field = |offset: usize| {
            order.u32([
                payload[offset],
                payload[offset + 1],
                payload[offset + 2],
                payload[offset + 3],
            ])
        };
        let time = field(4);
        let requestor = field(8);
        let selection = field(12);
        let target = field(16);
        let property = field(20);
        let targets = self.send_event_targets(destination, event_mask, propagate);
        for client in targets {
            self.send_event(client, Some((id, sequence)), |recipient, seq| {
                let mut bytes = selection_notify_event(
                    recipient, seq, time, requestor, selection, target, property,
                );
                bytes[0] |= 0x80;
                bytes
            });
        }
    }

    /// The connection that owns a live window, if any.
    fn selection_window_client(&self, window: u32) -> Option<ClientId> {
        if window == 0 {
            return None;
        }
        let owner = self.windows.get(&window)?.owner?;
        let client = self.clients.get(&owner)?;
        (client.state == ClientState::Active).then_some(owner)
    }
}

/// `SelectionRequest` (30) as `ConvertSelection` routes it to the owner.
#[allow(clippy::too_many_arguments)]
fn selection_request_event(
    order: ByteOrder,
    sequence: u16,
    time: u32,
    owner: u32,
    requestor: u32,
    selection: u32,
    target: u32,
    property: u32,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 30;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(time));
    bytes[8..12].copy_from_slice(&order.put_u32(owner));
    bytes[12..16].copy_from_slice(&order.put_u32(requestor));
    bytes[16..20].copy_from_slice(&order.put_u32(selection));
    bytes[20..24].copy_from_slice(&order.put_u32(target));
    bytes[24..28].copy_from_slice(&order.put_u32(property));
    bytes
}

/// `SelectionNotify` (31) with the agreed property, or `None` when unowned.
fn selection_notify_event(
    order: ByteOrder,
    sequence: u16,
    time: u32,
    requestor: u32,
    selection: u32,
    target: u32,
    property: u32,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 31;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(time));
    bytes[8..12].copy_from_slice(&order.put_u32(requestor));
    bytes[12..16].copy_from_slice(&order.put_u32(selection));
    bytes[16..20].copy_from_slice(&order.put_u32(target));
    bytes[20..24].copy_from_slice(&order.put_u32(property));
    bytes
}
