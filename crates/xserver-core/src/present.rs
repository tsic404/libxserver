//! Present 1.0 software copies and their Generic Events (C-100–C-113).
//!
//! Admission validates and snapshots the request, queues one operation bound
//! to the admitted pixmap pixels, and returns.  Due work is committed from the
//! software clock in `Server::flush_due_present`; completion never waits for a
//! host frame or a lease return.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use xserver_wire::generated::core::{
    ERROR_ALLOC, ERROR_IDCHOICE, ERROR_MATCH, ERROR_PIXMAP, ERROR_REQUEST, ERROR_VALUE,
    ERROR_WINDOW,
};
use xserver_wire::generated::extension::{
    decode_generic_event_query_version_request, decode_notify_msc_request, decode_pixmap_request,
    decode_present_query_version_request, decode_present_select_input_request,
    decode_query_capabilities_request, encode_generic_event_query_version_reply,
    encode_present_query_version_reply, encode_query_capabilities_reply,
    GenericEventQueryVersionReply, PresentQueryVersionReply, QueryCapabilitiesReply,
    PRESENT_EVENT_MASK_COMPLETE_NOTIFY, PRESENT_EVENT_MASK_CONFIGURE_NOTIFY,
    PRESENT_EVENT_MASK_IDLE_NOTIFY,
};
use xserver_wire::present::{
    encode_complete, encode_configure, encode_idle, CompleteNotify, ConfigureNotify, IdleNotify,
};
use xserver_wire::ByteOrder;

use crate::region::{Region, RegionRect};
use crate::server::{owns_xid, ClientId, Server};

/// Selected Present notifications (C-104).
pub(crate) const MASK_CONFIGURE: u32 = PRESENT_EVENT_MASK_CONFIGURE_NOTIFY;
pub(crate) const MASK_COMPLETE: u32 = PRESENT_EVENT_MASK_COMPLETE_NOTIFY;
pub(crate) const MASK_IDLE: u32 = PRESENT_EVENT_MASK_IDLE_NOTIFY;
/// Bits `SelectInput` accepts; Redirect is never selectable (C-104).
const MASK_ACCEPTED: u32 = MASK_CONFIGURE | MASK_COMPLETE | MASK_IDLE;

const COMPLETE_KIND_PIXMAP: u8 = 0;
const COMPLETE_KIND_NOTIFY_MSC: u8 = 1;
const COMPLETE_MODE_COPY: u8 = 0;
/// No active logical output can receive the copy (C-X06-COMMIT).
const COMPLETE_MODE_SKIP: u8 = 2;

/// `PresentOptionCopy` in the request's `options` field (C-106).
const OPTION_COPY: u32 = 2;

/// Synthetic presentation ticks per second (C-107).
const TICKS_PER_SECOND: u64 = 60;

/// Queued operations retained for one instance (C-12, C-25).
pub(crate) const PRESENT_WORK_LIMIT: usize = 256;

pub(crate) struct PresentContext {
    pub(crate) owner: ClientId,
    pub(crate) window: u32,
    pub(crate) mask: u32,
}

/// The admitted pixmap's pixel storage: owned memory or a SysV mapping
/// (C-135, C-137).
#[derive(Clone)]
pub(crate) enum PresentPixels {
    Owned(Rc<RefCell<Vec<u32>>>),
    Shared(crate::shm::SharedPixels),
}

impl PresentPixels {
    fn get(&self, index: usize) -> Option<u32> {
        match self {
            Self::Owned(pixels) => pixels.borrow().get(index).copied(),
            Self::Shared(shared) => Some(shared.pixel(index)),
        }
    }
}

/// The admitted pixmap's pixel storage and the instance it belongs to.
pub(crate) struct PresentSource {
    pub(crate) pixels: PresentPixels,
    /// Allocation identity; a replacement using the same XID has another.
    pub(crate) key: u64,
    pub(crate) bytes: usize,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) xid: u32,
}

