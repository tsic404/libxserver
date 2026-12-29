//! Host-facing surfaces, versioned events, and frame leases (C-15 - C-19).
//!
//! The store is inert unless the instance is embedded.  Bounds come from the
//! host configuration: surface identities, queued plus delivered frames per
//! surface, delivered leases, and the event queue is structurally bounded by
//! those (one coalesced notification per surface plus its frame credit).

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

pub const EVENT_HEADER_BYTES: usize = 24;
pub const EVENT_UPSERT_BYTES: usize = EVENT_HEADER_BYTES + 32;
pub const EVENT_FRAME_BYTES: usize = EVENT_HEADER_BYTES + 104;
pub const MAX_DAMAGE_RECTS: usize = 4;
pub const FRAME_FORMAT_BGRX8888: u32 = 1;
/// A depth-32 ARGB surface exports premultiplied B,G,R,A per pixel.  The
/// layout matches `BGRX8888`; the fourth byte carries alpha instead of padding.
pub const FRAME_FORMAT_ARGB8888: u32 = 2;

/// Result of every host ABI call (C-27 numeric values live in the header).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ok,
    Again,
    Limit,
    Invalid,
    Busy,
    Stale,
    NotFound,
    Fatal,
}

impl Status {
    pub fn code(self) -> u32 {
        match self {
            Self::Ok => 0,
            Self::Again => 1,
            Self::Limit => 2,
            Self::Invalid => 3,
            Self::Busy => 4,
            Self::Stale => 5,
            Self::NotFound => 6,
            Self::Fatal => 7,
        }
    }
}

/// A delivered host read ticket (C-17, C-18).  `Frame` is the CPU software
/// frame of ABI major 1 and of ABI major 2; `Buffer` is the GPU buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseKind {
    Frame,
    Buffer,
}

