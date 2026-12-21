//! XFIXES selection notifications, region resources and GC region clips
//! (C-72–C-76, C-165).
//!
//! Regions are owned values: an operand must name a live region of the
//! requesting connection, and a GC clip keeps a snapshot so destroying the
//! source region never changes the installed clip.  Geometry is evaluated
//! before clipping to the pixman 16-bit domain `[-32768, 32767)`.

use xserver_wire::generated::core::{
    ERROR_ALLOC, ERROR_ATOM, ERROR_CURSOR, ERROR_GCONTEXT, ERROR_IDCHOICE, ERROR_IMPLEMENTATION,
    ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};
use xserver_wire::generated::extension::{
    decode_copy_region_request, decode_create_region_request, decode_destroy_region_request,
    decode_fetch_region_request, decode_intersect_region_request, decode_region_extents_request,
    decode_select_selection_input_request, decode_set_cursor_name_request,
    decode_set_gcclip_region_request, decode_subtract_region_request,
    decode_translate_region_request, decode_union_region_request,
    decode_xfixes_query_version_request, encode_fetch_region_reply,
    encode_xfixes_query_version_reply, FetchRegionReply, XFixesQueryVersionReply, RECTANGLE,
    SELECTION_EVENT_MASK_MASK_DEFINED,
};
use xserver_wire::ByteOrder;

use crate::region::{Region, RegionRect};
use crate::server::{ClientId, GcRegionClip, Server};

/// Exclusive upper edge of the pixman 16-bit region domain.
const DOMAIN_LIMIT: i32 = 32767;
/// Inclusive lower edge of the pixman 16-bit region domain.
const DOMAIN_MIN: i32 = -32768;

/// `SelectionNotify` subtype for a committed owner change (C-165).
pub(crate) const SELECTION_SET_OWNER: u8 = 0;
/// `SelectionNotify` subtype for the owner window disappearing.
pub(crate) const SELECTION_WINDOW_DESTROY: u8 = 1;
/// `SelectionNotify` subtype for the owner connection closing.
pub(crate) const SELECTION_CLIENT_CLOSE: u8 = 2;

pub(crate) struct RegionResource {
    pub(crate) owner: ClientId,
    pub(crate) region: Region,
}

/// The pixman 16-bit region domain as one rectangle (C-73).
fn domain_region() -> Region {
    Region::from_rect(RegionRect::new(
        DOMAIN_MIN,
        DOMAIN_MIN,
        (DOMAIN_LIMIT - DOMAIN_MIN) as u32,
        (DOMAIN_LIMIT - DOMAIN_MIN) as u32,
    ))
}

fn clip_to_domain(region: Region) -> Region {
    region.intersect(&domain_region())
}

fn wire_rect(rect: &RECTANGLE) -> RegionRect {
    RegionRect::new(
        rect.x as i32,
        rect.y as i32,
        rect.width as u32,
        rect.height as u32,
    )
}

fn to_wire_rect(rect: RegionRect) -> RECTANGLE {
    RECTANGLE {
        x: rect.x as i16,
        y: rect.y as i16,
        width: rect.width.min(u32::from(u16::MAX)) as u16,
        height: rect.height.min(u32::from(u16::MAX)) as u16,
    }
}