/// One queued `PresentPixmap` or `NotifyMSC` (C-107).
pub(crate) struct PresentWork {
    pub(crate) owner: ClientId,
    pub(crate) order: u64,
    pub(crate) due_tick: u64,
    pub(crate) kind: PresentKind,
    pub(crate) window: u32,
    /// Identity of the admitted target window (C-110).
    pub(crate) window_identity: u64,
    pub(crate) serial: u32,
    pub(crate) source: Option<PresentSource>,
    pub(crate) valid: Option<Region>,
    pub(crate) update: Option<Region>,
    pub(crate) x_off: i32,
    pub(crate) y_off: i32,
    /// `(window XID, window identity, serial)` per admitted Notify entry.
    pub(crate) notifies: Vec<(u32, u64, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentKind {
    Pixmap,
    NotifyMsc,
}

/// One retained allocation while queued work still names it.
pub(crate) struct RetainedSource {
    /// Keeps the admitted allocation alive while queued work reads it; the
    /// handle itself is not sampled through this entry.
    #[allow(dead_code)]
    pub(crate) pixels: PresentPixels,
    pub(crate) bytes: usize,
    pub(crate) refs: usize,
    /// The XID was freed while work still reads this allocation (C-108).
    pub(crate) freed: bool,
}

pub(crate) fn tick_micros(tick: u64) -> Option<u64> {
    let micros = (tick as u128)
        .checked_mul(1_000_000)?
        .checked_add(TICKS_PER_SECOND as u128 - 1)?
        / TICKS_PER_SECOND as u128;
    u64::try_from(micros).ok()
}

impl Server {
    /// Current software presentation clock `(ust, msc)` (C-107).
    pub fn present_clock(&self) -> (u64, u64) {
        self.present_now()
    }

    pub(crate) fn present_now(&self) -> (u64, u64) {
        let micros = self
            .present_epoch
            .elapsed()
            .as_micros()
            .min(u64::MAX as u128) as u64;
        (micros, micros.saturating_mul(TICKS_PER_SECOND) / 1_000_000)
    }

    fn present_major(&self) -> u8 {
        self.registry
            .find_name(b"Present")
            .map(|extension| extension.major_opcode)
            .unwrap_or(0)
    }

    fn present_ready(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.present_version)
            .map(|(major, _)| major >= 1)
            .unwrap_or(false)
    }

    pub(crate) fn handle_generic_event(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if minor != 0 {
            self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
            return;
        }
        match decode_generic_event_query_version_request(order, frame) {
            Ok(request) => {
                let (major, version_minor) =
                    cap_version16(request.client_major_version, request.client_minor_version);
                let reply = GenericEventQueryVersionReply {
                    major_version: major,
                    minor_version: version_minor,
                };
                match encode_generic_event_query_version_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
                }
            }
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    pub(crate) fn handle_present(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if minor == 0 {
            self.present_query_version(id, order, sequence, opcode, frame);
            return;
        }
        if !self.present_ready(id) {
            // Minors 1-4 belong to the negotiated 1.0 request set (C-103).
            self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
            return;
        }
        match minor {
            1 => self.present_pixmap(id, order, sequence, opcode, frame),
            2 => self.present_notify_msc(id, order, sequence, opcode, frame),
            3 => self.present_select_input(id, order, sequence, opcode, frame),
            4 => self.present_query_capabilities(id, order, sequence, opcode, frame),
            _ => self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor),
        }
    }

    fn present_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_present_query_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 0, error);
                return;
            }
        };
        // Cap the pair at 1.0 in numeric major/minor order (C-103).
        let (major, version_minor) = if request.major_version < 1 {
            (request.major_version, request.minor_version)
        } else {
            (1, 0)
        };
        if let Some(client) = self.clients.get_mut(&id) {
            client.present_version = Some((major, version_minor));
        }
        let reply = PresentQueryVersionReply {
            major_version: major,
            minor_version: version_minor,
        };
        match encode_present_query_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 0, error),
        }
    }

    fn present_select_input(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_present_select_input_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 3, error);
                return;
            }
        };
        // A parent can never select Redirect (C-104).
        if request.event_mask & !MASK_ACCEPTED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.event_mask, opcode, 3);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 3);
            return;
        }
        if let Some(context) = self.present_contexts.get(&request.eid) {
            if context.owner != id {
                self.send_error(id, ERROR_ACCESS_CODE, sequence, request.eid, opcode, 3);
                return;
            }
            if context.window != request.window {
                self.send_error(id, ERROR_MATCH, sequence, request.eid, opcode, 3);
                return;
            }
            if request.event_mask == 0 {
                self.present_contexts.remove(&request.eid);
            } else if let Some(context) = self.present_contexts.get_mut(&request.eid) {
                context.mask = request.event_mask;
            }
            return;
        }
        if !self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.eid))
            .unwrap_or(false)
            || self.resource_used(request.eid)
        {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.eid, opcode, 3);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 3);
            return;
        }
        if request.event_mask != 0 {
            self.present_contexts.insert(
                request.eid,
                PresentContext {
                    owner: id,
                    window: request.window,
                    mask: request.event_mask,
                },
            );
        }
    }

    fn present_query_capabilities(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_query_capabilities_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 4, error);
                return;
            }
        };
        // Only a live window is a capability target; no CRTC exists (C-103).
        if !self.windows.contains_key(&request.target) {
            self.send_error(id, ERROR_WINDOW, sequence, request.target, opcode, 4);
            return;
        }
        let reply = QueryCapabilitiesReply { capabilities: 0 };
        match encode_query_capabilities_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 4, error),
        }
    }

    fn present_pixmap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 1, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 1);
            return;
        };
        if window.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.window, opcode, 1);
            return;
        }
        let window_depth = window.depth;
        let Some(pixmap) = self.pixmaps.get(&request.pixmap) else {
            self.send_error(id, ERROR_PIXMAP, sequence, request.pixmap, opcode, 1);
            return;
        };
        if pixmap.depth != window_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 1);
            return;
        }
        let Some(source) = self.present_source(request.pixmap) else {
            return;
        };
        // Operand validation follows C-106; nothing is queued until all
        // fields pass.
        let mut valid = None;
        if request.valid != 0 {
            if !self.region_owned(id, request.valid) {
                self.bad_region(id, sequence, request.valid, opcode, 1);
                return;
            }
            valid = self.region_value(request.valid);
        }
        let mut update = None;
        if request.update != 0 {
            if !self.region_owned(id, request.update) {
                self.bad_region(id, sequence, request.update, opcode, 1);
                return;
            }
            update = self.region_value(request.update);
        }
        if request.target_crtc != 0 || request.wait_fence != 0 || request.idle_fence != 0 {
            let bad = if request.target_crtc != 0 {
                request.target_crtc
            } else if request.wait_fence != 0 {
                request.wait_fence
            } else {
                request.idle_fence
            };
            self.send_error(id, ERROR_VALUE, sequence, bad, opcode, 1);
            return;
        }
        if request.options & !OPTION_COPY != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.options, opcode, 1);
            return;
        }
        let Some(due_tick) =
            self.present_due_tick(request.target_msc, request.divisor, request.remainder)
        else {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.remainder as u32,
                opcode,
                1,
            );
            return;
        };
        let window_identity = window.identity;
        let mut notifies = Vec::with_capacity(request.notifies.len());
        for entry in &request.notifies {
            let Some(notify_window) = self.windows.get(&entry.window) else {
                self.send_error(id, ERROR_WINDOW, sequence, entry.window, opcode, 1);
                return;
            };
            notifies.push((entry.window, notify_window.identity, entry.serial));
        }
        if self.present_work.len() >= PRESENT_WORK_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 1);
            return;
        }
        self.present_retain(&source);
        let order = self.present_next_order;
        self.present_next_order += 1;
        self.present_work.push(PresentWork {
            owner: id,
            order,
            due_tick,
            kind: PresentKind::Pixmap,
            window: request.window,
            window_identity,
            serial: request.serial,
            source: Some(source),
            valid,
            update,
            x_off: request.x_off as i32,
            y_off: request.y_off as i32,
            notifies,
        });
        self.present_work
            .sort_by_key(|work| (work.due_tick, work.order));
    }

    fn present_notify_msc(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_notify_msc_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 2, error);
                return;
            }
        };
        let Some(window_identity) = self
            .windows
            .get(&request.window)
            .map(|window| window.identity)
        else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 2);
            return;
        };
        let Some(due_tick) =
            self.present_due_tick(request.target_msc, request.divisor, request.remainder)
        else {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.remainder as u32,
                opcode,
                2,
            );
            return;
        };
        if self.present_work.len() >= PRESENT_WORK_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 2);
            return;
        }
        let order = self.present_next_order;
        self.present_next_order += 1;
        self.present_work.push(PresentWork {
            owner: id,
            order,
            due_tick,
            kind: PresentKind::NotifyMsc,
            window: request.window,
            window_identity,
            serial: request.serial,
            source: None,
            valid: None,
            update: None,
            x_off: 0,
            y_off: 0,
            notifies: Vec::new(),
        });
        self.present_work
            .sort_by_key(|work| (work.due_tick, work.order));
    }

    fn present_source(&self, pixmap_id: u32) -> Option<PresentSource> {
        let pixmap = self.pixmaps.get(&pixmap_id)?;
        let pixels = match &pixmap.shared {
            Some(shared) => PresentPixels::Shared(shared.clone()),
            None => PresentPixels::Owned(Rc::clone(&pixmap.pixels)),
        };
        Some(PresentSource {
            pixels,
            key: pixmap.identity,
            bytes: pixmap.bytes,
            width: pixmap.width,
            height: pixmap.height,
            xid: pixmap_id,
        })
    }

    /// Account the admitted allocation while work references it (C-25).
    fn present_retain(&mut self, source: &PresentSource) {
        match self.present_retained.get_mut(&source.key) {
            Some(entry) => entry.refs += 1,
            None => {
                self.present_retained.insert(
                    source.key,
                    RetainedSource {
                        pixels: source.pixels.clone(),
                        bytes: source.bytes,
                        refs: 1,
                        freed: false,
                    },
                );
            }
        }
    }

    fn present_release(&mut self, source: &PresentSource) {
        let mut remove = false;
        if let Some(entry) = self.present_retained.get_mut(&source.key) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                remove = true;
                if entry.freed {
                    // The pixmap's own charge ended at `FreePixmap`; the
                    // retained allocation stayed charged until now.
                    self.retained_bytes_used = self.retained_bytes_used.saturating_sub(entry.bytes);
                }
            }
        }
        if remove {
            self.present_retained.remove(&source.key);
        }
    }

    /// Earliest queue delay for the C-14 descriptor (C-107).
    pub(crate) fn present_next_delay(&self) -> Option<Duration> {
        let work = self.present_work.first()?;
        let deadline = tick_micros(work.due_tick)?;
        let now = self.present_now().0;
        Some(Duration::from_micros(deadline.saturating_sub(now)))
    }

    /// Commit every operation whose tick has arrived, by tick then request
    /// order (C-107).
    pub(crate) fn flush_due_present(&mut self) {
        if self.present_work.is_empty() {
            return;
        }
        let tick = self.present_now().1;
        while self
            .present_work
            .first()
            .map(|work| work.due_tick <= tick)
            .unwrap_or(false)
        {
            let work = self.present_work.remove(0);
            if !self.clients.contains_key(&work.owner) {
                if let Some(source) = &work.source {
                    self.present_release(source);
                }
                continue;
            }
            self.present_commit(work);
        }
    }

    fn present_commit(&mut self, work: PresentWork) {
        let (ust, msc) = self.present_now();
        match work.kind {
            PresentKind::NotifyMsc => {
                if !self.present_window_alive(work.window, work.window_identity) {
                    return;
                }
                self.present_complete(
                    work.window,
                    work.serial,
                    COMPLETE_KIND_NOTIFY_MSC,
                    COMPLETE_MODE_COPY,
                    ust,
                    msc,
                );
            }
            PresentKind::Pixmap => {
                let Some(source) = work.source.as_ref() else {
                    return;
                };
                if !self.present_window_alive(work.window, work.window_identity) {
                    // Target destruction cancels the copy and its events.
                    self.present_release(source);
                    return;
                }
                // With no active logical output the request still settles:
                // pixels and damage stay, the copy is skipped (C-X06-COMMIT).
                let skip_copy = self.display.enabled && !self.has_active_display_output();
                if !skip_copy {
                    let copied = self.present_copy(&work, source);
                    if !copied.is_empty() {
                        let rects: Vec<crate::host::Damage> = copied
                            .rects()
                            .iter()
                            .map(|rect| crate::host::Damage {
                                x: rect.x,
                                y: rect.y,
                                width: rect.width,
                                height: rect.height,
                            })
                            .collect();
                        self.host_draw_window(work.window, &rects);
                        self.damage_drawable(work.window, &copied, None);
                    }
                }
                // Idle carries the admitted XID even after it was freed.
                for (context, owner) in self.present_contexts(work.window, MASK_IDLE) {
                    let major = self.present_major();
                    if let Some(bytes) = self.present_event_bytes(owner, |order, sequence| {
                        encode_idle(
                            order,
                            sequence,
                            major,
                            &IdleNotify {
                                event: context,
                                window: work.window,
                                serial: work.serial,
                                pixmap: source.xid,
                                idle_fence: 0,
                            },
                        )
                    }) {
                        self.queue(owner, bytes);
                    }
                }
                let mode = if skip_copy {
                    COMPLETE_MODE_SKIP
                } else {
                    COMPLETE_MODE_COPY
                };
                self.present_complete(
                    work.window,
                    work.serial,
                    COMPLETE_KIND_PIXMAP,
                    mode,
                    ust,
                    msc,
                );
                for (window, identity, serial) in &work.notifies {
                    if self.present_window_alive(*window, *identity) {
                        self.present_complete(
                            *window,
                            *serial,
                            COMPLETE_KIND_PIXMAP,
                            mode,
                            ust,
                            msc,
                        );
                    }
                }
                self.present_release(source);
            }
        }
    }

    fn present_complete(
        &mut self,
        window: u32,
        serial: u32,
        kind: u8,
        mode: u8,
        ust: u64,
        msc: u64,
    ) {
        for (context, owner) in self.present_contexts(window, MASK_COMPLETE) {
            let major = self.present_major();
            if let Some(bytes) = self.present_event_bytes(owner, |order, sequence| {
                encode_complete(
                    order,
                    sequence,
                    major,
                    &CompleteNotify {
                        kind,
                        mode,
                        event: context,
                        window,
                        serial,
                        ust,
                        msc,
                    },
                )
            }) {
                self.queue(owner, bytes);
            }
        }
    }

    /// Copy the admitted pixels into the target's visible interior and return
    /// the written region in window coordinates (C-108).
    fn present_copy(&mut self, work: &PresentWork, source: &PresentSource) -> Region {
        let Some(window) = self.windows.get(&work.window) else {
            return Region::empty();
        };
        let (window_width, window_height) = (window.width as i32, window.height as i32);
        let pixmap_bounds = Region::from_rect(RegionRect::new(
            0,
            0,
            source.width as u32,
            source.height as u32,
        ));
        let mut area = pixmap_bounds;
        if let Some(valid) = &work.valid {
            area = area.intersect(valid);
        }
        if let Some(update) = &work.update {
            area = area.intersect(update);
        }
        let mut destination = area.translate(work.x_off, work.y_off);
        let interior = Region::from_rect(RegionRect::new(
            0,
            0,
            window_width as u32,
            window_height as u32,
        ));
        destination = destination.intersect(&interior);
        destination = destination.intersect(&self.effective_clip_region(work.window));
        let clips = self.child_clip_rects(work.window);
        if !clips.is_empty() {
            let cover = Region::from_rects(clips.iter().map(|clip| {
                RegionRect::new(
                    clip.x0,
                    clip.y0,
                    (clip.x1 - clip.x0) as u32,
                    (clip.y1 - clip.y0) as u32,
                )
            }));
            destination = destination.subtract(&cover);
        }
        if destination.is_empty() {
            return destination;
        }
        let Some(window) = self.windows.get_mut(&work.window) else {
            return Region::empty();
        };
        let pixels = &source.pixels;
        for rect in destination.rects() {
            for y in rect.y..rect.y + rect.height as i32 {
                for x in rect.x..rect.x + rect.width as i32 {
                    let source_x = x - work.x_off;
                    let source_y = y - work.y_off;
                    if source_x < 0
                        || source_y < 0
                        || source_x >= source.width as i32
                        || source_y >= source.height as i32
                    {
                        continue;
                    }
                    let source_index =
                        source_y as usize * source.width as usize + source_x as usize;
                    let Some(value) = pixels.get(source_index) else {
                        continue;
                    };
                    let index = y as usize * window_width as usize + x as usize;
                    if let Some(slot) = window.pixels.get_mut(index) {
                        *slot = value;
                    }
                }
            }
        }
        destination
    }

    fn present_window_alive(&self, window: u32, identity: u64) -> bool {
        self.windows
            .get(&window)
            .map(|record| record.identity == identity)
            .unwrap_or(false)
    }

    fn present_contexts(&self, window: u32, mask: u32) -> Vec<(u32, ClientId)> {
        self.present_contexts
            .iter()
            .filter(|(_, context)| context.window == window && context.mask & mask != 0)
            .map(|(id, context)| (*id, context.owner))
            .collect()
    }

    fn present_event_bytes<F>(&self, owner: ClientId, build: F) -> Option<Vec<u8>>
    where
        F: FnOnce(ByteOrder, u16) -> Vec<u8>,
    {
        let client = self.clients.get(&owner)?;
        if client.state != crate::server::ClientState::Active {
            return None;
        }
        let order = client.order?;
        Some(build(order, client.last_sequence))
    }

    /// C-105: one ConfigureNotify per matching context after a committed
    /// position or interior-size change.
    pub(crate) fn present_window_configured(&mut self, window: u32) {
        let Some(record) = self.windows.get(&window) else {
            return;
        };
        let (x, y, width, height) = (record.x, record.y, record.width, record.height);
        let contexts = self.present_contexts(window, MASK_CONFIGURE);
        let major = self.present_major();
        for (context, owner) in contexts {
            if let Some(bytes) = self.present_event_bytes(owner, |order, sequence| {
                encode_configure(
                    order,
                    sequence,
                    major,
                    &ConfigureNotify {
                        event: context,
                        window,
                        x,
                        y,
                        width,
                        height,
                        off_x: 0,
                        off_y: 0,
                        pixmap_width: width,
                        pixmap_height: height,
                        pixmap_flags: 0,
                    },
                )
            }) {
                self.queue(owner, bytes);
            }
        }
    }

    /// Cancel queued work whose operation can no longer complete (C-110).
    pub(crate) fn present_window_destroyed(&mut self, window: u32) {
        self.present_contexts
            .retain(|_, context| context.window != window);
        let mut removed = Vec::new();
        self.present_work.retain(|work| {
            if work.window == window {
                removed.push(work.source.as_ref().map(|source| source.key));
                false
            } else {
                true
            }
        });
        for key in removed.into_iter().flatten() {
            self.present_release_key(key);
        }
    }

    pub(crate) fn present_client_gone(&mut self, id: ClientId) {
        self.present_contexts
            .retain(|_, context| context.owner != id);
        let mut removed = Vec::new();
        self.present_work.retain(|work| {
            if work.owner == id {
                removed.push(work.source.as_ref().map(|source| source.key));
                false
            } else {
                true
            }
        });
        for key in removed.into_iter().flatten() {
            self.present_release_key(key);
        }
    }

    fn present_release_key(&mut self, key: u64) {
        let mut remove = false;
        if let Some(entry) = self.present_retained.get_mut(&key) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                remove = true;
                if entry.freed {
                    self.retained_bytes_used = self.retained_bytes_used.saturating_sub(entry.bytes);
                }
            }
        }
        if remove {
            self.present_retained.remove(&key);
        }
    }

    /// The next tick for `(target_msc, divisor, remainder)` (C-107).
    fn present_due_tick(&self, target_msc: u64, divisor: u64, remainder: u64) -> Option<u64> {
        // The divisor pair is validated whether or not it selects the tick
        // (C-107).
        if (divisor == 0 && remainder != 0) || (divisor != 0 && remainder >= divisor) {
            return None;
        }
        let now = self.present_now().1;
        let due = if target_msc > now {
            target_msc
        } else if divisor == 0 {
            now.checked_add(1)?
        } else {
            let base = now.checked_add(1)?;
            let delta = (remainder
                .checked_add(divisor)?
                .checked_sub(base % divisor)?)
                % divisor;
            base.checked_add(delta)?
        };
        // A tick must still convert to a representable microsecond deadline.
        tick_micros(due)?;
        Some(due)
    }
}

fn cap_version16(client_major: u16, client_minor: u16) -> (u16, u16) {
    if client_major < 1 {
        (client_major, client_minor)
    } else {
        (1, 0)
    }
}

/// BadAccess is core error 10.
const ERROR_ACCESS_CODE: u8 = 10;