/// Host configuration copied by `xsv_create` (C-26).
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_clients: usize,
    pub max_request_units: u16,
    pub max_pixmap_bytes: usize,
    /// Pixel bytes the software frame pool may hold at once (frame
    /// storage).  The same value still bounds X11 drawables and attributes;
    /// `max_buffer_bytes` stays GPU-only.  Zero disables the charge.
    pub max_frame_bytes: usize,
    pub max_surfaces: usize,
    pub frame_credit: usize,
    pub max_leases: usize,
    pub max_queued_input: usize,
    pub max_output_bytes: usize,
    /// Undelivered v2 host event queue bound (`xsv_config_v2`
    /// `max_pending_events`).
    pub max_pending_events: usize,
    /// Concurrent descriptor-backed MIT-SHM segments (
    /// `xsv_config_v2` `max_fds`).
    pub max_fds: usize,
    /// Unique live GPU allocation bytes (`xsv_config_v2`
    /// `max_buffer_bytes`).  Zero leaves the GPU tier unavailable.
    pub max_buffer_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_clients: 64,
            max_request_units: 4096,
            max_pixmap_bytes: 64 * 1024 * 1024,
            max_frame_bytes: 0,
            max_surfaces: 64,
            frame_credit: 2,
            max_leases: 128,
            max_queued_input: 64,
            max_output_bytes: 256 * 1024,
            max_pending_events: 256,
            max_fds: 64,
            max_buffer_bytes: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SurfaceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FrameToken(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damage {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Identifies one in-flight snapshot readback for a specific surface
/// generation and size so a late result cannot overwrite a newer generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameBaseJob {
    pub job: u64,
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub base_buffer_id: u64,
}

#[derive(Debug)]
pub struct Surface {
    pub id: SurfaceId,
    pub xid: u32,
    /// Root-space geometry reported by UPSERT.
    pub rect: SurfaceRect,
    pub stacking: u32,
    pub is_override_redirect: bool,
    pub transient: Option<SurfaceId>,
    pub mapped: bool,
    /// Pending surface-local damage not yet captured in a queued frame.
    pub damage: Vec<Damage>,
    /// Software-drawn damage accumulated since the last authoritative GPU
    /// snapshot, so GPU composes and software FRAME rebuilds preserve mixed
    /// content without relying on a mock CPU shadow (C-X03-COMMIT).
    pub software_damage: Vec<Damage>,
    /// Last composed frame for this surface, with the geometry it was
    /// composed at.  Every later change is listed in `damage`, so a refresh
    /// only recomposes the damaged rects.  `HIDE` drops it, and the next map
    /// recomposes the whole surface.
    pub frame: Option<FrameCache>,
    /// Next `frame_sequence` of this surface generation (C-X04-FRAME).  Only a
    /// new surface identity restarts it; a same-generation update keeps
    /// counting.
    pub frame_sequence: u64,
    /// Whether the host already dequeued this generation's `SURFACE_UPSERT`;
    /// a lifecycle event for an unannounced surface has nothing to report.
    pub announced: bool,
    /// Frames queued for this surface and not yet delivered.  Delivered
    /// leases are bounded globally by `max_leases`.
    pub queued_frames: usize,
    /// Window generation this surface identity belongs to
    /// (C-X04-FRAME `object_generation`).
    pub window_generation: u64,
    /// Connection reference of the top-level window's creator; `0` when that
    /// connection has no issuable reference (C-V2-ORIGIN-LAUNCH).
    pub window_owner_ref: u64,
    /// Frame pixel format of this surface.  Depth-24 surfaces keep
    /// `FRAME_FORMAT_BGRX8888`; a depth-32 ARGB surface reports
    /// `FRAME_FORMAT_ARGB8888` with premultiplied alpha in the fourth byte.
    pub format: u32,
    /// Storage kind of the last delivered snapshot (FRAME vs BUFFER); a switch
    /// forces full-surface damage (C-X03-COMMIT).
    pub last_kind: Option<LeaseKind>,
    /// Dimensions of the last delivered snapshot; a resize forces full-surface
    /// damage (C-X03-COMMIT).
    pub last_size: Option<(u32, u32)>,
    /// The last delivered BUFFER snapshot of this surface.  It is the
    /// authoritative full-Surface content for the next GPU compose when no
    /// candidate is still queued (C-X03-COMMIT).
    pub last_buffer_snapshot: Option<std::rc::Rc<crate::gpu::GpuSnapshot>>,
    /// Completed asynchronous readback of `last_buffer_snapshot` used to
    /// rebuild mixed software/GPU frame content without blocking dispatch.
    pub pending_frame_base: Option<Vec<u8>>,
    /// In-flight readback job producing `pending_frame_base`.
    pub frame_base_job: Option<FrameBaseJob>,
    /// The current GPU base could not be read back safely, so a software
    /// frame rebuilds from the X backing until a new snapshot arrives
    /// (C-X03-FALLBACK).
    pub frame_base_failed: bool,
    /// A Present base-import failure is being recovered by one bounded CPU
    /// readback; software frame publication and duplicate base readbacks
    /// must wait for it (C-X03-FALLBACK).
    pub present_base_fallback: bool,
}

impl Surface {
    /// Pixel bytes one full snapshot of this surface occupies: the frame pool
    /// charge of a queued or delivered frame (frame storage).
    pub fn format_bytes(&self) -> usize {
        self.rect.width as usize * self.rect.height as usize * 4
    }
}

/// The last composed snapshot of a surface.  The buffer is shared with the
/// queued or delivered frame it came from, so an idle cache costs no storage
/// the frame pool has not already counted; `finish_lease` drops the cache once
/// no queued frame and no lease references it (frame storage).
#[derive(Debug)]
pub struct FrameCache {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
    /// Provenance of the authoritative GPU base this cache was composed
    /// from, so a same-sized cache from another Surface generation or base
    /// buffer is never reused (C-X03-FALLBACK).
    pub surface: SurfaceId,
    pub window_generation: u64,
    pub base_buffer_id: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
pub struct Upsert {
    pub rect: SurfaceRect,
    pub stacking: u32,
    pub is_override_redirect: bool,
    pub transient: Option<SurfaceId>,
}

#[derive(Debug)]
pub enum HostEvent {
    Hide {
        surface: SurfaceId,
    },
    Destroy {
        surface: SurfaceId,
    },
    Upsert {
        surface: SurfaceId,
        upsert: Upsert,
    },
    Frame {
        surface: SurfaceId,
        token: FrameToken,
        width: u32,
        height: u32,
        stride: u32,
        pixels: Arc<Vec<u8>>,
        damage: Vec<Damage>,
        /// Frame pixel format.
        format: u32,
    },
}

impl HostEvent {
    pub fn surface(&self) -> SurfaceId {
        match self {
            Self::Hide { surface }
            | Self::Destroy { surface }
            | Self::Upsert { surface, .. }
            | Self::Frame { surface, .. } => *surface,
        }
    }

    pub fn tag(&self) -> u32 {
        match self {
            Self::Hide { .. } => 1,
            Self::Destroy { .. } => 2,
            Self::Upsert { .. } => 3,
            Self::Frame { .. } => 4,
        }
    }

    /// Bytes a successful read writes for this tag (C-15).
    pub fn min_bytes(&self) -> usize {
        match self {
            Self::Hide { .. } | Self::Destroy { .. } => EVENT_HEADER_BYTES,
            Self::Upsert { .. } => EVENT_UPSERT_BYTES,
            Self::Frame { .. } => EVENT_FRAME_BYTES,
        }
    }
}

#[derive(Debug)]
pub struct LeaseRecord {
    pub surface: SurfaceId,
    pub kind: LeaseKind,
    /// One delivered snapshot.  Held by the library until every reader has
    /// returned the token, so the host pointer stays valid.
    pub pixels: Arc<Vec<u8>>,
    /// Immutable GPU snapshot for a `Buffer` lease.
    pub snapshot: Option<Rc<crate::gpu::GpuSnapshot>>,
    /// Surface-local damage of this snapshot, kept with the lease so the host
    /// can read it until the token returns (C-X04-FRAME).
    pub damage: Vec<Damage>,
    pub retired: bool,
}

#[derive(Debug)]
pub struct HostState {
    pub embedded: bool,
    pub stopped: bool,
    pub fatal: bool,
    pub limits: Limits,
    pub events: VecDeque<HostEvent>,
    pub surfaces_by_xid: BTreeMap<u32, SurfaceId>,
    pub surfaces: BTreeMap<SurfaceId, Surface>,
    pub next_surface: u64,
    pub next_token: u64,
    /// Pixel bytes charged to the software frame pool: queued frames plus
    /// delivered leases, one snapshot counted once (frame storage).
    pub frame_bytes_used: usize,
    /// Undelivered v2 software frames; the v2 queue holds them, so the shared
    /// credit and lease bounds count them separately from the v1 queue.
    pub v2_queued_frames: usize,
    pub leases: BTreeMap<u64, LeaseRecord>,
    pub seat: crate::input::Seat,
}

impl HostState {
    pub fn new(limits: Limits, embedded: bool) -> Self {
        Self {
            embedded,
            stopped: false,
            fatal: false,
            limits,
            events: VecDeque::new(),
            surfaces_by_xid: BTreeMap::new(),
            surfaces: BTreeMap::new(),
            next_surface: 1,
            next_token: 1,
            frame_bytes_used: 0,
            v2_queued_frames: 0,
            leases: BTreeMap::new(),
            seat: crate::input::Seat::default(),
        }
    }

    pub fn is_failed(&self) -> bool {
        self.fatal
    }

    /// Drop one retired Surface record so its slot returns to the instance
    /// quota.  The caller has already queued the retirement notification; the
    /// identity stops being current here, so its XID index goes and every
    /// delivered lease on it settles as retired (C-V2-LIFECYCLE, C-19).
    pub(crate) fn retire_surface(&mut self, surface: SurfaceId) -> bool {
        let Some(record) = self.surfaces.remove(&surface) else {
            return false;
        };
        self.surfaces_by_xid.remove(&record.xid);
        for lease in self.leases.values_mut() {
            if lease.surface == surface {
                lease.retired = true;
            }
        }
        true
    }

    pub fn surface_count(&self) -> usize {
        self.surfaces.len()
    }

    pub fn outstanding_leases(&self) -> usize {
        self.leases.len()
    }

    /// Assign a fresh, never reused identity to a root-child window resource.
    pub fn register_surface(
        &mut self,
        xid: u32,
        rect: SurfaceRect,
        stacking: u32,
        is_override_redirect: bool,
        transient: Option<SurfaceId>,
        format: u32,
        window_generation: u64,
        window_owner_ref: u64,
    ) -> Option<SurfaceId> {
        if self.surfaces.len() >= self.limits.max_surfaces {
            return None;
        }
        let id = SurfaceId(self.next_surface);
        self.next_surface += 1;
        self.surfaces_by_xid.insert(xid, id);
        self.surfaces.insert(
            id,
            Surface {
                id,
                xid,
                rect,
                stacking,
                is_override_redirect,
                transient,
                mapped: false,
                damage: Vec::new(),
                software_damage: Vec::new(),
                frame: None,
                queued_frames: 0,
                frame_sequence: 0,
                announced: false,
                window_generation,
                window_owner_ref,
                format,
                last_kind: None,
                last_size: None,
                last_buffer_snapshot: None,
                pending_frame_base: None,
                frame_base_job: None,
                frame_base_failed: false,
                present_base_fallback: false,
            },
        );
        Some(id)
    }

    pub fn surface_of(&self, xid: u32) -> Option<SurfaceId> {
        self.surfaces_by_xid.get(&xid).copied()
    }

    pub fn surface_mut(&mut self, id: SurfaceId) -> Option<&mut Surface> {
        self.surfaces.get_mut(&id)
    }

    /// One coalesced notification per surface; DESTROY replaces any pending
    /// UPSERT or HIDE and drops that surface's queued frames (C-16, C-18).
    fn drop_surface_events(&mut self, surface: SurfaceId, keep_notification: bool) {
        // An undelivered frame is dropped with its surface, so its bytes leave
        // the frame pool immediately (frame storage).
        let dropped = self.dropped_frame_bytes(surface);
        let removed_frames = self
            .events
            .iter()
            .filter(|event| matches!(event, HostEvent::Frame { surface: queued, .. } if *queued == surface))
            .count();
        self.events.retain(|event| match event {
            HostEvent::Frame {
                surface: queued, ..
            } => *queued != surface,
            HostEvent::Upsert {
                surface: queued, ..
            }
            | HostEvent::Hide { surface: queued }
            | HostEvent::Destroy { surface: queued } => keep_notification && *queued != surface,
        });
        if let Some(surface) = self.surfaces.get_mut(&surface) {
            // Only the v1 frames removed above leave the credit counter; a
            // queued v2 frame lives in the v2 stream and keeps its credit
            // until it is delivered or dropped there (C-X04-FRAME).
            surface.queued_frames = surface.queued_frames.saturating_sub(removed_frames);
        }
        self.frame_bytes_used = self.frame_bytes_used.saturating_sub(dropped);
    }

    /// Pixel bytes of the queued frames this surface would give up.
    fn dropped_frame_bytes(&self, surface: SurfaceId) -> usize {
        self.events
            .iter()
            .filter(|event| {
                matches!(event, HostEvent::Frame { surface: queued, .. } if *queued == surface)
            })
            .map(|event| match event {
                HostEvent::Frame { pixels, .. } => pixels.len(),
                _ => 0,
            })
            .sum()
    }

    pub fn push_upsert(&mut self, surface: SurfaceId, upsert: Upsert) {
        // A queued HIDE means this surface was unmapped before the new
        // mapping.  Keep that notification ahead of the UPSERT so the host
        // can invalidate per-mapping state (focus, generation) instead of
        // mistaking a remap for the previous mapping.
        let pending_hide = self.events.iter().any(
            |event| matches!(event, HostEvent::Hide { surface: queued } if *queued == surface),
        );
        self.drop_surface_events(surface, true);
        if pending_hide {
            self.events.push_back(HostEvent::Hide { surface });
        }
        self.events.push_back(HostEvent::Upsert { surface, upsert });
        if let Some(surface) = self.surfaces.get_mut(&surface) {
            surface.damage.clear();
            surface.software_damage.clear();
            surface.pending_frame_base = None;
            surface.frame_base_job = None;
            surface.frame_base_failed = false;
            surface.present_base_fallback = false;
            // An UPSERT changes the surface's identity, geometry or stacking,
            // so a prior GPU snapshot is no longer an authoritative base for
            // the new surface (C-X03-COMMIT).
            surface.last_buffer_snapshot = None;
        }
    }

    pub fn push_hide(&mut self, surface: SurfaceId) {
        self.drop_surface_events(surface, true);
        self.events.push_back(HostEvent::Hide { surface });
        if let Some(surface) = self.surfaces.get_mut(&surface) {
            surface.damage.clear();
            surface.software_damage.clear();
            surface.pending_frame_base = None;
            surface.frame_base_job = None;
            surface.frame_base_failed = false;
            surface.present_base_fallback = false;
            // A later map repaints the whole surface, so the composed frame
            // does not need to survive while the window is hidden.  Replacing
            // the value drops the allocation; `clear()` would keep the whole
            // frame resident until the next map.
            surface.frame = None;
            surface.mapped = false;
            // A remap's first snapshot is full-surface damage (C-X03-COMMIT).
            surface.last_kind = None;
            surface.last_size = None;
            surface.last_buffer_snapshot = None;
        }
    }

    pub fn push_destroy(&mut self, surface: SurfaceId) {
        self.drop_surface_events(surface, true);
        self.events.push_back(HostEvent::Destroy { surface });
        if let Some(surface) = self.surfaces.remove(&surface) {
            self.surfaces_by_xid.remove(&surface.xid);
        }
        for lease in self.leases.values_mut() {
            if lease.surface == surface {
                lease.retired = true;
            }
        }
    }

    /// Queue one frame for a mapped surface, coalescing with an undelivered
    /// frame when credit allows (C-17).  A coalesced replacement keeps the
    /// queued frame's sequence, so the host sees one snapshot per sequence.
    pub fn push_frame(&mut self, surface: SurfaceId, pixels: Arc<Vec<u8>>, damage: Vec<Damage>) {
        let Some(record) = self.surfaces.get(&surface) else {
            return;
        };
        let width = record.rect.width;
        let height = record.rect.height;
        let stride = width * 4;
        let format = record.format;
        let frame_bytes = record.format_bytes();
        if let Some(index) = self.events.iter().position(
            |event| matches!(event, HostEvent::Frame { surface: queued, .. } if *queued == surface),
        ) {
            if let Some(HostEvent::Frame {
                pixels: queued_pixels,
                damage: queued_damage,
                ..
            }) = self.events.get_mut(index)
            {
                *queued_pixels = pixels;
                queued_damage.extend(damage);
                coalesce_damage(queued_damage, width, height);
            }
            if let Some(record) = self.surfaces.get_mut(&surface) {
                record.damage.clear();
            }
            return;
        }
        if record.queued_frames >= self.limits.frame_credit
            || self.queued_frames_total() + self.leases.len() >= self.limits.max_leases
            || !self.frame_pool_fits(frame_bytes)
        {
            return;
        }
        let token = FrameToken(self.next_token);
        self.next_token += 1;
        self.events.push_back(HostEvent::Frame {
            surface,
            token,
            width,
            height,
            stride,
            pixels,
            format,
            damage,
        });
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames += 1;
            record.frame_sequence += 1;
            record.damage.clear();
        }
        // A queued snapshot is charged once; its delivered lease keeps the
        // charge until the token is returned (frame storage).
        self.frame_bytes_used += frame_bytes;
    }

    /// Pixel bytes of one full snapshot of `bytes` worth of frame storage.
    pub fn frame_pool_fits(&self, bytes: usize) -> bool {
        self.limits.max_frame_bytes == 0
            || self.frame_bytes_used.saturating_add(bytes) <= self.limits.max_frame_bytes
    }

    pub fn frame_pool_used(&self) -> usize {
        self.frame_bytes_used
    }

    fn queued_frames_total(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, HostEvent::Frame { .. }))
            .count()
    }

    /// Whether one more v2 software frame can be queued for this surface
    /// (C-X04-FRAME credit and frame storage).
    pub fn can_accept_v2_frame(&self, surface: SurfaceId) -> bool {
        let Some(record) = self.surfaces.get(&surface) else {
            return false;
        };
        if record.queued_frames >= self.limits.frame_credit {
            return false;
        }
        if self.v2_queued_frames + self.leases.len() >= self.limits.max_leases {
            return false;
        }
        self.frame_pool_fits(record.format_bytes())
    }

    /// Reserve one queued slot for a v2 software frame: the shared credit and
    /// lease bounds plus the frame pool decide, and a reservation charges the
    /// pool once (frame storage).  The caller owns the resulting token.
    pub fn reserve_v2_frame(
        &mut self,
        surface: SurfaceId,
        queue_room: bool,
    ) -> Option<(u64, u64, usize)> {
        if !queue_room {
            return None;
        }
        let record = self.surfaces.get(&surface)?;
        if record.queued_frames >= self.limits.frame_credit {
            return None;
        }
        if self.v2_queued_frames + self.leases.len() >= self.limits.max_leases {
            return None;
        }
        let bytes = record.format_bytes();
        if !self.frame_pool_fits(bytes) {
            return None;
        }
        let token = self.next_token;
        self.next_token += 1;
        self.v2_queued_frames += 1;
        self.frame_bytes_used += bytes;
        let record = self.surfaces.get_mut(&surface)?;
        record.queued_frames += 1;
        record.frame_sequence += 1;
        record.damage.clear();
        Some((token, record.frame_sequence, bytes))
    }

    /// Drop the composed snapshot when nothing references it any more: the
    /// frame pool may only retain queued or delivered storage (frame
    /// storage), and an idle cache would hold a full snapshot the pool does
    /// not count.
    pub fn drop_idle_cache(&mut self, surface: SurfaceId) {
        let Some(cache) = self
            .surfaces
            .get(&surface)
            .and_then(|record| record.frame.as_ref())
        else {
            return;
        };
        let cached = Arc::as_ptr(&cache.pixels);
        // Only the readers of this very allocation keep it resident: a lease or
        // queued frame of an older snapshot on the same surface must not pin a
        // refunded one that nothing counts any more (frame storage).
        let referenced = self
            .events
            .iter()
            .any(|event| matches!(event, HostEvent::Frame { pixels, .. } if Arc::as_ptr(pixels) == cached))
            || self
                .leases
                .values()
                .any(|lease| Arc::as_ptr(&lease.pixels) == cached);
        if referenced {
            return;
        }
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.frame = None;
        }
    }

    /// Give back a v2 queued-frame reservation whose frame was dropped before
    /// delivery, e.g. by `SURFACE_HIDE` (frame storage).
    pub fn release_v2_frame(&mut self, surface: SurfaceId, bytes: usize) {
        self.v2_queued_frames = self.v2_queued_frames.saturating_sub(1);
        self.frame_bytes_used = self.frame_bytes_used.saturating_sub(bytes);
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames = record.queued_frames.saturating_sub(1);
        }
        // The refunded snapshot is regenerable, so the composed cache must not
        // outlive the reservation that paid for it (frame storage).
        self.drop_idle_cache(surface);
    }

    /// Whether one more frame can be queued or coalesced for this surface.
    /// The frame pool is part of the answer: a full pool defers the snapshot
    /// instead of dropping it (frame storage).
    pub fn can_accept_frame(&self, surface: SurfaceId) -> bool {
        let Some(record) = self.surfaces.get(&surface) else {
            return false;
        };
        let coalescing = self.events.iter().any(
            |event| matches!(event, HostEvent::Frame { surface: queued, .. } if *queued == surface),
        );
        if !coalescing && record.queued_frames >= self.limits.frame_credit {
            return false;
        }
        self.queued_frames_total() + self.leases.len() < self.limits.max_leases
            && self.frame_pool_fits(record.format_bytes())
    }
    pub fn peek_event(&self) -> Option<&HostEvent> {
        self.events.front()
    }

    /// Dequeue the head event; a frame becomes a delivered lease (C-17).  The
    /// pixel buffer moves, not copies, so the pointer already handed to the
    /// host stays valid until the token is returned.
    pub fn pop_event(&mut self) -> Option<HostEvent> {
        let mut event = self.events.pop_front()?;
        if let HostEvent::Frame {
            surface,
            token,
            pixels,
            ..
        } = &mut event
        {
            if let Some(record) = self.surfaces.get_mut(surface) {
                record.queued_frames = record.queued_frames.saturating_sub(1);
            }
            self.leases.insert(
                token.0,
                LeaseRecord {
                    surface: *surface,
                    kind: LeaseKind::Frame,
                    pixels: Arc::clone(pixels),
                    snapshot: None,
                    damage: Vec::new(),
                    retired: false,
                },
            );
        }
        Some(event)
    }

    /// Return a delivered lease with its surface, kind and retirement state.
    /// Retirement is per identity, so a replacement surface is never affected
    /// (C-18).  The frame pool charge of a returned snapshot is released here.
    pub fn finish_lease(&mut self, token: u64) -> Result<(LeaseKind, bool, SurfaceId), ()> {
        let Some(lease) = self.leases.remove(&token) else {
            return Err(());
        };
        if lease.kind == LeaseKind::Frame {
            self.frame_bytes_used = self.frame_bytes_used.saturating_sub(lease.pixels.len());
        }
        let surface = lease.surface;
        let kind = lease.kind;
        let retired = lease.retired;
        if kind == LeaseKind::Frame {
            self.drop_idle_cache(surface);
        }
        Ok((kind, retired, surface))
    }

    /// Return one delivered lease together with its retained GPU snapshot.
    pub fn finish_lease_with_snapshot(
        &mut self,
        token: u64,
    ) -> Result<
        (
            LeaseKind,
            bool,
            SurfaceId,
            Option<Rc<crate::gpu::GpuSnapshot>>,
        ),
        (),
    > {
        let Some(lease) = self.leases.get(&token) else {
            return Err(());
        };
        let kind = lease.kind;
        let surface = lease.surface;
        let retired = lease.retired;
        if kind == LeaseKind::Frame {
            return self
                .finish_lease(token)
                .map(|(kind, retired, surface)| (kind, retired, surface, None));
        }
        let lease = self.leases.remove(&token).expect("lease exists");
        Ok((kind, retired, surface, lease.snapshot))
    }

    /// Keep `finish_frame` for the ABI major 1 entry point.
    pub fn finish_frame(&mut self, token: u64) -> Result<(bool, SurfaceId), ()> {
        // Refuse a non-Frame token before removing it: a rejected return must
        // leave the lease (and its fd) with the caller.
        if self
            .leases
            .get(&token)
            .map(|lease| lease.kind != LeaseKind::Frame)
            .unwrap_or(true)
        {
            return Err(());
        }
        match self.finish_lease(token)? {
            (kind, retired, surface) if kind == LeaseKind::Frame => Ok((retired, surface)),
            _ => Err(()),
        }
    }

    /// Hand one queued v2 frame to the host as a delivered lease.  The pixel
    /// buffer is shared, so the pointer the host already holds stays valid
    /// until the token returns (C-X04-FRAME).
    pub fn deliver_v2_frame(
        &mut self,
        surface: SurfaceId,
        token: u64,
        pixels: Arc<Vec<u8>>,
        damage: Vec<Damage>,
    ) {
        self.v2_queued_frames = self.v2_queued_frames.saturating_sub(1);
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames = record.queued_frames.saturating_sub(1);
            record.last_kind = Some(LeaseKind::Frame);
            record.last_size = Some((record.rect.width, record.rect.height));
            // Keep `last_buffer_snapshot` while the surface stays mapped at
            // this size so subsequent software/GPU updates can still build on
            // the prior authoritative GPU content (C-X03-COMMIT).
        }
        self.leases.insert(
            token,
            LeaseRecord {
                surface,
                kind: LeaseKind::Frame,
                pixels,
                snapshot: None,
                damage,
                retired: false,
            },
        );
    }

    /// Release the frame pool charge of one queued frame.
    pub fn release_queued_frame(&mut self, bytes: usize) {
        self.frame_bytes_used = self.frame_bytes_used.saturating_sub(bytes);
    }

    /// Charge or refund the frame pool when an undelivered candidate switches
    /// storage kind (FRAME↔BUFFER); the candidate slot itself is unchanged.
    pub fn charge_frame_pool(&mut self, bytes: usize) -> bool {
        if !self.frame_pool_fits(bytes) {
            return false;
        }
        self.frame_bytes_used += bytes;
        true
    }

    pub fn refund_frame_pool(&mut self, surface: SurfaceId, bytes: usize) {
        self.frame_bytes_used = self.frame_bytes_used.saturating_sub(bytes);
        self.drop_idle_cache(surface);
    }

    /// Retire every delivered lease of one storage kind on a Surface.
    pub fn retire_leases_of_kind(&mut self, surface: SurfaceId, kind: LeaseKind) {
        for lease in self.leases.values_mut() {
            if lease.surface == surface && lease.kind == kind {
                lease.retired = true;
            }
        }
    }

    /// Whether one more v2 GPU buffer can be queued for this surface.
    pub fn can_accept_v2_buffer(&self, surface: SurfaceId) -> bool {
        let Some(record) = self.surfaces.get(&surface) else {
            return false;
        };
        if record.queued_frames >= self.limits.frame_credit {
            return false;
        }
        self.v2_queued_frames + self.leases.len() < self.limits.max_leases
    }

    /// Reserve one queued slot for a v2 GPU BUFFER snapshot (C-X03-COMMIT).
    /// GPU storage is accounted in `GpuBroker`, not the software frame pool.
    pub fn reserve_v2_buffer(
        &mut self,
        surface: SurfaceId,
        queue_room: bool,
    ) -> Option<(u64, u64)> {
        if !queue_room {
            return None;
        }
        let record = self.surfaces.get(&surface)?;
        if record.queued_frames >= self.limits.frame_credit {
            return None;
        }
        if self.v2_queued_frames + self.leases.len() >= self.limits.max_leases {
            return None;
        }
        let token = self.next_token;
        self.next_token += 1;
        self.v2_queued_frames += 1;
        let record = self.surfaces.get_mut(&surface)?;
        record.queued_frames += 1;
        record.frame_sequence += 1;
        Some((token, record.frame_sequence))
    }

    /// Release one undelivered v2 GPU BUFFER reservation.
    pub fn release_v2_buffer(&mut self, surface: SurfaceId) {
        self.v2_queued_frames = self.v2_queued_frames.saturating_sub(1);
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames = record.queued_frames.saturating_sub(1);
        }
    }

    /// Allocate the fresh identity of a replacing v2 candidate.  The queue
    /// slot and credit stay with the replaced candidate; only the token and
    /// unified Surface frame sequence advance (C-X03-COMMIT).
    pub fn next_v2_candidate_identity(&mut self, surface: SurfaceId) -> Option<(u64, u64)> {
        let record = self.surfaces.get_mut(&surface)?;
        let token = self.next_token;
        self.next_token += 1;
        record.frame_sequence += 1;
        Some((token, record.frame_sequence))
    }

    /// Whether replacing an undelivered candidate can move its storage from
    /// `old_kind` to `new_kind` without exceeding the frame pool.
    pub fn can_replace_v2_candidate(
        &self,
        surface: SurfaceId,
        old_kind: LeaseKind,
        new_kind: LeaseKind,
    ) -> bool {
        self.can_replace_v2_candidate_with_bytes(surface, old_kind, 0, new_kind)
    }

    pub fn can_replace_v2_candidate_with_bytes(
        &self,
        surface: SurfaceId,
        old_kind: LeaseKind,
        old_frame_bytes: usize,
        new_kind: LeaseKind,
    ) -> bool {
        let Some(record) = self.surfaces.get(&surface) else {
            return false;
        };
        if new_kind != LeaseKind::Frame {
            return true;
        }
        let new_bytes = record.format_bytes();
        if old_kind == LeaseKind::Frame {
            if new_bytes > old_frame_bytes {
                return self.frame_pool_fits(new_bytes - old_frame_bytes);
            }
            return true;
        }
        self.frame_pool_fits(new_bytes)
    }

    /// Move the existing queue slot's storage charge when a candidate is
    /// replaced across `FRAME`/`BUFFER`; the caller must have checked
    /// [`Self::can_replace_v2_candidate`].
    pub fn switch_v2_candidate_storage(
        &mut self,
        surface: SurfaceId,
        old_kind: LeaseKind,
        old_frame_bytes: usize,
        new_kind: LeaseKind,
    ) -> bool {
        let Some(record) = self.surfaces.get(&surface) else {
            return false;
        };
        let new_bytes = record.format_bytes();
        if old_kind == LeaseKind::Frame && new_kind == LeaseKind::Frame {
            if new_bytes > old_frame_bytes && !self.frame_pool_fits(new_bytes - old_frame_bytes) {
                return false;
            }
            self.frame_bytes_used = self
                .frame_bytes_used
                .saturating_sub(old_frame_bytes)
                .saturating_add(new_bytes);
            return true;
        }
        if old_kind == new_kind {
            return true;
        }
        if new_kind == LeaseKind::Frame {
            if old_kind == LeaseKind::Frame {
                if new_bytes > old_frame_bytes && !self.frame_pool_fits(new_bytes - old_frame_bytes)
                {
                    return false;
                }
                self.frame_bytes_used = self
                    .frame_bytes_used
                    .saturating_sub(old_frame_bytes)
                    .saturating_add(new_bytes);
            } else {
                if !self.frame_pool_fits(new_bytes) {
                    return false;
                }
                self.frame_bytes_used += new_bytes;
            }
        } else {
            self.frame_bytes_used = self.frame_bytes_used.saturating_sub(old_frame_bytes);
            self.drop_idle_cache(surface);
        }
        true
    }

    /// Deliver one queued v2 GPU BUFFER snapshot as a live lease.
    pub fn deliver_v2_buffer(
        &mut self,
        surface: SurfaceId,
        token: u64,
        snapshot: Rc<crate::gpu::GpuSnapshot>,
        damage: Vec<Damage>,
    ) {
        self.v2_queued_frames = self.v2_queued_frames.saturating_sub(1);
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames = record.queued_frames.saturating_sub(1);
            record.last_kind = Some(LeaseKind::Buffer);
            record.last_size = Some((snapshot.width(), snapshot.height()));
            record.last_buffer_snapshot = Some(Rc::clone(&snapshot));
            record.frame_base_failed = false;
        }
        self.leases.insert(
            token,
            LeaseRecord {
                surface,
                kind: LeaseKind::Buffer,
                pixels: Arc::new(Vec::new()),
                snapshot: Some(snapshot),
                damage,
                retired: false,
            },
        );
    }

    /// Remove one delivered BUFFER lease and return `(retired, surface, snapshot)`.
    pub fn finish_buffer_lease(
        &mut self,
        token: u64,
    ) -> Option<(bool, SurfaceId, Option<Rc<crate::gpu::GpuSnapshot>>)> {
        if self
            .leases
            .get(&token)
            .map(|lease| lease.kind != LeaseKind::Buffer)
            .unwrap_or(true)
        {
            return None;
        }
        let lease = self.leases.remove(&token)?;
        Some((lease.retired, lease.surface, lease.snapshot))
    }

    /// Reserve software frame storage and credit for an on-demand CPU fallback
    /// readback (C-X03-FALLBACK).
    pub fn reserve_fallback_frame(&mut self, surface: SurfaceId, bytes: usize) -> bool {
        let Some(record) = self.surfaces.get(&surface) else {
            return false;
        };
        if record.queued_frames >= self.limits.frame_credit {
            return false;
        }
        if self.v2_queued_frames + self.leases.len() >= self.limits.max_leases {
            return false;
        }
        if !self.frame_pool_fits(bytes) {
            return false;
        }
        self.v2_queued_frames += 1;
        self.frame_bytes_used += bytes;
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames += 1;
        }
        true
    }

    /// Release a reserved fallback frame whose job failed or was cancelled.
    pub fn release_fallback_frame(&mut self, surface: SurfaceId, bytes: usize) {
        self.v2_queued_frames = self.v2_queued_frames.saturating_sub(1);
        self.frame_bytes_used = self.frame_bytes_used.saturating_sub(bytes);
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames = record.queued_frames.saturating_sub(1);
        }
    }

    /// Allocate token and unified `frame_sequence` for a completed fallback
    /// frame whose credit and bytes were already reserved.
    pub fn commit_reserved_fallback_frame(&mut self, surface: SurfaceId) -> Option<(u64, u64)> {
        let token = self.next_token;
        self.next_token += 1;
        let record = self.surfaces.get_mut(&surface)?;
        record.frame_sequence += 1;
        Some((token, record.frame_sequence))
    }

    /// Derived bound on queued host events (C-25).  Each surface holds one
    /// coalesced notification plus its frame credit; delivered leases and a
    /// small slack cover transient churn.  Dispatch stops processing requests
    /// at this bound instead of growing the queue or dropping notifications.
    pub fn event_capacity(&self) -> usize {
        self.limits.max_surfaces * (2 + self.limits.frame_credit) + self.limits.max_leases + 8
    }

    pub fn events_full(&self) -> bool {
        self.events.len() >= self.event_capacity()
    }

    /// Teardown shared by `xsv_stop` and reported `FATAL` (C-19).  Queued
    /// events and surfaces are discarded; delivered leases stay readable.
    pub fn retire_all(&mut self) {
        // Undelivered frames leave the pool with their queue.
        self.v2_queued_frames = 0;
        self.frame_bytes_used = self.frame_bytes_used.saturating_sub(
            self.events
                .iter()
                .filter(|event| matches!(event, HostEvent::Frame { .. }))
                .map(|event| match event {
                    HostEvent::Frame { pixels, .. } => pixels.len(),
                    _ => 0,
                })
                .sum::<usize>(),
        );
        for lease in self.leases.values_mut() {
            lease.retired = true;
        }
        // Only the delivered leases still hold storage; a queued v2 frame was
        // dropped with the event queue (frame storage).
        self.frame_bytes_used = self
            .leases
            .values()
            .filter(|lease| lease.kind == LeaseKind::Frame)
            .map(|lease| lease.pixels.len())
            .sum();
        self.surfaces.clear();
        self.surfaces_by_xid.clear();
        // Undelivered frames and notifications are dropped with the surfaces.
        self.events.clear();
    }
}

