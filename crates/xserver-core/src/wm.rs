//! ABI major 2 window/XWM policy state (X02 · ICCCM, EWMH and host XWM).
//!
//! The compositor owns window policy: `libxserver` records managed window
//! requests, hands them to the host as `WINDOW_REQUEST`/`WINDOW_CLOSE_REQUEST`
//! events, and commits the host's `xsv_resolve_window_v2` decision.  Wire
//! requests from the unique XWM role connection commit directly; ordinary
//! application requests on a managed root child are deferred until resolved.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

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
    pub xid: u32,
    pub monotonic_ns: u64,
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
    },
    SurfaceDestroy {
        instance_generation: u64,
        surface: u64,
        xid: u32,
        window_generation: u64,
    },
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
    next_request_id: u64,
    next_event_sequence: u64,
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
        let sequence = self.wm.next_event_sequence;
        self.wm.next_event_sequence = sequence.wrapping_add(1);
        let monotonic_ns = self.wm.now_ns();
        self.wm.events.push_back(QueuedV2Event {
            sequence,
            monotonic_ns,
            event,
        });
        true
    }

    pub fn peek_v2_event(&self) -> Option<QueuedV2Event> {
        self.wm.events.front().cloned()
    }

    pub fn pop_v2_event(&mut self) -> Option<QueuedV2Event> {
        self.wm.events.pop_front()
    }

    /// Enqueue one policy request for a managed window.  Returns the request
    /// id, or `None` when the v2 event queue is full.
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

    /// Defer an ordinary application `MapWindow` on a managed window.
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
        Some(
            self.queue_window_request(id, sequence, xid, REQUEST_KIND_MAP, 0, 0, geometry)
                .is_some(),
        )
    }

    /// Defer an ordinary application `ConfigureWindow` that changes managed
    /// geometry.  Returns `Some(true)` when the request was queued, `Some(false)`
    /// when the queue is full (answer `BadAlloc`), `None` to commit directly.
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
        let pending = self.wm.pending.remove(&result.request_id).expect("pending");
        // A window destroyed or recreated since the request makes it stale.
        let live_identity = self.windows.get(&result.xid).map(|window| window.identity);
        if live_identity != Some(pending.request.window_generation) {
            self.wm.retired.insert(
                result.request_id,
                RetiredRequest {
                    instance_generation: self.wm.instance_generation,
                    xid: result.xid,
                    window_generation: pending.request.window_generation,
                    stale: true,
                },
            );
            self.cancel_requests_for_window(result.xid);
            return V2_STALE;
        }
        self.wm.retired.insert(
            result.request_id,
            RetiredRequest {
                instance_generation: self.wm.instance_generation,
                xid: result.xid,
                window_generation: pending.request.window_generation,
                stale: false,
            },
        );
        if result.decision == 0 {
            self.reject_window_request(&pending, result);
        } else {
            self.accept_window_request(&pending, result);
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

    /// Cancel pending requests for a window that was destroyed (or recreated).
    pub(crate) fn cancel_requests_for_window(&mut self, xid: u32) {
        let ids: Vec<u64> = self
            .wm
            .pending
            .iter()
            .filter(|(_, pending)| pending.request.xid == xid)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(pending) = self.wm.pending.remove(&id) {
                self.wm.retired.insert(
                    id,
                    RetiredRequest {
                        instance_generation: self.wm.instance_generation,
                        xid,
                        window_generation: pending.request.window_generation,
                        stale: true,
                    },
                );
            }
        }
        self.wm.window_states.remove(&xid);
    }

    /// Connection teardown: release the XWM role and cancel its requests, and
    /// cancel requests submitted by a closing application.
    pub(crate) fn wm_client_gone(&mut self, id: ClientId) {
        if self.wm.xwm == Some(id) {
            self.wm.xwm = None;
            // The role-owned root properties and policy state do not outlive
            // the XWM; a new XWM starts from the live compositor tree (X02).
            self.release_xwm_root_state();
        }
        let ids: Vec<u64> = self
            .wm
            .pending
            .iter()
            .filter(|(_, pending)| pending.client == id)
            .map(|(id, _)| *id)
            .collect();
        for request_id in ids {
            if let Some(pending) = self.wm.pending.remove(&request_id) {
                self.wm.retired.insert(
                    request_id,
                    RetiredRequest {
                        instance_generation: self.wm.instance_generation,
                        xid: pending.request.xid,
                        window_generation: pending.request.window_generation,
                        stale: true,
                    },
                );
            }
        }
    }

    /// Emit the v2 surface events and retire a destroyed window's policy state.
    pub(crate) fn wm_window_destroyed(&mut self, xid: u32, identity: u64, surface: Option<u64>) {
        self.cancel_requests_for_window(xid);
        if self.abi_major == 2 {
            if let Some(surface) = surface {
                self.push_v2_event(V2Event::SurfaceDestroy {
                    instance_generation: self.wm.instance_generation,
                    surface,
                    xid,
                    window_generation: identity,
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
        self.push_v2_event(V2Event::SurfaceUpsert {
            instance_generation: self.wm.instance_generation,
            surface,
            xid,
            window_generation,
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
        let window_generation = self
            .windows
            .get(&xid)
            .map(|window| window.identity)
            .unwrap_or(0);
        self.push_v2_event(V2Event::SurfaceHide {
            instance_generation: self.wm.instance_generation,
            surface,
            xid,
            window_generation,
        });
    }

    /// Protected root management property (X02): only the XWM role may write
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
    /// properties such as `_NET_WM_NAME` (X02).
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
    /// policy input (X02).  The wire `SendEvent` still succeeds unchanged.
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
                // Every close request carries its own monotonic request id so
                // a host can associate, deduplicate and trace it (X02).
                let request_id = self.wm.next_request_id;
                let close = WindowCloseRequest {
                    protocol: CLOSE_PROTOCOL_EWMH,
                    instance_generation: self.wm.instance_generation,
                    request_id,
                    window_generation,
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
    /// can spend instance quota the sub-quota does not see (X02).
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
        count
    }
}