/// Map a region into the `FetchRegion` wire view (ADR-011 A).  Exact extents
/// and rectangles are kept when every origin and span fits.  Otherwise return
/// one enclosing rectangle with the same extents, moving only a minimum axis
/// coordinate greater than 32767 back to 32767 and keeping both far edges.
/// `None` means the enclosing span exceeds CARD16 and the reply is
/// `BadImplementation` without changing the region.
fn wire_region(region: &Region) -> Option<(RECTANGLE, Vec<RECTANGLE>)> {
    let Some(bounds) = region.extents() else {
        return Some((
            RECTANGLE {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            Vec::new(),
        ));
    };
    let x0 = bounds.x.min(i32::from(i16::MAX));
    let y0 = bounds.y.min(i32::from(i16::MAX));
    let x1 = bounds.x.saturating_add(bounds.width as i32);
    let y1 = bounds.y.saturating_add(bounds.height as i32);
    let width = (x1 - x0).clamp(0, i32::from(u16::MAX)) as u32;
    let height = (y1 - y0).clamp(0, i32::from(u16::MAX)) as u32;
    let exact = region.rects().iter().all(|rect| {
        i16::try_from(rect.x).is_ok()
            && i16::try_from(rect.y).is_ok()
            && rect.width <= u32::from(u16::MAX)
            && rect.height <= u32::from(u16::MAX)
    }) && i16::try_from(bounds.x).is_ok()
        && i16::try_from(bounds.y).is_ok();
    if exact
        && (x1 - bounds.x) <= i32::from(u16::MAX) as i32
        && (y1 - bounds.y) <= i32::from(u16::MAX) as i32
    {
        return Some((
            to_wire_rect(bounds),
            region.rects().iter().copied().map(to_wire_rect).collect(),
        ));
    }
    if (x1 - x0) > i32::from(u16::MAX) as i32 || (y1 - y0) > i32::from(u16::MAX) as i32 {
        return None;
    }
    let area = RegionRect::new(x0, y0, width, height);
    Some((to_wire_rect(area), vec![to_wire_rect(area)]))
}

impl Server {
    fn xfixes_error_code(&self) -> u8 {
        self.registry
            .find_name(b"XFIXES")
            .and_then(|extension| extension.error_base)
            .unwrap_or(128)
    }

    pub(crate) fn bad_region(
        &mut self,
        id: ClientId,
        sequence: u16,
        bad: u32,
        opcode: u8,
        minor: u16,
    ) {
        let code = self.xfixes_error_code();
        self.send_error(id, code, sequence, bad, opcode, minor);
    }

    /// A region operand must be live and owned by the requesting connection
    /// (C-75). `None` is only accepted where a request explicitly allows it.
    pub(crate) fn region_owned(&self, id: ClientId, region: u32) -> bool {
        self.regions
            .get(&region)
            .map(|resource| resource.owner == id)
            .unwrap_or(false)
    }

    pub(crate) fn region_value(&self, region: u32) -> Option<Region> {
        self.regions
            .get(&region)
            .map(|resource| resource.region.clone())
    }

    fn xfixes_selection_ready(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.xfixes_version)
            .map(|(major, _)| major >= 1)
            .unwrap_or(false)
    }
    fn xfixes_region_ready(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.xfixes_version)
            .map(|(major, _)| major >= 2)
            .unwrap_or(false)
    }

    pub(crate) fn handle_xfixes(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => self.xfixes_query_version(id, order, sequence, opcode, minor, frame),
            2 => {
                if !self.xfixes_selection_ready(id) {
                    // Selection input is part of the 1.0 declaration (C-72).
                    self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
                    return;
                }
                self.xfixes_select_selection_input(id, order, sequence, opcode, frame);
            }
            5 | 10 | 12 | 13 | 14 | 15 | 17 | 18 | 19 | 20 | 23 => {
                if !self.xfixes_region_ready(id) {
                    // The region set and the cursor name are the 2.0
                    // declaration (C-72, C-207).
                    self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
                    return;
                }
                match minor {
                    5 => self.xfixes_create_region(id, order, sequence, opcode, frame),
                    10 => self.xfixes_destroy_region(id, order, sequence, opcode, frame),
                    12 => self.xfixes_copy_region(id, order, sequence, opcode, frame),
                    13 => self.xfixes_union_region(id, order, sequence, opcode, frame),
                    14 => self.xfixes_intersect_region(id, order, sequence, opcode, frame),
                    15 => self.xfixes_subtract_region(id, order, sequence, opcode, frame),
                    17 => self.xfixes_translate_region(id, order, sequence, opcode, frame),
                    18 => self.xfixes_region_extents(id, order, sequence, opcode, frame),
                    19 => self.xfixes_fetch_region(id, order, sequence, opcode, frame),
                    20 => self.xfixes_set_gc_clip_region(id, order, sequence, opcode, frame),
                    _ => self.xfixes_set_cursor_name(id, order, sequence, opcode, frame),
                }
            }
            _ => self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor),
        }
    }

    fn xfixes_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_xfixes_query_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        // Cap the offered pair at 2.0 in major/minor order (C-72).
        let (major, version_minor) = if request.client_major_version < 2 {
            (
                request.client_major_version,
                request.client_minor_version.min(u16::MAX as u32),
            )
        } else {
            (2, 0)
        };
        if let Some(client) = self.clients.get_mut(&id) {
            client.xfixes_version = Some((major as u16, version_minor as u16));
        }
        let reply = XFixesQueryVersionReply {
            major_version: major,
            minor_version: version_minor,
        };
        match encode_xfixes_query_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn xfixes_create_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_create_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 5, error);
                return;
            }
        };
        let claimed = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.region) && !self.resource_used(request.region))
            .unwrap_or(false);
        if !claimed {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.region, opcode, 5);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 5);
            return;
        }
        let region = clip_to_domain(Region::from_rects(request.rectangles.iter().map(wire_rect)));
        self.regions
            .insert(request.region, RegionResource { owner: id, region });
        self.consume_grant(id, request.region);
    }

    fn xfixes_destroy_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_destroy_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 10, error);
                return;
            }
        };
        if !self.region_owned(id, request.region) {
            self.bad_region(id, sequence, request.region, opcode, 10);
            return;
        }
        self.regions.remove(&request.region);
    }

    fn xfixes_copy_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_copy_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 12, error);
                return;
            }
        };
        if !self.region_owned(id, request.source) {
            self.bad_region(id, sequence, request.source, opcode, 12);
            return;
        }
        if !self.region_owned(id, request.destination) {
            self.bad_region(id, sequence, request.destination, opcode, 12);
            return;
        }
        // The source is read before the destination is replaced, so an alias
        // copies the pre-request value (C-74).
        let source = self.region_value(request.source).unwrap_or_default();
        if let Some(resource) = self.regions.get_mut(&request.destination) {
            resource.region = source;
        }
    }

    /// Validate the two sources and the destination, then run `operation` on
    /// snapshots before replacing the destination (C-74).
    fn xfixes_binary_region(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        minor: u16,
        first_source: u32,
        second_source: u32,
        destination: u32,
        operation: fn(&Region, &Region) -> Region,
    ) {
        if !self.region_owned(id, first_source) {
            self.bad_region(id, sequence, first_source, opcode, minor);
            return;
        }
        if !self.region_owned(id, second_source) {
            self.bad_region(id, sequence, second_source, opcode, minor);
            return;
        }
        if !self.region_owned(id, destination) {
            self.bad_region(id, sequence, destination, opcode, minor);
            return;
        }
        let left = self.region_value(first_source).unwrap_or_default();
        let right = self.region_value(second_source).unwrap_or_default();
        let result = operation(&left, &right);
        if let Some(resource) = self.regions.get_mut(&destination) {
            resource.region = result;
        }
    }

    fn xfixes_union_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_union_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 13, error);
                return;
            }
        };
        self.xfixes_binary_region(
            id,
            sequence,
            opcode,
            13,
            request.source1,
            request.source2,
            request.destination,
            Region::union,
        );
    }

    fn xfixes_intersect_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_intersect_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 14, error);
                return;
            }
        };
        self.xfixes_binary_region(
            id,
            sequence,
            opcode,
            14,
            request.source1,
            request.source2,
            request.destination,
            Region::intersect,
        );
    }

    fn xfixes_subtract_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_subtract_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 15, error);
                return;
            }
        };
        self.xfixes_binary_region(
            id,
            sequence,
            opcode,
            15,
            request.source1,
            request.source2,
            request.destination,
            Region::subtract,
        );
    }

    fn xfixes_translate_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_translate_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 17, error);
                return;
            }
        };
        if !self.region_owned(id, request.region) {
            self.bad_region(id, sequence, request.region, opcode, 17);
            return;
        }
        let moved = self
            .region_value(request.region)
            .unwrap_or_default()
            .translate(request.dx as i32, request.dy as i32);
        let clipped = clip_to_domain(moved);
        if let Some(resource) = self.regions.get_mut(&request.region) {
            resource.region = clipped;
        }
    }

    fn xfixes_region_extents(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_region_extents_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 18, error);
                return;
            }
        };
        if !self.region_owned(id, request.source) {
            self.bad_region(id, sequence, request.source, opcode, 18);
            return;
        }
        if !self.region_owned(id, request.destination) {
            self.bad_region(id, sequence, request.destination, opcode, 18);
            return;
        }
        let source = self.region_value(request.source).unwrap_or_default();
        let extents = match source.extents() {
            Some(rect) => Region::from_rect(rect),
            None => Region::empty(),
        };
        if let Some(resource) = self.regions.get_mut(&request.destination) {
            resource.region = extents;
        }
    }

    fn xfixes_fetch_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_fetch_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 19, error);
                return;
            }
        };
        if !self.region_owned(id, request.region) {
            self.bad_region(id, sequence, request.region, opcode, 19);
            return;
        }
        let region = self.region_value(request.region).unwrap_or_default();
        let Some((extents, rectangles)) = wire_region(&region) else {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.region,
                opcode,
                19,
            );
            return;
        };
        let reply = FetchRegionReply {
            extents,
            rectangles,
        };
        match encode_fetch_region_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 19, error),
        }
    }

    fn xfixes_set_gc_clip_region(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_set_gcclip_region_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 20, error);
                return;
            }
        };
        let gc_owner = self.gcs.get(&request.gc).map(|resource| resource.owner);
        if gc_owner != Some(id) {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, opcode, 20);
            return;
        }
        if request.region == 0 {
            if let Some(resource) = self.gcs.get_mut(&request.gc) {
                resource.region_clip = None;
            }
            return;
        }
        if !self.region_owned(id, request.region) {
            self.bad_region(id, sequence, request.region, opcode, 20);
            return;
        }
        let region = self.region_value(request.region).unwrap_or_default();
        if let Some(resource) = self.gcs.get_mut(&request.gc) {
            resource.region_clip = Some(GcRegionClip {
                region,
                x: i32::from(request.x_origin),
                y: i32::from(request.y_origin),
            });
            resource.gc.clip_origin = (request.x_origin, request.y_origin);
        }
    }

    /// `SetCursorName` (23): intern the exact name bytes and associate the
    /// atom with the caller's live cursor (C-207).
    pub(crate) fn xfixes_set_cursor_name(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_set_cursor_name_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 23, error);
                return;
            }
        };
        // A missing, foreign or wrong-type cursor is rejected before the
        // name can create an atom (C-207).
        match self.cursors.get(&request.cursor) {
            Some(resource) if resource.image.owner == id => {}
            _ => {
                self.send_error(id, ERROR_CURSOR, sequence, request.cursor, opcode, 23);
                return;
            }
        }
        let existing = self.atoms.id(&request.name);
        if existing.is_none() {
            let next_used = self.retained_bytes_used.saturating_add(request.name.len());
            if next_used > self.host.limits.max_pixmap_bytes {
                self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 23);
                return;
            }
        }
        let atom = match self.atoms.intern(&request.name, false) {
            Ok(atom) => atom,
            Err(()) => {
                self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 23);
                return;
            }
        };
        if existing.is_none() {
            self.retained_bytes_used += request.name.len();
        }
        if let Some(resource) = self.cursors.get_mut(&request.cursor) {
            resource.name = Some(atom);
        }
    }

    fn xfixes_select_selection_input(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_select_selection_input_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 2, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 2);
            return;
        }
        if !self.atoms.is_defined(request.selection) {
            self.send_error(id, ERROR_ATOM, sequence, request.selection, opcode, 2);
            return;
        }
        if request.event_mask & !SELECTION_EVENT_MASK_MASK_DEFINED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.event_mask, opcode, 2);
            return;
        }
        let key = (id, request.window, request.selection);
        if request.event_mask == 0 {
            self.selection_inputs.remove(&key);
        } else {
            self.selection_inputs.insert(key, request.event_mask);
        }
    }

    /// Deliver one `SelectionNotify` to every subscription that selected the
    /// matching subtype for `selection` (C-165).
    pub(crate) fn notify_selection_change(
        &mut self,
        current: Option<(ClientId, u16)>,
        selection: u32,
        subtype: u8,
        owner: u32,
        selection_timestamp: u32,
    ) {
        let Some(event_base) = self
            .registry
            .find_name(b"XFIXES")
            .and_then(|extension| extension.event_base)
        else {
            return;
        };
        let selected = 1u32 << subtype;
        let targets: Vec<(ClientId, u32)> = self
            .selection_inputs
            .iter()
            .filter_map(|(key, mask)| {
                let (client, window, subscribed) = *key;
                (subscribed == selection && *mask & selected != 0).then_some((client, window))
            })
            .collect();
        let timestamp = self.now;
        for (client, window) in targets {
            self.send_event(client, current, |order, sequence| {
                selection_notify(
                    order,
                    sequence,
                    event_base,
                    subtype,
                    window,
                    owner,
                    selection,
                    timestamp,
                    selection_timestamp,
                )
            });
        }
    }

    /// Drop subscriptions whose window is being destroyed (C-165).
    pub(crate) fn drop_selection_inputs_for_window(&mut self, window: u32) {
        self.selection_inputs
            .retain(|(_, subscribed_window, _), _| *subscribed_window != window);
    }

    /// Drop the subscriptions a closing connection owned (C-165).
    pub(crate) fn drop_client_selection_inputs(&mut self, id: ClientId) {
        self.selection_inputs
            .retain(|(client, _, _), _| *client != id);
    }
}

/// `SelectionNotify` (relative event 0): the subscribing window, current
/// owner, and both the delivery time and the ownership timestamp (C-165).
#[allow(clippy::too_many_arguments)]
fn selection_notify(
    order: ByteOrder,
    sequence: u16,
    event_base: u8,
    subtype: u8,
    window: u32,
    owner: u32,
    selection: u32,
    timestamp: u32,
    selection_timestamp: u32,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_base;
    bytes[1] = subtype;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(window));
    bytes[8..12].copy_from_slice(&order.put_u32(owner));
    bytes[12..16].copy_from_slice(&order.put_u32(selection));
    bytes[16..20].copy_from_slice(&order.put_u32(timestamp));
    bytes[20..24].copy_from_slice(&order.put_u32(selection_timestamp));
    bytes
}

fn owns_xid(client: &crate::server::Client, xid: u32) -> bool {
    xid != 0 && (xid & !client.mask) == client.base
}