pub fn coalesce_damage(damage: &mut Vec<Damage>, width: u32, height: u32) {
    let mut merged: Vec<Damage> = Vec::new();
    for rect in damage.drain(..) {
        let rect = clip_damage(rect, width, height);
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        let mut absorbed = false;
        for target in &mut merged {
            if let Some(union) = union_damage(*target, rect) {
                *target = union;
                absorbed = true;
                break;
            }
        }
        if !absorbed {
            merged.push(rect);
        }
    }
    while merged.len() > MAX_DAMAGE_RECTS {
        let first = merged.remove(0);
        merged[0] = union_damage(first, merged[0]).unwrap_or(Damage {
            x: 0,
            y: 0,
            width,
            height,
        });
    }
    damage.extend(merged);
}

pub fn clip_damage(rect: Damage, width: u32, height: u32) -> Damage {
    let x0 = rect.x.clamp(0, width as i32);
    let y0 = rect.y.clamp(0, height as i32);
    let x1 = (rect.x + rect.width as i32).clamp(0, width as i32);
    let y1 = (rect.y + rect.height as i32).clamp(0, height as i32);
    Damage {
        x: x0,
        y: y0,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    }
}

fn union_damage(left: Damage, right: Damage) -> Option<Damage> {
    let left_x1 = left.x + left.width as i32;
    let left_y1 = left.y + left.height as i32;
    let right_x1 = right.x + right.width as i32;
    let right_y1 = right.y + right.height as i32;
    let x0 = left.x.min(right.x);
    let y0 = left.y.min(right.y);
    let x1 = left_x1.max(right_x1);
    let y1 = left_y1.max(right_y1);
    let width = (x1 - x0) as u32;
    let height = (y1 - y0) as u32;
    Some(Damage {
        x: x0,
        y: y0,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_upsert__keeps_a_queued_hide_ahead_of_the_remap() {
        let mut host = HostState::new(Limits::default(), true);
        let id = host
            .register_surface(
                7,
                SurfaceRect {
                    x: 0,
                    y: 0,
                    width: 10,
                    height: 10,
                },
                0,
                false,
                None,
                FRAME_FORMAT_BGRX8888,
                1,
                0,
            )
            .expect("surface registered");
        let upsert = Upsert {
            rect: SurfaceRect {
                x: 0,
                y: 0,
                width: 10,
                height: 10,
            },
            stacking: 0,
            is_override_redirect: false,
            transient: None,
        };
        host.push_upsert(id, upsert);
        let _ = host.events.pop_front();
        host.push_hide(id);
        host.push_upsert(id, upsert);
        assert!(
            matches!(host.events[0], HostEvent::Hide { surface } if surface == id),
            "queued hide must precede the remap"
        );
        assert!(
            matches!(host.events[1], HostEvent::Upsert { surface, .. } if surface == id),
            "remap must follow the consumed hide"
        );
    }

    /// Frame storage: the software frame pool charges one snapshot once,
    /// refuses a second one, and releases it on return or teardown.
    #[test]
    fn frame_pool__charges_one_snapshot_and_releases_it_once() {
        let mut limits = Limits::default();
        limits.max_frame_bytes = 400;
        let mut host = HostState::new(limits, true);
        let id = register(&mut host, 1, 10, 10);
        // One 10x10 snapshot is 400 bytes, exactly the pool.
        assert!(host.frame_pool_fits(400));
        assert!(!host.can_accept_frame(id) || host.frame_pool_fits(400));
        let (token, sequence, bytes) = host.reserve_v2_frame(id, true).expect("first frame");
        assert_eq!(sequence, 1);
        assert_eq!(bytes, 400);
        assert_eq!(host.frame_pool_used(), 400);
        // A second snapshot does not fit while the first is queued.
        assert!(host.reserve_v2_frame(id, true).is_none());
        assert!(host.reserve_v2_frame(id, false).is_none());
        // Delivery keeps the charge; returning the token releases it.
        host.deliver_v2_frame(id, token, Arc::new(vec![0; 400]), Vec::new());
        assert_eq!(host.frame_pool_used(), 400);
        let (kind, retired, surface) = host.finish_lease(token).expect("lease");
        assert_eq!(kind, LeaseKind::Frame);
        assert!(!retired);
        assert_eq!(surface, id);
        assert_eq!(host.frame_pool_used(), 0);
        // A queued but undelivered snapshot is released with its reservation,
        // including the composed cache it paid for: the snapshot is
        // regenerable, an uncharged resident copy is not allowed.
        let (second, _, bytes) = host.reserve_v2_frame(id, true).expect("second frame");
        if let Some(record) = host.surfaces.get_mut(&id) {
            let window_generation = record.window_generation;
            record.frame = Some(FrameCache {
                width: 10,
                height: 10,
                pixels: Arc::new(vec![0; 400]),
                surface: id,
                window_generation,
                base_buffer_id: None,
            });
        }
        host.release_v2_frame(id, bytes);
        assert_eq!(host.frame_pool_used(), 0);
        assert!(host.leases.get(&second).is_none());
        assert!(
            host.surfaces[&id].frame.is_none(),
            "a refunded snapshot must leave the frame pool"
        );
        // Teardown drops what is left and counts no queued v2 frames.
        let _ = host.reserve_v2_frame(id, true).expect("third frame");
        host.retire_all();
        assert_eq!(host.v2_queued_frames, 0);
        assert_eq!(host.frame_pool_used(), 0);
    }

    /// A refunded snapshot leaves the pool by allocation identity: a lease of an
    /// older snapshot on the same surface must not keep the new one resident.
    #[test]
    fn frame_pool__refunded_snapshot_leaves_behind_an_older_lease() {
        let mut limits = Limits::default();
        limits.max_frame_bytes = 4 * 10 * 10 * 4;
        let mut host = HostState::new(limits, true);
        let id = register(&mut host, 1, 10, 10);
        // The first snapshot is delivered and leased; the host still reads it.
        let (token, _, bytes) = host.reserve_v2_frame(id, true).expect("first frame");
        let older = Arc::new(vec![0xAAu8; 400]);
        host.deliver_v2_frame(id, token, Arc::clone(&older), Vec::new());
        // A second composition is charged, refunded and must not stay resident.
        let (_, _, second) = host.reserve_v2_frame(id, true).expect("second frame");
        host.surfaces.get_mut(&id).expect("surface").frame = Some(FrameCache {
            width: 10,
            height: 10,
            pixels: Arc::new(vec![0xBBu8; 400]),
            surface: id,
            window_generation: 1,
            base_buffer_id: None,
        });
        host.release_v2_frame(id, second);
        assert_eq!(host.frame_pool_used(), 400, "only the lease is charged");
        assert!(
            host.surfaces[&id].frame.is_none(),
            "the refunded snapshot must leave while the older lease stays"
        );
        // The lease still reads its own bytes and releases its own charge.
        assert_eq!(host.leases[&token].pixels.as_slice(), older.as_slice());
        let _ = host.finish_lease(token).expect("lease");
        assert_eq!(host.frame_pool_used(), 0);
        let _ = bytes;
    }

    /// A dropped surface also drops the charge of its queued frames.
    #[test]
    fn hide__releases_the_queued_frame_charge() {
        let mut limits = Limits::default();
        limits.frame_credit = 2;
        let mut host = HostState::new(limits, true);
        let id = register(&mut host, 1, 4, 4);
        let damage = vec![Damage {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }];
        host.push_frame(id, std::sync::Arc::new(vec![0; 64]), damage.clone());
        assert_eq!(host.frame_pool_used(), 64);
        host.push_hide(id);
        assert_eq!(host.frame_pool_used(), 0);
        host.push_frame(id, std::sync::Arc::new(vec![0; 64]), damage);
        assert_eq!(host.frame_pool_used(), 64);
        host.push_destroy(id);
        assert_eq!(host.frame_pool_used(), 0);
    }

    fn register(host: &mut HostState, xid: u32, width: u32, height: u32) -> SurfaceId {
        let surface = host
            .register_surface(
                xid,
                SurfaceRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
                0,
                false,
                None,
                FRAME_FORMAT_BGRX8888,
                1,
                0,
            )
            .expect("surface identity");
        host.surfaces.get_mut(&surface).expect("registered").mapped = true;
        surface
    }

    /// C-16/C-19: HIDE keeps the surface identity but must drop the composed
    /// frame allocation; a delivered lease keeps its own copy.
    #[test]
    fn hide__drops_the_composed_frame_allocation() {
        let mut host = HostState::new(Limits::default(), true);
        let surface = register(&mut host, 0x10, 8, 4);
        let composed = vec![0x11u8; 8 * 4 * 4];
        host.surfaces.get_mut(&surface).expect("surface").frame = Some(FrameCache {
            width: 8,
            height: 4,
            pixels: std::sync::Arc::new(composed.clone()),
            surface,
            window_generation: 1,
            base_buffer_id: None,
        });
        host.push_frame(
            surface,
            std::sync::Arc::new(vec![0x22u8; 8 * 4 * 4]),
            vec![Damage {
                x: 0,
                y: 0,
                width: 8,
                height: 4,
            }],
        );
        let HostEvent::Frame { token, .. } = host.pop_event().expect("queued frame") else {
            panic!("the queued event is not a frame");
        };
        let delivered = host
            .leases
            .get(&token.0)
            .expect("delivered lease")
            .pixels
            .clone();

        host.push_hide(surface);

        assert!(
            host.surfaces
                .get(&surface)
                .expect("identity survives HIDE")
                .frame
                .is_none(),
            "HIDE kept the whole-frame allocation resident"
        );
        assert!(
            host.surface_of(0x10).is_some(),
            "HIDE dropped the surface identity"
        );
        assert_eq!(
            host.leases
                .get(&token.0)
                .expect("lease survives HIDE")
                .pixels,
            delivered,
            "HIDE changed pixels already delivered to the host"
        );
    }
}
