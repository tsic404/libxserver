//! Host-facing surfaces, versioned events, and frame leases (C-15 - C-19).
//!
//! The store is inert unless the instance is embedded.  Bounds come from the
//! host configuration: surface identities, queued plus delivered frames per
//! surface, delivered leases, and the event queue is structurally bounded by
//! those (one coalesced notification per surface plus its frame credit).

use std::collections::{BTreeMap, VecDeque};

pub const EVENT_HEADER_BYTES: usize = 24;
pub const EVENT_UPSERT_BYTES: usize = EVENT_HEADER_BYTES + 32;
pub const EVENT_FRAME_BYTES: usize = EVENT_HEADER_BYTES + 104;
pub const MAX_DAMAGE_RECTS: usize = 4;
pub const FRAME_FORMAT_BGRX8888: u32 = 1;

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

/// Host configuration copied by `xsv_create` (C-26).
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_clients: usize,
    pub max_request_units: u16,
    pub max_pixmap_bytes: usize,
    pub max_surfaces: usize,
    pub frame_credit: usize,
    pub max_leases: usize,
    pub max_queued_input: usize,
    pub max_output_bytes: usize,
    /// Undelivered v2 host event queue bound (X02; `xsv_config_v2`
    /// `max_pending_events`).
    pub max_pending_events: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_clients: 64,
            max_request_units: 4096,
            max_pixmap_bytes: 64 * 1024 * 1024,
            max_surfaces: 64,
            frame_credit: 2,
            max_leases: 128,
            max_queued_input: 64,
            max_output_bytes: 256 * 1024,
            max_pending_events: 256,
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
    /// Last composed frame for this surface, with the geometry it was
    /// composed at.  Every later change is listed in `damage`, so a refresh
    /// only recomposes the damaged rects.  `HIDE` drops it, and the next map
    /// recomposes the whole surface.
    pub frame: Option<FrameCache>,
    /// Frames queued for this surface and not yet delivered.  Delivered
    /// leases are bounded globally by `max_leases`.
    pub queued_frames: usize,
}

#[derive(Debug)]
pub struct FrameCache {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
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
        pixels: Vec<u8>,
        damage: Vec<Damage>,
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
    pub pixels: Vec<u8>,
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
            leases: BTreeMap::new(),
            seat: crate::input::Seat::default(),
        }
    }

    pub fn is_failed(&self) -> bool {
        self.fatal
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
                frame: None,
                queued_frames: 0,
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
            surface.queued_frames = 0;
        }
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
        }
    }

    pub fn push_hide(&mut self, surface: SurfaceId) {
        self.drop_surface_events(surface, true);
        self.events.push_back(HostEvent::Hide { surface });
        if let Some(surface) = self.surfaces.get_mut(&surface) {
            surface.damage.clear();
            // A later map repaints the whole surface, so the composed frame
            // does not need to survive while the window is hidden.  Replacing
            // the value drops the allocation; `clear()` would keep the whole
            // frame resident until the next map.
            surface.frame = None;
            surface.mapped = false;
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
    /// frame when credit allows (C-17).
    pub fn push_frame(&mut self, surface: SurfaceId, pixels: Vec<u8>, damage: Vec<Damage>) {
        let Some(record) = self.surfaces.get(&surface) else {
            return;
        };
        let width = record.rect.width;
        let height = record.rect.height;
        let stride = width * 4;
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
            damage,
        });
        if let Some(record) = self.surfaces.get_mut(&surface) {
            record.queued_frames += 1;
            record.damage.clear();
        }
    }

    fn queued_frames_total(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, HostEvent::Frame { .. }))
            .count()
    }

    /// Whether one more frame can be queued or coalesced for this surface.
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
                    pixels: std::mem::take(pixels),
                    retired: false,
                },
            );
        }
        Some(event)
    }

    /// Return a delivered lease with its surface and retirement state.
    /// Retirement is per identity, so a replacement surface is never affected
    /// (C-18).
    pub fn finish_frame(&mut self, token: u64) -> Result<(bool, SurfaceId), ()> {
        let Some(lease) = self.leases.remove(&token) else {
            return Err(());
        };
        Ok((lease.retired, lease.surface))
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
        for lease in self.leases.values_mut() {
            lease.retired = true;
        }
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
            pixels: composed.clone(),
        });
        host.push_frame(
            surface,
            vec![0x22u8; 8 * 4 * 4],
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
