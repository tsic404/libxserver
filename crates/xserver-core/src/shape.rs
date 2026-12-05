//! SHAPE 1.1 client regions, effective regions, and notifications
//! (C-38 - C-45).
//!
//! Client regions are stored in window-interior coordinates and may extend
//! outside the window.  Effective regions are computed on demand by
//! intersecting the client region (or the window default) with the default
//! rectangle and, for clip and input, with effective bounding.

use std::collections::BTreeSet;

use xserver_wire::generated::core::{
    ERROR_MATCH, ERROR_PIXMAP, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};
use xserver_wire::generated::extension::{
    decode_combine_request, decode_get_rectangles_request, decode_input_selected_request,
    decode_mask_request, decode_offset_request, decode_query_extents_request,
    decode_rectangles_request, decode_shape_query_version_request,
    decode_shape_select_input_request, encode_get_rectangles_reply, encode_input_selected_reply,
    encode_query_extents_reply, encode_shape_query_version_reply, GetRectanglesReply,
    InputSelectedReply, QueryExtentsReply, ShapeQueryVersionReply, RECTANGLE,
};
use xserver_wire::ByteOrder;

use crate::region::{Region, RegionRect};
use crate::server::{ClientId, Server, Window};

pub(crate) const KIND_BOUNDING: u8 = 0;
pub(crate) const KIND_CLIP: u8 = 1;
pub(crate) const KIND_INPUT: u8 = 2;

const OP_SET: u8 = 0;
const OP_UNION: u8 = 1;
const OP_INTERSECT: u8 = 2;
const OP_SUBTRACT: u8 = 3;
const OP_INVERT: u8 = 4;

const ORDERING_UNSORTED: u8 = 0;
const ORDERING_YSORTED: u8 = 1;
const ORDERING_YXSORTED: u8 = 2;
const ORDERING_YXBANDED: u8 = 3;

/// Per-window shape state; absent client regions are unshaped (C-39).
#[derive(Clone, Debug, Default)]
pub(crate) struct ShapeState {
    pub(crate) bounding: Option<Region>,
    pub(crate) clip: Option<Region>,
    pub(crate) input: Option<Region>,
    /// Connections that selected `ShapeNotify` for this window (C-43).
    pub(crate) selected: BTreeSet<ClientId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShapeVerdict {
    /// Outside effective bounding: the window does not cover the point.
    Outside,
    /// Inside effective bounding but outside effective clip: border pixel.
    Border,
    /// Inside effective clip.
    Interior,
}

fn default_contains(width: u16, height: u16, border_width: u16, x: i32, y: i32) -> bool {
    let border = border_width as i32;
    x >= -border && y >= -border && x < width as i32 + border && y < height as i32 + border
}

fn bounding_contains(window: &Window, x: i32, y: i32) -> bool {
    if !default_contains(window.width, window.height, window.border_width, x, y) {
        return false;
    }
    window
        .shape
        .bounding
        .as_ref()
        .map(|region| region.contains(x, y))
        .unwrap_or(true)
}

/// Point verdict against a window's effective bounding and clip (C-41).
pub(crate) fn window_shape_verdict(window: &Window, x: i32, y: i32) -> ShapeVerdict {
    if !bounding_contains(window, x, y) {
        return ShapeVerdict::Outside;
    }
    if window
        .shape
        .clip
        .as_ref()
        .map(|region| !region.contains(x, y))
        .unwrap_or(false)
    {
        return ShapeVerdict::Border;
    }
    ShapeVerdict::Interior
}

/// Point membership in a window's effective input region (C-41).
pub(crate) fn window_input_contains(window: &Window, x: i32, y: i32) -> bool {
    if !bounding_contains(window, x, y) {
        return false;
    }
    window
        .shape
        .input
        .as_ref()
        .map(|region| region.contains(x, y))
        .unwrap_or(true)
}

impl Server {
    pub(crate) fn window_default_region(window: &Window) -> Region {
        let border = window.border_width as i32;
        Region::from_rect(RegionRect::new(
            -border,
            -border,
            window.width as u32 + window.border_width as u32 * 2,
            window.height as u32 + window.border_width as u32 * 2,
        ))
    }

