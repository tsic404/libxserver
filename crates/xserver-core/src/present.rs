//! Present 1.0 software copies and GPU 1.2/1.4 presentation (C-100–C-113,
//! C-X03-WIRE, C-X03-COMMIT).
//!
//! Admission validates and snapshots the request, queues one operation bound
//! to the admitted pixmap pixels, and returns.  Due work is committed from the
//! software clock in `Server::flush_due_present`; completion never waits for a
//! host frame or a lease return.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_IDCHOICE, ERROR_MATCH, ERROR_PIXMAP, ERROR_REQUEST,
    ERROR_VALUE, ERROR_WINDOW,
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
    decode_pixmap_synced_request, encode_complete, encode_configure, encode_idle, CompleteNotify,
    ConfigureNotify, IdleNotify,
};
use xserver_wire::ByteOrder;

use crate::gpu::{
    canonical_damage, GpuPixmapBacking, GpuSnapshot, PresentMaterialization, SnapshotPlacement,
    SourceOutcome,
};
use crate::host::{coalesce_damage, Damage, LeaseKind};
use crate::region::{Region, RegionRect};
use crate::server::{owns_xid, ClientId, Server};
use crate::wm::{BufferEvent, V2Event};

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
/// `PresentOptionSuboptimal`; valid once Present 1.2 is negotiated
/// (C-X03-WIRE).
const OPTION_SUBOPTIMAL: u32 = 8;
/// Present capabilities advertised on a live Window (C-X03-WIRE).
const CAPABILITY_FENCE: u32 = 2;
const CAPABILITY_SYNCPOBJ: u32 = 16;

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
#[derive(Clone)]
pub(crate) struct PresentSource {
    pub(crate) pixels: PresentPixels,
    /// GPU backing of a DRI3-imported or GPU-exported pixmap.
    pub(crate) gpu: Option<GpuPixmapBacking>,
    /// Allocation identity; a replacement using the same XID has another.
    pub(crate) key: u64,
    pub(crate) bytes: usize,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) xid: u32,
}

/// One queued `PresentPixmap`, `PixmapSynced` or `NotifyMSC` (C-107, C-X03).
pub(crate) struct PresentWork {
    pub(crate) owner: ClientId,
    /// Wire sequence, opcode and minor of the admitted request, used to
    /// answer a commit-time `BadAlloc`/`BadMatch` to that same request.
    pub(crate) sequence: u16,
    pub(crate) opcode: u8,
    pub(crate) minor: u16,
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
    /// Instance-unique logical Present identity (C-X03-COMMIT).
    pub(crate) present_id: u64,
    /// `PresentPixmap`/`PixmapSynced` wait fence (C-X03-WIRE).
    pub(crate) wait_fence: u32,
    /// `PresentPixmap`/`PixmapSynced` idle fence (C-X03-WIRE).
    pub(crate) idle_fence: u32,
    /// PixmapSynced timeline operands (C-X03-WIRE).
    pub(crate) acquire_syncobj: u32,
    pub(crate) release_syncobj: u32,
    pub(crate) acquire_point: u64,
    pub(crate) release_point: u64,
    /// Reserved snapshot bytes returned when a queued Present is cancelled
    /// (C-X03-BUDGET).
    pub(crate) reserved_snapshot_bytes: u64,
    /// Billed temporary GPU (scratch/aux) bytes included in the reservation.
    pub(crate) scratch_bytes: u64,
    /// Bounded backend source readback initiated for this Present, if any
    /// (C-X03-FALLBACK).
    pub(crate) source_readback: Option<PresentSourceReadback>,
    /// Bounded CPU recovery of the authoritative GPU base after its import
    /// failed, using a job identity independent of `record.frame_base_job`
    /// (C-X03-FALLBACK).
    pub(crate) base_fallback: Option<PresentBaseFallback>,
}

#[derive(Clone)]
pub(crate) struct PresentSourceReadback {
    pub(crate) job: u64,
    /// Snapshot whose GPU write was submitted and must stay retained until
    /// its reader settles (C-X03-BUDGET).
    pub(crate) unproven: Option<Rc<GpuSnapshot>>,
}

#[derive(Clone)]
pub(crate) struct PresentBaseFallback {
    pub(crate) surface: crate::host::SurfaceId,
    pub(crate) window_generation: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) base_buffer_id: u64,
    pub(crate) snapshot: Rc<GpuSnapshot>,
    pub(crate) registered_ns: u64,
    pub(crate) base_job: Option<u64>,
    pub(crate) base_bytes: Option<Vec<u8>>,
    pub(crate) source_job: Option<u64>,
    pub(crate) source_pixels: Option<Vec<u32>>,
    /// Temporary base, source and staged frame bytes reserved in the
    /// software `max_bytes` ledger before any readback starts (C-X03-BUDGET).
    pub(crate) software_reserved_bytes: usize,
    /// Broker-side reservation id whose readback holds pin the refund until
    /// the real completion proof arrives.
    pub(crate) software_reservation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresentKind {
    Pixmap,
    PixmapSynced,
    NotifyMsc,
}

enum PresentCommitOutcome {
    Done,
    Deferred,
}

enum GpuCommit {
    Done,
    Deferred,
    /// The snapshot was committed, but its GPU reader of the source is not
    /// proven finished yet (C-X03-COMMIT).
    ReaderPending(Rc<GpuSnapshot>),
    BadAlloc,
    BadValue,
    BadMatch,
}

enum BaseFallbackOutcome {
    Committed,
    Deferred,
    Failed,
    BadAlloc,
}

/// Software storage one authoritative-base CPU fallback must reserve before
/// its readbacks start (C-X03-BUDGET).
///
/// A readback holds its raw `stride * height` bytes and packed
/// `width * 4 * height` copy while unpacking, and then the packed bytes plus
/// the same-sized `Vec<u32>` conversion copy while `bytes_to_pixels` runs.
/// Both peaks are bounded by `raw + packed`.  While the source is converted,
/// the full base bytes may already be retained; while the target frame is
/// staged, the base, base copy, composed frame and full source pixels coexist.
fn base_fallback_software_bytes(
    width: u32,
    height: u32,
    base_stride: u32,
    source_width: u32,
    source_height: u32,
    source_stride: u32,
) -> Option<usize> {
    fn readback_peak(width: u32, height: u32, stride: u32) -> Option<usize> {
        let width_bytes = (width as usize).checked_mul(4)?;
        let height = height as usize;
        let stride = (stride as usize).max(width_bytes);
        let raw = stride.checked_mul(height)?;
        let packed = width_bytes.checked_mul(height)?;
        raw.checked_add(packed)
    }
    let base_packed = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let source_packed = (source_width as usize)
        .checked_mul(source_height as usize)?
        .checked_mul(4)?;
    let base_readback = readback_peak(width, height, base_stride)?;
    let source_readback = readback_peak(source_width, source_height, source_stride)?;
    let source_with_base = base_packed.checked_add(source_readback)?;
    let staged = base_packed.checked_mul(3)?.checked_add(source_packed)?;
    Some(base_readback.max(source_with_base).max(staged))
}

/// A reservation larger than the configured software or frame-pool limit can
/// never commit, so it fails `BadAlloc` before allocating or reading back.
fn base_fallback_reservation_impossible(
    required: Option<usize>,
    frame_bytes: usize,
    max_software: usize,
    max_frame: usize,
) -> bool {
    match required {
        None => true,
        Some(required) => {
            (max_software > 0 && required > max_software)
                || (max_frame > 0 && frame_bytes > max_frame)
        }
    }
}

struct DeferredReader {
    snapshot: Option<Rc<GpuSnapshot>>,
    readback_job: Option<u64>,
    suppress_complete: bool,
}

/// Source end-of-use notification deferred until the broker's GPU reader has
/// actually finished (C-X03-COMMIT).
pub(crate) struct DeferredSourceEnd {
    pub(crate) kind: PresentKind,
    pub(crate) window: u32,
    pub(crate) serial: u32,
    pub(crate) pixmap_xid: u32,
    pub(crate) idle_fence: u32,
    pub(crate) release_syncobj: u32,
    pub(crate) release_point: u64,
    pub(crate) source_key: u64,
    /// Snapshot whose reader must finish; `None` when the reader already
    /// finished and only the release-point signal is still pending.
    pub(crate) snapshot: Option<Rc<GpuSnapshot>>,
    /// Source readback whose completion fence was unproven; the source must
    /// stay held until the reader actually settles (C-X03-BUDGET).
    pub(crate) readback_job: Option<u64>,
    /// CompleteNotify fields held until the source end settles when the
    /// release-point signal failed; a reader-pending end sends Complete
    /// immediately (Complete may precede Idle, C-X03-WIRE).
    pub(crate) hold_complete: bool,
    pub(crate) complete_mode: u8,
    pub(crate) complete_ust: u64,
    pub(crate) complete_msc: u64,
    pub(crate) complete_notifies: Vec<(u32, u64, u32)>,
    /// Whether the deferred end should ever emit Complete.  A failed
    /// unproven fallback sends an error and no receipt (C-X03-FALLBACK).
    pub(crate) emit_complete: bool,
    /// A cancelled request drops its source silently once the reader settles.
    pub(crate) silent: bool,
}

fn region_damage(region: &Region) -> Vec<Damage> {
    region
        .rects()
        .iter()
        .map(|rect| Damage {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        })
        .collect()
}

/// One retained allocation while queued work still names it.
pub(crate) struct RetainedSource {
    /// Keeps the admitted allocation alive while queued work reads it; the
    /// handle itself is not sampled through this entry.
    #[allow(dead_code)]
    pub(crate) pixels: PresentPixels,
    /// GPU backing kept charged while queued work may still read the source.
    #[allow(dead_code)]
    pub(crate) gpu: Option<crate::gpu::GpuPixmapBacking>,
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

    /// Server-side Present cap selected by the instance profile (C-X03-WIRE).
    fn present_server_cap(&self) -> (u32, u32) {
        self.registry
            .find_name(b"Present")
            .map(|extension| {
                (
                    u32::from(extension.descriptor.major_version),
                    u32::from(extension.descriptor.minor_version),
                )
            })
            .unwrap_or((1, 0))
    }

    pub(crate) fn present_negotiated(&self, id: ClientId) -> (u32, u32) {
        self.clients
            .get(&id)
            .and_then(|client| client.present_version)
            .unwrap_or((0, 0))
    }

