//! ABI major 2 window/XWM policy state (ICCCM, EWMH and host XWM).
//!
//! The compositor owns window policy: `libxserver` records managed window
//! requests, hands them to the host as `WINDOW_REQUEST`/`WINDOW_CLOSE_REQUEST`
//! events, and commits the host's `xsv_resolve_window_v2` decision.  Wire
//! requests from the unique XWM role connection commit directly; ordinary
//! application requests on a managed root child are deferred until resolved.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use xserver_wire::generated::core::{decode_configure_window_request, CONFIG_WINDOW_MASK_DEFINED};
use xserver_wire::ByteOrder;

use crate::server::{configure_notify, ClientId, ClientRole, Server};

/// `xsv_status_v2` numeric values (kept here so core and the ABI crate agree).
pub const V2_OK: u32 = 0;
pub const V2_AGAIN: u32 = 1;
pub const V2_LIMIT: u32 = 2;
pub const V2_INVALID: u32 = 3;
pub const V2_STALE: u32 = 4;
pub const V2_NOT_FOUND: u32 = 5;

/// `xsv_client_role_v2` values.
pub const ROLE_APPLICATION: u32 = 1;
pub const ROLE_XWM: u32 = 2;

/// `xsv_event_v2` tags.
pub const EVENT_TAG_WINDOW_REQUEST: u32 = 1;
pub const EVENT_TAG_WINDOW_CLOSE_REQUEST: u32 = 2;
pub const EVENT_TAG_SURFACE_UPSERT: u32 = 5;
pub const EVENT_TAG_SURFACE_HIDE: u32 = 6;
pub const EVENT_TAG_SURFACE_DESTROY: u32 = 7;
pub const EVENT_TAG_FRAME: u32 = 9;

/// `xsv_window_request_v2.request_kind` values.
pub const REQUEST_KIND_MAP: u32 = 1;
pub const REQUEST_KIND_CONFIGURE: u32 = 2;
pub const REQUEST_KIND_EWMH_STATE: u32 = 3;
pub const REQUEST_KIND_ACTIVATE: u32 = 4;

/// Window state bits carried by `state`/`state_mask` in the v2 records.
/// Every advertised `_NET_WM_STATE` atom has one bit.
pub const STATE_FULLSCREEN: u32 = 1 << 0;
pub const STATE_MAXIMIZED_VERT: u32 = 1 << 1;
pub const STATE_MAXIMIZED_HORZ: u32 = 1 << 2;
pub const STATE_HIDDEN: u32 = 1 << 3;
pub const STATE_DEMANDS_ATTENTION: u32 = 1 << 4;
pub const STATE_KNOWN: u32 = STATE_FULLSCREEN
    | STATE_MAXIMIZED_VERT
    | STATE_MAXIMIZED_HORZ
    | STATE_HIDDEN
    | STATE_DEMANDS_ATTENTION;

/// `xsv_surface_upsert_v2.flags`: the surface is an override-redirect
/// presentation hint.
pub const SURFACE_FLAG_OVERRIDE_REDIRECT: u32 = 1;

/// Close request protocol values; `1` is an EWMH `_NET_CLOSE_WINDOW` request.
pub const CLOSE_PROTOCOL_EWMH: u32 = 1;

static NEXT_INSTANCE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// `xsv_window_request_v2` payload fields.
#[derive(Clone, Debug)]
pub struct WindowRequest {
    pub request_kind: u32,
    pub requested_state: u32,
    pub state_mask: u32,
    pub instance_generation: u64,
    pub request_id: u64,
    pub window_generation: u64,
    pub window_owner_ref: u64,
    pub request_client_ref: u64,
    pub expected_state_version: u64,
    pub xid: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Fields carried by a `WINDOW_CLOSE_REQUEST` event.
#[derive(Clone, Debug)]
pub struct WindowCloseRequest {
    pub protocol: u32,
    pub instance_generation: u64,
    pub request_id: u64,
    pub window_generation: u64,
    pub window_owner_ref: u64,
    pub request_client_ref: u64,
    pub xid: u32,
    pub monotonic_ns: u64,
}

/// One delivered software snapshot of a top-level surface subtree
/// (C-X04-FRAME).  `pixels` is shared so a queued frame is never copied; the
/// delivered lease keeps the same buffer until its token is returned.
#[derive(Clone, Debug)]
pub struct SoftwareFrame {
    pub instance_generation: u64,
    pub surface: u64,
    pub xid: u32,
    pub window_generation: u64,
    pub window_owner_ref: u64,
    pub frame_sequence: u64,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub byte_len: u64,
    pub token: u64,
    pub pixels: Arc<Vec<u8>>,
    pub damage: Vec<crate::host::Damage>,
}

impl SoftwareFrame {
    /// Byte length of this snapshot, the readable span behind `pixels`.
    pub fn pixel_bytes(&self) -> usize {
        self.pixels.len()
    }
}

/// One queued event for the ABI major 2 stream.
#[derive(Clone, Debug)]
pub enum V2Event {
    WindowRequest(WindowRequest),
    WindowCloseRequest(WindowCloseRequest),
    SurfaceUpsert {
        instance_generation: u64,
        surface: u64,
        xid: u32,
        window_generation: u64,
        window_owner_ref: u64,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        stacking: u32,
        flags: u32,
        transient: Option<(u32, u64)>,
    },
    SurfaceHide {
        instance_generation: u64,
        surface: u64,
        xid: u32,
        window_generation: u64,
        window_owner_ref: u64,
    },
    SurfaceDestroy {
        instance_generation: u64,
        surface: u64,
        xid: u32,
        window_generation: u64,
        window_owner_ref: u64,
    },
    Frame(SoftwareFrame),
    Buffer(BufferEvent),
    /// Tag 3: candidate display configuration awaiting the host decision.
    DisplayConfigRequest(crate::display::DisplayConfigRequestEvent),
    /// Tag 4: committed logical topology snapshot.
    TopologyChanged(crate::display::TopologyChangedEvent),
}

/// Connection attribution fixed when an event is created; later queue order,
/// coalescing and delivery never re-resolve it from the current window tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct EventOrigin {
    pub window_generation: u64,
    pub window_owner_ref: u64,
    pub request_client_ref: u64,
}

impl V2Event {
    pub fn origin(&self) -> EventOrigin {
        match self {
            V2Event::WindowRequest(request) => EventOrigin {
                window_generation: request.window_generation,
                window_owner_ref: request.window_owner_ref,
                request_client_ref: request.request_client_ref,
            },
            V2Event::WindowCloseRequest(request) => EventOrigin {
                window_generation: request.window_generation,
                window_owner_ref: request.window_owner_ref,
                request_client_ref: request.request_client_ref,
            },
            V2Event::SurfaceUpsert {
                window_generation,
                window_owner_ref,
                ..
            }
            | V2Event::SurfaceHide {
                window_generation,
                window_owner_ref,
                ..
            }
            | V2Event::SurfaceDestroy {
                window_generation,
                window_owner_ref,
                ..
            } => EventOrigin {
                window_generation: *window_generation,
                window_owner_ref: *window_owner_ref,
                request_client_ref: 0,
            },
            V2Event::Frame(frame) => EventOrigin {
                window_generation: frame.window_generation,
                window_owner_ref: frame.window_owner_ref,
                request_client_ref: 0,
            },
            V2Event::Buffer(buffer) => EventOrigin {
                window_generation: buffer.window_generation,
                window_owner_ref: buffer.window_owner_ref,
                request_client_ref: 0,
            },
            V2Event::DisplayConfigRequest(_) | V2Event::TopologyChanged(_) => {
                EventOrigin::default()
            }
        }
    }
}

/// One queued immutable full-Surface GPU snapshot for a delivered `BUFFER`
/// (C-X03-COMMIT).
#[derive(Clone, Debug)]
pub struct BufferEvent {
    pub instance_generation: u64,
    pub surface: u64,
    pub xid: u32,
    pub window_generation: u64,
    pub window_owner_ref: u64,
    pub frame_sequence: u64,
    pub token: u64,
    pub snapshot: std::rc::Rc<crate::gpu::GpuSnapshot>,
    pub damage: Vec<crate::host::Damage>,
    pub present_id: u64,
    pub present_serial: u32,
}

/// What a window-tree request needs from the v2 event queue before it runs
/// (C-V2-LIFECYCLE admission).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LifecycleRoom {
    /// No lifecycle notification and no queue room.
    None,
    /// A transaction contains policy events (`WINDOW_REQUEST`).  Admission
    /// needs one genuinely empty queue slot and no waiting remainder from a
    /// previous batch of either kind; `lifecycle` marks that the same request
    /// also commits lifecycle notifications.
    Policy { lifecycle: bool },
    /// Lifecycle notifications commit; queued frames of the notified Surfaces
    /// are dropped by that commit and count as room.
    Lifecycle,
}

/// One lifecycle notification collected by an open transaction, with the
/// ordering key the batch needs: `HIDE`/`DESTROY` first in pre-commit stacking
/// order, then `UPSERT` in post-commit stacking order, ties by XID
/// (C-V2-LIFECYCLE).
#[derive(Clone, Debug)]
pub struct PendingLifecycle {
    pub rank: u8,
    pub stacking: u32,
    pub xid: u32,
    pub surface: u64,
    pub event: V2Event,
}

/// One dequeued candidate with its instance event sequence and timestamp.
#[derive(Clone, Debug)]
pub struct QueuedV2Event {
    pub sequence: u64,
    pub monotonic_ns: u64,
    pub event: V2Event,
}

struct PendingRequest {
    request: WindowRequest,
    client: ClientId,
    sequence: u16,
}