    fn client_region(window: &Window, kind: u8) -> Option<&Region> {
        match kind {
            KIND_BOUNDING => window.shape.bounding.as_ref(),
            KIND_CLIP => window.shape.clip.as_ref(),
            _ => window.shape.input.as_ref(),
        }
    }

    fn set_client_region(window: &mut Window, kind: u8, region: Option<Region>) {
        match kind {
            KIND_BOUNDING => window.shape.bounding = region,
            KIND_CLIP => window.shape.clip = region,
            _ => window.shape.input = region,
        }
    }

    /// Point membership in the effective input region (C-41).
    pub(crate) fn effective_input_contains(&self, window_id: u32, x: i32, y: i32) -> bool {
        self.windows
            .get(&window_id)
            .map(|window| window_input_contains(window, x, y))
            .unwrap_or(false)
    }

    /// Effective bounding: the client bounding intersected with the window
    /// default (C-41).
    pub(crate) fn effective_bounding_region(&self, window_id: u32) -> Region {
        let Some(window) = self.windows.get(&window_id) else {
            return Region::empty();
        };
        let default = Self::window_default_region(window);
        match &window.shape.bounding {
            Some(region) => default.intersect(region),
            None => default,
        }
    }

    /// Effective clip for painting: the stored client clip, the default
    /// rectangle, and effective bounding (C-41).
    pub(crate) fn effective_clip_region(&self, window_id: u32) -> Region {
        let Some(window) = self.windows.get(&window_id) else {
            return Region::empty();
        };
        let default = Self::window_default_region(window);
        let bounding = match &window.shape.bounding {
            Some(region) => default.intersect(region),
            None => default.clone(),
        };
        match &window.shape.clip {
            Some(region) => bounding.intersect(region),
            None => bounding,
        }
    }

    // ------------------------------------------------------------ dispatch