    fn present_ready(&self, id: ClientId) -> bool {
        crate::dri3::version_at_least(self.present_negotiated(id), 1, 0)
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
        let allowed = match minor {
            // Minors 1-4 belong to the negotiated 1.0 request set (C-103).
            1..=4 => self.present_ready(id),
            // Minor 5 requires Present and DRI3 at 1.4 plus the timeline
            // profile (C-X03-WIRE).
            5 => {
                self.present_ready(id)
                    && self.gpu.timeline
                    && crate::dri3::version_at_least(self.present_negotiated(id), 1, 4)
                    && crate::dri3::version_at_least(self.dri3_negotiated(id), 1, 4)
            }
            _ => false,
        };
        if !allowed {
            self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
            return;
        }
        match minor {
            1 => self.present_pixmap(id, order, sequence, opcode, frame),
            2 => self.present_notify_msc(id, order, sequence, opcode, frame),
            3 => self.present_select_input(id, order, sequence, opcode, frame),
            4 => self.present_query_capabilities(id, order, sequence, opcode, frame),
            5 => self.present_pixmap_synced(id, order, sequence, opcode, frame),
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
        // Cap the pair at the selected profile tier in lexicographic order
        // (C-103, C-X03-WIRE).
        let (major, version_minor) = crate::dri3::cap_pair(
            (request.major_version, request.minor_version),
            self.present_server_cap(),
        );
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
        let capabilities = if self.gpu.enabled {
            let mut capabilities = CAPABILITY_FENCE;
            if self.gpu.timeline && crate::dri3::version_at_least(self.present_negotiated(id), 1, 4)
            {
                capabilities |= CAPABILITY_SYNCPOBJ;
            }
            capabilities
        } else {
            0
        };
        let reply = QueryCapabilitiesReply { capabilities };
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
        let window_depth = window.depth;
        let window_identity = window.identity;
        if window.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.window, opcode, 1);
            return;
        }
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
        if request.target_crtc != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.target_crtc, opcode, 1);
            return;
        }
        if !self.gpu.enabled && (request.wait_fence != 0 || request.idle_fence != 0) {
            let bad = if request.wait_fence != 0 {
                request.wait_fence
            } else {
                request.idle_fence
            };
            self.send_error(id, ERROR_VALUE, sequence, bad, opcode, 1);
            return;
        }
        if !self.present_options_valid(id, request.options, sequence, opcode, 1) {
            return;
        }
        if self.gpu.enabled
            && (!self.present_validate_fence(id, request.wait_fence, sequence, opcode, 1)
                || !self.present_validate_fence(id, request.idle_fence, sequence, opcode, 1))
        {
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
        let Some((reserved_snapshot_bytes, scratch_bytes)) =
            self.present_admit_gpu_source(id, request.window, &source, sequence, opcode, 1)
        else {
            return;
        };
        let present_id = self.present_next_id;
        self.present_next_id += 1;
        self.present_retain(&source);
        let order = self.present_next_order;
        self.present_next_order += 1;
        self.present_work.push(PresentWork {
            owner: id,
            sequence: self
                .clients
                .get(&id)
                .map(|client| client.last_sequence)
                .unwrap_or(0),
            opcode,
            minor: 1,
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
            present_id,
            wait_fence: request.wait_fence,
            idle_fence: request.idle_fence,
            acquire_syncobj: 0,
            release_syncobj: 0,
            acquire_point: 0,
            release_point: 0,
            reserved_snapshot_bytes,
            scratch_bytes,
            source_readback: None,
            base_fallback: None,
        });
        self.present_work
            .sort_by_key(|work| (work.due_tick, work.order));
    }

    #[allow(clippy::too_many_arguments)]
    fn present_pixmap_synced(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_pixmap_synced_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 5, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 5);
            return;
        };
        let window_depth = window.depth;
        let window_identity = window.identity;
        if window.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.window, opcode, 5);
            return;
        }
        let Some(pixmap) = self.pixmaps.get(&request.pixmap) else {
            self.send_error(id, ERROR_PIXMAP, sequence, request.pixmap, opcode, 5);
            return;
        };
        if pixmap.depth != window_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 5);
            return;
        }
        let Some(source) = self.present_source(request.pixmap) else {
            return;
        };
        let mut valid = None;
        if request.valid != 0 {
            if !self.region_owned(id, request.valid) {
                self.bad_region(id, sequence, request.valid, opcode, 5);
                return;
            }
            valid = self.region_value(request.valid);
        }
        let mut update = None;
        if request.update != 0 {
            if !self.region_owned(id, request.update) {
                self.bad_region(id, sequence, request.update, opcode, 5);
                return;
            }
            update = self.region_value(request.update);
        }
        if request.target_crtc != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.target_crtc, opcode, 5);
            return;
        }
        if !self.present_options_valid(id, request.options, sequence, opcode, 5) {
            return;
        }
        if !self.present_validate_syncobj(id, request.acquire_syncobj, sequence, opcode, 5)
            || !self.present_validate_syncobj(id, request.release_syncobj, sequence, opcode, 5)
        {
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
                5,
            );
            return;
        };
        let mut notifies = Vec::with_capacity(request.notifies.len());
        for entry in &request.notifies {
            let Some(notify_window) = self.windows.get(&entry.window) else {
                self.send_error(id, ERROR_WINDOW, sequence, entry.window, opcode, 5);
                return;
            };
            notifies.push((entry.window, notify_window.identity, entry.serial));
        }
        if self.present_work.len() >= PRESENT_WORK_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 5);
            return;
        }
        let Some((reserved_snapshot_bytes, scratch_bytes)) =
            self.present_admit_gpu_source(id, request.window, &source, sequence, opcode, 5)
        else {
            return;
        };
        let present_id = self.present_next_id;
        self.present_next_id += 1;
        self.present_retain(&source);
        let order = self.present_next_order;
        self.present_next_order += 1;
        self.present_work.push(PresentWork {
            owner: id,
            sequence: self
                .clients
                .get(&id)
                .map(|client| client.last_sequence)
                .unwrap_or(0),
            opcode,
            minor: 5,
            order,
            due_tick,
            kind: PresentKind::PixmapSynced,
            window: request.window,
            window_identity,
            serial: request.serial,
            source: Some(source),
            valid,
            update,
            x_off: request.x_off as i32,
            y_off: request.y_off as i32,
            notifies,
            present_id,
            wait_fence: 0,
            idle_fence: 0,
            acquire_syncobj: request.acquire_syncobj,
            release_syncobj: request.release_syncobj,
            acquire_point: request.acquire_point,
            release_point: request.release_point,
            reserved_snapshot_bytes,
            scratch_bytes,
            source_readback: None,
            base_fallback: None,
        });
        self.present_work
            .sort_by_key(|work| (work.due_tick, work.order));
    }

    fn present_options_valid(
        &mut self,
        id: ClientId,
        options: u32,
        sequence: u16,
        opcode: u8,
        minor: u16,
    ) -> bool {
        let mut allowed = OPTION_COPY;
        if crate::dri3::version_at_least(self.present_negotiated(id), 1, 2) {
            allowed |= OPTION_SUBOPTIMAL;
        }
        if options & !allowed != 0 {
            self.send_error(id, ERROR_VALUE, sequence, options, opcode, minor);
            false
        } else {
            true
        }
    }

    fn present_validate_fence(
        &mut self,
        id: ClientId,
        fence: u32,
        sequence: u16,
        opcode: u8,
        minor: u16,
    ) -> bool {
        if fence == 0 {
            return true;
        }
        if !self.gpu.enabled {
            self.send_error(id, ERROR_VALUE, sequence, fence, opcode, minor);
            return false;
        }
        let verdict = match self.sync.fences.get(&fence) {
            None => 1,
            Some(record) if record.owner != id => 2,
            Some(_) => 0,
        };
        match verdict {
            1 => {
                self.send_error(id, ERROR_VALUE, sequence, fence, opcode, minor);
                false
            }
            2 => {
                self.send_error(id, ERROR_ACCESS, sequence, fence, opcode, minor);
                false
            }
            _ => true,
        }
    }

    fn present_validate_syncobj(
        &mut self,
        id: ClientId,
        syncobj: u32,
        sequence: u16,
        opcode: u8,
        minor: u16,
    ) -> bool {
        if syncobj == 0 {
            return true;
        }
        let verdict = match self.sync.syncobjs.get(&syncobj) {
            None => 1,
            Some(record) if record.owner != id => 2,
            Some(_) => 0,
        };
        match verdict {
            1 => {
                self.send_error(id, ERROR_VALUE, sequence, syncobj, opcode, minor);
                false
            }
            2 => {
                self.send_error(id, ERROR_ACCESS, sequence, syncobj, opcode, minor);
                false
            }
            _ => true,
        }
    }

    /// Validate the source before a GPU Present is queued and reserve the
    /// exact snapshot + scratch bytes its full-Surface copy will need
    /// (C-X03-BUDGET).  Over-limit returns BadAlloc before any state or
    /// allocation changes.
    fn present_admit_gpu_source(
        &mut self,
        id: ClientId,
        window: u32,
        source: &PresentSource,
        sequence: u16,
        opcode: u8,
        minor: u16,
    ) -> Option<(u64, u64)> {
        let Some(backing) = source.gpu.as_ref() else {
            return Some((0, 0));
        };
        if !self.gpu.enabled {
            return Some((0, 0));
        }
        if backing.outcome == SourceOutcome::Unreadable {
            self.send_error(id, ERROR_MATCH, sequence, source.xid, opcode, minor);
            return None;
        }
        if backing.outcome == SourceOutcome::CpuReadback || !self.window_viewable(window) {
            return Some((0, 0));
        }
        let Some((surface, surface_xid)) = self.surface_for_window(window) else {
            return Some((0, 0));
        };
        let Some(record) = self.host.surfaces.get(&surface) else {
            return Some((0, 0));
        };
        if record.xid != surface_xid || !record.mapped || !record.announced {
            return Some((0, 0));
        }
        let width = record.rect.width;
        let height = record.rect.height;
        let depth = self
            .windows
            .get(&window)
            .map(|window| window.depth)
            .unwrap_or(24);
        let scratch_needed = self.gpu.has_real_device();
        let (snapshot, scratch) =
            match self
                .gpu
                .snapshot_cost(width, height, depth, 32, scratch_needed)
            {
                Ok(cost) => cost,
                Err(crate::gpu::GpuError::BadAlloc) => {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                    return None;
                }
                Err(crate::gpu::GpuError::BadValue) => {
                    self.send_error(id, ERROR_VALUE, sequence, source.xid, opcode, minor);
                    return None;
                }
                Err(_) => {
                    self.send_error(id, ERROR_MATCH, sequence, source.xid, opcode, minor);
                    return None;
                }
            };
        let Some(total) = snapshot.checked_add(scratch) else {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return None;
        };
        if !self.gpu.reserve_snapshot_bytes(total) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return None;
        }
        Some((total, scratch))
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
            sequence: self
                .clients
                .get(&id)
                .map(|client| client.last_sequence)
                .unwrap_or(0),
            opcode,
            minor: 2,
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
            present_id: 0,
            wait_fence: 0,
            idle_fence: 0,
            acquire_syncobj: 0,
            release_syncobj: 0,
            acquire_point: 0,
            release_point: 0,
            reserved_snapshot_bytes: 0,
            scratch_bytes: 0,
            source_readback: None,
            base_fallback: None,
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
            gpu: if pixmap.is_gpu_backed() {
                pixmap.gpu.clone()
            } else {
                None
            },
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
                        gpu: source.gpu.clone(),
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
        let mut refunded = false;
        if let Some(entry) = self.present_retained.get_mut(&source.key) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                remove = true;
                if entry.freed {
                    // The pixmap's own charge ended at `FreePixmap`; the
                    // retained allocation stayed charged until now.
                    self.retained_bytes_used = self.retained_bytes_used.saturating_sub(entry.bytes);
                    refunded = true;
                }
            }
        }
        if remove {
            self.present_retained.remove(&source.key);
        }
        if refunded {
            self.wake_base_fallbacks();
        }
    }

    /// Earliest queue delay for the C-14 descriptor (C-107).
    pub(crate) fn present_next_delay(&mut self) -> Option<Duration> {
        let (now_ust, tick) = self.present_now();
        let mut blocked = BTreeSet::new();
        let work_list = std::mem::take(&mut self.present_work);
        let mut delay = None;
        for work in &work_list {
            let key = self.present_order_key(work);
            if blocked.contains(&key) {
                continue;
            }
            if work.due_tick > tick {
                let Some(deadline) = tick_micros(work.due_tick) else {
                    self.present_work = work_list;
                    return None;
                };
                // A later due tick never replaces an earlier deadline already
                // collected from a fallback or another queued operation
                // (C-107).
                let wait = Duration::from_micros(deadline.saturating_sub(now_ust));
                delay = Some(delay.map_or(wait, |current: Duration| current.min(wait)));
                continue;
            }
            if work.base_fallback.is_some() {
                match self.present_base_fallback_wait_delay(work) {
                    Some(wait) if wait.is_zero() => {
                        delay = Some(Duration::ZERO);
                        break;
                    }
                    Some(wait) => {
                        delay = Some(delay.map_or(wait, |current: Duration| current.min(wait)));
                        blocked.insert(key);
                        continue;
                    }
                    None => {
                        blocked.insert(key);
                        continue;
                    }
                }
            }
            if !self.present_work_ready(work) {
                blocked.insert(key);
                continue;
            }
            delay = Some(Duration::ZERO);
            break;
        }
        self.present_work = work_list;
        delay
    }

    /// Commit every operation whose tick has arrived, by tick then request
    /// order (C-107).
    pub(crate) fn flush_due_present(&mut self) {
        if self.present_work.is_empty() {
            return;
        }
        let tick = self.present_now().1;
        let mut blocked = BTreeSet::new();
        let work_list = std::mem::take(&mut self.present_work);
        let mut remaining = Vec::with_capacity(work_list.len());
        for mut work in work_list {
            if work.due_tick > tick {
                remaining.push(work);
                continue;
            }
            let key = self.present_order_key(&work);
            if blocked.contains(&key) {
                remaining.push(work);
                continue;
            }
            if !self.clients.contains_key(&work.owner)
                || !self.present_window_alive(work.window, work.window_identity)
            {
                self.present_cancel_work(&mut work);
                continue;
            }
            if !self.present_work_ready(&work) {
                blocked.insert(key);
                remaining.push(work);
                continue;
            }
            match self.present_commit(&mut work) {
                PresentCommitOutcome::Done => {}
                PresentCommitOutcome::Deferred => {
                    blocked.insert(key);
                    remaining.push(work);
                }
            }
        }
        remaining.sort_by_key(|work| (work.due_tick, work.order));
        self.present_work = remaining;
    }

    /// Ordering bucket for one Present: a later request for the same target
    /// Surface may not overtake an earlier blocked Present (C-X03-WIRE).
    fn present_order_key(&self, work: &PresentWork) -> (u8, u64) {
        match self.surface_for_window(work.window) {
            Some((surface, _)) => (1, surface.0),
            None => (0, u64::from(work.window)),
        }
    }

    /// Target Surface of a visible GPU-source Present and whether it will be
    /// delivered as a GPU BUFFER rather than a CPU fallback FRAME.
    fn present_gpu_target(&self, work: &PresentWork) -> Option<(crate::host::SurfaceId, bool)> {
        if !self.gpu.enabled || work.kind == PresentKind::NotifyMsc {
            return None;
        }
        let source = work.source.as_ref()?;
        let backing = source.gpu.as_ref()?;
        let is_buffer = matches!(
            backing.outcome,
            SourceOutcome::Native | SourceOutcome::GpuCopy
        );
        if !is_buffer && backing.outcome != SourceOutcome::CpuReadback {
            return None;
        }
        if self.display.enabled && !self.has_active_display_output() {
            return None;
        }
        if !self.window_viewable(work.window) {
            return None;
        }
        let (surface, _) = self.surface_for_window(work.window)?;
        let record = self.host.surfaces.get(&surface)?;
        (record.mapped && record.announced).then_some((surface, is_buffer))
    }

    /// Next real progress condition for one pending authoritative-base CPU
    /// fallback (C-X03-FALLBACK, C-X03-BUDGET).  Returns zero only when a
    /// state transition can happen now; otherwise the remaining job deadline
    /// is the timer while pending acquire/PBO/worker fds provide readiness.
    fn present_base_fallback_wait_delay(&mut self, work: &PresentWork) -> Option<Duration> {
        let fallback = work.base_fallback.as_ref()?;
        let now = self.display_now_ns();
        let deadline = fallback
            .registered_ns
            .saturating_add(crate::sync::WAIT_DEADLINE_NS);
        if now >= deadline {
            return Some(Duration::ZERO);
        }
        let remaining = Duration::from_nanos(deadline.saturating_sub(now));
        let identity_ok =
            self.surface_for_window(work.window)
                .is_some_and(|(surface, surface_xid)| {
                    surface == fallback.surface
                        && self.host.surfaces.get(&surface).is_some_and(|record| {
                            record.xid == surface_xid
                                && record.mapped
                                && record.announced
                                && record.window_generation == fallback.window_generation
                                && record.rect.width == fallback.width
                                && record.rect.height == fallback.height
                                && record.present_base_fallback
                        })
                });
        if !identity_ok {
            return Some(Duration::ZERO);
        }
        if fallback.base_bytes.is_none() {
            if fallback.base_job.is_none() {
                if fallback.snapshot.fence_unproven {
                    return Some(Duration::ZERO);
                }
                if !fallback.snapshot.acquire_ready() {
                    return Some(remaining);
                }
                let Some(source) = work.source.as_ref() else {
                    return Some(Duration::ZERO);
                };
                let frame_bytes = (fallback.width as usize)
                    .checked_mul(fallback.height as usize)
                    .and_then(|count| count.checked_mul(4));
                let required = base_fallback_software_bytes(
                    fallback.width,
                    fallback.height,
                    fallback.snapshot.strides[0],
                    u32::from(source.width),
                    u32::from(source.height),
                    source
                        .gpu
                        .as_ref()
                        .map_or(u32::from(source.width).saturating_mul(4), |backing| {
                            backing.strides[0]
                        }),
                );
                if base_fallback_reservation_impossible(
                    required,
                    frame_bytes.unwrap_or(usize::MAX),
                    self.host.limits.max_pixmap_bytes,
                    self.host.limits.max_frame_bytes,
                ) {
                    return Some(Duration::ZERO);
                }
                let Some(required) = required else {
                    return Some(Duration::ZERO);
                };
                if fallback.software_reserved_bytes == 0
                    && !self.base_fallback_capacity_available(fallback, required)
                {
                    return Some(remaining);
                }
                return Some(Duration::ZERO);
            }
            return match self.gpu.poll_source_readback(fallback.base_job.unwrap()) {
                crate::gpu::SourceReadbackState::Initiated => Some(remaining),
                _ => Some(Duration::ZERO),
            };
        }
        if fallback.source_pixels.is_none() {
            return match fallback.source_job {
                Some(job) => match self.gpu.poll_source_readback(job) {
                    crate::gpu::SourceReadbackState::Initiated => Some(remaining),
                    _ => Some(Duration::ZERO),
                },
                None => Some(Duration::ZERO),
            };
        }
        if !self.wm.backlog.is_empty() || !self.wm.policy_backlog.is_empty() {
            return Some(remaining);
        }
        let surface = fallback.surface;
        let existing_index = self
            .wm
            .events
            .iter()
            .position(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            });
        let can_commit = if let Some(index) = existing_index {
            let (old_kind, old_frame_bytes) = match &self.wm.events[index].event {
                V2Event::Frame(frame) => (LeaseKind::Frame, frame.pixel_bytes()),
                V2Event::Buffer(_) => (LeaseKind::Buffer, 0),
                _ => return Some(Duration::ZERO),
            };
            self.gpu_delivered_tokens() < self.gpu_credit_limit()
                && self.host.can_replace_v2_candidate_with_bytes(
                    surface,
                    old_kind,
                    old_frame_bytes,
                    LeaseKind::Frame,
                )
        } else {
            self.wm.events.len() < self.host.limits.max_pending_events
                && self.gpu_queued_snapshots() < self.gpu_credit_limit()
                && self.gpu_delivered_tokens() < self.gpu_credit_limit()
                && self.host.can_accept_v2_frame(surface)
        };
        if can_commit {
            Some(Duration::ZERO)
        } else {
            Some(remaining)
        }
    }

    /// Whether a due Present may commit now: wait fence, acquire point and
    /// host queue capacity (C-X03-WIRE, C-X03-COMMIT).
    fn present_work_ready(&mut self, work: &PresentWork) -> bool {
        if work.base_fallback.is_some() {
            // A bounded base recovery owns this Present; polling must keep
            // reaching `present_commit` even while other credit is full.
            return true;
        }
        if work.wait_fence != 0 {
            let Some(record) = self.sync.fences.get_mut(&work.wait_fence) else {
                return false;
            };
            if !record.refresh() {
                return false;
            }
        }
        if work.kind == PresentKind::PixmapSynced && work.acquire_syncobj != 0 {
            let point = match self.sync.syncobjs.get(&work.acquire_syncobj) {
                Some(record) => {
                    match self
                        .gpu
                        .syncobj_query(record.device_id, record.handle, record.mock_point)
                    {
                        Ok(point) => point,
                        Err(_) => return false,
                    }
                }
                None => return false,
            };
            if point < work.acquire_point {
                return false;
            }
        }
        let Some((surface, is_buffer)) = self.present_gpu_target(work) else {
            return true;
        };
        if !self.wm.backlog.is_empty() || !self.wm.policy_backlog.is_empty() {
            return false;
        }
        let existing = self.wm.events.iter().any(|queued| match &queued.event {
            V2Event::Frame(frame) => frame.surface == surface.0,
            V2Event::Buffer(event) => event.surface == surface.0,
            _ => false,
        });
        if existing {
            // Replacing an undelivered candidate reuses its slot, but the new
            // token still becomes a delivered lease once dequeued.
            return self.gpu_delivered_tokens() < self.gpu_credit_limit();
        }
        if self.wm.events.len() >= self.host.limits.max_pending_events {
            return false;
        }
        if self.gpu_queued_snapshots() >= self.gpu_credit_limit()
            || self.gpu_delivered_tokens() >= self.gpu_credit_limit()
        {
            return false;
        }
        if is_buffer {
            self.host.can_accept_v2_buffer(surface)
        } else {
            self.host.can_accept_v2_frame(surface)
        }
    }

    /// GPU present-work credit limit: one active work, one undelivered
    /// snapshot and one delivered token per `max_pending_events`
    /// (C-X03-COMMIT).
    pub(crate) fn gpu_credit_limit(&self) -> usize {
        self.host.limits.max_pending_events.max(1)
    }

    pub(crate) fn gpu_active_work(&self) -> usize {
        if !self.gpu.enabled {
            return 0;
        }
        self.present_work
            .iter()
            .filter(|work| {
                work.kind != PresentKind::NotifyMsc
                    && work
                        .source
                        .as_ref()
                        .is_some_and(|source| source.gpu.is_some())
            })
            .count()
    }

    pub(crate) fn gpu_queued_snapshots(&self) -> usize {
        self.wm
            .events
            .iter()
            .filter(|queued| matches!(queued.event, V2Event::Frame(_) | V2Event::Buffer(_)))
            .count()
    }

    pub(crate) fn gpu_delivered_tokens(&self) -> usize {
        self.host.leases.len()
    }

    /// Whether a new GPU Present may be admitted without exceeding the
    /// bounded work, snapshot and delivered-token credits
    /// (C-X03-COMMIT).  Replacing a queued candidate on the same Surface
    /// reuses its snapshot slot.
    pub(crate) fn gpu_admission_open(
        &self,
        target_surface: Option<crate::host::SurfaceId>,
    ) -> bool {
        let limit = self.gpu_credit_limit();
        if self.gpu_active_work() >= limit {
            return false;
        }
        if !self.wm.backlog.is_empty() || !self.wm.policy_backlog.is_empty() {
            return false;
        }
        let target_queued = target_surface.is_some_and(|surface| {
            self.wm.events.iter().any(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            })
        });
        let occupied = self
            .gpu_queued_snapshots()
            .saturating_sub(usize::from(target_queued));
        if occupied >= limit {
            return false;
        }
        if self.gpu_delivered_tokens() >= limit {
            return false;
        }
        true
    }

    fn present_cancel_work(&mut self, work: &mut PresentWork) {
        self.gpu
            .release_snapshot_bytes(work.reserved_snapshot_bytes);
        work.reserved_snapshot_bytes = 0;
        if let Some(fallback) = work.base_fallback.take() {
            self.release_present_base_fallback(fallback, true);
        }
        let mut unproven = None;
        let mut unproven_reader = None;
        if let Some(pending) = work.source_readback.take() {
            if self.gpu.source_readback_unproven(pending.job) {
                unproven_reader = Some(pending.job);
            } else {
                self.gpu.cancel_source_readback(pending.job);
            }
            if let Some(snapshot) = pending.unproven {
                let now = self.display_now_ns();
                self.gpu
                    .retain_unsettled_snapshot(Rc::clone(&snapshot), now);
                unproven = Some(snapshot);
            }
        }
        if let Some(source) = &work.source {
            if unproven.is_some() || unproven_reader.is_some() {
                self.deferred_source_ends.push(DeferredSourceEnd {
                    kind: work.kind,
                    window: work.window,
                    serial: work.serial,
                    pixmap_xid: source.xid,
                    idle_fence: 0,
                    release_syncobj: 0,
                    release_point: 0,
                    source_key: source.key,
                    snapshot: unproven,
                    readback_job: unproven_reader,
                    hold_complete: false,
                    complete_mode: COMPLETE_MODE_COPY,
                    complete_ust: 0,
                    complete_msc: 0,
                    complete_notifies: Vec::new(),
                    emit_complete: false,
                    silent: true,
                });
            } else {
                self.present_release(source);
            }
        }
    }

    fn present_commit(&mut self, work: &mut PresentWork) -> PresentCommitOutcome {
        let (ust, msc) = self.present_now();
        if work.kind == PresentKind::NotifyMsc {
            if self.present_window_alive(work.window, work.window_identity) {
                self.present_complete(
                    work.window,
                    work.serial,
                    COMPLETE_KIND_NOTIFY_MSC,
                    COMPLETE_MODE_COPY,
                    ust,
                    msc,
                );
            }
            return PresentCommitOutcome::Done;
        }
        if work.base_fallback.is_some() {
            let (ust, msc) = self.present_now();
            return self.present_commit_base_fallback(work, ust, msc);
        }
        let Some(source) = work.source.clone() else {
            return PresentCommitOutcome::Done;
        };
        if !self.present_window_alive(work.window, work.window_identity) {
            // Target destruction cancels the copy and its events.
            self.present_cancel_work(work);
            return PresentCommitOutcome::Done;
        }
        // With no active logical output the request still settles: pixels and
        // damage stay, the copy is skipped (C-X06-COMMIT).
        let skip_copy = self.display.enabled && !self.has_active_display_output();
        let mut mode = COMPLETE_MODE_COPY;
        // A reader-pending end still sends Complete immediately, while an
        // unproven failure sends only an error and holds the source identity
        // until the reader actually settles.
        let mut deferred_reader: Option<DeferredReader> = None;
        let mut suppress_complete = false;
        // Resolve bounded source readback work initiated for this Present
        // (C-X03-FALLBACK).  Until the backend completes, the owner thread
        // keeps serving other work.
        let mut settled_readback: Option<Option<Vec<u32>>> = None;
        let mut readback_job: Option<PresentSourceReadback> = None;
        if let Some(pending) = work.source_readback.clone() {
            match self.gpu.poll_source_readback(pending.job) {
                crate::gpu::SourceReadbackState::Initiated => {
                    return PresentCommitOutcome::Deferred;
                }
                crate::gpu::SourceReadbackState::TimedOut => {
                    self.gpu.cancel_source_readback(pending.job);
                    work.source_readback = None;
                    settled_readback = Some(None);
                    readback_job = Some(pending);
                }
                crate::gpu::SourceReadbackState::Ready(pixels) => {
                    self.gpu.cancel_source_readback(pending.job);
                    work.source_readback = None;
                    settled_readback = Some(pixels);
                    readback_job = Some(pending);
                }
                crate::gpu::SourceReadbackState::SubmittedUnproven => {
                    // The readback was submitted without a completion fence;
                    // the source stays held until its reader actually settles.
                    work.source_readback = None;
                    settled_readback = Some(None);
                    readback_job = Some(pending);
                }
            }
        }
        let readback_unproven = readback_job
            .as_ref()
            .is_some_and(|job| self.gpu.source_readback_unproven(job.job));
        if skip_copy {
            self.release_present_reservation(work);
            if let Some(job) = readback_job {
                if let Some(snapshot) = job.unproven.as_ref() {
                    let now = self.display_now_ns();
                    self.gpu.retain_unsettled_snapshot(Rc::clone(snapshot), now);
                }
                if job.unproven.is_some() || readback_unproven {
                    deferred_reader = Some(DeferredReader {
                        snapshot: job.unproven,
                        readback_job: readback_unproven.then_some(job.job),
                        suppress_complete,
                    });
                }
            }
            mode = COMPLETE_MODE_SKIP;
        } else if self.gpu.enabled && source.gpu.is_some() {
            let backing = source.gpu.as_ref().expect("checked");
            let destination = self.present_destination_region(work, source.width, source.height);
            if self.present_gpu_target(work).is_none() || destination.is_empty() {
                // No visible write: update X backing and protocol receipt only,
                // without a host frame (C-X03-COMMIT).
                if let Some(job) = readback_job {
                    self.release_present_reservation(work);
                    if let Some(pixels) = settled_readback.flatten() {
                        if !destination.is_empty() {
                            let copied = self.present_copy_pixels(
                                work,
                                source.width,
                                source.height,
                                |index| pixels.get(index).copied(),
                            );
                            if !copied.is_empty() {
                                self.mark_software_damage(work.window, &copied);
                                self.damage_drawable(work.window, &copied, None);
                            }
                        }
                    } else if readback_unproven {
                        self.send_present_error(work, ERROR_MATCH, source.xid);
                        suppress_complete = true;
                    }
                    if job.unproven.is_some() || readback_unproven {
                        deferred_reader = Some(DeferredReader {
                            snapshot: job.unproven,
                            readback_job: readback_unproven.then_some(job.job),
                            suppress_complete,
                        });
                    }
                } else if work.source_readback.is_none() && !destination.is_empty() {
                    // The shadow copy is backend work; initiate it and let
                    // readiness complete it without blocking dispatch.
                    let job =
                        self.gpu
                            .initiate_source_readback(backing, self.display_now_ns(), false);
                    work.source_readback = Some(PresentSourceReadback {
                        job,
                        unproven: None,
                    });
                    return PresentCommitOutcome::Deferred;
                } else {
                    self.release_present_reservation(work);
                }
            } else {
                if let Some(job) = readback_job {
                    self.release_present_reservation(work);
                    match settled_readback.flatten() {
                        Some(pixels) => {
                            let copied = self.present_copy_pixels(
                                work,
                                source.width,
                                source.height,
                                |index| pixels.get(index).copied(),
                            );
                            if !copied.is_empty() {
                                let rects = region_damage(&copied);
                                self.host_draw_window(work.window, &rects);
                                self.damage_drawable(work.window, &copied, None);
                            }
                            if job.unproven.is_some() || readback_unproven {
                                deferred_reader = Some(DeferredReader {
                                    snapshot: job.unproven,
                                    readback_job: readback_unproven.then_some(job.job),
                                    suppress_complete,
                                });
                            }
                        }
                        None => {
                            self.send_present_error(work, ERROR_MATCH, source.xid);
                            if let Some(snapshot) = job.unproven {
                                suppress_complete = true;
                                deferred_reader = Some(DeferredReader {
                                    snapshot: Some(snapshot),
                                    readback_job: readback_unproven.then_some(job.job),
                                    suppress_complete: true,
                                });
                            } else if readback_unproven {
                                suppress_complete = true;
                                deferred_reader = Some(DeferredReader {
                                    snapshot: None,
                                    readback_job: Some(job.job),
                                    suppress_complete: true,
                                });
                            } else {
                                self.present_release(&source);
                                return PresentCommitOutcome::Done;
                            }
                        }
                    }
                } else {
                    match self.present_commit_gpu(work, &source, &destination) {
                        GpuCommit::Done => {}
                        GpuCommit::ReaderPending(snapshot) => {
                            deferred_reader = Some(DeferredReader {
                                snapshot: Some(snapshot),
                                readback_job: None,
                                suppress_complete: false,
                            });
                        }
                        GpuCommit::Deferred => return PresentCommitOutcome::Deferred,
                        GpuCommit::BadAlloc => {
                            self.send_present_error(work, ERROR_ALLOC, 0);
                            self.present_release(&source);
                            return PresentCommitOutcome::Done;
                        }
                        GpuCommit::BadValue => {
                            self.send_present_error(work, ERROR_VALUE, source.xid);
                            self.present_release(&source);
                            return PresentCommitOutcome::Done;
                        }
                        GpuCommit::BadMatch => {
                            self.send_present_error(work, ERROR_MATCH, source.xid);
                            self.present_release(&source);
                            return PresentCommitOutcome::Done;
                        }
                    }
                }
            }
        } else {
            let copied = self.present_copy_pixels(work, source.width, source.height, |index| {
                source.pixels.get(index)
            });
            self.release_present_reservation(work);
            if !copied.is_empty() {
                let rects = region_damage(&copied);
                self.host_draw_window(work.window, &rects);
                self.damage_drawable(work.window, &copied, None);
            }
        }
        let mut source_end_deferred = false;
        if let Some(reader) = deferred_reader {
            // The broker's GPU reader may still be reading the source; keep
            // its identity and notifications until the acquire fence or the
            // unproven readback settles (C-X03-COMMIT).  Complete is still
            // sent now; only Idle/release are held until the reader finishes.
            if let Some(snapshot) = &reader.snapshot {
                if !snapshot.acquire_ready() {
                    let now = self.display_now_ns();
                    self.gpu.retain_unsettled_snapshot(Rc::clone(snapshot), now);
                }
            }
            let defer_signal = work.kind == PresentKind::PixmapSynced;
            self.defer_source_end(
                work,
                &source,
                reader.snapshot,
                reader.readback_job,
                defer_signal,
                defer_signal,
                mode,
                ust,
                msc,
                !suppress_complete,
                false,
            );
            source_end_deferred = true;
        } else if work.kind == PresentKind::Pixmap {
            // Idle carries the admitted XID even after it was freed.
            self.present_idle(work, source.xid);
        } else if !self.present_signal_release(work) {
            // A failed release point is not settled; retry until it signals.
            // The protocol receipt stays held with it until then.
            self.defer_source_end(
                work, &source, None, None, true, true, mode, ust, msc, true, false,
            );
            source_end_deferred = true;
        }
        if !suppress_complete
            && !(source_end_deferred
                && self
                    .deferred_source_ends
                    .last()
                    .is_some_and(|end| end.hold_complete))
        {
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
                    self.present_complete(*window, *serial, COMPLETE_KIND_PIXMAP, mode, ust, msc);
                }
            }
        }
        if !source_end_deferred {
            self.present_release(&source);
        }
        PresentCommitOutcome::Done
    }

    fn release_present_reservation(&mut self, work: &mut PresentWork) {
        if work.reserved_snapshot_bytes > 0 {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            work.reserved_snapshot_bytes = 0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn defer_source_end(
        &mut self,
        work: &PresentWork,
        source: &PresentSource,
        snapshot: Option<Rc<GpuSnapshot>>,
        readback_job: Option<u64>,
        defer_release_signal: bool,
        hold_complete: bool,
        mode: u8,
        ust: u64,
        msc: u64,
        emit_complete: bool,
        silent: bool,
    ) {
        self.deferred_source_ends.push(DeferredSourceEnd {
            kind: work.kind,
            window: work.window,
            serial: work.serial,
            pixmap_xid: source.xid,
            idle_fence: work.idle_fence,
            release_syncobj: if defer_release_signal {
                work.release_syncobj
            } else {
                0
            },
            release_point: work.release_point,
            source_key: source.key,
            snapshot,
            readback_job,
            hold_complete,
            complete_mode: mode,
            complete_ust: ust,
            complete_msc: msc,
            complete_notifies: work.notifies.clone(),
            emit_complete,
            silent,
        });
    }

    /// Finish deferred source ends once the broker's readers have actually
    /// finished and release points signalled (C-X03-COMMIT).
    pub(crate) fn advance_deferred_source_ends(&mut self) {
        let ends = std::mem::take(&mut self.deferred_source_ends);
        let mut remaining = Vec::with_capacity(ends.len());
        for end in ends {
            let reader_done = end
                .snapshot
                .as_ref()
                .is_none_or(|snapshot| snapshot.reader_finished())
                && end
                    .readback_job
                    .is_none_or(|job| self.gpu.source_readback_reader_settled(job));
            if !reader_done {
                remaining.push(end);
                continue;
            }
            if let Some(job) = end.readback_job {
                self.gpu.cancel_source_readback(job);
            }
            if end.silent {
                self.present_release_key(end.source_key);
                continue;
            }
            if end.kind == PresentKind::Pixmap {
                if end.idle_fence != 0 {
                    if let Some(record) = self.sync.fences.get_mut(&end.idle_fence) {
                        record.trigger();
                    }
                }
                self.present_idle_fields(end.window, end.serial, end.idle_fence, end.pixmap_xid);
            } else if end.release_syncobj != 0 {
                let signalled = match self.sync.syncobjs.get(&end.release_syncobj) {
                    Some(record) => {
                        let point = record.mock_point.max(end.release_point);
                        match self.gpu.syncobj_signal(
                            record.device_id,
                            record.handle,
                            point,
                            record.mock_point,
                        ) {
                            Ok(()) => {
                                if let Some(record) =
                                    self.sync.syncobjs.get_mut(&end.release_syncobj)
                                {
                                    record.mock_point = point;
                                }
                                true
                            }
                            Err(_) => false,
                        }
                    }
                    // A destroyed release object can no longer be signalled;
                    // the source has no remaining reader to wait for.
                    None => true,
                };
                if !signalled {
                    remaining.push(end);
                    continue;
                }
            }
            if end.hold_complete && end.emit_complete {
                self.present_complete(
                    end.window,
                    end.serial,
                    COMPLETE_KIND_PIXMAP,
                    end.complete_mode,
                    end.complete_ust,
                    end.complete_msc,
                );
                for (window, identity, serial) in &end.complete_notifies {
                    if self.present_window_alive(*window, *identity) {
                        self.present_complete(
                            *window,
                            *serial,
                            COMPLETE_KIND_PIXMAP,
                            end.complete_mode,
                            end.complete_ust,
                            end.complete_msc,
                        );
                    }
                }
            }
            self.present_release_key(end.source_key);
        }
        self.deferred_source_ends = remaining;
    }

    /// Emit IdleNotify and trigger the provided idle fence once the source is
    /// no longer read (C-X03-WIRE).
    fn present_idle(&mut self, work: &PresentWork, pixmap_xid: u32) {
        if work.idle_fence != 0 {
            if let Some(record) = self.sync.fences.get_mut(&work.idle_fence) {
                record.trigger();
            }
        }
        self.present_idle_fields(work.window, work.serial, work.idle_fence, pixmap_xid);
    }

    fn present_idle_fields(&mut self, window: u32, serial: u32, idle_fence: u32, pixmap_xid: u32) {
        let major = self.present_major();
        for (context, owner) in self.present_contexts(window, MASK_IDLE) {
            if let Some(bytes) = self.present_event_bytes(owner, |order, sequence| {
                encode_idle(
                    order,
                    sequence,
                    major,
                    &IdleNotify {
                        event: context,
                        window,
                        serial,
                        pixmap: pixmap_xid,
                        idle_fence,
                    },
                )
            }) {
                self.queue(owner, bytes);
            }
        }
    }

    /// Signal the PixmapSynced release point when source use ends
    /// (C-X03-WIRE).
    fn present_signal_release(&mut self, work: &PresentWork) -> bool {
        if work.release_syncobj == 0 {
            return true;
        }
        let Some(record) = self.sync.syncobjs.get(&work.release_syncobj) else {
            return false;
        };
        let point = record.mock_point.max(work.release_point);
        if self
            .gpu
            .syncobj_signal(record.device_id, record.handle, point, record.mock_point)
            .is_err()
        {
            return false;
        }
        if let Some(record) = self.sync.syncobjs.get_mut(&work.release_syncobj) {
            record.mock_point = point;
        }
        true
    }

    /// Materialize and queue one immutable full-Surface GPU snapshot
    /// (C-X03-COMMIT).
    fn present_destination_region(
        &self,
        work: &PresentWork,
        source_width: u16,
        source_height: u16,
    ) -> Region {
        let Some(window) = self.windows.get(&work.window) else {
            return Region::empty();
        };
        let (window_width, window_height) = (window.width as i32, window.height as i32);
        let pixmap_bounds = Region::from_rect(RegionRect::new(
            0,
            0,
            source_width as u32,
            source_height as u32,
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
        destination
    }

    /// Materialize a visible GPU source Present as an immutable full-Surface
    /// snapshot (C-X03-COMMIT), or fall back to one CPU readback.
    fn present_commit_gpu(
        &mut self,
        work: &mut PresentWork,
        source: &PresentSource,
        destination: &Region,
    ) -> GpuCommit {
        let backing = source.gpu.as_ref().expect("gpu backed source");
        let Some((surface, surface_xid)) = self.surface_for_window(work.window) else {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            return GpuCommit::Done;
        };
        let Some(record) = self.host.surfaces.get(&surface) else {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            return GpuCommit::Done;
        };
        if !record.mapped || !record.announced || record.xid != surface_xid {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            return GpuCommit::Done;
        }
        let (width, height, format) = (record.rect.width, record.rect.height, record.format);
        let depth = self
            .windows
            .get(&surface_xid)
            .map(|window| window.depth)
            .unwrap_or(24);
        if width == 0 || height == 0 {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            return GpuCommit::Done;
        }
        let (Some(surface_origin), Some(window_origin)) = (
            self.window_root_origin(surface_xid),
            self.window_root_origin(work.window),
        ) else {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            return GpuCommit::Done;
        };
        let delta_x = window_origin.0 - surface_origin.0;
        let delta_y = window_origin.1 - surface_origin.1;

        let mut placements = Vec::new();
        let mut local_damage = Vec::new();
        for rect in destination.rects() {
            let sx = (rect.x + delta_x).max(0);
            let sy = (rect.y + delta_y).max(0);
            let right = (rect.x + delta_x + rect.width as i32).min(width as i32);
            let bottom = (rect.y + delta_y + rect.height as i32).min(height as i32);
            let w = right - sx;
            let h = bottom - sy;
            if w <= 0 || h <= 0 {
                continue;
            }
            placements.push(SnapshotPlacement {
                x: sx,
                y: sy,
                width: w as u32,
                height: h as u32,
                source_x: (sx - delta_x) - work.x_off,
                source_y: (sy - delta_y) - work.y_off,
            });
            local_damage.push(Damage {
                x: sx,
                y: sy,
                width: w as u32,
                height: h as u32,
            });
        }
        if placements.is_empty() {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            return GpuCommit::Done;
        }

        // Current full-Surface content before this Present, including mapped
        // children and software drawing (C-X03-COMMIT).
        let mut base_pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let pixel = self.window_pixel(surface_xid, x, y).unwrap_or(0);
                base_pixels.extend_from_slice(&pixel.to_le_bytes());
            }
        }

        let existing_index = self
            .wm
            .events
            .iter()
            .position(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            });
        let queued_frame = existing_index
            .is_some_and(|index| matches!(self.wm.events[index].event, V2Event::Frame(_)));
        let queued_buffer_size =
            existing_index.and_then(|index| match &self.wm.events[index].event {
                V2Event::Buffer(event) => Some((event.snapshot.width(), event.snapshot.height())),
                _ => None,
            });
        let (needs_full, damage) = {
            let Some(record) = self.host.surfaces.get(&surface) else {
                self.gpu
                    .release_snapshot_bytes(work.reserved_snapshot_bytes);
                return GpuCommit::Done;
            };
            let mut pending = record.damage.clone();
            pending.extend(local_damage.iter().copied());
            let needs_full = record.last_kind != Some(LeaseKind::Buffer)
                || record.last_size != Some((width, height))
                || queued_frame
                || queued_buffer_size.is_some_and(|size| size != (width, height));
            let damage = if needs_full {
                vec![Damage {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }]
            } else {
                canonical_damage(&pending, width, height)
            };
            (needs_full, damage)
        };

        let (token, frame_sequence, merged_damage) = if let Some(index) = existing_index {
            if self.gpu_delivered_tokens() >= self.gpu_credit_limit() {
                return GpuCommit::Deferred;
            }
            let Some((token, frame_sequence)) = self.host.next_v2_candidate_identity(surface)
            else {
                self.gpu
                    .release_snapshot_bytes(work.reserved_snapshot_bytes);
                return GpuCommit::Done;
            };
            let mut merged = match &self.wm.events[index].event {
                V2Event::Buffer(event) => event.damage.clone(),
                V2Event::Frame(frame) => frame.damage.clone(),
                _ => Vec::new(),
            };
            merged.extend(damage);
            let merged_damage = if needs_full {
                vec![Damage {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }]
            } else {
                canonical_damage(&merged, width, height)
            };
            (token, frame_sequence, merged_damage)
        } else {
            if self.wm.events.len() >= self.host.limits.max_pending_events
                || self.gpu_queued_snapshots() >= self.gpu_credit_limit()
                || self.gpu_delivered_tokens() >= self.gpu_credit_limit()
                || !self.host.can_accept_v2_buffer(surface)
            {
                return GpuCommit::Deferred;
            }
            let Some((token, frame_sequence)) = self.host.reserve_v2_buffer(surface, true) else {
                return GpuCommit::Deferred;
            };
            (token, frame_sequence, damage)
        };

        let premultiply = format == crate::host::FRAME_FORMAT_ARGB8888;
        // Every logical software change since the authoritative GPU snapshot
        // must overlay that base, so mixed GPU/software content stays
        // consistent without a mock shadow (C-X03-COMMIT).
        let overlay = {
            let Some(record) = self.host.surfaces.get(&surface) else {
                self.gpu
                    .release_snapshot_bytes(work.reserved_snapshot_bytes);
                return GpuCommit::Done;
            };
            let mut pending = record.damage.clone();
            pending.extend(record.software_damage.iter().copied());
            canonical_damage(&pending, width, height)
        };
        // The authoritative full-Surface content for the next compose is the
        // previous queued candidate's own snapshot, or the last delivered
        // GPU backing when no candidate is queued, not a stale CPU read
        // (C-X03-COMMIT).
        let base_snapshot = match existing_index.map(|index| &self.wm.events[index].event) {
            Some(V2Event::Buffer(event)) => Some(std::rc::Rc::clone(&event.snapshot)),
            _ => self
                .host
                .surfaces
                .get(&surface)
                .and_then(|record| record.last_buffer_snapshot.as_ref())
                .filter(|snapshot| snapshot.width() == width && snapshot.height() == height)
                .map(std::rc::Rc::clone),
        };
        let materialization = self.gpu.materialize_present(
            width,
            height,
            depth,
            32,
            frame_sequence,
            &base_pixels,
            &overlay,
            &placements,
            premultiply,
            backing,
            work.reserved_snapshot_bytes,
            work.scratch_bytes,
            base_snapshot.clone(),
        );
        match materialization {
            PresentMaterialization::Snapshot(snapshot, composed) => {
                let reader_pending = !snapshot.reader_finished();
                let defer_snapshot = snapshot.clone();
                work.reserved_snapshot_bytes = 0;
                work.scratch_bytes = 0;
                if let Some(composed) = composed {
                    self.present_apply_shadow(
                        work.window,
                        destination,
                        delta_x,
                        delta_y,
                        width,
                        &composed,
                    );
                }
                let (xid, window_generation, window_owner_ref) = self
                    .host
                    .surfaces
                    .get(&surface)
                    .map(|record| {
                        (
                            record.xid,
                            record.window_generation,
                            record.window_owner_ref,
                        )
                    })
                    .unwrap_or((surface_xid, 0, 0));
                let event = V2Event::Buffer(BufferEvent {
                    instance_generation: self.wm.instance_generation,
                    surface: surface.0,
                    xid,
                    window_generation,
                    window_owner_ref,
                    frame_sequence,
                    token,
                    snapshot,
                    damage: merged_damage,
                    present_id: work.present_id,
                    present_serial: work.serial,
                });
                if let Some(index) = existing_index {
                    let Some(old) = self.wm.events.remove(index) else {
                        return GpuCommit::Done;
                    };
                    match &old.event {
                        V2Event::Frame(frame) => {
                            let _ = self.host.switch_v2_candidate_storage(
                                surface,
                                LeaseKind::Frame,
                                frame.pixel_bytes(),
                                LeaseKind::Buffer,
                            );
                        }
                        V2Event::Buffer(old_event) => {
                            self.retain_unsettled_snapshot(&old_event.snapshot);
                        }
                        _ => {}
                    }
                    self.wm
                        .events
                        .insert(index, crate::wm::QueuedV2Event { event, ..old });
                } else if !self.push_v2_event(event) {
                    self.host.release_v2_buffer(surface);
                    return GpuCommit::BadMatch;
                }
                if let Some(record) = self.host.surfaces.get_mut(&surface) {
                    record.damage.clear();
                    record.software_damage.clear();
                    record.last_buffer_snapshot = Some(std::rc::Rc::clone(&defer_snapshot));
                    record.frame_base_failed = false;
                    record.frame = None;
                }
                self.clear_frame_base(surface);
                self.damage_drawable(work.window, destination, None);
                self.stale_fallbacks_for_surface(surface);
                if reader_pending {
                    GpuCommit::ReaderPending(defer_snapshot)
                } else {
                    GpuCommit::Done
                }
            }
            PresentMaterialization::ReadbackPending {
                cpu_only,
                unproven,
                release_reservation,
            } => {
                if !release_reservation {
                    // The allocation ledger already owns the committed
                    // snapshot charge (C-X03-BUDGET).
                    work.reserved_snapshot_bytes = 0;
                    work.scratch_bytes = 0;
                }
                if let Some(snapshot) = &unproven {
                    let now = self.display_now_ns();
                    self.gpu
                        .retain_unsettled_snapshot(std::rc::Rc::clone(snapshot), now);
                }
                if existing_index.is_none() {
                    self.host.release_v2_buffer(surface);
                }
                let now = self.display_now_ns();
                let job = if cpu_only {
                    self.gpu.initiate_source_cpu_readback(backing, now, true)
                } else {
                    self.gpu.initiate_source_readback(backing, now, true)
                };
                work.source_readback = Some(PresentSourceReadback { job, unproven });
                GpuCommit::Deferred
            }
            PresentMaterialization::BaseReadUnavailable {
                release_reservation,
            } => {
                if release_reservation {
                    self.gpu
                        .release_snapshot_bytes(work.reserved_snapshot_bytes);
                }
                work.reserved_snapshot_bytes = 0;
                work.scratch_bytes = 0;
                if existing_index.is_none() {
                    self.host.release_v2_buffer(surface);
                }
                let Some(snapshot) = base_snapshot else {
                    self.send_present_error(work, ERROR_MATCH, source.xid);
                    self.present_release(source);
                    return GpuCommit::Done;
                };
                let Some((mapped, announced, rect_width, rect_height, window_generation)) =
                    self.host.surfaces.get(&surface).map(|record| {
                        (
                            record.mapped,
                            record.announced,
                            record.rect.width,
                            record.rect.height,
                            record.window_generation,
                        )
                    })
                else {
                    self.send_present_error(work, ERROR_MATCH, source.xid);
                    self.present_release(source);
                    return GpuCommit::Done;
                };
                if !mapped || !announced || rect_width != width || rect_height != height {
                    self.send_present_error(work, ERROR_MATCH, source.xid);
                    self.present_release(source);
                    return GpuCommit::Done;
                }
                let frame_bytes = (width as usize)
                    .checked_mul(height as usize)
                    .and_then(|count| count.checked_mul(4));
                let required = base_fallback_software_bytes(
                    width,
                    height,
                    snapshot.strides[0],
                    u32::from(source.width),
                    u32::from(source.height),
                    source
                        .gpu
                        .as_ref()
                        .map_or(u32::from(source.width).saturating_mul(4), |backing| {
                            backing.strides[0]
                        }),
                );
                if base_fallback_reservation_impossible(
                    required,
                    frame_bytes.unwrap_or(usize::MAX),
                    self.host.limits.max_pixmap_bytes,
                    self.host.limits.max_frame_bytes,
                ) {
                    return GpuCommit::BadAlloc;
                }
                if let Some(record) = self.host.surfaces.get_mut(&surface) {
                    record.present_base_fallback = true;
                }
                work.base_fallback = Some(PresentBaseFallback {
                    surface,
                    window_generation,
                    width,
                    height,
                    base_buffer_id: snapshot.buffer_id(),
                    snapshot,
                    registered_ns: self.display_now_ns(),
                    base_job: None,
                    base_bytes: None,
                    source_job: None,
                    source_pixels: None,
                    software_reserved_bytes: 0,
                    software_reservation: 0,
                });
                self.refresh_poll_timer();
                GpuCommit::Deferred
            }
            PresentMaterialization::BadAlloc => {
                if existing_index.is_none() {
                    self.host.release_v2_buffer(surface);
                }
                GpuCommit::BadAlloc
            }
            PresentMaterialization::BadValue => {
                if existing_index.is_none() {
                    self.host.release_v2_buffer(surface);
                }
                GpuCommit::BadValue
            }
            PresentMaterialization::BadMatch => {
                if existing_index.is_none() {
                    self.host.release_v2_buffer(surface);
                }
                GpuCommit::BadMatch
            }
        }
    }

    fn release_present_base_fallback(&mut self, fallback: PresentBaseFallback, cancel_jobs: bool) {
        if cancel_jobs {
            if let Some(job) = fallback.base_job {
                self.gpu.cancel_source_readback(job);
            }
            if let Some(job) = fallback.source_job {
                self.gpu.cancel_source_readback(job);
            }
            // The reservation stays charged until every retired worker/PBO
            // that still reads the base or source has actually settled
            // (C-X03-BUDGET).
            if fallback.software_reserved_bytes > 0 {
                if fallback.software_reservation != 0 {
                    self.pending_software_refunds.push((
                        fallback.software_reservation,
                        fallback.software_reserved_bytes,
                    ));
                    self.release_settled_software_refunds();
                } else {
                    self.retained_bytes_used = self
                        .retained_bytes_used
                        .saturating_sub(fallback.software_reserved_bytes);
                }
            }
        } else if fallback.software_reserved_bytes > 0 {
            // The successful path has no in-flight reader left, so it refunds
            // exactly once here (C-X03-BUDGET).
            self.retained_bytes_used = self
                .retained_bytes_used
                .saturating_sub(fallback.software_reserved_bytes);
        }
        if let Some(record) = self.host.surfaces.get_mut(&fallback.surface) {
            if record.window_generation == fallback.window_generation
                && record.rect.width == fallback.width
                && record.rect.height == fallback.height
            {
                record.present_base_fallback = false;
            }
        }
    }

    /// Refund software reservations whose retired readback holds have drained.
    pub(crate) fn release_settled_software_refunds(&mut self) {
        if self.pending_software_refunds.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_software_refunds);
        let mut remaining = Vec::with_capacity(pending.len());
        for (reservation, bytes) in pending {
            if self.gpu.software_reservation_pending(reservation) {
                remaining.push((reservation, bytes));
            } else {
                self.retained_bytes_used = self.retained_bytes_used.saturating_sub(bytes);
            }
        }
        self.pending_software_refunds = remaining;
    }

    fn allocate_software_reservation(&mut self) -> u64 {
        let id = self.next_software_reservation.max(1);
        self.next_software_reservation = id.saturating_add(1);
        id
    }

    fn present_base_placements(
        &self,
        work: &PresentWork,
        source: &PresentSource,
        width: u32,
        height: u32,
    ) -> Option<(Region, i32, i32, Vec<SnapshotPlacement>, Vec<Damage>)> {
        let (_, surface_xid) = self.surface_for_window(work.window)?;
        let surface_origin = self.window_root_origin(surface_xid)?;
        let window_origin = self.window_root_origin(work.window)?;
        let delta_x = window_origin.0 - surface_origin.0;
        let delta_y = window_origin.1 - surface_origin.1;
        let destination = self.present_destination_region(work, source.width, source.height);
        let mut placements = Vec::new();
        let mut local_damage = Vec::new();
        for rect in destination.rects() {
            let sx = (rect.x + delta_x).max(0);
            let sy = (rect.y + delta_y).max(0);
            let right = (rect.x + delta_x + rect.width as i32).min(width as i32);
            let bottom = (rect.y + delta_y + rect.height as i32).min(height as i32);
            let w = right - sx;
            let h = bottom - sy;
            if w <= 0 || h <= 0 {
                continue;
            }
            placements.push(SnapshotPlacement {
                x: sx,
                y: sy,
                width: w as u32,
                height: h as u32,
                source_x: (sx - delta_x) - work.x_off,
                source_y: (sy - delta_y) - work.y_off,
            });
            local_damage.push(Damage {
                x: sx,
                y: sy,
                width: w as u32,
                height: h as u32,
            });
        }
        if placements.is_empty() {
            return None;
        }
        Some((destination, delta_x, delta_y, placements, local_damage))
    }

    fn present_commit_base_fallback(
        &mut self,
        work: &mut PresentWork,
        ust: u64,
        msc: u64,
    ) -> PresentCommitOutcome {
        let Some(source) = work.source.clone() else {
            if let Some(fallback) = work.base_fallback.take() {
                self.release_present_base_fallback(fallback, true);
            }
            return PresentCommitOutcome::Done;
        };
        let skip_copy = self.display.enabled && !self.has_active_display_output();
        if skip_copy {
            let mut pending_source_job = None;
            let mut source_unproven = false;
            if let Some(fallback) = work.base_fallback.take() {
                let mut fallback = fallback;
                if let Some(job) = fallback.source_job {
                    if self.gpu.cancel_queued_source_readback(job) {
                        // A reader still waiting for a slot never started:
                        // normal Skip settlement applies with no proof left.
                        fallback.source_job = None;
                    } else {
                        let settled = match self.gpu.poll_source_readback(job) {
                            crate::gpu::SourceReadbackState::Ready(_) => true,
                            crate::gpu::SourceReadbackState::TimedOut => {
                                self.gpu.source_readback_reader_settled(job)
                            }
                            crate::gpu::SourceReadbackState::Initiated => false,
                            crate::gpu::SourceReadbackState::SubmittedUnproven => {
                                source_unproven = true;
                                false
                            }
                        };
                        if !settled {
                            // Keep the submitted source reader and the source
                            // identity until its real completion proof arrives.
                            pending_source_job = Some(job);
                            fallback.source_job = None;
                        }
                    }
                }
                self.release_present_base_fallback(fallback, true);
            }
            self.release_present_reservation(work);
            if let Some(job) = pending_source_job {
                if source_unproven {
                    // A submitted readback without a completion fence is a
                    // failed Present: emit no Complete and keep the source
                    // identity until the device proof arrives.
                    self.send_present_error(work, ERROR_MATCH, source.xid);
                    self.defer_source_end(
                        work,
                        &source,
                        None,
                        Some(job),
                        work.kind == PresentKind::PixmapSynced,
                        false,
                        COMPLETE_MODE_SKIP,
                        ust,
                        msc,
                        false,
                        work.kind == PresentKind::Pixmap,
                    );
                    return PresentCommitOutcome::Done;
                }
                self.present_complete(
                    work.window,
                    work.serial,
                    COMPLETE_KIND_PIXMAP,
                    COMPLETE_MODE_SKIP,
                    ust,
                    msc,
                );
                for (window, identity, serial) in &work.notifies {
                    if self.present_window_alive(*window, *identity) {
                        self.present_complete(
                            *window,
                            *serial,
                            COMPLETE_KIND_PIXMAP,
                            COMPLETE_MODE_SKIP,
                            ust,
                            msc,
                        );
                    }
                }
                self.defer_source_end(
                    work,
                    &source,
                    None,
                    Some(job),
                    work.kind == PresentKind::PixmapSynced,
                    false,
                    COMPLETE_MODE_SKIP,
                    ust,
                    msc,
                    true,
                    false,
                );
                return PresentCommitOutcome::Done;
            }
            if work.kind == PresentKind::Pixmap {
                self.present_idle(work, source.xid);
            } else if !self.present_signal_release(work) {
                self.defer_source_end(
                    work,
                    &source,
                    None,
                    None,
                    true,
                    true,
                    COMPLETE_MODE_SKIP,
                    ust,
                    msc,
                    true,
                    false,
                );
                return PresentCommitOutcome::Done;
            }
            self.present_complete(
                work.window,
                work.serial,
                COMPLETE_KIND_PIXMAP,
                COMPLETE_MODE_SKIP,
                ust,
                msc,
            );
            for (window, identity, serial) in &work.notifies {
                if self.present_window_alive(*window, *identity) {
                    self.present_complete(
                        *window,
                        *serial,
                        COMPLETE_KIND_PIXMAP,
                        COMPLETE_MODE_SKIP,
                        ust,
                        msc,
                    );
                }
            }
            self.present_release(&source);
            return PresentCommitOutcome::Done;
        }
        match self.poll_present_base_fallback(work, &source) {
            BaseFallbackOutcome::Deferred => PresentCommitOutcome::Deferred,
            BaseFallbackOutcome::Failed => {
                self.send_present_error(work, ERROR_MATCH, source.xid);
                self.present_release(&source);
                PresentCommitOutcome::Done
            }
            BaseFallbackOutcome::BadAlloc => {
                self.send_present_error(work, ERROR_ALLOC, 0);
                self.present_release(&source);
                PresentCommitOutcome::Done
            }
            BaseFallbackOutcome::Committed => {
                if work.kind == PresentKind::Pixmap {
                    self.present_idle(work, source.xid);
                } else if !self.present_signal_release(work) {
                    self.defer_source_end(
                        work,
                        &source,
                        None,
                        None,
                        true,
                        true,
                        COMPLETE_MODE_COPY,
                        ust,
                        msc,
                        true,
                        false,
                    );
                    return PresentCommitOutcome::Done;
                }
                self.present_complete(
                    work.window,
                    work.serial,
                    COMPLETE_KIND_PIXMAP,
                    COMPLETE_MODE_COPY,
                    ust,
                    msc,
                );
                for (window, identity, serial) in &work.notifies {
                    if self.present_window_alive(*window, *identity) {
                        self.present_complete(
                            *window,
                            *serial,
                            COMPLETE_KIND_PIXMAP,
                            COMPLETE_MODE_COPY,
                            ust,
                            msc,
                        );
                    }
                }
                self.present_release(&source);
                PresentCommitOutcome::Done
            }
        }
    }

    /// Whether the software bytes and the frame-pool slot for one base
    /// fallback can be reserved before its readbacks start (C-X03-BUDGET).
    fn base_fallback_capacity_available(
        &self,
        fallback: &PresentBaseFallback,
        required_software: usize,
    ) -> bool {
        let max_software = self.host.limits.max_pixmap_bytes;
        if max_software > 0
            && self.retained_bytes_used.saturating_add(required_software) > max_software
        {
            return false;
        }
        let surface = fallback.surface;
        if self.gpu_delivered_tokens() >= self.gpu_credit_limit() {
            return false;
        }
        let existing_index = self
            .wm
            .events
            .iter()
            .position(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            });
        match existing_index {
            Some(index) => {
                let (old_kind, old_frame_bytes) = match &self.wm.events[index].event {
                    V2Event::Frame(frame) => (LeaseKind::Frame, frame.pixel_bytes()),
                    V2Event::Buffer(_) => (LeaseKind::Buffer, 0),
                    _ => return false,
                };
                self.host.can_replace_v2_candidate_with_bytes(
                    surface,
                    old_kind,
                    old_frame_bytes,
                    LeaseKind::Frame,
                )
            }
            None => {
                self.wm.events.len() < self.host.limits.max_pending_events
                    && self.gpu_queued_snapshots() < self.gpu_credit_limit()
                    && self.host.can_accept_v2_frame(surface)
            }
        }
    }

    fn poll_present_base_fallback(
        &mut self,
        work: &mut PresentWork,
        source: &PresentSource,
    ) -> BaseFallbackOutcome {
        let Some(mut fallback) = work.base_fallback.take() else {
            return BaseFallbackOutcome::Deferred;
        };
        let now = self.display_now_ns();
        if now.saturating_sub(fallback.registered_ns) >= crate::sync::WAIT_DEADLINE_NS {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        }
        let identity_ok =
            self.surface_for_window(work.window)
                .is_some_and(|(surface, surface_xid)| {
                    if surface != fallback.surface {
                        return false;
                    }
                    self.host.surfaces.get(&surface).is_some_and(|record| {
                        record.xid == surface_xid
                            && record.mapped
                            && record.announced
                            && record.window_generation == fallback.window_generation
                            && record.rect.width == fallback.width
                            && record.rect.height == fallback.height
                            && record.present_base_fallback
                            && self.frame_base_snapshot(surface).is_some_and(|snapshot| {
                                snapshot.buffer_id() == fallback.base_buffer_id
                            })
                    })
                });
        if !identity_ok {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        }
        if fallback.base_bytes.is_none() {
            if fallback.base_job.is_none() {
                if fallback.snapshot.fence_unproven {
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::Failed;
                }
                if !fallback.snapshot.acquire_ready() {
                    work.base_fallback = Some(fallback);
                    return BaseFallbackOutcome::Deferred;
                }
                let frame_bytes = (fallback.width as usize)
                    .checked_mul(fallback.height as usize)
                    .and_then(|count| count.checked_mul(4));
                let required = base_fallback_software_bytes(
                    fallback.width,
                    fallback.height,
                    fallback.snapshot.strides[0],
                    u32::from(source.width),
                    u32::from(source.height),
                    source
                        .gpu
                        .as_ref()
                        .map_or(u32::from(source.width).saturating_mul(4), |backing| {
                            backing.strides[0]
                        }),
                );
                if base_fallback_reservation_impossible(
                    required,
                    frame_bytes.unwrap_or(usize::MAX),
                    self.host.limits.max_pixmap_bytes,
                    self.host.limits.max_frame_bytes,
                ) {
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::BadAlloc;
                }
                let required = required.expect("checked reservation");
                if fallback.software_reserved_bytes == 0 {
                    if !self.base_fallback_capacity_available(&fallback, required) {
                        work.base_fallback = Some(fallback);
                        return BaseFallbackOutcome::Deferred;
                    }
                    self.retained_bytes_used = self.retained_bytes_used.saturating_add(required);
                    fallback.software_reserved_bytes = required;
                    fallback.software_reservation = self.allocate_software_reservation();
                }
                let job = self.gpu.initiate_snapshot_readback(&fallback.snapshot, now);
                if fallback.software_reservation != 0 {
                    self.gpu
                        .attach_software_reservation(job, fallback.software_reservation);
                }
                fallback.base_job = Some(job);
                self.refresh_poll_timer();
            }
            let job = fallback.base_job.expect("base readback job");
            match self.gpu.poll_source_readback(job) {
                crate::gpu::SourceReadbackState::Initiated => {
                    work.base_fallback = Some(fallback);
                    return BaseFallbackOutcome::Deferred;
                }
                crate::gpu::SourceReadbackState::SubmittedUnproven => {
                    // Completion cannot be proven; retire the readback into
                    // permanent isolation and fail this one bounded recovery.
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::Failed;
                }
                crate::gpu::SourceReadbackState::TimedOut
                | crate::gpu::SourceReadbackState::Ready(None) => {
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::Failed;
                }
                crate::gpu::SourceReadbackState::Ready(Some(pixels)) => {
                    self.gpu.cancel_source_readback(job);
                    fallback.base_job = None;
                    if pixels.len()
                        != (fallback.width as usize).saturating_mul(fallback.height as usize)
                    {
                        self.release_present_base_fallback(fallback, true);
                        return BaseFallbackOutcome::Failed;
                    }
                    let mut bytes = Vec::with_capacity(pixels.len() * 4);
                    for pixel in pixels {
                        bytes.extend_from_slice(&pixel.to_le_bytes());
                    }
                    fallback.base_bytes = Some(bytes);
                }
            }
        }
        if fallback.source_pixels.is_none() {
            if fallback.source_job.is_none() {
                let Some(backing) = source.gpu.as_ref() else {
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::Failed;
                };
                let job = self.gpu.initiate_source_readback(backing, now, true);
                if fallback.software_reservation != 0 {
                    self.gpu
                        .attach_software_reservation(job, fallback.software_reservation);
                }
                fallback.source_job = Some(job);
                self.refresh_poll_timer();
            }
            let job = fallback.source_job.expect("source readback job");
            match self.gpu.poll_source_readback(job) {
                crate::gpu::SourceReadbackState::Initiated => {
                    work.base_fallback = Some(fallback);
                    return BaseFallbackOutcome::Deferred;
                }
                crate::gpu::SourceReadbackState::SubmittedUnproven => {
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::Failed;
                }
                crate::gpu::SourceReadbackState::TimedOut
                | crate::gpu::SourceReadbackState::Ready(None) => {
                    self.release_present_base_fallback(fallback, true);
                    return BaseFallbackOutcome::Failed;
                }
                crate::gpu::SourceReadbackState::Ready(Some(pixels)) => {
                    self.gpu.cancel_source_readback(job);
                    fallback.source_job = None;
                    if pixels.len()
                        != (source.width as usize).saturating_mul(source.height as usize)
                    {
                        self.release_present_base_fallback(fallback, true);
                        return BaseFallbackOutcome::Failed;
                    }
                    fallback.source_pixels = Some(pixels);
                }
            }
        }
        if !self.wm.backlog.is_empty() || !self.wm.policy_backlog.is_empty() {
            work.base_fallback = Some(fallback);
            return BaseFallbackOutcome::Deferred;
        }
        let Some((destination, delta_x, delta_y, placements, local_damage)) =
            self.present_base_placements(work, source, fallback.width, fallback.height)
        else {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        };
        let Some((surface, surface_xid)) = self.surface_for_window(work.window) else {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        };
        let Some((
            xid,
            window_generation,
            window_owner_ref,
            width,
            height,
            format,
            record_damage,
            software_damage,
            last_kind,
            last_size,
        )) = self.host.surfaces.get(&surface).map(|record| {
            (
                record.xid,
                record.window_generation,
                record.window_owner_ref,
                record.rect.width,
                record.rect.height,
                record.format,
                record.damage.clone(),
                record.software_damage.clone(),
                record.last_kind,
                record.last_size,
            )
        })
        else {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        };
        if xid != surface_xid
            || width != fallback.width
            || height != fallback.height
            || window_generation != fallback.window_generation
        {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        }
        let existing_index = self
            .wm
            .events
            .iter()
            .position(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            });
        let existing_candidate = existing_index.map(|index| match &self.wm.events[index].event {
            V2Event::Frame(frame) => (
                LeaseKind::Frame,
                frame.pixel_bytes(),
                frame.damage.clone(),
                Some((frame.width, frame.height)),
            ),
            V2Event::Buffer(event) => (
                LeaseKind::Buffer,
                0,
                event.damage.clone(),
                Some((event.snapshot.width(), event.snapshot.height())),
            ),
            _ => unreachable!(),
        });
        let queued_buffer_size =
            existing_index.and_then(|index| match &self.wm.events[index].event {
                V2Event::Buffer(event) => Some((event.snapshot.width(), event.snapshot.height())),
                _ => None,
            });
        let needs_full = last_kind == Some(LeaseKind::Buffer)
            || last_size.is_some_and(|size| size != (width, height))
            || queued_buffer_size.is_some_and(|size| size != (width, height));
        let mut pending_damage = record_damage.clone();
        pending_damage.extend(local_damage.iter().copied());
        let damage = if needs_full {
            vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }]
        } else {
            canonical_damage(&pending_damage, width, height)
        };
        if let Some((old_kind, old_frame_bytes, _, _)) = &existing_candidate {
            if self.gpu_delivered_tokens() >= self.gpu_credit_limit()
                || !self.host.can_replace_v2_candidate_with_bytes(
                    surface,
                    *old_kind,
                    *old_frame_bytes,
                    LeaseKind::Frame,
                )
            {
                work.base_fallback = Some(fallback);
                return BaseFallbackOutcome::Deferred;
            }
        } else if self.wm.events.len() >= self.host.limits.max_pending_events
            || self.gpu_queued_snapshots() >= self.gpu_credit_limit()
            || self.gpu_delivered_tokens() >= self.gpu_credit_limit()
            || !self.host.can_accept_v2_frame(surface)
        {
            work.base_fallback = Some(fallback);
            return BaseFallbackOutcome::Deferred;
        }
        let base_bytes = fallback.base_bytes.as_deref().expect("base bytes");
        let source_pixels = fallback.source_pixels.as_deref().expect("source pixels");
        let mut base_pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let pixel = self.window_pixel(surface_xid, x, y).unwrap_or(0);
                base_pixels.extend_from_slice(&pixel.to_le_bytes());
            }
        }
        let mut overlay_damage = record_damage.clone();
        overlay_damage.extend(software_damage.iter().copied());
        let overlay = canonical_damage(&overlay_damage, width, height);
        let Some(mut composed) = crate::gpu::GpuBroker::compose_pixels(
            width,
            height,
            base_bytes,
            &base_pixels,
            &overlay,
            source_pixels,
            u32::from(source.width),
            u32::from(source.height),
            &placements,
        ) else {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        };
        if format == crate::host::FRAME_FORMAT_ARGB8888 {
            crate::embed::premultiply_export(&mut composed);
        }
        if composed.len() != (width as usize) * (height as usize) * 4 {
            self.release_present_base_fallback(fallback, true);
            return BaseFallbackOutcome::Failed;
        }
        overlay_damage.extend(local_damage.iter().copied());
        coalesce_damage(&mut overlay_damage, width, height);
        self.present_apply_shadow(
            work.window,
            &destination,
            delta_x,
            delta_y,
            width,
            &composed,
        );
        self.damage_drawable(work.window, &destination, None);
        let pixel_bytes = composed.len();
        let frame_pixels = std::sync::Arc::new(composed);
        if let Some((old_kind, _, old_damage, old_size)) = existing_candidate {
            let Some((token, frame_sequence)) = self.host.next_v2_candidate_identity(surface)
            else {
                self.release_present_base_fallback(fallback, true);
                return BaseFallbackOutcome::Failed;
            };
            let mut merged = if old_kind == LeaseKind::Buffer
                || old_size.is_some_and(|size| size != (width, height))
            {
                vec![Damage {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }]
            } else {
                let mut merged = old_damage;
                merged.extend(damage.clone());
                merged
            };
            coalesce_damage(&mut merged, width, height);
            let Some(index) = existing_index else {
                self.release_present_base_fallback(fallback, true);
                return BaseFallbackOutcome::Failed;
            };
            let Some(old) = self.wm.events.remove(index) else {
                self.release_present_base_fallback(fallback, true);
                return BaseFallbackOutcome::Failed;
            };
            if let V2Event::Buffer(event) = &old.event {
                self.retain_unsettled_snapshot(&event.snapshot);
            }
            let old_frame_bytes = match &old.event {
                V2Event::Frame(frame) => frame.pixel_bytes(),
                _ => 0,
            };
            if !self.host.switch_v2_candidate_storage(
                surface,
                old_kind,
                old_frame_bytes,
                LeaseKind::Frame,
            ) {
                self.wm.events.insert(index, old);
                self.release_present_base_fallback(fallback, true);
                return BaseFallbackOutcome::Failed;
            }
            let event = V2Event::Frame(crate::wm::SoftwareFrame {
                instance_generation: self.wm.instance_generation,
                surface: surface.0,
                xid,
                window_generation,
                window_owner_ref,
                frame_sequence,
                format,
                width,
                height,
                stride: width * 4,
                byte_len: pixel_bytes as u64,
                token,
                pixels: std::sync::Arc::clone(&frame_pixels),
                damage: merged,
            });
            self.wm
                .events
                .insert(index, crate::wm::QueuedV2Event { event, ..old });
        } else {
            let queue_room = self.wm.events.len() < self.host.limits.max_pending_events;
            let Some((token, frame_sequence, bytes)) =
                self.host.reserve_v2_frame(surface, queue_room)
            else {
                work.base_fallback = Some(fallback);
                return BaseFallbackOutcome::Deferred;
            };
            let event = V2Event::Frame(crate::wm::SoftwareFrame {
                instance_generation: self.wm.instance_generation,
                surface: surface.0,
                xid,
                window_generation,
                window_owner_ref,
                frame_sequence,
                format,
                width,
                height,
                stride: width * 4,
                byte_len: pixel_bytes as u64,
                token,
                pixels: std::sync::Arc::clone(&frame_pixels),
                damage,
            });
            if !self.push_v2_event(event) {
                self.host.release_v2_frame(surface, bytes);
                if let Some(record) = self.host.surfaces.get_mut(&surface) {
                    record.damage = record_damage;
                }
                work.base_fallback = Some(fallback);
                return BaseFallbackOutcome::Deferred;
            }
        }
        let base_snapshot = Rc::clone(&fallback.snapshot);
        self.release_present_base_fallback(fallback, false);
        if let Some(record) = self.host.surfaces.get_mut(&surface) {
            record.damage.clear();
            record.software_damage = overlay_damage;
            record.frame = Some(crate::host::FrameCache {
                width,
                height,
                pixels: std::sync::Arc::clone(&frame_pixels),
                surface,
                window_generation,
                base_buffer_id: Some(base_snapshot.buffer_id()),
            });
            record.last_buffer_snapshot = Some(base_snapshot);
            record.pending_frame_base = None;
            record.frame_base_failed = false;
            record.present_base_fallback = false;
        }
        self.stale_fallbacks_for_surface(surface);
        BaseFallbackOutcome::Committed
    }

    /// Mirror the mock backend's composed snapshot into the X backing of the
    /// Present target so later software drawing and snapshots see the pixels
    /// the host received, without a real-device readback.
    fn present_apply_shadow(
        &mut self,
        window_id: u32,
        destination: &Region,
        delta_x: i32,
        delta_y: i32,
        surface_width: u32,
        composed: &[u8],
    ) {
        let Some(window) = self.windows.get_mut(&window_id) else {
            return;
        };
        let window_width = window.width as i32;
        for rect in destination.rects() {
            for y in rect.y..rect.y + rect.height as i32 {
                for x in rect.x..rect.x + rect.width as i32 {
                    let sx = x + delta_x;
                    let sy = y + delta_y;
                    if sx < 0 || sy < 0 || sx >= surface_width as i32 {
                        continue;
                    }
                    let offset = ((sy as usize) * (surface_width as usize) + sx as usize) * 4;
                    let Some(bytes) = composed.get(offset..offset + 4) else {
                        continue;
                    };
                    let value = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    let index = y as usize * window_width as usize + x as usize;
                    if let Some(slot) = window.pixels.get_mut(index) {
                        *slot = value;
                    }
                }
            }
        }
    }

    fn send_present_error(&mut self, work: &PresentWork, code: u8, bad_value: u32) {
        if self.clients.contains_key(&work.owner) {
            self.send_error(
                work.owner,
                code,
                work.sequence,
                bad_value,
                work.opcode,
                work.minor,
            );
        }
    }

    /// Cancel every queued Present operation and return its snapshot
    /// reservation (instance stop/fatal).
    pub(crate) fn present_cancel_all(&mut self) {
        let work_list = std::mem::take(&mut self.present_work);
        let mut kept_ends = Vec::new();
        for mut work in work_list {
            self.gpu
                .release_snapshot_bytes(work.reserved_snapshot_bytes);
            if let Some(fallback) = work.base_fallback.take() {
                self.release_present_base_fallback(fallback, true);
            }
            let mut unproven = None;
            let mut unproven_reader = None;
            if let Some(pending) = work.source_readback.take() {
                if self.gpu.source_readback_unproven(pending.job) {
                    unproven_reader = Some(pending.job);
                } else {
                    self.gpu.cancel_source_readback(pending.job);
                }
                if let Some(snapshot) = pending.unproven {
                    let now = self.display_now_ns();
                    self.gpu
                        .retain_unsettled_snapshot(Rc::clone(&snapshot), now);
                    unproven = Some(snapshot);
                }
            }
            if let Some(source) = work.source.as_ref() {
                if unproven.is_some() || unproven_reader.is_some() {
                    kept_ends.push(DeferredSourceEnd {
                        kind: work.kind,
                        window: work.window,
                        serial: work.serial,
                        pixmap_xid: source.xid,
                        idle_fence: 0,
                        release_syncobj: 0,
                        release_point: 0,
                        source_key: source.key,
                        snapshot: unproven,
                        readback_job: unproven_reader,
                        hold_complete: false,
                        complete_mode: COMPLETE_MODE_COPY,
                        complete_ust: 0,
                        complete_msc: 0,
                        complete_notifies: Vec::new(),
                        emit_complete: false,
                        silent: true,
                    });
                } else {
                    self.present_release_key(source.key);
                }
            }
        }
        for end in std::mem::take(&mut self.deferred_source_ends) {
            let reader_done = end
                .snapshot
                .as_ref()
                .is_none_or(|snapshot| snapshot.reader_finished())
                && end
                    .readback_job
                    .is_none_or(|job| self.gpu.source_readback_reader_settled(job));
            if reader_done {
                if let Some(job) = end.readback_job {
                    self.gpu.cancel_source_readback(job);
                }
                self.present_release_key(end.source_key);
            } else {
                kept_ends.push(end);
            }
        }
        self.deferred_source_ends = kept_ends;
    }

    /// Acquire descriptors the broker's own source readers still wait on.
    pub(crate) fn pending_source_end_fds(&self) -> Vec<std::os::fd::RawFd> {
        self.deferred_source_ends
            .iter()
            .filter_map(|end| {
                end.snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.acquire_fd_raw())
            })
            .collect()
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

    /// Copy source pixels into the target's visible interior and return the
    /// written region in window coordinates (C-108).
    fn present_copy_pixels<F>(
        &mut self,
        work: &PresentWork,
        source_width: u16,
        source_height: u16,
        get_pixel: F,
    ) -> Region
    where
        F: Fn(usize) -> Option<u32>,
    {
        let Some(window) = self.windows.get(&work.window) else {
            return Region::empty();
        };
        let window_width = window.width as i32;
        let destination = self.present_destination_region(work, source_width, source_height);
        if destination.is_empty() {
            return destination;
        }
        let Some(window) = self.windows.get_mut(&work.window) else {
            return Region::empty();
        };
        for rect in destination.rects() {
            for y in rect.y..rect.y + rect.height as i32 {
                for x in rect.x..rect.x + rect.width as i32 {
                    let source_x = x - work.x_off;
                    let source_y = y - work.y_off;
                    if source_x < 0
                        || source_y < 0
                        || source_x >= source_width as i32
                        || source_y >= source_height as i32
                    {
                        continue;
                    }
                    let source_index =
                        source_y as usize * source_width as usize + source_x as usize;
                    let Some(value) = get_pixel(source_index) else {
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
        let work_list = std::mem::take(&mut self.present_work);
        let mut kept = Vec::with_capacity(work_list.len());
        for mut work in work_list {
            if work.window == window {
                self.present_cancel_work(&mut work);
            } else {
                kept.push(work);
            }
        }
        self.present_work = kept;
    }

    pub(crate) fn present_client_gone(&mut self, id: ClientId) {
        self.present_contexts
            .retain(|_, context| context.owner != id);
        let work_list = std::mem::take(&mut self.present_work);
        let mut kept = Vec::with_capacity(work_list.len());
        for mut work in work_list {
            if work.owner == id {
                self.present_cancel_work(&mut work);
            } else {
                kept.push(work);
            }
        }
        self.present_work = kept;
    }

    fn present_release_key(&mut self, key: u64) {
        let mut remove = false;
        let mut refunded = false;
        if let Some(entry) = self.present_retained.get_mut(&key) {
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs == 0 {
                remove = true;
                if entry.freed {
                    self.retained_bytes_used = self.retained_bytes_used.saturating_sub(entry.bytes);
                    refunded = true;
                }
            }
        }
        if remove {
            self.present_retained.remove(&key);
        }
        if refunded {
            self.wake_base_fallbacks();
        }
    }

    pub(crate) fn present_fence_destroyed(&mut self, fence: u32) {
        let work_list = std::mem::take(&mut self.present_work);
        let mut kept = Vec::with_capacity(work_list.len());
        for mut work in work_list {
            if work.wait_fence == fence {
                self.present_cancel_work(&mut work);
                continue;
            }
            if work.idle_fence == fence {
                work.idle_fence = 0;
            }
            kept.push(work);
        }
        self.present_work = kept;
        for end in &mut self.deferred_source_ends {
            if end.idle_fence == fence {
                end.idle_fence = 0;
            }
        }
    }

    pub(crate) fn present_syncobj_destroyed(&mut self, syncobj: u32) {
        let work_list = std::mem::take(&mut self.present_work);
        let mut kept = Vec::with_capacity(work_list.len());
        for mut work in work_list {
            if work.acquire_syncobj == syncobj && syncobj != 0 {
                self.present_cancel_work(&mut work);
                continue;
            }
            if work.release_syncobj == syncobj {
                work.release_syncobj = 0;
            }
            kept.push(work);
        }
        self.present_work = kept;
        if syncobj != 0 {
            for end in &mut self.deferred_source_ends {
                if end.release_syncobj == syncobj {
                    end.release_syncobj = 0;
                }
            }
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

    /// Classify the next complete request of `id` when it is a GPU-backed
    /// Present that competes for GPU work credit (C-X03-COMMIT).
    pub(crate) fn pending_gpu_present(&self, id: ClientId) -> Option<PendingGpuPresent> {
        if self.abi_major != 2 || !self.gpu.enabled {
            return None;
        }
        let client = self.clients.get(&id)?;
        if client.state != crate::server::ClientState::Active {
            return None;
        }
        let order = client.order?;
        let present_major = self
            .registry
            .find_name(b"Present")
            .map(|extension| extension.major_opcode)?;
        // A SYNC-parked connection keeps its complete requests in the parked
        // queue; replay must pass the same GPU credit gate as a freshly
        // decoded frame (C-X03-COMMIT).
        let (minor, frame) =
            if let Some(parked) = self.sync.parked.get(&id).and_then(|queue| queue.front()) {
                if parked.bad_length.is_some() || parked.frame.len() < 4 {
                    return None;
                }
                let opcode = parked.frame[0];
                if opcode < 128 || opcode != present_major {
                    return None;
                }
                let minor = parked.frame[1];
                if minor != 1 && minor != 5 {
                    return None;
                }
                (minor, parked.frame.clone())
            } else {
                if client.decoder.pending_bytes() < 8 {
                    return None;
                }
                let header = client.decoder.peek(4);
                if header.len() < 4 {
                    return None;
                }
                let opcode = header[0];
                if opcode < 128 || opcode != present_major {
                    return None;
                }
                let minor = header[1];
                if minor != 1 && minor != 5 {
                    return None;
                }
                let units = order.u16([header[2], header[3]]);
                let total = if units == 0 {
                    if !client.big_requests || client.decoder.pending_bytes() < 8 {
                        return None;
                    }
                    let big = client.decoder.peek(8);
                    order.u32([big[4], big[5], big[6], big[7]]) as usize * 4
                } else {
                    units as usize * 4
                };
                if total < 8 || client.decoder.pending_bytes() < total {
                    return None;
                }
                (minor, client.decoder.peek(total).to_vec())
            };
        if !self.present_ready(id) {
            return None;
        }
        if minor == 5
            && (!self.gpu.timeline
                || !crate::dri3::version_at_least(self.present_negotiated(id), 1, 4)
                || !crate::dri3::version_at_least(self.dri3_negotiated(id), 1, 4))
        {
            return None;
        }
        let (window, pixmap) = if minor == 1 {
            let request = decode_pixmap_request(order, &frame).ok()?;
            (request.window, request.pixmap)
        } else {
            let request = decode_pixmap_synced_request(order, &frame).ok()?;
            (request.window, request.pixmap)
        };
        let backing = self.pixmaps.get(&pixmap)?.gpu.as_ref()?;
        if backing.outcome == SourceOutcome::Unreadable {
            return None;
        }
        let surface = self.surface_for_window(window).map(|(surface, _)| surface);
        Some(PendingGpuPresent { surface })
    }

    /// Release connections paused on GPU credit once capacity returns; the
    /// paused request stays in its connection's input order and executes
    /// exactly once (C-X03-COMMIT).
    pub(crate) fn resume_gpu_presents(&mut self) {
        if self.abi_major != 2 || !self.gpu.enabled {
            return;
        }
        let paused: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.gpu_pause)
            .map(|(id, _)| *id)
            .collect();
        if paused.is_empty() {
            return;
        }
        let mut resumed = false;
        for id in paused {
            let open = match self.pending_gpu_present(id) {
                Some(request) => self.gpu_admission_open(request.surface),
                None => true,
            };
            if open {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.gpu_pause = false;
                    client.resumed_priority = true;
                }
                resumed = true;
            }
        }
        if resumed && self.poll.is_some() {
            self.sync_output_interest();
            if self.has_runnable_work() {
                if let Some(poll) = self.poll.as_mut() {
                    let _ = poll.arm();
                }
            }
        }
    }
}

pub(crate) struct PendingGpuPresent {
    pub(crate) surface: Option<crate::host::SurfaceId>,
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