struct RetiredRequest {
    instance_generation: u64,
    xid: u32,
    window_generation: u64,
    /// The request was cancelled (requester/window gone): resolve answers
    /// `XSV_V2_STALE`.
    stale: bool,
}

/// One staged policy request, committed with the transaction that issued it.
#[derive(Clone, Copy, Debug)]
struct PendingPolicy {
    client: ClientId,
    sequence: u16,
    xid: u32,
    request_kind: u32,
    requested_state: u32,
    state_mask: u32,
    geometry: (i32, i32, u32, u32),
}

/// Notifications and policy requests collected while one X11 request commits.
#[derive(Default)]
struct PendingTransaction {
    lifecycle: Vec<PendingLifecycle>,
    policy: Vec<PendingPolicy>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct WindowPolicyState {
    pub(crate) state: u32,
    pub(crate) state_version: u64,
}

/// Per-instance ABI major 2 policy and event state.
pub struct WmState {
    pub instance_generation: u64,
    pub xwm: Option<ClientId>,
    pub events: VecDeque<QueuedV2Event>,
    /// Remainder of the last committed lifecycle transaction: committed
    /// notifications the queue had no room for (C-V2-LIFECYCLE `S`).  At most
    /// one batch waits here, which bounds it by `2 * max_windows`.
    pub backlog: VecDeque<QueuedV2Event>,
    /// Policy requests the last committed transaction could not enqueue
    /// (C-V2-WINDOW-REQUEST `P`).  They precede `backlog` in delivery order and
    /// are bounded by `max_windows - 1`.
    pub policy_backlog: VecDeque<QueuedV2Event>,
    /// Notifications and policy requests collected while one X11 transaction
    /// commits.
    pub transaction: Option<PendingTransaction>,
    /// Root stacking order captured when the transaction opened: a retired
    /// identity is ranked by the order the host last saw, not by a cache
    /// (C-V2-LIFECYCLE ordering).
    pub pre_stack: Option<Vec<u32>>,
    pub(crate) next_request_id: u64,
    pub(crate) next_event_sequence: u64,
    pending: BTreeMap<u64, PendingRequest>,
    retired: BTreeMap<u64, RetiredRequest>,
    pub(crate) window_states: BTreeMap<u32, WindowPolicyState>,
    epoch: Instant,
}

impl WmState {
    pub fn new() -> Self {
        let epoch = Instant::now();
        Self {
            instance_generation: NEXT_INSTANCE_GENERATION.fetch_add(1, Ordering::Relaxed),
            xwm: None,
            events: VecDeque::new(),
            backlog: VecDeque::new(),
            policy_backlog: VecDeque::new(),
            transaction: None,
            pre_stack: None,
            next_request_id: 1,
            next_event_sequence: 1,
            pending: BTreeMap::new(),
            retired: BTreeMap::new(),
            window_states: BTreeMap::new(),
            epoch,
        }
    }

    fn now_ns(&self) -> u64 {
        self.epoch.elapsed().as_nanos() as u64
    }
}

impl Default for WmState {
    fn default() -> Self {
        Self::new()
    }
}

/// Host decision passed to `xsv_resolve_window_v2` (validated by the ABI).
#[derive(Clone, Copy, Debug)]
pub struct ResolveWindow {
    pub decision: u32,
    pub state_mask: u32,
    pub instance_generation: u64,
    pub request_id: u64,
    pub window_generation: u64,
    pub xid: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub state: u32,
    pub focus: u32,
}

/// Decoded `_NET_WM_STATE` ClientMessage payload.
struct StateMessage {
    xid: u32,
    action: u32,
    mask: u32,
}

impl Server {
    pub(crate) fn xwm_enabled(&self) -> bool {
        self.profiles & crate::profile::PROFILE_XWM_ICCCM_EWMH != 0
    }

    pub(crate) fn is_xwm_client(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .map(|client| client.role == ClientRole::Xwm)
            .unwrap_or(false)
    }

    /// A managed window is a live, mapped-or-not `InputOutput` root child that
    /// is not `override_redirect` (ICCCM/EWMH management applies).
    pub(crate) fn managed_window(&self, xid: u32) -> bool {
        if !self.xwm_enabled() {
            return false;
        }
        self.windows
            .get(&xid)
            .map(|window| {
                window.parent == self.root && !window.input_only && !window.override_redirect
            })
            .unwrap_or(false)
    }

    /// Push one v2 event unless the undelivered queue is full.
    pub(crate) fn push_v2_event(&mut self, event: V2Event) -> bool {
        if self.wm.events.len() >= self.host.limits.max_pending_events {
            return false;
        }
        self.push_v2_event_unchecked(event);
        true
    }

    fn push_v2_event_unchecked(&mut self, event: V2Event) {
        let sequence = self.wm.next_event_sequence;
        self.wm.next_event_sequence = sequence.wrapping_add(1);
        let monotonic_ns = self.wm.now_ns();
        self.wm.events.push_back(QueuedV2Event {
            sequence,
            monotonic_ns,
            event,
        });
    }

    /// Record one lifecycle notification.  Inside an open transaction it is
    /// collected (one per identity, newest wins) and committed atomically;
    /// outside one it is a committed notification of its own (teardown paths).
    pub(crate) fn push_v2_lifecycle(&mut self, event: V2Event) -> bool {
        let surface = match &event {
            V2Event::SurfaceUpsert { surface, .. }
            | V2Event::SurfaceHide { surface, .. }
            | V2Event::SurfaceDestroy { surface, .. } => *surface,
            _ => return self.push_v2_event(event),
        };
        let entry = self.lifecycle_entry(surface, event);
        match self.wm.transaction.as_mut() {
            Some(transaction) => {
                let pending = &mut transaction.lifecycle;
                match pending.iter_mut().find(|queued| queued.surface == surface) {
                    Some(slot) => *slot = entry,
                    None => pending.push(entry),
                }
                true
            }
            None => {
                self.commit_lifecycle(entry);
                true
            }
        }
    }

    /// Ordering key of one notification: `HIDE`/`DESTROY` (rank 0) before
    /// `UPSERT` (rank 1); hidden identities keep the stacking index of their
    /// last export, `UPSERT` uses the committed one; ties by XID.
    fn lifecycle_entry(&self, surface: u64, event: V2Event) -> PendingLifecycle {
        let id = crate::host::SurfaceId(surface);
        let (rank, stacking, xid) = match &event {
            V2Event::SurfaceUpsert { stacking, xid, .. } => (1, *stacking, *xid),
            V2Event::SurfaceHide { xid, .. } | V2Event::SurfaceDestroy { xid, .. } => (
                0,
                self.wm
                    .pre_stack
                    .as_ref()
                    .and_then(|stack| stack.iter().position(|child| child == xid))
                    .map(|position| position as u32)
                    .or_else(|| self.host.surfaces.get(&id).map(|record| record.stacking))
                    .unwrap_or(0),
                *xid,
            ),
            _ => (2, 0, 0),
        };
        PendingLifecycle {
            rank,
            stacking,
            xid,
            surface,
            event,
        }
    }

    /// Append one committed notification: the queue takes what fits, the rest
    /// waits in this transaction's backlog (C-V2-LIFECYCLE capacity).
    fn commit_lifecycle(&mut self, entry: PendingLifecycle) {
        let sequence = self.wm.next_event_sequence;
        self.wm.next_event_sequence = sequence.wrapping_add(1);
        let monotonic_ns = self.wm.now_ns();
        let queued = QueuedV2Event {
            sequence,
            monotonic_ns,
            event: entry.event,
        };
        if self.wm.events.len() < self.host.limits.max_pending_events
            && self.wm.backlog.is_empty()
            && self.wm.policy_backlog.is_empty()
        {
            self.wm.events.push_back(queued);
        } else {
            self.wm.backlog.push_back(queued);
        }
    }

    // ----------------------------------------------- C-V2-LIFECYCLE storage

    /// `Q`: events a legal read can dequeue right now.
    pub(crate) fn dequeueable_events(&self) -> usize {
        self.wm.events.len()
    }

    /// `S`: the committed batch remainder waiting for queue room.
    pub(crate) fn backlog_events(&self) -> usize {
        self.wm.backlog.len()
    }

    /// `P`: the policy-request remainder of the last committed batch.
    pub(crate) fn policy_backlog_events(&self) -> usize {
        self.wm.policy_backlog.len()
    }

    /// Opcodes that commit window-tree state and therefore produce lifecycle
    /// notifications (C-V2-LIFECYCLE).  `CirculateWindow` and the two
    /// subwindow families restack or rewrite whole subtrees, so they need the
    /// same reservation as their single-window counterparts.
    pub(crate) fn is_lifecycle_opcode(opcode: u8) -> bool {
        matches!(opcode, 1 | 4 | 5 | 7 | 8 | 9 | 10 | 11 | 12 | 13)
    }

    pub(crate) fn subtree_surfaces(&self, xid: u32, out: &mut Vec<u64>) {
        let Some(window) = self.windows.get(&xid) else {
            return;
        };
        if let Some(surface) = window.surface {
            out.push(surface.0);
        }
        let children = window.children.clone();
        for child in children {
            self.subtree_surfaces(child, out);
        }
    }

    pub(crate) fn parent_surfaces(&self, xid: u32, out: &mut Vec<u64>) {
        let Some(parent) = self.windows.get(&xid).map(|window| window.parent) else {
            return;
        };
        for child in self
            .windows
            .get(&parent)
            .map(|window| window.children.clone())
            .unwrap_or_default()
        {
            self.subtree_surfaces(child, out);
        }
    }