    pub(crate) fn handle_shape(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => match decode_shape_query_version_request(order, frame) {
                Ok(_) => {
                    let reply = ShapeQueryVersionReply {
                        major_version: 1,
                        minor_version: 1,
                    };
                    match encode_shape_query_version_reply(order, sequence, &reply) {
                        Ok(bytes) => self.queue(id, bytes),
                        Err(error) => {
                            self.send_wire_error(id, order, sequence, opcode, minor, error)
                        }
                    }
                }
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            },
            1 => self.shape_rectangles(id, order, sequence, opcode, frame),
            2 => self.shape_mask(id, order, sequence, opcode, frame),
            3 => self.shape_combine(id, order, sequence, opcode, frame),
            4 => self.shape_offset(id, order, sequence, opcode, frame),
            5 => self.shape_query_extents(id, order, sequence, opcode, frame),
            6 => self.shape_select_input(id, order, sequence, opcode, frame),
            7 => self.shape_input_selected(id, order, sequence, opcode, frame),
            8 => self.shape_get_rectangles(id, order, sequence, opcode, frame),
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    fn shape_rectangles(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_rectangles_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 1, error);
                return;
            }
        };
        if request.operation > OP_INVERT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.operation as u32,
                opcode,
                1,
            );
            return;
        }
        if request.destination_kind > KIND_INPUT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.destination_kind as u32,
                opcode,
                1,
            );
            return;
        }
        if request.ordering > ORDERING_YXBANDED {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.ordering as u32,
                opcode,
                1,
            );
            return;
        }
        let Some(window) = self.windows.get(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                1,
            );
            return;
        };
        if request.destination_kind == KIND_CLIP && window.input_only {
            self.send_error(
                id,
                ERROR_MATCH,
                sequence,
                request.destination_window,
                opcode,
                1,
            );
            return;
        }
        if !ordering_claim_holds(request.ordering, &request.rectangles) {
            self.send_error(
                id,
                ERROR_MATCH,
                sequence,
                request.ordering as u32,
                opcode,
                1,
            );
            return;
        }
        let source = Region::from_rects(request.rectangles.iter().map(|rect| {
            RegionRect::new(
                rect.x as i32 + request.x_offset as i32,
                rect.y as i32 + request.y_offset as i32,
                rect.width as u32,
                rect.height as u32,
            )
        }));
        self.commit_shape(
            id,
            sequence,
            request.destination_window,
            request.destination_kind,
            request.operation,
            source,
        );
    }

    fn shape_mask(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_mask_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 2, error);
                return;
            }
        };
        if request.operation > OP_INVERT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.operation as u32,
                opcode,
                2,
            );
            return;
        }
        if request.destination_kind > KIND_INPUT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.destination_kind as u32,
                opcode,
                2,
            );
            return;
        }
        let Some(window) = self.windows.get(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                2,
            );
            return;
        };
        if request.destination_kind == KIND_CLIP && window.input_only {
            self.send_error(
                id,
                ERROR_MATCH,
                sequence,
                request.destination_window,
                opcode,
                2,
            );
            return;
        }
        if request.source_bitmap == 0 {
            // `None` removes the client region whatever the operation (C-39).
            self.clear_shape(
                id,
                sequence,
                request.destination_window,
                request.destination_kind,
            );
            return;
        }
        let Some(pixmap) = self.pixmaps.get(&request.source_bitmap) else {
            self.send_error(id, ERROR_PIXMAP, sequence, request.source_bitmap, opcode, 2);
            return;
        };
        if pixmap.depth != 1 {
            self.send_error(id, ERROR_MATCH, sequence, request.source_bitmap, opcode, 2);
            return;
        }
        let Some(bitmap) = pixmap.bitmap.as_ref() else {
            self.send_error(id, ERROR_MATCH, sequence, request.source_bitmap, opcode, 2);
            return;
        };
        let source = bitmap
            .region()
            .translate(request.x_offset as i32, request.y_offset as i32);
        self.commit_shape(
            id,
            sequence,
            request.destination_window,
            request.destination_kind,
            request.operation,
            source,
        );
    }

    fn shape_combine(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_combine_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 3, error);
                return;
            }
        };
        if request.operation > OP_INVERT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.operation as u32,
                opcode,
                3,
            );
            return;
        }
        if request.destination_kind > KIND_INPUT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.destination_kind as u32,
                opcode,
                3,
            );
            return;
        }
        if request.source_kind > KIND_INPUT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.source_kind as u32,
                opcode,
                3,
            );
            return;
        }
        let Some(destination) = self.windows.get(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                3,
            );
            return;
        };
        if request.destination_kind == KIND_CLIP && destination.input_only {
            self.send_error(
                id,
                ERROR_MATCH,
                sequence,
                request.destination_window,
                opcode,
                3,
            );
            return;
        }
        let Some(source_window) = self.windows.get(&request.source_window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.source_window, opcode, 3);
            return;
        };
        if request.source_kind == KIND_CLIP && source_window.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.source_window, opcode, 3);
            return;
        }
        let source = match Self::client_region(source_window, request.source_kind) {
            Some(region) => region.clone(),
            None => Self::window_default_region(source_window),
        };
        let source = source.translate(request.x_offset as i32, request.y_offset as i32);
        self.commit_shape(
            id,
            sequence,
            request.destination_window,
            request.destination_kind,
            request.operation,
            source,
        );
    }

    fn shape_offset(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_offset_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 4, error);
                return;
            }
        };
        if request.destination_kind > KIND_INPUT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.destination_kind as u32,
                opcode,
                4,
            );
            return;
        }
        let Some(window) = self.windows.get(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                4,
            );
            return;
        };
        if request.destination_window == self.root && request.destination_kind == KIND_BOUNDING {
            return;
        }
        let Some(region) = Self::client_region(window, request.destination_kind) else {
            // An absent region stays absent (C-39).
            return;
        };
        let region = region
            .clone()
            .translate(request.x_offset as i32, request.y_offset as i32);
        let kind = request.destination_kind;
        let window_id = request.destination_window;
        if let Some(window) = self.windows.get_mut(&window_id) {
            Self::set_client_region(window, kind, Some(region));
        }
        self.shape_committed(id, sequence, window_id, kind);
    }

    fn shape_query_extents(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_query_extents_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 5, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                5,
            );
            return;
        };
        let default = Self::window_default_region(window)
            .extents()
            .unwrap_or(RegionRect::new(0, 0, 0, 0));
        let zero = RegionRect::new(0, 0, 0, 0);
        let bounding = match &window.shape.bounding {
            Some(region) => region.extents().unwrap_or(zero),
            None => default,
        };
        let clip = match &window.shape.clip {
            Some(region) => region.extents().unwrap_or(zero),
            None => default,
        };
        let reply = QueryExtentsReply {
            bounding_shaped: u8::from(window.shape.bounding.is_some()),
            clip_shaped: u8::from(window.shape.clip.is_some()),
            bounding_shape_extents_x: bounding.x as i16,
            bounding_shape_extents_y: bounding.y as i16,
            bounding_shape_extents_width: bounding.width as u16,
            bounding_shape_extents_height: bounding.height as u16,
            clip_shape_extents_x: clip.x as i16,
            clip_shape_extents_y: clip.y as i16,
            clip_shape_extents_width: clip.width as u16,
            clip_shape_extents_height: clip.height as u16,
        };
        match encode_query_extents_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 5, error),
        }
    }

    fn shape_select_input(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_shape_select_input_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 6, error);
                return;
            }
        };
        if request.enable > 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.enable as u32, opcode, 6);
            return;
        }
        let Some(window) = self.windows.get_mut(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                6,
            );
            return;
        };
        if request.enable == 1 {
            window.shape.selected.insert(id);
        } else {
            window.shape.selected.remove(&id);
        }
    }

    fn shape_input_selected(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_input_selected_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 7, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.destination_window) else {
            self.send_error(
                id,
                ERROR_WINDOW,
                sequence,
                request.destination_window,
                opcode,
                7,
            );
            return;
        };
        let reply = InputSelectedReply {
            enabled: u8::from(window.shape.selected.contains(&id)),
        };
        match encode_input_selected_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 7, error),
        }
    }

    fn shape_get_rectangles(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_get_rectangles_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 8, error);
                return;
            }
        };
        if request.source_kind > KIND_INPUT {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.source_kind as u32,
                opcode,
                8,
            );
            return;
        }
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 8);
            return;
        };
        let region = match Self::client_region(window, request.source_kind) {
            Some(region) => region.clone(),
            None => Self::window_default_region(window),
        };
        let reply = GetRectanglesReply {
            ordering: ORDERING_YXBANDED,
            rectangles: region
                .rects()
                .iter()
                .map(|rect| RECTANGLE {
                    x: rect.x as i16,
                    y: rect.y as i16,
                    width: rect.width as u16,
                    height: rect.height as u16,
                })
                .collect(),
        };
        match encode_get_rectangles_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 8, error),
        }
    }

    // ------------------------------------------------------------ commit

    fn clear_shape(&mut self, id: ClientId, sequence: u16, window_id: u32, kind: u8) {
        if window_id == self.root && kind == KIND_BOUNDING {
            return;
        }
        let Some(window) = self.windows.get_mut(&window_id) else {
            return;
        };
        let changed = Self::client_region(window, kind).is_some();
        Self::set_client_region(window, kind, None);
        if changed {
            self.shape_committed(id, sequence, window_id, kind);
        }
    }

    /// Validate-and-commit: the new client region is computed before any state
    /// changes, and rejected requests never reach here (C-12, C-44).
    fn commit_shape(
        &mut self,
        id: ClientId,
        sequence: u16,
        window_id: u32,
        kind: u8,
        operation: u8,
        source: Region,
    ) {
        if window_id == self.root && kind == KIND_BOUNDING {
            // A root bounding edit completes without changing the root (C-39).
            return;
        }
        let Some(window) = self.windows.get_mut(&window_id) else {
            return;
        };
        let default = Self::window_default_region(window);
        let previous = Self::client_region(window, kind).cloned();
        let next = apply_operation(previous.as_ref(), &source, operation, &default);
        let changed = previous != next;
        Self::set_client_region(window, kind, next);
        if changed {
            self.shape_committed(id, sequence, window_id, kind);
        }
    }

    /// Damage and notify after a committed client region change (C-42, C-43).
    fn shape_committed(&mut self, id: ClientId, sequence: u16, window_id: u32, kind: u8) {
        self.host_shape_changed(window_id);
        let Some(window) = self.windows.get(&window_id) else {
            return;
        };
        let (extents, shaped) = match Self::client_region(window, kind) {
            Some(region) => (region.extents().unwrap_or(RegionRect::new(0, 0, 0, 0)), 1),
            None => (
                Self::window_default_region(window)
                    .extents()
                    .unwrap_or(RegionRect::new(0, 0, 0, 0)),
                0,
            ),
        };
        let subscribers: Vec<ClientId> = window.shape.selected.iter().copied().collect();
        let Some(event_base) = self
            .registry
            .find_name(b"SHAPE")
            .and_then(|extension| extension.event_base)
        else {
            return;
        };
        let time = self.host.seat.time_ms;
        for target in subscribers {
            let current = Some((id, sequence)).filter(|(sender, _)| *sender == target);
            self.send_event(target, current, |order, seq| {
                shape_notify(
                    order, seq, event_base, kind, window_id, extents, shaped, time,
                )
            });
        }
    }
}

/// Operations on the destination client region, with an absent destination
/// behaving as C-45 defines.
fn apply_operation(
    destination: Option<&Region>,
    source: &Region,
    operation: u8,
    default: &Region,
) -> Option<Region> {
    match operation {
        OP_SET => Some(source.clone()),
        OP_UNION => destination.map(|destination| destination.union(source)),
        OP_INTERSECT => Some(match destination {
            Some(destination) => destination.intersect(source),
            None => source.clone(),
        }),
        OP_SUBTRACT => Some(match destination {
            Some(destination) => destination.subtract(source),
            None => default.subtract(source),
        }),
        OP_INVERT => Some(match destination {
            Some(destination) => source.subtract(destination),
            None => Region::empty(),
        }),
        _ => destination.cloned(),
    }
}

/// Claimed ordering values a client may use for `Rectangles` (C-44).
fn ordering_claim_holds(ordering: u8, rectangles: &[RECTANGLE]) -> bool {
    match ordering {
        ORDERING_UNSORTED => true,
        ORDERING_YSORTED => rectangles.windows(2).all(|pair| pair[0].y <= pair[1].y),
        ORDERING_YXSORTED => rectangles.windows(2).all(|pair| {
            pair[0].y < pair[1].y || (pair[0].y == pair[1].y && pair[0].x <= pair[1].x)
        }),
        ORDERING_YXBANDED => {
            let mut bands: Vec<(i16, u16)> = Vec::new();
            for pair in rectangles.windows(2) {
                let (left, right) = (pair[0], pair[1]);
                if left.y > right.y {
                    return false;
                }
                if left.y == right.y {
                    if left.x > right.x {
                        return false;
                    }
                    if left.height != right.height {
                        return false;
                    }
                }
            }
            for rect in rectangles {
                match bands.last_mut() {
                    Some((y, height)) if *y == rect.y => {
                        if *height != rect.height {
                            return false;
                        }
                    }
                    Some((y, _)) if *y > rect.y => return false,
                    _ => bands.push((rect.y, rect.height)),
                }
            }
            true
        }
        _ => false,
    }
}

fn shape_notify(
    order: ByteOrder,
    sequence: u16,
    event_base: u8,
    kind: u8,
    window: u32,
    extents: RegionRect,
    shaped: u8,
    time: u32,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_base;
    bytes[1] = kind;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(window));
    bytes[8..10].copy_from_slice(&order.put_u16(extents.x as u16));
    bytes[10..12].copy_from_slice(&order.put_u16(extents.y as u16));
    bytes[12..14].copy_from_slice(&order.put_u16(extents.width as u16));
    bytes[14..16].copy_from_slice(&order.put_u16(extents.height as u16));
    bytes[16..20].copy_from_slice(&order.put_u32(time));
    bytes[20] = shaped;
    bytes
}