    /// Surfaces one window identity can notify: its own subtree, plus its
    /// siblings when the change can shift their stacking index.
    pub(crate) fn surfaces_around(&self, xid: u32, with_stacking: bool) -> Vec<u64> {
        let mut out = Vec::new();
        self.subtree_surfaces(xid, &mut out);
        if with_stacking {
            self.parent_surfaces(xid, &mut out);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Surfaces a window-tree request may notify before it runs.  A frame of
    /// any other Surface is not capacity this transaction frees.
    pub(crate) fn lifecycle_surfaces(
        &self,
        id: ClientId,
        frame: &[u8],
        order: ByteOrder,
    ) -> Vec<u64> {
        let word = |offset: usize| -> Option<u32> {
            let bytes = frame.get(offset..offset + 4)?;
            Some(match order {
                ByteOrder::Little => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                ByteOrder::Big => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            })
        };
        let opcode = frame.first().copied().unwrap_or(0);
        let mut out = Vec::new();
        match opcode {
            // CreateWindow notifies nothing that is already exported.
            1 => {}
            // DestroyWindow / MapWindow / UnmapWindow: the whole subtree.
            4 | 8 | 10 => {
                if let Some(xid) = word(4) {
                    self.subtree_surfaces(xid, &mut out);
                }
            }
            // DestroySubwindows / UnmapSubwindows: every child's subtree.
            5 | 11 => {
                if let Some(xid) = word(4) {
                    for child in self
                        .windows
                        .get(&xid)
                        .map(|window| window.children.clone())
                        .unwrap_or_default()
                    {
                        self.subtree_surfaces(child, &mut out);
                    }
                }
            }
            // MapSubwindows visits only unmapped children; mapped children are
            // skipped and their queued frames are not affected.  Unmapped
            // managed children from a non-XWM client become policy events only.
            9 => {
                if let Some(parent) = word(4) {
                    for child in self
                        .windows
                        .get(&parent)
                        .map(|window| window.children.clone())
                        .unwrap_or_default()
                    {
                        let Some(window) = self.windows.get(&child) else {
                            continue;
                        };
                        if window.mapped {
                            continue;
                        }
                        if self.managed_window(child) && !self.is_xwm_client(id) {
                            continue;
                        }
                        self.subtree_surfaces(child, &mut out);
                    }
                }
            }
            // ReparentWindow moves the subtree between two stacking lists.
            7 => {
                if let Some(xid) = word(4) {
                    self.subtree_surfaces(xid, &mut out);
                    self.parent_surfaces(xid, &mut out);
                }
                if let Some(parent) = word(8) {
                    for child in self
                        .windows
                        .get(&parent)
                        .map(|window| window.children.clone())
                        .unwrap_or_default()
                    {
                        self.subtree_surfaces(child, &mut out);
                    }
                }
            }
            // ConfigureWindow restacks the window's siblings only when the
            // value mask carries stack mode or sibling.
            12 => {
                // The value mask is a `CARD16` at offset 8; it must be read in
                // the request's own byte order in both endiannesses.
                let mask = frame.get(8..10).map(|bytes| match order {
                    ByteOrder::Little => u16::from_le_bytes([bytes[0], bytes[1]]),
                    ByteOrder::Big => u16::from_be_bytes([bytes[0], bytes[1]]),
                });
                let stacking = mask
                    .map(|mask| mask & ((1 << 5) | (1 << 6)) != 0)
                    .unwrap_or(false);
                if let Some(xid) = word(4) {
                    self.subtree_surfaces(xid, &mut out);
                    if stacking {
                        self.parent_surfaces(xid, &mut out);
                    }
                }
            }
            // CirculateWindow reorders the root's children only when the
            // chosen mapped child moves to another stacking index; the
            // handler notifies exactly the exported root surfaces whose
            // index changed.
            13 => {
                let Some(parent) = word(4) else {
                    return out;
                };
                let direction = u32::from(frame.get(1).copied().unwrap_or(0));
                if parent != self.root || direction > 1 {
                    return out;
                }
                let Some((_, _, order)) = self.circulate_plan(parent, direction) else {
                    return out;
                };
                let old = self
                    .windows
                    .get(&parent)
                    .map(|window| window.children.clone())
                    .unwrap_or_default();
                for (old_index, child) in old.iter().enumerate() {
                    if order.iter().position(|candidate| candidate == child) == Some(old_index) {
                        continue;
                    }
                    if let Some(window) = self.windows.get(child) {
                        if window.mapped && !window.input_only && window.surface.is_some() {
                            self.subtree_surfaces(*child, &mut out);
                        }
                    }
                }
            }
            _ => {}
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn subtree_has_surface(&self, xid: u32) -> bool {
        let Some(window) = self.windows.get(&xid) else {
            return false;
        };
        if window.surface.is_some() {
            return true;
        }
        window
            .children
            .iter()
            .any(|child| self.subtree_has_surface(*child))
    }

    /// The room this window-tree request needs at admission time
    /// (C-V2-LIFECYCLE).  The answer mirrors the handlers' own policy, geometry
    /// and stacking conditions through the same helpers they use, and separates a
    /// policy event that takes an empty slot from a notification commit whose
    /// affected frames are invalidated by the commit itself.
    pub(crate) fn lifecycle_request_room(
        &self,
        id: ClientId,
        frame: &[u8],
        order: ByteOrder,
    ) -> LifecycleRoom {
        let word = |offset: usize| -> Option<u32> {
            let bytes = frame.get(offset..offset + 4)?;
            Some(match order {
                ByteOrder::Little => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                ByteOrder::Big => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            })
        };
        let opcode = frame.first().copied().unwrap_or(0);
        let has_exported_child = |parent: u32| {
            self.windows
                .get(&parent)
                .map(|window| {
                    window
                        .children
                        .iter()
                        .any(|child| self.subtree_has_surface(*child))
                })
                .unwrap_or(false)
        };
        match opcode {
            // CreateWindow only adds an unmapped window record: nothing is
            // exported, hidden or retired until a MapWindow commit.
            1 => LifecycleRoom::None,
            // DestroyWindow / DestroySubwindows retire the descendants that
            // already own a Surface.
            4 => {
                if word(4).is_some_and(|xid| self.subtree_has_surface(xid)) {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            5 => {
                if word(4).is_some_and(has_exported_child) {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            // ReparentWindow announces a moved mapped window only under the
            // root, and retires its Surface when it leaves the root.
            7 => {
                let (Some(window_xid), Some(parent_xid)) = (word(4), word(8)) else {
                    return LifecycleRoom::None;
                };
                let Some(window) = self.windows.get(&window_xid) else {
                    return LifecycleRoom::None;
                };
                let to_root = window.mapped && parent_xid == self.root && !window.input_only;
                let off_root = window.parent == self.root
                    && parent_xid != self.root
                    && window.surface.is_some();
                if to_root || off_root {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            // MapWindow exports a root-child InputOutput window; a managed window
            // defers to its host policy event instead.
            8 => {
                let Some(xid) = word(4) else {
                    return LifecycleRoom::None;
                };
                let Some(window) = self.windows.get(&xid) else {
                    return LifecycleRoom::None;
                };
                if window.mapped || window.parent != self.root || window.input_only {
                    return LifecycleRoom::None;
                }
                if self.managed_window(xid) && !self.is_xwm_client(id) {
                    LifecycleRoom::Policy { lifecycle: false }
                } else {
                    LifecycleRoom::Lifecycle
                }
            }
            // MapSubwindows maps only unmapped immediate children, top-down.
            // A managed root child from a non-XWM client becomes one host
            // policy event each; a non-managed InputOutput root child exports
            // through a lifecycle transaction.  Mapped children are skipped and
            // their queued frames are not room.
            9 => {
                let Some(parent) = word(4) else {
                    return LifecycleRoom::None;
                };
                if parent != self.root {
                    return LifecycleRoom::None;
                }
                let Some(parent_window) = self.windows.get(&parent) else {
                    return LifecycleRoom::None;
                };
                let mut policy_slots = 0usize;
                let mut has_lifecycle = false;
                for child in &parent_window.children {
                    let Some(window) = self.windows.get(child) else {
                        continue;
                    };
                    if window.mapped {
                        continue;
                    }
                    if self.managed_window(*child) && !self.is_xwm_client(id) {
                        policy_slots += 1;
                    } else if !window.input_only {
                        has_lifecycle = true;
                    }
                }
                if policy_slots > 0 {
                    LifecycleRoom::Policy {
                        lifecycle: has_lifecycle,
                    }
                } else if has_lifecycle {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            // UnmapWindow / UnmapSubwindows hide a mapped window that owns a
            // Surface; a window without one only damages its ancestor.
            10 => {
                if word(4).is_some_and(|xid| {
                    self.windows
                        .get(&xid)
                        .is_some_and(|window| window.mapped && window.surface.is_some())
                }) {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            11 => {
                if word(4).is_some_and(|parent| {
                    self.windows
                        .get(&parent)
                        .map(|window| {
                            window.children.iter().any(|child| {
                                self.windows
                                    .get(child)
                                    .is_some_and(|window| window.mapped && window.surface.is_some())
                            })
                        })
                        .unwrap_or(false)
                }) {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            // ConfigureWindow: the decision mirrors the handler's own checks and
            // helpers.  A managed root-child geometry request becomes a host
            // policy event needing a real empty slot; otherwise only a real
            // geometry or stacking change of a visible root child notifies.
            12 => {
                let Ok(request) = decode_configure_window_request(order, frame) else {
                    return LifecycleRoom::None;
                };
                let value_mask = u32::from(request.value_mask);
                if value_mask & !CONFIG_WINDOW_MASK_DEFINED != 0 {
                    return LifecycleRoom::None;
                }
                let values = &request.value_list;
                if values.width == Some(0) || values.height == Some(0) {
                    return LifecycleRoom::None;
                }
                if values.stack_mode.is_some_and(|mode| mode > 4) {
                    return LifecycleRoom::None;
                }
                if request.window == self.root {
                    return LifecycleRoom::None;
                }
                let Some(window) = self.windows.get(&request.window) else {
                    return LifecycleRoom::None;
                };
                let sibling = values.sibling.unwrap_or(0);
                if sibling != 0 {
                    let valid = sibling != request.window
                        && self
                            .windows
                            .get(&sibling)
                            .is_some_and(|sibling| sibling.parent == window.parent);
                    if !valid || values.stack_mode.is_none() {
                        return LifecycleRoom::None;
                    }
                }
                if Server::configure_defers_geometry(values)
                    && self.managed_window(request.window)
                    && !self.is_xwm_client(id)
                {
                    return LifecycleRoom::Policy { lifecycle: false };
                }
                if !window.mapped || window.parent != self.root || window.input_only {
                    return LifecycleRoom::None;
                }
                let old = (
                    window.x,
                    window.y,
                    window.width,
                    window.height,
                    window.border_width,
                );
                let new = Server::configured_geometry(old, values);
                let geometry_changed = new != old;
                let stacking_changed = values
                    .stack_mode
                    .is_some_and(|mode| self.restack_plan(request.window, sibling, mode).is_some());
                if geometry_changed || stacking_changed {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            // CirculateWindow notifies only when an exported root surface's
            // stacking index really moves.
            13 => {
                let Some(parent) = word(4) else {
                    return LifecycleRoom::None;
                };
                let direction = u32::from(frame.get(1).copied().unwrap_or(0));
                if direction > 1 || parent != self.root {
                    return LifecycleRoom::None;
                }
                let Some((_, _, order)) = self.circulate_plan(parent, direction) else {
                    return LifecycleRoom::None;
                };
                let Some(old) = self
                    .windows
                    .get(&parent)
                    .map(|window| window.children.clone())
                else {
                    return LifecycleRoom::None;
                };
                if old.iter().enumerate().any(|(old_index, child)| {
                    order.iter().position(|candidate| candidate == child) != Some(old_index)
                        && self.windows.get(child).is_some_and(|window| {
                            window.mapped && !window.input_only && window.surface.is_some()
                        })
                }) {
                    LifecycleRoom::Lifecycle
                } else {
                    LifecycleRoom::None
                }
            }
            _ => LifecycleRoom::None,
        }
    }

    /// Whether a lifecycle-producing transaction may commit.  One batch's
    /// remainder may wait at a time, so a new lifecycle transaction is held
    /// back until the host has drained it (C-V2-LIFECYCLE back-pressure).
    pub(crate) fn lifecycle_admission_open(&self) -> bool {
        self.lifecycle_admission_open_for(&[])
    }

    /// Queued `FRAME` events whose Surface is one of `affected`.
    fn queued_frames_for(&self, affected: &[u64]) -> usize {
        self.wm
            .events
            .iter()
            .filter(|queued| match &queued.event {
                V2Event::Frame(frame) => affected.contains(&frame.surface),
                V2Event::Buffer(event) => affected.contains(&event.surface),
                _ => false,
            })
            .count()
    }

    /// Admission against one transaction's affected Surfaces: queued frames of
    /// those identities are freed by the commit itself, so they count as room;
    /// a frame of any other Surface does not.
    pub(crate) fn lifecycle_admission_open_for(&self, affected: &[u64]) -> bool {
        if !self.wm.backlog.is_empty()
            || !self.wm.policy_backlog.is_empty()
            || self.wm.transaction.is_some()
        {
            return false;
        }
        let freed = self.queued_frames_for(affected);
        self.wm.events.len().saturating_sub(freed) < self.host.limits.max_pending_events
    }

    /// Whether the host queue admits this request's room kind.  Policy events
    /// need one genuinely empty queue slot because their affected frames stay
    /// valid; a lifecycle commit may count the affected frames it drops itself.
    /// Both kinds wait while any previous batch remainder is pending.
    pub(crate) fn lifecycle_room_open(&self, room: LifecycleRoom, affected: &[u64]) -> bool {
        match room {
            LifecycleRoom::None => true,
            LifecycleRoom::Policy { .. } => self.lifecycle_admission_open(),
            LifecycleRoom::Lifecycle => self.lifecycle_admission_open_for(affected),
        }
    }

    /// Open one transaction after admission has already accepted the request.
    pub(crate) fn open_transaction(&mut self) {
        self.wm.transaction = Some(PendingTransaction::default());
        // The pre-commit stacking order is what a retired identity is ordered
        // by, so it is captured before the request rewrites the tree.
        self.wm.pre_stack = self
            .windows
            .get(&self.root)
            .map(|window| window.children.clone());
    }

    /// Open one window-tree transaction.  The caller validates the request
    /// first and, when this refuses, leaves the request in the connection's
    /// input order instead of applying part of it.
    pub(crate) fn begin_lifecycle_transaction(&mut self, affected: &[u64]) -> bool {
        if !self.lifecycle_admission_open_for(affected) {
            return false;
        }
        self.open_transaction();
        true
    }

    /// Drop an open transaction without committing it (a rejected request).
    pub(crate) fn abandon_lifecycle_transaction(&mut self) {
        self.wm.transaction = None;
        self.wm.pre_stack = None;
    }

    /// Commit collected policy requests and notifications atomically: drop the
    /// frames the notifications invalidate, fill the queue with policy events
    /// first, keep their remainder in `P`, then queue lifecycle notifications
    /// with their remainder in `S`, and repaint what is visible again.
    pub(crate) fn commit_lifecycle_transaction(&mut self) {
        let Some(PendingTransaction {
            mut lifecycle,
            policy,
        }) = self.wm.transaction.take()
        else {
            return;
        };
        let _ = self.wm.pre_stack.take();
        lifecycle.sort_by_key(|entry| (entry.rank, entry.stacking, entry.xid));
        let mut policy_events = Vec::with_capacity(policy.len());
        for staged in policy {
            let Some(window) = self.windows.get(&staged.xid) else {
                continue;
            };
            let request_id = self.wm.next_request_id;
            self.wm.next_request_id = request_id + 1;
            let request = WindowRequest {
                request_kind: staged.request_kind,
                requested_state: staged.requested_state,
                state_mask: staged.state_mask,
                instance_generation: self.wm.instance_generation,
                request_id,
                window_generation: window.identity,
                window_owner_ref: window.creator_ref,
                request_client_ref: self
                    .clients
                    .get(&staged.client)
                    .map(|client| client.connection_ref)
                    .unwrap_or(0),
                expected_state_version: self
                    .wm
                    .window_states
                    .get(&staged.xid)
                    .map(|state| state.state_version)
                    .unwrap_or(0),
                xid: staged.xid,
                x: staged.geometry.0,
                y: staged.geometry.1,
                width: staged.geometry.2,
                height: staged.geometry.3,
            };
            self.wm.pending.insert(
                request_id,
                PendingRequest {
                    request: request.clone(),
                    client: staged.client,
                    sequence: staged.sequence,
                },
            );
            let sequence = self.wm.next_event_sequence;
            self.wm.next_event_sequence = sequence.wrapping_add(1);
            policy_events.push(QueuedV2Event {
                sequence,
                monotonic_ns: self.wm.now_ns(),
                event: V2Event::WindowRequest(request),
            });
        }
        // A queued snapshot of an affected identity no longer matches its new
        // notification, so no affected frame is delivered; freeing all of them
        // first is what gives the lifecycle notifications their room.
        for entry in &lifecycle {
            self.drop_queued_frames(entry.surface);
        }
        let max = self.host.limits.max_pending_events;
        for event in policy_events {
            if self.wm.events.len() < max
                && self.wm.policy_backlog.is_empty()
                && self.wm.backlog.is_empty()
            {
                self.wm.events.push_back(event);
            } else {
                self.wm.policy_backlog.push_back(event);
            }
        }
        for entry in lifecycle {
            self.commit_lifecycle(entry);
        }
        if self.abi_major == 2 {
            self.retry_pending_frames();
        }
    }

    /// Drop the undelivered frames of one Surface, releasing their pool charge.
    fn drop_queued_frames(&mut self, surface: u64) {
        let mut dropped = Vec::new();
        let mut dropped_buffers = Vec::new();
        self.wm.events.retain(|queued| match &queued.event {
            V2Event::Frame(frame) if frame.surface == surface => {
                dropped.push(frame.pixel_bytes());
                false
            }
            V2Event::Buffer(event) if event.surface == surface => {
                dropped_buffers.push(std::rc::Rc::clone(&event.snapshot));
                false
            }
            _ => true,
        });
        for bytes in dropped {
            self.host
                .release_v2_frame(crate::host::SurfaceId(surface), bytes);
        }
        for snapshot in dropped_buffers {
            self.retain_unsettled_snapshot(&snapshot);
            self.host.release_v2_buffer(crate::host::SurfaceId(surface));
        }
    }

    /// Backfill the queue from the committed remainders, in order and ahead of
    /// any new event: policy requests (`P`) precede lifecycle notifications
    /// (`S`) because that is their commit order (C-V2-WINDOW-REQUEST).
    pub(crate) fn flush_backlogs(&mut self) {
        while self.wm.events.len() < self.host.limits.max_pending_events {
            let next = self
                .wm
                .policy_backlog
                .pop_front()
                .or_else(|| self.wm.backlog.pop_front());
            let Some(next) = next else {
                break;
            };
            self.wm.events.push_back(next);
        }
    }

    /// Whether the backend still owes the host committed notifications or
    /// policy requests.
    pub(crate) fn event_work_pending(&self) -> bool {
        !self.wm.backlog.is_empty() || !self.wm.policy_backlog.is_empty()
    }

    /// Whether the backend still owes committed lifecycle notifications.
    pub(crate) fn lifecycle_work_pending(&self) -> bool {
        !self.wm.backlog.is_empty()
    }

    /// Drop one undelivered software frame to make room for a lifecycle
    /// notification; its reservation leaves the frame pool and its damage
    /// returns to the surface so a later snapshot still covers it.
    fn evict_queued_frame(&mut self) -> bool {
        let Some(index) = self
            .wm
            .events
            .iter()
            .rposition(|queued| matches!(queued.event, V2Event::Frame(_) | V2Event::Buffer(_)))
        else {
            return false;
        };
        let Some(queued) = self.wm.events.remove(index) else {
            return false;
        };
        match queued.event {
            V2Event::Frame(frame) => {
                let surface = crate::host::SurfaceId(frame.surface);
                self.host.release_v2_frame(surface, frame.pixel_bytes());
                self.restore_damage(surface, frame.damage);
            }
            V2Event::Buffer(event) => {
                let surface = crate::host::SurfaceId(event.surface);
                self.retain_unsettled_snapshot(&event.snapshot);
                self.host.release_v2_buffer(surface);
                self.restore_damage(surface, event.damage);
            }
            _ => {}
        }
        true
    }

    /// Drop the committed backlog with the instance; only `xsv_stop` or a
    /// `XSV_FATAL` termination may do this (C-19, C-V2-LIFECYCLE termination).
    pub(crate) fn clear_pending_lifecycle(&mut self) {
        self.wm.backlog.clear();
        self.wm.policy_backlog.clear();
        self.wm.transaction = None;
        self.wm.pre_stack = None;
    }

    pub fn peek_v2_event(&mut self) -> Option<QueuedV2Event> {
        self.flush_backlogs();
        self.wm.events.front().cloned()
    }

    /// Dequeue the head event.  A `FRAME` becomes a delivered lease here, so
    /// the pixel pointer keeps pointing at the same buffer until the token
    /// returns (C-X04-FRAME).
    pub fn pop_v2_event(&mut self) -> Option<QueuedV2Event> {
        let event = self.wm.events.pop_front()?;
        if let V2Event::DisplayConfigRequest(request) = &event.event {
            if let Some(pending) = self.display.pending.as_mut() {
                if pending.request_id == request.request_id {
                    pending.delivered = true;
                }
            }
        }
        // Delivery state first: a dequeued `UPSERT` is what makes the
        // generation's frames admissible (C-X04-FRAME).
        match &event.event {
            V2Event::SurfaceUpsert { surface, .. } => {
                if let Some(record) = self
                    .host
                    .surfaces
                    .get_mut(&crate::host::SurfaceId(*surface))
                {
                    record.announced = true;
                }
            }
            V2Event::SurfaceHide { surface, .. } | V2Event::SurfaceDestroy { surface, .. } => {
                if let Some(record) = self
                    .host
                    .surfaces
                    .get_mut(&crate::host::SurfaceId(*surface))
                {
                    record.announced = false;
                }
            }
            _ => {}
        }
        if self.abi_major == 2 {
            // A freed slot is the host's permission to commit what the backlog
            // and the paused connections still owe (C-V2-LIFECYCLE).  The slot
            // goes to that work first: a retried frame would take it back and
            // starve the committed batch.
            let waiting = self.lifecycle_work_waiting();
            self.flush_backlogs();
            self.resume_lifecycle_work();
            if !waiting {
                self.retry_pending_frames();
            }
        }
        if let V2Event::Frame(frame) = &event.event {
            let surface = crate::host::SurfaceId(frame.surface);
            self.host.deliver_v2_frame(
                surface,
                frame.token,
                frame.pixels.clone(),
                frame.damage.clone(),
            );
        } else if let V2Event::Buffer(buffer) = &event.event {
            let surface = crate::host::SurfaceId(buffer.surface);
            self.host.deliver_v2_buffer(
                surface,
                buffer.token,
                std::rc::Rc::clone(&buffer.snapshot),
                buffer.damage.clone(),
            );
        }
        if self.abi_major == 2 {
            self.resume_gpu_presents();
        }
        if self
            .present_work
            .iter()
            .any(|work| work.base_fallback.is_some())
        {
            // A released queue slot or token can unblock a pending
            // authoritative-base fallback without another host request.
            self.refresh_poll_timer();
            self.wake();
        }
        Some(event)
    }

    /// Enqueue an EWMH policy request immediately.  Map and configure policy
    /// requests are staged by `stage_window_request` instead.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_window_request(
        &mut self,
        client: ClientId,
        sequence: u16,
        xid: u32,
        request_kind: u32,
        requested_state: u32,
        state_mask: u32,
        geometry: (i32, i32, u32, u32),
    ) -> Option<u64> {
        let window = self.windows.get(&xid)?;
        let request_id = self.wm.next_request_id;
        let request = WindowRequest {
            request_kind,
            requested_state,
            state_mask,
            instance_generation: self.wm.instance_generation,
            request_id,
            window_generation: window.identity,
            window_owner_ref: window.creator_ref,
            request_client_ref: self
                .clients
                .get(&client)
                .map(|client| client.connection_ref)
                .unwrap_or(0),
            expected_state_version: self
                .wm
                .window_states
                .get(&xid)
                .map(|state| state.state_version)
                .unwrap_or(0),
            xid,
            x: geometry.0,
            y: geometry.1,
            width: geometry.2,
            height: geometry.3,
        };
        if !self.push_v2_event(V2Event::WindowRequest(request.clone())) {
            return None;
        }
        self.wm.next_request_id = request_id + 1;
        self.wm.pending.insert(
            request_id,
            PendingRequest {
                request,
                client,
                sequence,
            },
        );
        Some(request_id)
    }

    /// Stage one map/configure policy request for the open transaction.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stage_window_request(
        &mut self,
        client: ClientId,
        sequence: u16,
        xid: u32,
        request_kind: u32,
        requested_state: u32,
        state_mask: u32,
        geometry: (i32, i32, u32, u32),
    ) -> bool {
        if !self.windows.contains_key(&xid) {
            return false;
        }
        let Some(transaction) = self.wm.transaction.as_mut() else {
            return false;
        };
        transaction.policy.push(PendingPolicy {
            client,
            sequence,
            xid,
            request_kind,
            requested_state,
            state_mask,
            geometry,
        });
        true
    }

    /// Current requested geometry of a managed window in root pixels.
    pub(crate) fn window_root_geometry(&self, xid: u32) -> Option<(i32, i32, u32, u32)> {
        let window = self.windows.get(&xid)?;
        let (origin_x, origin_y) = self.window_root_origin(xid)?;
        Some((
            origin_x + i32::from(window.border_width),
            origin_y + i32::from(window.border_width),
            u32::from(window.width),
            u32::from(window.height),
        ))
    }

    /// Defer an ordinary application `MapWindow` on a managed window.  ABI v2
    /// stages the request in the open transaction; ABI v1 and a call outside
    /// one keep the original direct-queue semantics, where a full queue is a
    /// `BadAlloc`.
    pub(crate) fn defer_map_window(
        &mut self,
        id: ClientId,
        sequence: u16,
        xid: u32,
    ) -> Option<bool> {
        if !self.managed_window(xid) || self.is_xwm_client(id) {
            return None;
        }
        let geometry = self.window_root_geometry(xid)?;
        if self.wm.transaction.is_some() {
            return Some(self.stage_window_request(
                id,
                sequence,
                xid,
                REQUEST_KIND_MAP,
                0,
                0,
                geometry,
            ));
        }
        Some(
            self.queue_window_request(id, sequence, xid, REQUEST_KIND_MAP, 0, 0, geometry)
                .is_some(),
        )
    }

    /// Defer an ordinary application `ConfigureWindow` that changes managed
    /// geometry.  `Some(true)` means the request was staged, `Some(false)` means
    /// the queue was full and the caller must answer `BadAlloc`, `None` commits
    /// directly.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn defer_configure_window(
        &mut self,
        id: ClientId,
        sequence: u16,
        xid: u32,
        geometry: (i32, i32, u32, u32),
    ) -> Option<bool> {
        if !self.managed_window(xid) || self.is_xwm_client(id) {
            return None;
        }
        if self.wm.transaction.is_some() {
            return Some(self.stage_window_request(
                id,
                sequence,
                xid,
                REQUEST_KIND_CONFIGURE,
                0,
                0,
                geometry,
            ));
        }
        Some(
            self.queue_window_request(id, sequence, xid, REQUEST_KIND_CONFIGURE, 0, 0, geometry)
                .is_some(),
        )
    }

    /// Commit one host decision for a pending window request.
    pub fn resolve_window_v2(&mut self, result: &ResolveWindow) -> u32 {
        if result.decision > 1 {
            return V2_INVALID;
        }
        if result.decision == 1
            && (result.state & !STATE_KNOWN != 0
                || result.state_mask & !STATE_KNOWN != 0
                || result.focus > 1)
        {
            return V2_INVALID;
        }
        if result.decision == 1
            && (result.width == 0
                || result.height == 0
                || result.width > u32::from(u16::MAX)
                || result.height > u32::from(u16::MAX)
                || result.x < i32::from(i16::MIN)
                || result.x > i32::from(i16::MAX)
                || result.y < i32::from(i16::MIN)
                || result.y > i32::from(i16::MAX))
        {
            return V2_INVALID;
        }
        if result.instance_generation != self.wm.instance_generation {
            return V2_STALE;
        }
        let Some((pending_window_generation, pending_xid)) = self
            .wm
            .pending
            .get(&result.request_id)
            .map(|pending| (pending.request.window_generation, pending.request.xid))
        else {
            if let Some(retired) = self.wm.retired.get(&result.request_id) {
                if retired.stale
                    || retired.window_generation != result.window_generation
                    || retired.xid != result.xid
                    || retired.instance_generation != result.instance_generation
                {
                    return V2_STALE;
                }
                return V2_NOT_FOUND;
            }
            return V2_NOT_FOUND;
        };
        if pending_window_generation != result.window_generation || pending_xid != result.xid {
            return V2_STALE;
        }
        // A window destroyed or recreated since the request makes it stale.
        // Check this before any capacity gate so back-pressure never turns a
        // stale decision into LIMIT, and leave a same-XID replacement's policy
        // state untouched.
        let live_identity = self.windows.get(&result.xid).map(|window| window.identity);
        if live_identity != Some(pending_window_generation) {
            self.wm.pending.remove(&result.request_id);
            self.wm.retired.insert(
                result.request_id,
                RetiredRequest {
                    instance_generation: self.wm.instance_generation,
                    xid: result.xid,
                    window_generation: pending_window_generation,
                    stale: true,
                },
            );
            return V2_STALE;
        }
        // A host decision that commits window-tree state is a lifecycle
        // transaction.  While a committed batch is still waiting, the decision
        // reports LIMIT and keeps the request pending; the host retries with the
        // same record after draining (C-V2-LIFECYCLE back-pressure).
        if result.decision == 1
            && matches!(
                self.wm
                    .pending
                    .get(&result.request_id)
                    .map(|pending| pending.request.request_kind),
                Some(REQUEST_KIND_MAP)
                    | Some(REQUEST_KIND_CONFIGURE)
                    | Some(REQUEST_KIND_EWMH_STATE)
            )
            && !self.lifecycle_admission_open_for(&self.surfaces_around(
                result.xid,
                matches!(
                    self.wm
                        .pending
                        .get(&result.request_id)
                        .map(|pending| pending.request.request_kind),
                    Some(REQUEST_KIND_CONFIGURE)
                ),
            ))
        {
            return V2_LIMIT;
        }
        // An accepted decision that would exceed the instance's pixel budget
        // returns LIMIT and keeps the request pending, so the host can retry
        // with a fitting geometry (frame storage).
        if result.decision == 1
            && matches!(
                self.wm
                    .pending
                    .get(&result.request_id)
                    .map(|pending| pending.request.request_kind),
                Some(REQUEST_KIND_MAP) | Some(REQUEST_KIND_CONFIGURE)
            )
        {
            let current = self
                .windows
                .get(&result.xid)
                .map(|window| window.width as usize * window.height as usize * 4)
                .unwrap_or(0);
            let wanted = result.width as usize * result.height as usize * 4;
            let ledger = self
                .retained_bytes_used
                .saturating_sub(current)
                .saturating_add(wanted);
            if wanted > self.host.limits.max_pixmap_bytes
                || ledger > self.host.limits.max_pixmap_bytes
            {
                return V2_LIMIT;
            }
        }
        let pending = self.wm.pending.remove(&result.request_id).expect("pending");
        self.wm.retired.insert(
            result.request_id,
            RetiredRequest {
                instance_generation: self.wm.instance_generation,
                xid: result.xid,
                window_generation: pending.request.window_generation,
                stale: false,
            },
        );
        let transaction = self.begin_lifecycle_transaction(&self.surfaces_around(
            result.xid,
            pending.request.request_kind == REQUEST_KIND_CONFIGURE,
        ));
        if result.decision == 0 {
            self.reject_window_request(&pending, result);
        } else {
            self.accept_window_request(&pending, result);
        }
        if transaction {
            self.commit_lifecycle_transaction();
        }
        V2_OK
    }

    fn accept_window_request(&mut self, pending: &PendingRequest, result: &ResolveWindow) {
        let xid = pending.request.xid;
        match pending.request.request_kind {
            REQUEST_KIND_MAP => {
                if let Some(window) = self.windows.get_mut(&xid) {
                    window.x = result.x as i16;
                    window.y = result.y as i16;
                    window.width = result.width as u16;
                    window.height = result.height as u16;
                }
                let committed_by = self.wm.xwm.unwrap_or(pending.client);
                if self.map_window_entry(committed_by, pending.sequence, xid, 8)
                    && self.window_viewable(xid)
                {
                    self.expose_newly_visible(committed_by, pending.sequence, xid);
                }
                if result.focus != 0 {
                    self.focus_window(xid);
                }
            }
            REQUEST_KIND_CONFIGURE => {
                self.commit_configure(pending, result);
                if result.focus != 0 {
                    self.focus_window(xid);
                }
            }
            REQUEST_KIND_EWMH_STATE => {
                let current = self.wm.window_states.get(&xid).copied().unwrap_or_default();
                let next_state = if result.state_mask != 0 {
                    (current.state & !result.state_mask) | (result.state & result.state_mask)
                } else {
                    let mask = pending.request.state_mask;
                    match pending.request.requested_state {
                        0 => current.state & !mask,
                        1 => current.state | mask,
                        2 => current.state ^ mask,
                        _ => current.state,
                    }
                };
                self.wm.window_states.insert(
                    xid,
                    WindowPolicyState {
                        state: next_state,
                        state_version: current.state_version.wrapping_add(1),
                    },
                );
                if result.focus != 0 {
                    self.focus_window(xid);
                }
            }
            REQUEST_KIND_ACTIVATE => {
                self.focus_window(xid);
            }
            _ => {}
        }
    }

    fn reject_window_request(&mut self, pending: &PendingRequest, result: &ResolveWindow) {
        if pending.request.request_kind != REQUEST_KIND_CONFIGURE {
            return;
        }
        let xid = pending.request.xid;
        let Some(window) = self.windows.get(&xid) else {
            return;
        };
        let geometry = (
            window.x,
            window.y,
            window.width,
            window.height,
            window.border_width,
        );
        let above = self.above_sibling(xid);
        let client = pending.client;
        let sequence = pending.sequence;
        let _ = result;
        self.send_event(client, Some((client, sequence)), |order, seq| {
            configure_notify(order, seq, xid, xid, geometry, above)
        });
    }

    fn commit_configure(&mut self, pending: &PendingRequest, result: &ResolveWindow) {
        let xid = pending.request.xid;
        // Build a core ConfigureWindow request and run the normal commit path
        // from the XWM role id so it is not deferred again.
        let mut bytes = Vec::with_capacity(40);
        bytes.push(12);
        bytes.push(0);
        // One unit of header, window, value mask and four values.
        let units: u16 = 7;
        bytes.extend_from_slice(&ByteOrder::Little.put_u16(units));
        bytes.extend_from_slice(&ByteOrder::Little.put_u32(xid));
        let mask: u16 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3);
        bytes.extend_from_slice(&ByteOrder::Little.put_u16(mask));
        bytes.extend_from_slice(&ByteOrder::Little.put_u16(0));
        // Value list order follows the mask: x, y, width, height.
        bytes.extend_from_slice(&ByteOrder::Little.put_u32(result.x as u32));
        bytes.extend_from_slice(&ByteOrder::Little.put_u32(result.y as u32));
        bytes.extend_from_slice(&ByteOrder::Little.put_u32(result.width));
        bytes.extend_from_slice(&ByteOrder::Little.put_u32(result.height));
        let committed_by = self.wm.xwm.unwrap_or(pending.client);
        self.configure_window(committed_by, ByteOrder::Little, pending.sequence, &bytes);
    }

    fn focus_window(&mut self, xid: u32) {
        if !self.window_viewable(xid) || !self.host.seat.active {
            return;
        }
        self.host.seat.revert = crate::input::RevertTo::PointerRoot;
        self.set_focus(crate::input::FocusTarget::Window(xid));
    }

    /// Cancel one connection's unsettled policy requests immediately.  Queued
    /// records stay in `Q` and are still delivered; only the unqueued `P`
    /// remainder is dropped, and every original id resolves stale
    /// (C-V2-WINDOW-REQUEST cancellation).
    pub(crate) fn cancel_client_policy_requests(&mut self, id: ClientId) {
        let ids: Vec<u64> = self
            .wm
            .pending
            .iter()
            .filter(|(_, pending)| pending.client == id)
            .map(|(id, _)| *id)
            .collect();
        self.cancel_pending_requests(&ids, true);
    }

    fn cancel_pending_requests(&mut self, ids: &[u64], cancel_delivery: bool) {
        for &id in ids {
            if let Some(pending) = self.wm.pending.remove(&id) {
                self.wm.retired.insert(
                    id,
                    RetiredRequest {
                        instance_generation: self.wm.instance_generation,
                        xid: pending.request.xid,
                        window_generation: pending.request.window_generation,
                        stale: true,
                    },
                );
            }
        }
        if !cancel_delivery || ids.is_empty() {
            return;
        }
        self.wm.policy_backlog.retain(|queued| match &queued.event {
            V2Event::WindowRequest(request) => !ids.contains(&request.request_id),
            _ => true,
        });
    }

    /// A destroyed/recreated target invalidates settlement of its requests, but
    /// committed `Q`/`P` records stay deliverable in their original order and
    /// keep their initiator binding until delivery or that client's disconnect;
    /// only the initiating connection cancels its unqueued `P`.
    pub(crate) fn cancel_requests_for_window(&mut self, xid: u32) {
        self.wm.window_states.remove(&xid);
    }

    /// Connection teardown: release the XWM role and cancel its requests, and
    /// cancel requests submitted by a closing application.
    pub(crate) fn wm_client_gone(&mut self, id: ClientId) {
        if self.wm.xwm == Some(id) {
            self.wm.xwm = None;
            // The role-owned root properties and policy state do not outlive
            // the XWM; a new XWM starts from the live compositor tree.
            self.release_xwm_root_state();
        }
        self.cancel_client_policy_requests(id);
    }

    /// Emit the v2 surface events and retire a destroyed window's policy state.
    pub(crate) fn wm_window_destroyed(
        &mut self,
        xid: u32,
        identity: u64,
        window_owner_ref: u64,
        surface: Option<u64>,
    ) {
        self.cancel_requests_for_window(xid);
        if self.abi_major == 2 {
            if let Some(surface) = surface {
                let surface_id = crate::host::SurfaceId(surface);
                if let Some(record) = self.host.surfaces.get_mut(&surface_id) {
                    record.announced = false;
                }
                self.host.drop_idle_cache(surface_id);
                self.push_v2_lifecycle(V2Event::SurfaceDestroy {
                    instance_generation: self.wm.instance_generation,
                    surface,
                    xid,
                    window_generation: identity,
                    window_owner_ref,
                });
            }
        }
    }

    /// Emit `SURFACE_UPSERT` for a mapped root-child surface in a v2 instance.
    pub(crate) fn wm_surface_upserted(
        &mut self,
        xid: u32,
        surface: u64,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        stacking: u32,
        override_redirect: bool,
    ) {
        if self.abi_major != 2 {
            return;
        }
        let Some(window) = self.windows.get(&xid) else {
            return;
        };
        let window_generation = window.identity;
        let window_owner_ref = window.creator_ref;
        let transient_atom = self.atoms.id(b"WM_TRANSIENT_FOR");
        let transient = transient_atom
            .and_then(|atom| {
                window
                    .properties
                    .get(&atom)
                    .filter(|property| property.format == 32 && property.data.len() >= 4)
                    .map(|property| {
                        u32::from_le_bytes([
                            property.data[0],
                            property.data[1],
                            property.data[2],
                            property.data[3],
                        ])
                    })
            })
            .and_then(|transient_xid| {
                self.windows
                    .get(&transient_xid)
                    .map(|transient| (transient_xid, transient.identity))
            });
        let flags = if override_redirect {
            SURFACE_FLAG_OVERRIDE_REDIRECT
        } else {
            0
        };
        if let Some(record) = self.host.surfaces.get_mut(&crate::host::SurfaceId(surface)) {
            // Announced means "the host already dequeued this generation's
            // UPSERT"; the notification committed now may still sit in the
            // queue or the backlog (C-V2-LIFECYCLE).
            record.announced = false;
        }
        self.push_v2_lifecycle(V2Event::SurfaceUpsert {
            instance_generation: self.wm.instance_generation,
            surface,
            xid,
            window_generation,
            window_owner_ref,
            x,
            y,
            width,
            height,
            stacking,
            flags,
            transient,
        });
    }

    /// Emit `SURFACE_HIDE` for an unmapped root-child surface in a v2 instance.
    pub(crate) fn wm_surface_hidden(&mut self, xid: u32, surface: u64) {
        if self.abi_major != 2 {
            return;
        }
        let (window_generation, window_owner_ref) = self
            .windows
            .get(&xid)
            .map(|window| (window.identity, window.creator_ref))
            .unwrap_or((0, 0));
        if let Some(record) = self.host.surfaces.get_mut(&crate::host::SurfaceId(surface)) {
            record.announced = false;
        }
        self.push_v2_lifecycle(V2Event::SurfaceHide {
            instance_generation: self.wm.instance_generation,
            surface,
            xid,
            window_generation,
            window_owner_ref,
        });
    }

    /// Protected root management property: only the XWM role may write
    /// or delete it.
    pub(crate) fn protected_root_property(&self, atom: u32) -> bool {
        matches!(
            self.atoms.name(atom),
            Some(
                b"_NET_SUPPORTING_WM_CHECK"
                    | b"_NET_SUPPORTED"
                    | b"_NET_CLIENT_LIST"
                    | b"_NET_CLIENT_LIST_STACKING"
                    | b"_NET_ACTIVE_WINDOW"
                    | b"_NET_CURRENT_DESKTOP"
                    | b"_NET_NUMBER_OF_DESKTOPS"
            )
        )
    }

    /// `_NET_WM_DESKTOP` lives on a managed client window and is role-only.
    pub(crate) fn is_net_wm_desktop(&self, atom: u32) -> bool {
        self.atoms.name(atom) == Some(b"_NET_WM_DESKTOP")
    }

    /// Whether an ordinary connection may not touch this property on `window`.
    /// The XWM role owns the root management properties and every managed
    /// client's `_NET_WM_DESKTOP`; ordinary clients keep their own window
    /// properties such as `_NET_WM_NAME`.
    pub(crate) fn property_write_denied(&self, id: ClientId, window: u32, atom: u32) -> bool {
        if !self.xwm_enabled() || self.is_xwm_client(id) {
            return false;
        }
        if window == self.root {
            return self.protected_root_property(atom);
        }
        self.is_net_wm_desktop(atom) && self.windows.contains_key(&window)
    }

    /// `WM_S0` and `_NET_WM_CM_S0` ownership is restricted to the unique XWM
    /// role connection.
    pub(crate) fn selection_owner_denied(&self, id: ClientId, selection: u32) -> bool {
        if !self.xwm_enabled() || self.is_xwm_client(id) {
            return false;
        }
        matches!(
            self.atoms.name(selection),
            Some(b"WM_S0" | b"_NET_WM_CM_S0")
        )
    }

    fn state_bit(&self, atom: u32) -> Option<u32> {
        match self.atoms.name(atom)? {
            b"_NET_WM_STATE_FULLSCREEN" => Some(STATE_FULLSCREEN),
            b"_NET_WM_STATE_MAXIMIZED_VERT" => Some(STATE_MAXIMIZED_VERT),
            b"_NET_WM_STATE_MAXIMIZED_HORZ" => Some(STATE_MAXIMIZED_HORZ),
            b"_NET_WM_STATE_HIDDEN" => Some(STATE_HIDDEN),
            b"_NET_WM_STATE_DEMANDS_ATTENTION" => Some(STATE_DEMANDS_ATTENTION),
            _ => None,
        }
    }

    /// A root `_NET_WM_STATE` ClientMessage is a policy request only for a
    /// supported action, source indication, managed target and distinct
    /// supported state atoms; every other payload is a wire-level no-op.
    fn parse_state_message(&self, order: ByteOrder, event: &[u8]) -> Option<StateMessage> {
        let xid = order.u32([event[4], event[5], event[6], event[7]]);
        let action = order.u32([event[12], event[13], event[14], event[15]]);
        let first = order.u32([event[16], event[17], event[18], event[19]]);
        let second = order.u32([event[20], event[21], event[22], event[23]]);
        let source = order.u32([event[24], event[25], event[26], event[27]]);
        if action > 2 || source > 2 || !self.managed_window(xid) {
            return None;
        }
        let first_bit = self.state_bit(first)?;
        let mask = if second == 0 {
            first_bit
        } else {
            let second_bit = self.state_bit(second)?;
            if second_bit == first_bit {
                return None;
            }
            first_bit | second_bit
        };
        Some(StateMessage { xid, action, mask })
    }

    /// Inspect a `SendEvent` ClientMessage to the root for EWMH/ICCCM window
    /// policy input.  The wire `SendEvent` still succeeds unchanged.
    pub(crate) fn wm_client_message(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        event: &[u8],
    ) {
        if !self.xwm_enabled() || event.len() != 32 || event[1] != 32 {
            return;
        }
        let type_atom = order.u32([event[8], event[9], event[10], event[11]]);
        let Some(type_name) = self.atoms.name(type_atom).map(<[u8]>::to_vec) else {
            return;
        };
        match type_name.as_slice() {
            b"_NET_WM_STATE" => {
                if let Some(message) = self.parse_state_message(order, event) {
                    let xid = message.xid;
                    if let Some(geometry) = self.window_root_geometry(xid) {
                        let _ = self.queue_window_request(
                            id,
                            sequence,
                            xid,
                            REQUEST_KIND_EWMH_STATE,
                            message.action,
                            message.mask,
                            geometry,
                        );
                    }
                }
            }
            b"WM_CHANGE_STATE" => {
                let xid = order.u32([event[4], event[5], event[6], event[7]]);
                let state = order.u32([event[12], event[13], event[14], event[15]]);
                if state == 3 && self.managed_window(xid) {
                    if let Some(geometry) = self.window_root_geometry(xid) {
                        let _ = self.queue_window_request(
                            id,
                            sequence,
                            xid,
                            REQUEST_KIND_EWMH_STATE,
                            1,
                            STATE_HIDDEN,
                            geometry,
                        );
                    }
                }
            }
            b"_NET_ACTIVE_WINDOW" => {
                let xid = order.u32([event[4], event[5], event[6], event[7]]);
                let source = order.u32([event[12], event[13], event[14], event[15]]);
                if source <= 2 && self.managed_window(xid) {
                    if let Some(geometry) = self.window_root_geometry(xid) {
                        let _ = self.queue_window_request(
                            id,
                            sequence,
                            xid,
                            REQUEST_KIND_ACTIVATE,
                            0,
                            0,
                            geometry,
                        );
                    }
                }
            }
            b"_NET_CLOSE_WINDOW" => {
                let xid = order.u32([event[4], event[5], event[6], event[7]]);
                let Some(window) = self.windows.get(&xid) else {
                    return;
                };
                if !self.managed_window(xid) {
                    return;
                }
                let window_generation = window.identity;
                let window_owner_ref = window.creator_ref;
                // Every close request carries its own monotonic request id so
                // a host can associate, deduplicate and trace it.
                let request_id = self.wm.next_request_id;
                let close = WindowCloseRequest {
                    protocol: CLOSE_PROTOCOL_EWMH,
                    instance_generation: self.wm.instance_generation,
                    request_id,
                    window_generation,
                    window_owner_ref,
                    request_client_ref: self
                        .clients
                        .get(&id)
                        .map(|client| client.connection_ref)
                        .unwrap_or(0),
                    xid,
                    monotonic_ns: self.wm.now_ns(),
                };
                if self.push_v2_event(V2Event::WindowCloseRequest(close)) {
                    self.wm.next_request_id = request_id + 1;
                }
            }
            _ => {}
        }
    }

    /// Enforce the separate `max_xwm_resources` sub-quota for the XWM role.
    /// Every resource family the role can create counts, so no creation path
    /// can spend instance quota the sub-quota does not see.
    pub(crate) fn xwm_resource_room(&self, id: ClientId) -> bool {
        if !self.is_xwm_client(id) || self.xwm_max_resources == 0 {
            return true;
        }
        self.xwm_resource_count(id) < self.xwm_max_resources
    }

    fn xwm_resource_count(&self, id: ClientId) -> usize {
        let mut count = self
            .windows
            .values()
            .filter(|window| window.owner == Some(id))
            .count();
        count += self
            .pixmaps
            .values()
            .filter(|pixmap| pixmap.owner == id)
            .count();
        count += self.gcs.values().filter(|gc| gc.owner == id).count();
        count += self
            .colormaps
            .values()
            .filter(|map| map.owner == id)
            .count();
        count += self.fonts.values().filter(|font| font.owner == id).count();
        count += self
            .cursors
            .values()
            .filter(|cursor| cursor.image.owner == id)
            .count();
        count += self
            .pictures
            .values()
            .filter(|picture| picture.owner == id)
            .count();
        count += self
            .glyph_sets
            .values()
            .filter(|set| set.owner == id)
            .count();
        count += self
            .regions
            .values()
            .filter(|region| region.owner == id)
            .count();
        count += self
            .damage_monitors
            .values()
            .filter(|monitor| monitor.owner == id)
            .count();
        count += self
            .present_contexts
            .values()
            .filter(|context| context.owner == id)
            .count();
        count += self
            .sync
            .counters
            .values()
            .filter(|record| record.owner == id)
            .count();
        count += self
            .sync
            .fences
            .values()
            .filter(|record| record.owner == id)
            .count();
        count += self
            .sync
            .syncobjs
            .values()
            .filter(|record| record.owner == id)
            .count();
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v2_server(max_pending_events: usize, max_windows: usize) -> Server {
        let mut config = crate::server::ServerConfig::new(b"wm-queue".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = max_pending_events;
        config.max_windows = max_windows;
        Server::new(config).expect("v2 instance")
    }

    fn upsert(surface: u64, stacking: u32, xid: u32) -> V2Event {
        V2Event::SurfaceUpsert {
            instance_generation: 1,
            surface,
            xid,
            window_generation: 1,
            window_owner_ref: 0,
            x: 0,
            y: 0,
            width: 4,
            height: 4,
            stacking,
            flags: 0,
            transient: None,
        }
    }

    fn hide(surface: u64, xid: u32) -> V2Event {
        V2Event::SurfaceHide {
            instance_generation: 1,
            surface,
            xid,
            window_generation: 1,
            window_owner_ref: 0,
        }
    }

    fn destroy(surface: u64, xid: u32) -> V2Event {
        V2Event::SurfaceDestroy {
            instance_generation: 1,
            surface,
            xid,
            window_generation: 1,
            window_owner_ref: 0,
        }
    }

    fn deliver_one(server: &mut Server) -> V2Event {
        server.pop_v2_event().expect("a committed event").event
    }

    /// A batch larger than the queue commits atomically: the queue takes `N`,
    /// the ordered remainder waits in the backlog, and `Q + S` stays inside
    /// `N + 2W` (C-V2-LIFECYCLE capacity).
    #[test]
    fn lifecycle__batch_remainder_waits_in_the_backlog_and_drains_in_order() {
        let mut server = v2_server(1, 8);
        assert!(server.begin_lifecycle_transaction(&[]));
        let order = [9u32, 3, 7, 1, 5, 2];
        for (index, xid) in order.iter().enumerate() {
            server.push_v2_lifecycle(destroy(index as u64 + 1, *xid));
        }
        server.commit_lifecycle_transaction();
        assert_eq!(server.dequeueable_events(), 1, "Q is the queue bound");
        assert_eq!(server.backlog_events(), 5, "S holds the batch remainder");
        let n = server.host.limits.max_pending_events;
        let w = server.max_windows;
        assert!(server.dequeueable_events() <= n);
        assert!(server.backlog_events() <= 2 * w);
        assert!(server.dequeueable_events() + server.backlog_events() <= n + 2 * w);
        // Ties by XID: ascending delivery order, one read at a time.
        for xid in [1u32, 2, 3, 5, 7, 9] {
            match deliver_one(&mut server) {
                V2Event::SurfaceDestroy { xid: delivered, .. } => assert_eq!(delivered, xid),
                other => panic!("unexpected {other:?}"),
            }
            assert!(server.dequeueable_events() <= n);
            assert!(server.dequeueable_events() + server.backlog_events() <= n + 2 * w);
        }
        assert_eq!(server.backlog_events(), 0);
        assert!(server.peek_v2_event().is_none());
    }

    /// A transaction reserves its whole batch before committing: a full queue
    /// with no droppable frame holds it back, a batch with one free slot puts
    /// its remainder in the backlog, and no identity is counted twice
    /// (C-V2-LIFECYCLE capacity).
    #[test]
    fn lifecycle__a_waiting_batch_holds_back_the_next_transaction() {
        let mut server = v2_server(1, 8);
        assert!(server.begin_lifecycle_transaction(&[]));
        server.push_v2_lifecycle(upsert(1, 0, 10));
        server.push_v2_lifecycle(upsert(2, 1, 11));
        server.commit_lifecycle_transaction();
        assert_eq!(server.dequeueable_events(), 1);
        assert_eq!(server.backlog_events(), 1, "one batch remainder, not two");
        // The remainder owns the next slot and the queue is full: a further
        // transaction has no room and must not commit.
        assert!(!server.begin_lifecycle_transaction(&[]));
        assert!(!server.lifecycle_admission_open());
        let first = deliver_one(&mut server);
        assert!(matches!(first, V2Event::SurfaceUpsert { surface: 1, .. }));
        assert_eq!(server.backlog_events(), 0, "the backlog backfills the slot");
        assert_eq!(server.dequeueable_events(), 1);
        assert!(
            !server.begin_lifecycle_transaction(&[]),
            "the slot is taken"
        );
        let second = deliver_one(&mut server);
        assert!(matches!(second, V2Event::SurfaceUpsert { surface: 2, .. }));
        assert!(server.begin_lifecycle_transaction(&[]));
        server.push_v2_lifecycle(upsert(3, 2, 12));
        server.commit_lifecycle_transaction();
        let last = deliver_one(&mut server);
        assert!(matches!(last, V2Event::SurfaceUpsert { surface: 3, .. }));
    }

    /// One batch touches at most the union of the pre- and post-commit window
    /// sets, so its notifications stay inside `2W` and each identity carries
    /// one notification only (no double counting on `Q + S`).
    #[test]
    fn lifecycle__commit_counts_every_identity_once_within_two_windows() {
        let max_windows = 8;
        let mut server = v2_server(1, max_windows);
        assert!(server.begin_lifecycle_transaction(&[]));
        for index in 0..max_windows {
            server.push_v2_lifecycle(destroy(index as u64 + 1, index as u32 + 1));
        }
        // An identity that hid and then retired still carries one `DESTROY`.
        server.push_v2_lifecycle(hide(1, 1));
        server.commit_lifecycle_transaction();
        let committed = server.dequeueable_events() + server.backlog_events();
        assert_eq!(committed, max_windows, "one notification per identity");
        assert!(server.backlog_events() <= 2 * max_windows);
        assert!(server.dequeueable_events() + server.backlog_events() <= 1 + 2 * max_windows);
        let mut delivered = 0;
        while server.pop_v2_event().is_some() {
            delivered += 1;
            assert!(server.dequeueable_events() <= 1);
            assert!(server.backlog_events() <= 2 * max_windows);
        }
        assert_eq!(
            delivered, committed,
            "every counted notification is delivered"
        );
    }

    /// Within one batch `HIDE`/`DESTROY` come first in pre-commit stacking
    /// order and `UPSERT` follows in post-commit stacking order; one identity
    /// carries at most one notification (C-V2-LIFECYCLE order).
    #[test]
    fn lifecycle__batch_order_is_stacking_then_xid() {
        let mut server = v2_server(8, 8);
        assert!(server.begin_lifecycle_transaction(&[]));
        server.push_v2_lifecycle(upsert(3, 4, 30));
        server.push_v2_lifecycle(hide(2, 20));
        server.push_v2_lifecycle(destroy(1, 12));
        server.push_v2_lifecycle(upsert(4, 0, 40));
        // The same identity is re-announced inside the batch: newest wins.
        server.push_v2_lifecycle(upsert(3, 5, 30));
        server.commit_lifecycle_transaction();
        let mut tags = Vec::new();
        while let Some(queued) = server.pop_v2_event() {
            tags.push(match queued.event {
                V2Event::SurfaceDestroy { surface, .. } => (0u8, surface),
                V2Event::SurfaceHide { surface, .. } => (1, surface),
                V2Event::SurfaceUpsert { surface, .. } => (2, surface),
                _ => (9, 0),
            });
        }
        assert_eq!(
            tags,
            vec![(0, 1), (1, 2), (2, 4), (2, 3)],
            "destroys and hides first, then upserts from the bottom of the stack"
        );
    }
}
