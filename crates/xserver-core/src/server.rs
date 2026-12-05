//! Minimal X11 core sessions (C-4 - C-13) driven over local Unix streams.
//!
//! G2 owners adopt streams and call `run_until_idle`.  The embedded host
//! (G3) instead drives `dispatch` with a work budget and drains host events;
//! both share the same request handling, so resources, commits, and cleanup
//! mean the same thing in either mode.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Instant;

use xserver_wire::generated::core::{
    decode_change_gc_request, decode_change_property_request,
    decode_change_window_attributes_request, decode_clear_area_request,
    decode_configure_window_request, decode_create_gc_request, decode_create_pixmap_request,
    decode_create_window_request, decode_delete_property_request, decode_destroy_window_request,
    decode_free_gc_request, decode_free_pixmap_request, decode_get_geometry_request,
    decode_get_image_request, decode_get_property_request, decode_get_selection_owner_request,
    decode_get_window_attributes_request, decode_grab_server_request, decode_intern_atom_request,
    decode_list_fonts_with_info_request, decode_map_subwindows_request, decode_map_window_request,
    decode_poly_fill_arc_request, decode_poly_fill_rectangle_request, decode_put_image_request,
    decode_query_colors_request, decode_query_extension_request, decode_ungrab_server_request,
    decode_unmap_window_request, encode_get_geometry_reply, encode_get_image_reply,
    encode_get_property_reply, encode_get_selection_owner_reply,
    encode_get_window_attributes_reply, encode_intern_atom_reply,
    encode_list_fonts_with_info_reply, encode_query_colors_reply, encode_query_extension_reply,
    CreateGCRequest, GetGeometryReply, GetImageReply, GetPropertyReply, GetSelectionOwnerReply,
    GetWindowAttributesReply, InternAtomReply, ListFontsWithInfoReply, QueryColorsReply,
    QueryExtensionReply, CONFIG_WINDOW_MASK_DEFINED, CONFIG_WINDOW_SIBLING,
    CONFIG_WINDOW_STACK_MODE, CW_BACK_PIXEL, CW_BACK_PIXMAP, CW_BIT_GRAVITY, CW_BORDER_PIXEL,
    CW_COLORMAP, CW_EVENT_MASK, CW_MASK_DEFINED, CW_OVERRIDE_REDIRECT, ERROR_ALLOC, ERROR_ATOM,
    ERROR_COLORMAP, ERROR_DRAWABLE, ERROR_GCONTEXT, ERROR_IDCHOICE, ERROR_IMPLEMENTATION,
    ERROR_LENGTH, ERROR_MATCH, ERROR_PIXMAP, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
    EVENT_MASK_EXPOSURE, EVENT_MASK_PROPERTY_CHANGE, GC_BACKGROUND, GC_FOREGROUND, GC_FUNCTION,
    GC_MASK_DEFINED, GC_PLANE_MASK, RGB,
};
use xserver_wire::generated::extension::{
    decode_echo32_request, decode_get_version_request, decode_get_xidlist_request,
    decode_get_xidrange_request, encode_echo32_reply, encode_get_version_reply,
    encode_get_xidlist_reply, encode_get_xidrange_reply, Echo32Reply, GetVersionReply,
    GetXIDListReply, GetXIDRangeReply,
};
use xserver_wire::semantics::encode_error;
use xserver_wire::{
    ByteOrder, FrameDecoder, FramePoll, SetupPoll, WireErrorKind, ADVERTISED_REQUEST_UNITS,
};

use crate::bitmap::Bitmap;
use crate::draw::{depth_mask, fill_arcs, fill_rectangles, Arc, Gc, Rect, PIXEL_MASK};
use crate::host::{HostState, Limits};
use crate::poll::PollSet;
use crate::present::{PresentContext, PresentWork, RetainedSource};
use crate::registry::{test_extension, ExtensionKind, ExtensionRegistry, RegistryError};
use crate::render::{Picture, RetiredPixmap};
use crate::setup;
use crate::shape::ShapeState;

pub type ClientId = u64;

pub(crate) const STRUCTURE_NOTIFY: u32 = 1 << 17;
pub(crate) const SUBSTRUCTURE_NOTIFY: u32 = 1 << 19;
pub(crate) const SUPPORTED_CW: u32 = CW_BACK_PIXMAP
    | CW_BACK_PIXEL
    | CW_BORDER_PIXEL
    | CW_BIT_GRAVITY
    | CW_OVERRIDE_REDIRECT
    | CW_EVENT_MASK
    | CW_COLORMAP;
/// `ChangeWindowAttributes` keeps the G2 attribute set; the startup extras
/// are creation-time operands only (C-53).
pub(crate) const SUPPORTED_CW_CHANGE: u32 =
    CW_BACK_PIXEL | CW_BORDER_PIXEL | CW_OVERRIDE_REDIRECT | CW_EVENT_MASK;
pub(crate) const SUPPORTED_GC: u32 = GC_FUNCTION | GC_PLANE_MASK | GC_FOREGROUND | GC_BACKGROUND;
/// The startup upload shape frozen by C-51.
const PUT_IMAGE_WIDTH: u16 = 48;
const PUT_IMAGE_HEIGHT: u16 = 32;
const XID_MASK: u32 = 0x0003_FFFF;
const XID_BASE_START: u32 = 0x0100_0000;
/// Unconsumed XC-MISC grants per connection (C-35).
const XID_GRANT_LIMIT: usize = 4096;
/// Most IDs one XC-MISC reply may grant (C-35).
const XID_GRANT_PER_REPLY: usize = 256;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientState {
    AwaitingSetup,
    Active,
    Closing,
}

pub(crate) struct Client {
    pub(crate) stream: UnixStream,
    pub(crate) order: Option<ByteOrder>,
    pub(crate) decoder: FrameDecoder,
    pub(crate) output: Vec<u8>,
    pub(crate) output_pos: usize,
    /// Next request sequence, starting at one after setup.
    pub(crate) sequence: u16,
    /// Last completely processed request sequence.
    pub(crate) last_sequence: u16,
    pub(crate) base: u32,
    pub(crate) mask: u32,
    pub(crate) state: ClientState,
    /// Queued output exceeded the configured bound; disconnect after cleanup.
    pub(crate) overflow: bool,
    /// `EPOLLOUT` interest is currently enabled for this client.
    pub(crate) wants_write: bool,
    /// `EPOLLIN` interest is currently enabled for this client.
    pub(crate) wants_read: bool,
    /// IDs reserved by XC-MISC replies that no successful create consumed.
    /// Dropping the client drops them with its allocation (C-35).
    pub(crate) grants: BTreeSet<u32>,
    /// Last `XFIXES` version this connection negotiated (C-72).
    pub(crate) xfixes_version: Option<(u16, u16)>,
    /// Last `DAMAGE` version this connection negotiated (C-77).
    pub(crate) damage_version: Option<(u16, u16)>,
    /// Last `Present` version this connection negotiated (C-103).
    pub(crate) present_version: Option<(u32, u32)>,
}

pub(crate) struct Window {
    /// Instance-unique identity; a replacement using the same XID gets a new
    /// one, so queued deliveries never follow XID reuse (C-110).
    pub(crate) identity: u64,
    pub(crate) parent: u32,
    pub(crate) owner: Option<ClientId>,
    pub(crate) x: i16,
    pub(crate) y: i16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) border_width: u16,
    pub(crate) depth: u8,
    pub(crate) input_only: bool,
    pub(crate) mapped: bool,
    pub(crate) override_redirect: bool,
    /// Creation-time `BitGravity`; C-53 windows omit it and report Forget.
    pub(crate) bit_gravity: u8,
    pub(crate) background_pixel: u32,
    pub(crate) border_pixel: u32,
    /// `BackgroundPixmap=None`: clearing leaves pixels untouched (C-54).
    pub(crate) background_none: bool,
    /// Committed window properties keyed by atom; format-16/32 payloads are
    /// kept canonical (little endian) so replies re-encode in the reader's
    /// order (C-49).
    pub(crate) properties: BTreeMap<u32, Property>,
    pub(crate) selections: BTreeMap<ClientId, u32>,
    pub(crate) children: Vec<u32>,
    pub(crate) pixels: Vec<u32>,
    /// Surface identity for a root-child `InputOutput` window (C-16).
    pub(crate) surface: Option<crate::host::SurfaceId>,
    /// Client shape regions and per-connection notification selections (C-39).
    pub(crate) shape: ShapeState,
}

pub(crate) struct Pixmap {
    pub(crate) owner: ClientId,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) depth: u8,
    /// Depth-24 storage; empty for a depth-1 bitmap.  Shared so a queued
    /// Present operation keeps reading the admitted pixels after the XID is
    /// freed or reused (C-108).
    pub(crate) pixels: Rc<RefCell<Vec<u32>>>,
    /// Depth-1 storage; `None` for a depth-24 pixmap.
    pub(crate) bitmap: Option<Bitmap>,
    /// Bytes charged against the pixel budget.
    pub(crate) bytes: usize,
}

pub(crate) struct GcResource {
    pub(crate) owner: ClientId,
    pub(crate) gc: Gc,
    /// Drawable depth the GC was created with; drawing elsewhere yields
    /// `BadMatch` (C-36).
    pub(crate) depth: u8,
    /// Snapshot installed by `SetGCClipRegion` with its signed origin (C-76).
    pub(crate) region_clip: Option<GcRegionClip>,
}

#[derive(Clone, Debug)]
pub(crate) struct GcRegionClip {
    pub(crate) region: crate::region::Region,
    pub(crate) x: i32,
    pub(crate) y: i32,
}
/// One stored window property: type atom, element width, and payload.
#[derive(Clone, Debug)]
pub(crate) struct Property {
    pub(crate) type_atom: u32,
    pub(crate) format: u8,
    pub(crate) data: Vec<u8>,
}

pub(crate) struct CreateWindowEvent {
    pub(crate) parent: u32,
    pub(crate) window: u32,
    pub(crate) x: i16,
    pub(crate) y: i16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) border_width: u16,
    pub(crate) override_redirect: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct ClipRect {
    pub(crate) x0: i32,
    pub(crate) y0: i32,
    pub(crate) x1: i32,
    pub(crate) y1: i32,
}

impl ClipRect {
    pub(crate) fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

/// Server construction settings. `registry` is sealed before the first client.
pub struct ServerConfig {
    pub cookie: Vec<u8>,
    pub registry: ExtensionRegistry,
    pub root_width: u16,
    pub root_height: u16,
    pub max_request_units: u16,
    pub max_clients: usize,
    /// Allocation mask advertised in setup.  The core default is the 18-bit
    /// mask; shrinking it lets tests reach allocation exhaustion.
    pub xid_mask: u32,
    /// Host-facing limits; only the embedded mode uses them.
    pub limits: Limits,
    pub embedded: bool,
}

impl ServerConfig {
    pub fn new(cookie: impl Into<Vec<u8>>) -> Self {
        Self {
            cookie: cookie.into(),
            registry: ExtensionRegistry::new(),
            root_width: 640,
            root_height: 480,
            max_request_units: ADVERTISED_REQUEST_UNITS,
            max_clients: 64,
            xid_mask: XID_MASK,
            limits: Limits::default(),
            embedded: false,
        }
    }

    /// Register the G2 test extension before service starts (C-9, C-10).
    pub fn with_test_extension(mut self) -> Self {
        self.registry = ExtensionRegistry::new();
        self.registry
            .register(test_extension())
            .expect("test extension descriptor is valid");
        self
    }
}

#[derive(Debug)]
pub enum ServerError {
    Registry(RegistryError),
    Io(std::io::Error),
    TooManyClients,
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Registry(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::TooManyClients => write!(f, "client limit reached"),
        }
    }
}

impl std::error::Error for ServerError {}

impl From<RegistryError> for ServerError {
    fn from(error: RegistryError) -> Self {
        Self::Registry(error)
    }
}

impl From<std::io::Error> for ServerError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

pub struct Server {
    pub(crate) cookie: Vec<u8>,
    pub(crate) registry: ExtensionRegistry,
    pub(crate) root: u32,
    pub(crate) root_width: u16,
    pub(crate) root_height: u16,
    pub(crate) max_request_units: u16,
    pub(crate) max_clients: usize,
    pub(crate) xid_mask: u32,
    pub(crate) windows: BTreeMap<u32, Window>,
    pub(crate) pixmaps: BTreeMap<u32, Pixmap>,
    pub(crate) gcs: BTreeMap<u32, GcResource>,
    /// RENDER pictures by owner XID (C-64).
    pub(crate) pictures: BTreeMap<u32, Picture>,
    /// Pixmaps freed while a picture still names their pixels (C-64).
    pub(crate) retired_pixmaps: BTreeMap<u64, RetiredPixmap>,
    pub(crate) next_retired_pixmap: u64,
    pub(crate) next_window_identity: u64,
    pub(crate) clients: BTreeMap<ClientId, Client>,
    pub(crate) next_client_id: ClientId,
    /// Host-facing surfaces, events, leases, and seat state.
    pub(crate) host: HostState,
    /// Borrowed level-triggered descriptor; only in embedded mode.
    pub(crate) poll: Option<PollSet>,
    /// Window pixels, pixmap storage, interned atom names and property
    /// payloads retained in bytes (C-25).
    pub(crate) retained_bytes_used: usize,
    /// XFIXES region values owned by their creating connection (C-73, C-75).
    pub(crate) regions: BTreeMap<u32, crate::xfixes::RegionResource>,
    /// DAMAGE monitors, including their per-level accumulation (C-78–C-81).
    pub(crate) damage_monitors: BTreeMap<u32, crate::damage::DamageMonitor>,
    /// Present event selection contexts by client-owned context XID (C-104).
    pub(crate) present_contexts: BTreeMap<u32, PresentContext>,
    /// Queued Present operations ordered by due tick then request order.
    pub(crate) present_work: Vec<PresentWork>,
    /// Admitted pixmap allocations still read by queued work (C-108, C-25).
    pub(crate) present_retained: BTreeMap<usize, RetainedSource>,
    /// Instance creation time for the software presentation clock (C-107).
    pub(crate) present_epoch: Instant,
    pub(crate) present_next_order: u64,
    /// Predefined and interned atoms shared by every connection (C-47).
    pub(crate) atoms: crate::atoms::Atoms,
    /// Logical X server time handed to events; one tick per request (C-50).
    pub(crate) now: u32,
}

impl Server {
    pub fn new(config: ServerConfig) -> Result<Self, ServerError> {
        let mut registry = config.registry;
        if !registry.is_sealed() {
            registry.seal()?;
        }
        // Advertise only complete implementations (C-9, C-33).  Registration
        // still accepts metadata-only descriptors so G2 allocation rules keep
        // their frozen verdicts, but such a registry cannot serve clients.
        if let Some(incomplete) = registry
            .extensions()
            .iter()
            .find(|extension| !extension.descriptor.is_complete())
        {
            return Err(ServerError::Registry(
                RegistryError::IncompleteImplementation {
                    name: incomplete.descriptor.name.clone(),
                },
            ));
        }
        let root = setup::ROOT_WINDOW;
        let width = config.root_width;
        let height = config.root_height;
        let root_window = Window {
            identity: 1,
            parent: root,
            owner: None,
            x: 0,
            y: 0,
            width,
            height,
            border_width: 0,
            depth: 24,
            input_only: false,
            mapped: true,
            override_redirect: false,
            bit_gravity: 0,
            background_pixel: 0,
            border_pixel: 0,
            selections: BTreeMap::new(),
            children: Vec::new(),
            pixels: vec![0; width as usize * height as usize],
            surface: None,
            shape: ShapeState::default(),
            background_none: false,
            properties: BTreeMap::new(),
        };
        let poll = if config.embedded {
            Some(PollSet::new()?)
        } else {
            None
        };
        let mut windows = BTreeMap::new();
        windows.insert(root, root_window);
        Ok(Self {
            cookie: config.cookie,
            registry,
            root,
            root_width: width,
            root_height: height,
            max_request_units: config.max_request_units,
            max_clients: config.max_clients,
            xid_mask: config.xid_mask,
            windows,
            pixmaps: BTreeMap::new(),
            gcs: BTreeMap::new(),
            pictures: BTreeMap::new(),
            retired_pixmaps: BTreeMap::new(),
            next_retired_pixmap: 1,
            next_window_identity: 2,
            clients: BTreeMap::new(),
            next_client_id: 0,
            host: HostState::new(config.limits, config.embedded),
            poll,
            retained_bytes_used: width as usize * height as usize * 4,
            regions: BTreeMap::new(),
            damage_monitors: BTreeMap::new(),
            present_contexts: BTreeMap::new(),
            present_work: Vec::new(),
            present_retained: BTreeMap::new(),
            present_epoch: Instant::now(),
            present_next_order: 1,
            atoms: crate::atoms::Atoms::new(),
            now: 0,
        })
    }

    pub fn root_window(&self) -> u32 {
        self.root
    }

    pub fn registry(&self) -> &ExtensionRegistry {
        &self.registry
    }

    pub fn client_count(&self) -> usize {
        self.clients.len()
    }

    /// Take ownership of a connected local stream and begin setup. The stream
    /// becomes nonblocking; a G2 caller keeps ownership only on error.
    pub fn adopt(&mut self, stream: UnixStream) -> Result<ClientId, ServerError> {
        self.try_adopt(stream).map_err(|(_, error)| error)
    }

    /// Adopt a connected local stream, handing it back unchanged on failure so
    /// the embedded caller retains ownership (C-14).
    pub fn try_adopt(&mut self, stream: UnixStream) -> Result<ClientId, (UnixStream, ServerError)> {
        if self.clients.len() >= self.max_clients {
            return Err((stream, ServerError::TooManyClients));
        }
        if let Err(error) = stream.set_nonblocking(true) {
            return Err((stream, ServerError::Io(error)));
        }
        let id = self.next_client_id;
        let used: BTreeSet<u32> = self.clients.values().map(|client| client.base).collect();
        let shift = 32 - self.xid_mask.leading_zeros();
        let Some(slot) =
            (0..64u32).find(|slot| !used.contains(&(XID_BASE_START | (slot << shift))))
        else {
            return Err((stream, ServerError::TooManyClients));
        };
        if let Some(poll) = self.poll.as_mut() {
            use std::os::unix::io::AsRawFd;
            if let Err(error) = poll.add(stream.as_raw_fd()) {
                return Err((stream, ServerError::Io(error)));
            }
        }
        self.next_client_id += 1;
        let base = XID_BASE_START | (slot << shift);
        self.clients.insert(
            id,
            Client {
                stream,
                order: None,
                decoder: FrameDecoder::new(self.max_request_units),
                output: Vec::new(),
                output_pos: 0,
                sequence: 1,
                last_sequence: 0,
                base,
                mask: self.xid_mask,
                state: ClientState::AwaitingSetup,
                overflow: false,
                wants_write: false,
                wants_read: true,
                grants: BTreeSet::new(),
                xfixes_version: None,
                damage_version: None,
                present_version: None,
            },
        );
        Ok(id)
    }

    /// Drive reads, complete frames, request handling, and queued writes until
    /// no client makes progress. Never blocks on peer I/O.
    pub fn run_until_idle(&mut self) -> usize {
        let mut total = 0;
        loop {
            self.flush_due_present();
            let mut progress = 0;
            let ids: Vec<ClientId> = self.clients.keys().copied().collect();
            for id in &ids {
                if self.clients.contains_key(id) {
                    progress += usize::from(self.read_chunk(*id));
                }
            }
            let ids: Vec<ClientId> = self.clients.keys().copied().collect();
            for id in &ids {
                while self.clients.contains_key(id) && self.process_one(*id) {
                    progress += 1;
                }
            }
            let ids: Vec<ClientId> = self.clients.keys().copied().collect();
            for id in &ids {
                while self.clients.contains_key(id) && self.flush_chunk(*id) {
                    progress += 1;
                }
            }
            self.reap();
            if progress == 0 {
                break;
            }
            total += progress;
        }
        total
    }

    /// One nonblocking read; reports whether it moved bytes or closed a client.
    pub(crate) fn read_chunk(&mut self, id: ClientId) -> bool {
        let mut buffer = [0u8; 8192];
        let result = {
            let Some(client) = self.clients.get_mut(&id) else {
                return false;
            };
            client.stream.read(&mut buffer)
        };
        match result {
            Ok(0) => {
                self.drop_client(id);
                true
            }
            Ok(count) => {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.decoder.feed(&buffer[..count]);
                }
                true
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => false,
            Err(_) => {
                self.drop_client(id);
                true
            }
        }
    }

    /// Handle at most one complete setup frame or request.
    pub(crate) fn process_one(&mut self, id: ClientId) -> bool {
        let Some(state) = self.clients.get(&id).map(|client| client.state) else {
            return false;
        };
        if state == ClientState::Closing {
            return false;
        }
        if state == ClientState::AwaitingSetup {
            let polled = {
                let client = self.clients.get_mut(&id).expect("client exists");
                client.decoder.poll_setup().map(|poll| match poll {
                    SetupPoll::Frame(frame) => Some(frame.to_vec()),
                    SetupPoll::Pending => None,
                })
            };
            return match polled {
                Ok(Some(frame)) => {
                    self.handle_setup(id, &frame);
                    true
                }
                Ok(None) => false,
                Err(_) => {
                    let order = self
                        .clients
                        .get(&id)
                        .and_then(|client| client.order)
                        .unwrap_or(ByteOrder::Little);
                    self.fail_setup(id, order, b"setup frame exceeds the advertised cap");
                    true
                }
            };
        }
        let Some(order) = self.clients.get(&id).and_then(|client| client.order) else {
            return false;
        };
        let header = {
            let client = self.clients.get(&id).expect("client exists");
            client.decoder.peek(4).to_vec()
        };
        if header.len() < 4 {
            return false;
        }
        let polled: Result<Option<Vec<u8>>, xserver_wire::WireError> = {
            let client = self.clients.get_mut(&id).expect("client exists");
            match client.decoder.poll(order) {
                Ok(FramePoll::Frame(frame)) => Ok(Some(frame.to_vec())),
                Ok(FramePoll::Pending) => Ok(None),
                Ok(FramePoll::Closed) => {
                    self.drop_client(id);
                    return true;
                }
                Err(error) => Err(error),
            }
        };
        match polled {
            Ok(Some(frame)) => {
                self.handle_request(id, &frame);
                if self
                    .clients
                    .get(&id)
                    .map(|client| client.overflow)
                    .unwrap_or(false)
                {
                    self.drop_client(id);
                }
                true
            }
            Ok(None) => false,
            Err(error) => {
                let minor = if header[0] >= 128 {
                    header[1] as u16
                } else {
                    0
                };
                let sequence = self.take_sequence(id);
                self.send_error(
                    id,
                    wire_error_code(error.kind),
                    sequence,
                    error.bad_value,
                    header[0],
                    minor,
                );
                true
            }
        }
    }

    /// Flush one nonblocking write chunk.
    pub(crate) fn flush_chunk(&mut self, id: ClientId) -> bool {
        let mut drop = false;
        let mut progress = false;
        if let Some(client) = self.clients.get_mut(&id) {
            if client.output_pos < client.output.len() {
                match client.stream.write(&client.output[client.output_pos..]) {
                    Ok(0) => {}
                    Ok(count) => {
                        client.output_pos += count;
                        progress = true;
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => drop = true,
                }
            }
            if client.output_pos == client.output.len() {
                client.output.clear();
                client.output_pos = 0;
            }
        }
        if drop {
            self.drop_client(id);
            return true;
        }
        progress
    }

    pub(crate) fn reap(&mut self) {
        let ids: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| client.state == ClientState::Closing && client.output.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.drop_client(id);
        }
    }

    fn take_sequence(&mut self, id: ClientId) -> u16 {
        let Some(client) = self.clients.get_mut(&id) else {
            return 0;
        };
        let sequence = client.sequence;
        client.last_sequence = sequence;
        client.sequence = sequence.wrapping_add(1);
        sequence
    }

    fn handle_setup(&mut self, id: ClientId, frame: &[u8]) -> bool {
        let parsed = setup::parse(frame);
        let order = parsed
            .as_ref()
            .map(|request| request.order)
            .unwrap_or(ByteOrder::Little);
        let reason: Option<&'static [u8]> = match &parsed {
            Err(_) => Some(b"malformed setup request"),
            Ok(request) if request.major != 11 || request.minor != 0 => {
                Some(b"X11 protocol 11.0 required")
            }
            Ok(request) if request.auth_name != b"MIT-MAGIC-COOKIE-1" => {
                Some(b"MIT-MAGIC-COOKIE-1 authorization required")
            }
            Ok(request) if request.auth_data != self.cookie.as_slice() => {
                Some(b"invalid authorization data")
            }
            Ok(_) => None,
        };
        if let Some(reason) = reason {
            self.fail_setup(id, order, reason);
            return false;
        }
        let (base, mask) = {
            let client = self.clients.get(&id).expect("client exists");
            (client.base, client.mask)
        };
        let reply = setup::success(
            order,
            base,
            mask,
            self.root_width,
            self.root_height,
            self.max_request_units,
        );
        if let Some(client) = self.clients.get_mut(&id) {
            client.order = Some(order);
            client.state = ClientState::Active;
            client.sequence = 1;
            client.last_sequence = 0;
            client.output.extend_from_slice(&reply);
        }
        true
    }

    fn fail_setup(&mut self, id: ClientId, order: ByteOrder, reason: &[u8]) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.order = Some(order);
            client
                .output
                .extend_from_slice(&setup::failure(order, reason));
            client.state = ClientState::Closing;
        }
    }

    fn handle_request(&mut self, id: ClientId, frame: &[u8]) {
        let (order, sequence) = {
            let client = self.clients.get_mut(&id).expect("client exists");
            let sequence = client.sequence;
            client.last_sequence = sequence;
            client.sequence = sequence.wrapping_add(1);
            (client.order.expect("active client has an order"), sequence)
        };
        // Every processed request advances the X server clock used by
        // committed-property notifications (C-50).
        self.now = self.now.wrapping_add(1);
        let opcode = frame[0];
        if opcode >= 128 {
            self.handle_extension(id, order, sequence, frame);
            return;
        }
        match opcode {
            1 => self.create_window(id, order, sequence, frame),
            2 => self.change_window_attributes(id, order, sequence, frame),
            4 => self.destroy_window(id, order, sequence, frame),
            8 => self.map_window(id, order, sequence, frame),
            3 => self.get_window_attributes(id, order, sequence, frame),
            9 => self.map_subwindows(id, order, sequence, frame),
            16 => self.intern_atom(id, order, sequence, frame),
            18 => self.change_property(id, order, sequence, frame),
            19 => self.delete_property(id, order, sequence, frame),
            20 => self.get_property(id, order, sequence, frame),
            23 => self.get_selection_owner(id, order, sequence, frame),
            10 => self.unmap_window(id, order, sequence, frame),
            12 => self.configure_window(id, order, sequence, frame),
            14 => self.get_geometry(id, order, sequence, frame),
            26 => self.grab_pointer(id, order, sequence, frame),
            27 => self.ungrab_pointer(id, order, sequence, frame),
            31 => self.grab_keyboard(id, order, sequence, frame),
            32 => self.ungrab_keyboard(id, order, sequence, frame),
            36 => self.grab_server(id, order, sequence, frame),
            37 => self.ungrab_server(id, order, sequence, frame),
            38 => self.query_pointer(id, order, sequence, frame),
            42 => self.set_input_focus(id, order, sequence, frame),
            43 => self.get_input_focus(id, order, sequence, frame),
            44 => self.query_keymap(id, order, sequence, frame),
            50 => self.list_fonts_with_info(id, order, sequence, frame),
            53 => self.create_pixmap(id, order, sequence, frame),
            54 => self.free_pixmap(id, order, sequence, frame),
            55 => self.create_gc(id, order, sequence, frame),
            56 => self.change_gc(id, order, sequence, frame),
            60 => self.free_gc(id, order, sequence, frame),
            70 => self.poly_fill_rectangle(id, order, sequence, frame),
            71 => self.poly_fill_arc(id, order, sequence, frame),
            73 => self.get_image(id, order, sequence, frame),
            61 => self.clear_area(id, order, sequence, frame),
            72 => self.put_image(id, order, sequence, frame),
            91 => self.query_colors(id, order, sequence, frame),
            98 => self.query_extension(id, order, sequence, frame),
            99 => self.list_extensions(id, order, sequence, frame),
            other => self.send_error(id, ERROR_REQUEST, sequence, other as u32, other, 0),
        }
    }

    fn handle_extension(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let opcode = frame[0];
        let Some(extension) = self.registry.find_opcode(opcode) else {
            self.send_error(
                id,
                ERROR_REQUEST,
                sequence,
                opcode as u32,
                opcode,
                frame[1] as u16,
            );
            return;
        };
        let minor = frame[1] as u16;
        match extension.descriptor.kind {
            ExtensionKind::TestEcho32 if minor == 1 => match decode_echo32_request(order, frame) {
                Ok(request) => {
                    let reply = Echo32Reply {
                        value: request.value,
                    };
                    match encode_echo32_reply(order, sequence, &reply) {
                        Ok(bytes) => self.queue(id, bytes),
                        Err(error) => {
                            self.send_wire_error(id, order, sequence, opcode, minor, error)
                        }
                    }
                }
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            },
            ExtensionKind::XcMisc => self.handle_xc_misc(id, order, sequence, opcode, minor, frame),
            ExtensionKind::Shape => self.handle_shape(id, order, sequence, opcode, minor, frame),
            ExtensionKind::Render => self.handle_render(id, order, sequence, opcode, minor, frame),
            ExtensionKind::XFixes => self.handle_xfixes(id, order, sequence, opcode, minor, frame),
            ExtensionKind::Damage => self.handle_damage(id, order, sequence, opcode, minor, frame),
            ExtensionKind::GenericEvent => {
                self.handle_generic_event(id, order, sequence, opcode, minor, frame)
            }
            ExtensionKind::Present => {
                self.handle_present(id, order, sequence, opcode, minor, frame)
            }
            ExtensionKind::MetadataOnly | ExtensionKind::TestEcho32 => {
                self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor)
            }
        }
    }

    fn handle_xc_misc(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => match decode_get_version_request(order, frame) {
                Ok(_) => {
                    let reply = GetVersionReply {
                        server_major_version: 1,
                        server_minor_version: 1,
                    };
                    match encode_get_version_reply(order, sequence, &reply) {
                        Ok(bytes) => self.queue(id, bytes),
                        Err(error) => {
                            self.send_wire_error(id, order, sequence, opcode, minor, error)
                        }
                    }
                }
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            },
            1 => match decode_get_xidrange_request(order, frame) {
                Ok(_) => self.xc_misc_range(id, order, sequence, opcode),
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            },
            2 => match decode_get_xidlist_request(order, frame) {
                Ok(request) => self.xc_misc_list(id, order, sequence, opcode, request.count),
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            },
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    /// Bytes this client can still queue before its configured bound.
    fn output_remaining(&self, id: ClientId) -> Option<usize> {
        let client = self.clients.get(&id)?;
        Some(
            self.host
                .limits
                .max_output_bytes
                .saturating_sub(client.output.len()),
        )
    }

    /// A grantable ID is nonzero, inside this connection's setup allocation,
    /// and neither live nor already reserved by another XC-MISC reply (C-35).
    fn xid_eligible(&self, id: ClientId, xid: u32) -> bool {
        let Some(client) = self.clients.get(&id) else {
            return false;
        };
        owns_xid(client, xid) && !self.resource_used(xid) && !client.grants.contains(&xid)
    }

    fn grant_credit(&self, id: ClientId) -> usize {
        let Some(client) = self.clients.get(&id) else {
            return 0;
        };
        XID_GRANT_LIMIT
            .saturating_sub(client.grants.len())
            .min(XID_GRANT_PER_REPLY)
    }

    fn xc_misc_range(&mut self, id: ClientId, order: ByteOrder, sequence: u16, opcode: u8) {
        let Some(remaining) = self.output_remaining(id) else {
            return;
        };
        let (base, mask) = {
            let Some(client) = self.clients.get(&id) else {
                return;
            };
            (client.base, client.mask)
        };
        let mut start = 0;
        let mut count = 0;
        if remaining >= 32 {
            let credit = self.grant_credit(id);
            let end = base | mask;
            if credit > 0 {
                if let Some(first) = (base..=end).find(|xid| self.xid_eligible(id, *xid)) {
                    start = first;
                    count = 1;
                    while count < credit {
                        let next = first + count as u32;
                        if !self.xid_eligible(id, next) {
                            break;
                        }
                        count += 1;
                    }
                }
            }
        }
        let reply = GetXIDRangeReply {
            start_id: start,
            count: count as u32,
        };
        let bytes = match encode_get_xidrange_reply(order, sequence, &reply) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 1, error);
                return;
            }
        };
        if bytes.len() > remaining {
            self.queue(id, bytes);
            return;
        }
        self.queue(id, bytes);
        if let Some(client) = self.clients.get_mut(&id) {
            for xid in start..start + count as u32 {
                client.grants.insert(xid);
            }
        }
    }

    fn xc_misc_list(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        demand: u32,
    ) {
        let Some(remaining) = self.output_remaining(id) else {
            return;
        };
        let (base, mask) = {
            let Some(client) = self.clients.get(&id) else {
                return;
            };
            (client.base, client.mask)
        };
        let by_output = remaining.saturating_sub(32) / 4;
        let wanted = (demand as usize)
            .min(XID_GRANT_PER_REPLY)
            .min(self.grant_credit(id))
            .min(by_output);
        let mut ids = Vec::with_capacity(wanted);
        if wanted > 0 {
            let end = base | mask;
            for xid in base..=end {
                if ids.len() == wanted {
                    break;
                }
                if self.xid_eligible(id, xid) {
                    ids.push(xid);
                }
            }
        }
        let reply = GetXIDListReply { ids };
        let bytes = match encode_get_xidlist_reply(order, sequence, &reply) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 2, error);
                return;
            }
        };
        if bytes.len() > remaining {
            self.queue(id, bytes);
            return;
        }
        let granted = reply.ids;
        self.queue(id, bytes);
        if let Some(client) = self.clients.get_mut(&id) {
            client.grants.extend(granted);
        }
    }

    /// A successful create consumes the grant for its ID in the same commit;
    /// a failed create leaves it intact (C-35).
    pub(crate) fn consume_grant(&mut self, id: ClientId, xid: u32) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.grants.remove(&xid);
        }
    }
    // ------------------------------------------------------- startup core (G7)

    /// `InternAtom`: exact-name lookup and instance-wide creation (C-47).
    fn intern_atom(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_intern_atom_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 16, 0, error);
                return;
            }
        };
        if request.only_if_exists > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.only_if_exists as u32,
                16,
                0,
            );
            return;
        }
        let existing = self.atoms.id(&request.name);
        if existing.is_none() && request.only_if_exists == 0 {
            let next_used = self.retained_bytes_used.saturating_add(request.name.len());
            if next_used > self.host.limits.max_pixmap_bytes {
                self.send_error(id, ERROR_ALLOC, sequence, 0, 16, 0);
                return;
            }
        }
        match self
            .atoms
            .intern(&request.name, request.only_if_exists == 1)
        {
            Ok(atom) => {
                if existing.is_none() && request.only_if_exists == 0 {
                    self.retained_bytes_used += request.name.len();
                }
                let reply = InternAtomReply { atom };
                match encode_intern_atom_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => self.send_wire_error(id, order, sequence, 16, 0, error),
                }
            }
            Err(()) => self.send_error(id, ERROR_ALLOC, sequence, 0, 16, 0),
        }
    }

    /// `ChangeProperty(Replace)` with the startup types, formats 8/16/32, and
    /// one `PropertyNotify` per committed replacement (C-49, C-50).
    fn change_property(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_change_property_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 18, 0, error);
                return;
            }
        };
        if request.mode > 2 {
            self.send_error(id, ERROR_VALUE, sequence, request.mode as u32, 18, 0);
            return;
        }
        // Only Replace is part of the startup subset; Prepend and Append are
        // valid core forms outside it.
        if request.mode != 0 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.mode as u32,
                18,
                0,
            );
            return;
        }
        if request.format != 8 && request.format != 16 && request.format != 32 {
            self.send_error(id, ERROR_VALUE, sequence, request.format as u32, 18, 0);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 18, 0);
            return;
        }
        if !self.atoms.is_defined(request.property) {
            self.send_error(id, ERROR_ATOM, sequence, request.property, 18, 0);
            return;
        }
        if !self.atoms.is_defined(request.type_) {
            self.send_error(id, ERROR_ATOM, sequence, request.type_, 18, 0);
            return;
        }
        let element = request.format as usize / 8;
        let needed = (request.data_len as usize).saturating_mul(element);
        // The wire payload is padded to four-byte alignment; only `needed`
        // bytes are property value, the rest is framing padding.
        let padded = needed.div_ceil(4) * 4;
        if request.data.len() != padded {
            self.send_error(id, ERROR_LENGTH, sequence, request.data.len() as u32, 18, 0);
            return;
        }
        let data = canonical_property_data(order, request.format, &request.data[..needed]);
        let replaced = self
            .windows
            .get(&request.window)
            .and_then(|window| window.properties.get(&request.property))
            .map_or(0, |property| property.data.len());
        let next_used = self
            .retained_bytes_used
            .saturating_sub(replaced)
            .saturating_add(data.len());
        if next_used > self.host.limits.max_pixmap_bytes {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 18, 0);
            return;
        }
        if let Some(window) = self.windows.get_mut(&request.window) {
            window.properties.insert(
                request.property,
                Property {
                    type_atom: request.type_,
                    format: request.format,
                    data,
                },
            );
        }
        self.retained_bytes_used = next_used;
        let targets: Vec<ClientId> = self
            .windows
            .get(&request.window)
            .map(|window| {
                window
                    .selections
                    .iter()
                    .filter(|(_, mask)| (*mask & EVENT_MASK_PROPERTY_CHANGE) != 0)
                    .map(|(client, _)| *client)
                    .collect()
            })
            .unwrap_or_default();
        let now = self.now;
        for target in targets {
            self.send_event(target, Some((id, sequence)), |order, seq| {
                property_notify(order, seq, request.window, request.property, now, 0)
            });
        }
    }

    /// `GetProperty` with the long-offset/long-length window and an empty
    /// reply for an absent property; the read limit never sizes an allocation
    /// (C-48).
    fn get_property(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_get_property_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 20, 0, error);
                return;
            }
        };
        if request.delete > 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.delete as u32, 20, 0);
            return;
        }
        if request.delete == 1 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 1, 20, 0);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 20, 0);
            return;
        }
        if !self.atoms.is_defined(request.property) {
            self.send_error(id, ERROR_ATOM, sequence, request.property, 20, 0);
            return;
        }
        if request.type_ != 0 && !self.atoms.is_defined(request.type_) {
            self.send_error(id, ERROR_ATOM, sequence, request.type_, 20, 0);
            return;
        }
        let stored = self
            .windows
            .get(&request.window)
            .and_then(|window| window.properties.get(&request.property));
        let empty = GetPropertyReply::default();
        let reply = match stored {
            Some(property) if request.type_ == 0 || property.type_atom == request.type_ => {
                let element = property.format as usize / 8;
                let offset = (request.long_offset as usize)
                    .saturating_mul(4)
                    .min(property.data.len());
                let available = property.data.len() - offset;
                let take = (request.long_length as usize)
                    .saturating_mul(4)
                    .min(available)
                    / element
                    * element;
                let mut value = reorder_property_data(
                    order,
                    property.format,
                    &property.data[offset..offset + take],
                );
                // The reply length counts four-byte units, so a partial final
                // element is zero-padded on the wire only.
                while !value.len().is_multiple_of(4) {
                    value.push(0);
                }
                GetPropertyReply {
                    format: property.format,
                    type_: property.type_atom,
                    bytes_after: (available - take) as u32,
                    value_len: (take / element) as u32,
                    value,
                }
            }
            _ => empty,
        };
        match encode_get_property_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 20, 0, error),
        }
    }

    /// `ClearArea` on a background-less window changes no pixels; `exposures`
    /// still generates the ordinary `Expose` batch (C-54).
    fn clear_area(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_clear_area_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 61, 0, error);
                return;
            }
        };
        if request.exposures > 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.exposures as u32, 61, 0);
            return;
        }
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 61, 0);
            return;
        };
        if window.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.window, 61, 0);
            return;
        }
        let (width, height, background_none, background) = (
            window.width as i32,
            window.height as i32,
            window.background_none,
            window.background_pixel,
        );
        let x0 = (request.x as i32).max(0);
        let y0 = (request.y as i32).max(0);
        let x1 = if request.width == 0 {
            width
        } else {
            (request.x as i32 + request.width as i32).min(width)
        };
        let y1 = if request.height == 0 {
            height
        } else {
            (request.y as i32 + request.height as i32).min(height)
        };
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        if !background_none {
            if let Some(window) = self.windows.get_mut(&request.window) {
                for y in y0..y1 {
                    let row = y as usize * window.width as usize;
                    for x in x0..x1 {
                        window.pixels[row + x as usize] = background & PIXEL_MASK;
                    }
                }
            }
            self.host_draw_window(
                request.window,
                &[Rect {
                    x: x0 as i16,
                    y: y0 as i16,
                    width: (x1 - x0) as u16,
                    height: (y1 - y0) as u16,
                }],
            );
        }
        if request.exposures == 1 && self.window_viewable(request.window) {
            self.expose_window(request.window, x0, y0, (x1 - x0) as u16, (y1 - y0) as u16);
        }
    }

    /// Core `PutImage` for the frozen depth-1 `XYPixmap` startup upload (C-51).
    fn put_image(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_put_image_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 72, 0, error);
                return;
            }
        };
        if request.format > 2 {
            self.send_error(id, ERROR_VALUE, sequence, request.format as u32, 72, 0);
            return;
        }
        // `XYPixmap` is the supported upload format; `XYBitmap` and `ZPixmap`
        // are valid core forms outside this subset.
        if request.format != 1 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 72, 0);
            return;
        }
        let drawable_depth = if let Some(window) = self.windows.get(&request.drawable) {
            if window.input_only {
                self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
                return;
            }
            window.depth
        } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
            pixmap.depth
        } else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 72, 0);
            return;
        };
        let Some(gc) = self.gcs.get(&request.gc) else {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 72, 0);
            return;
        };
        if request.depth != drawable_depth || gc.depth != drawable_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        }
        if drawable_depth != 1 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 72, 0);
            return;
        }
        if request.left_pad != 0 {
            self.send_error(id, ERROR_MATCH, sequence, request.left_pad as u32, 72, 0);
            return;
        }
        // C-51 freezes the startup upload at 48x32 and destination (0, 0).
        if request.width != PUT_IMAGE_WIDTH
            || request.height != PUT_IMAGE_HEIGHT
            || request.dst_x != 0
            || request.dst_y != 0
        {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 72, 0);
            return;
        }
        let stride = Bitmap::stride_for(request.width);
        let expected = stride * request.height as usize;
        if request.data.len() != expected {
            self.send_error(id, ERROR_LENGTH, sequence, request.data.len() as u32, 72, 0);
            return;
        }
        let Some(pixmap) = self.pixmaps.get_mut(&request.drawable) else {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        };
        let Some(bitmap) = pixmap.bitmap.as_mut() else {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        };
        // Bits arrive in the setup bitmap order with the client's scanline
        // padding ignored: only `width` bits of each row are image data.
        for y in 0..request.height as usize {
            let row = y * stride;
            for x in 0..request.width as i32 {
                let byte = request.data[row + x as usize / 8];
                let bit = byte & (1 << (x as usize % 8)) != 0;
                bitmap.set(x, y as i32, bit);
            }
        }
    }

    /// `QueryColors` for the setup default map's TrueColor visual (C-52).
    fn query_colors(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_query_colors_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 91, 0, error);
                return;
            }
        };
        if request.cmap != setup::ROOT_COLORMAP {
            self.send_error(id, ERROR_COLORMAP, sequence, request.cmap, 91, 0);
            return;
        }
        let mut colors = Vec::with_capacity(request.pixels.len());
        for pixel in &request.pixels {
            if *pixel > PIXEL_MASK {
                self.send_error(id, ERROR_VALUE, sequence, *pixel, 91, 0);
                return;
            }
            colors.push(true_color_rgb(*pixel));
        }
        let reply = QueryColorsReply { colors };
        match encode_query_colors_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 91, 0, error),
        }
    }

    /// Ordinary `Expose` batch for one window; a single rectangle ends the
    /// batch with `count = 0` (C-56).
    fn expose_window(&mut self, window: u32, x: i32, y: i32, width: u16, height: u16) {
        let targets: Vec<ClientId> = self
            .windows
            .get(&window)
            .map(|state| {
                state
                    .selections
                    .iter()
                    .filter(|(_, mask)| (*mask & EVENT_MASK_EXPOSURE) != 0)
                    .map(|(client, _)| *client)
                    .collect()
            })
            .unwrap_or_default();
        for target in targets {
            self.send_event(target, None, |order, seq| {
                expose(order, seq, window, x as i16, y as i16, width, height, 0)
            });
        }
    }

    fn create_window(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if let Some(mask) = frame_mask(order, frame, 28) {
            if mask & !CW_MASK_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, 1, 0);
                return;
            }
        }
        let request = match decode_create_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 1, 0, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        let owned = owns_xid(client, request.wid);
        let parent_exists = self.windows.contains_key(&request.parent);
        if !owned || self.resource_used(request.wid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.wid, 1, 0);
            return;
        }
        if !parent_exists {
            self.send_error(id, ERROR_WINDOW, sequence, request.parent, 1, 0);
            return;
        }
        if request.class != 1 && request.class != 2 {
            self.send_error(id, ERROR_VALUE, sequence, request.class as u32, 1, 0);
            return;
        }
        let input_only = request.class == 2;
        if input_only && (request.depth != 0 || request.border_width != 0) {
            self.send_error(id, ERROR_MATCH, sequence, request.wid, 1, 0);
            return;
        }
        let parent = self.windows.get(&request.parent).expect("parent exists");
        if !input_only && parent.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.parent, 1, 0);
            return;
        }
        let depth = if request.depth == 0 {
            parent.depth
        } else {
            request.depth
        };
        if !input_only && depth != 24 {
            self.send_error(id, ERROR_MATCH, sequence, request.depth as u32, 1, 0);
            return;
        }
        if request.visual != 0 && request.visual != setup::ROOT_VISUAL {
            self.send_error(id, ERROR_MATCH, sequence, request.visual, 1, 0);
            return;
        }
        if let Err((code, bad)) = validate_value_mask(
            request.value_mask,
            CW_MASK_DEFINED,
            SUPPORTED_CW,
            frame.len(),
            32,
        ) {
            self.send_error(id, code, sequence, bad, 1, 0);
            return;
        }
        // Startup windows name the setup default map and no background
        // pixmap (C-53).  Other values are valid core forms outside this
        // subset and report `BadImplementation`.
        if let Some(colormap) = request.value_list.colormap {
            if colormap != setup::ROOT_COLORMAP {
                self.send_error(id, ERROR_COLORMAP, sequence, colormap, 1, 0);
                return;
            }
        }
        let background_none = match request.value_list.background_pixmap {
            None | Some(0) => true,
            Some(pixmap) => {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, pixmap, 1, 0);
                return;
            }
        };
        if let Some(gravity) = request.value_list.bit_gravity {
            if gravity > 10 {
                self.send_error(id, ERROR_VALUE, sequence, gravity, 1, 0);
                return;
            }
            if gravity != 1 {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, gravity, 1, 0);
                return;
            }
        }
        if request.width == 0 || request.height == 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.width as u32, 1, 0);
            return;
        }
        let background = request.value_list.background_pixel.unwrap_or(0) & PIXEL_MASK;
        let border = request.value_list.border_pixel.unwrap_or(0) & PIXEL_MASK;
        let override_redirect = request.value_list.override_redirect.unwrap_or(0) != 0;
        let bit_gravity = request.value_list.bit_gravity.unwrap_or(0) as u8;
        let pixel_bytes = request.width as usize * request.height as usize * 4;
        if !input_only && self.retained_bytes_used + pixel_bytes > self.host.limits.max_pixmap_bytes
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 1, 0);
            return;
        }
        let pixels = if input_only {
            Vec::new()
        } else {
            vec![background; request.width as usize * request.height as usize]
        };
        let mut selections = BTreeMap::new();
        if let Some(mask) = request.value_list.event_mask {
            selections.insert(id, mask);
        }
        let window = Window {
            identity: self.next_window_identity,
            parent: request.parent,
            owner: Some(id),
            x: request.x,
            y: request.y,
            width: request.width,
            height: request.height,
            border_width: request.border_width,
            depth,
            input_only,
            mapped: false,
            override_redirect,
            bit_gravity,
            background_pixel: background,
            border_pixel: border,
            background_none,
            properties: BTreeMap::new(),
            selections,
            children: Vec::new(),
            pixels,
            surface: None,
            shape: ShapeState::default(),
        };
        self.next_window_identity += 1;
        if !input_only {
            self.retained_bytes_used += pixel_bytes;
        }
        if let Some(parent) = self.windows.get_mut(&request.parent) {
            parent.children.push(request.wid);
        }
        self.windows.insert(request.wid, window);
        self.consume_grant(id, request.wid);
        let mut targets = Vec::new();
        if let Some(parent) = self.windows.get(&request.parent) {
            for (client, mask) in &parent.selections {
                if mask & SUBSTRUCTURE_NOTIFY != 0 {
                    targets.push((*client, request.parent));
                }
            }
        }
        for (target, event) in targets {
            self.send_event(target, Some((id, sequence)), |order, seq| {
                create_notify(
                    order,
                    seq,
                    &CreateWindowEvent {
                        parent: event,
                        window: request.wid,
                        x: request.x,
                        y: request.y,
                        width: request.width,
                        height: request.height,
                        border_width: request.border_width,
                        override_redirect,
                    },
                )
            });
        }
    }

    fn change_window_attributes(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Some(mask) = frame_mask(order, frame, 8) {
            if mask & !CW_MASK_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, 2, 0);
                return;
            }
        }
        let request = match decode_change_window_attributes_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 2, 0, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 2, 0);
            return;
        }
        if let Err(error) = xserver_wire::semantics::validate_change_window_attributes(
            frame.len(),
            request.value_mask,
        ) {
            self.send_wire_error(id, order, sequence, 2, 0, error);
            return;
        }
        let unsupported = request.value_mask & !SUPPORTED_CW_CHANGE;
        if unsupported != 0 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, unsupported, 2, 0);
            return;
        }
        let window = self
            .windows
            .get_mut(&request.window)
            .expect("window exists");
        if let Some(value) = request.value_list.background_pixel {
            window.background_pixel = value & PIXEL_MASK;
        }
        if let Some(value) = request.value_list.border_pixel {
            window.border_pixel = value & PIXEL_MASK;
        }
        if let Some(value) = request.value_list.override_redirect {
            window.override_redirect = value != 0;
        }
        if let Some(mask) = request.value_list.event_mask {
            window.selections.insert(id, mask);
        }
    }

    fn destroy_window(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_destroy_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 4, 0, error);
                return;
            }
        };
        if request.window == self.root {
            self.send_error(id, ERROR_MATCH, sequence, request.window, 4, 0);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 4, 0);
            return;
        }
        self.destroy_window_tree(request.window, Some((id, sequence)));
    }

    fn map_window(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_map_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 8, 0, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 8, 0);
            return;
        };
        if window.mapped {
            return;
        }
        if !self.map_window_entry(id, sequence, request.window, 8) {
            return;
        }
        if self.window_viewable(request.window) {
            self.expose_newly_visible(id, sequence, request.window);
        }
    }

    /// Map the unmapped immediate children in stacking order without touching
    /// the parent or already mapped children (C-55).  Children under an
    /// unmapped parent stay unviewable and receive no exposure yet (C-56).
    fn map_subwindows(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_map_subwindows_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 9, 0, error);
                return;
            }
        };
        let Some(parent) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 9, 0);
            return;
        };
        // Children are stored bottom-to-top; C-55 maps from the top down.
        let children: Vec<u32> = parent.children.iter().rev().copied().collect();
        for child in children {
            if !self
                .windows
                .get(&child)
                .map(|state| !state.mapped)
                .unwrap_or(false)
            {
                continue;
            }
            if !self.map_window_entry(id, sequence, child, 9) {
                return;
            }
            if self.window_viewable(child) {
                self.expose_newly_visible(id, sequence, child);
            }
        }
    }

    /// Commit one map, emit `MapNotify`, and update the host.  Returns false
    /// when the map was rejected with `BadAlloc` (C-25); the rejection carries
    /// the opcode of the request that triggered it (C-6).
    fn map_window_entry(&mut self, id: ClientId, sequence: u16, window_id: u32, major: u8) -> bool {
        let Some(window) = self.windows.get(&window_id) else {
            return false;
        };
        if window.parent == self.root
            && !window.input_only
            && window.surface.is_none()
            && self.host.surface_count() >= self.host.limits.max_surfaces
        {
            self.send_error(id, ERROR_ALLOC, sequence, window_id, major, 0);
            return false;
        }
        let parent = window.parent;
        let override_redirect = window.override_redirect;
        let window_selections = window.selections.clone();
        if let Some(window) = self.windows.get_mut(&window_id) {
            window.mapped = true;
        }
        let mut targets = Vec::new();
        for (client, mask) in window_selections {
            if mask & STRUCTURE_NOTIFY != 0 {
                targets.push((client, window_id));
            }
        }
        if let Some(parent_window) = self.windows.get(&parent) {
            for (client, mask) in &parent_window.selections {
                if mask & SUBSTRUCTURE_NOTIFY != 0 {
                    targets.push((*client, parent));
                }
            }
        }
        targets.sort_unstable();
        targets.dedup();
        for (target, event) in targets {
            self.send_event(target, Some((id, sequence)), |order, seq| {
                map_notify(order, seq, event, window_id, override_redirect)
            });
        }
        self.host_mapped_window(window_id);
        true
    }

    /// A window that just became viewable and every mapped descendant it makes
    /// visible deliver `Expose` after the map notifications (C-56).  The batch
    /// per window ends with `count = 0`.
    fn expose_newly_visible(&mut self, id: ClientId, sequence: u16, window_id: u32) {
        let mut visible = Vec::new();
        self.collect_visible(window_id, &mut visible);
        for window in visible {
            let Some((width, height)) = self
                .windows
                .get(&window)
                .map(|state| (state.width, state.height))
            else {
                continue;
            };
            let targets: Vec<ClientId> = self
                .windows
                .get(&window)
                .map(|state| {
                    state
                        .selections
                        .iter()
                        .filter(|(_, mask)| (*mask & EVENT_MASK_EXPOSURE) != 0)
                        .map(|(client, _)| *client)
                        .collect()
                })
                .unwrap_or_default();
            for target in targets {
                self.send_event(target, Some((id, sequence)), |order, seq| {
                    expose(order, seq, window, 0, 0, width, height, 0)
                });
            }
        }
    }

    fn collect_visible(&self, window_id: u32, out: &mut Vec<u32>) {
        let Some(window) = self.windows.get(&window_id) else {
            return;
        };
        if !window.mapped || !self.window_viewable(window_id) {
            return;
        }
        out.push(window_id);
        for child in &window.children {
            self.collect_visible(*child, out);
        }
    }

    fn unmap_window(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_unmap_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 10, 0, error);
                return;
            }
        };
        if request.window == self.root {
            self.send_error(id, ERROR_MATCH, sequence, request.window, 10, 0);
            return;
        }
        let Some(window) = self.windows.get_mut(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 10, 0);
            return;
        };
        if !window.mapped {
            return;
        }
        window.mapped = false;
        let parent = window.parent;
        let mut targets = Vec::new();
        let window_selections = self
            .windows
            .get(&request.window)
            .map(|window| window.selections.clone())
            .unwrap_or_default();
        for (client, mask) in window_selections {
            if mask & STRUCTURE_NOTIFY != 0 {
                targets.push((client, request.window));
            }
        }
        if let Some(parent_window) = self.windows.get(&parent) {
            for (client, mask) in &parent_window.selections {
                if mask & SUBSTRUCTURE_NOTIFY != 0 {
                    targets.push((*client, parent));
                }
            }
        }
        targets.sort_unstable();
        targets.dedup();
        for (target, event) in targets {
            self.send_event(target, Some((id, sequence)), |order, seq| {
                unmap_notify(order, seq, event, request.window)
            });
        }
        self.drop_grabs_on(request.window);
        self.host_unmapped_window(request.window);
        self.host_tree_changed();
    }

    /// Core `ConfigureWindow` for position, interior size and border width.
    /// Stacking operands are outside the supported subset and are rejected
    /// before any state changes (C-5, C-12).
    fn configure_window(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_configure_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 12, 0, error);
                return;
            }
        };
        let value_mask = u32::from(request.value_mask);
        if value_mask & !CONFIG_WINDOW_MASK_DEFINED != 0
            || value_mask & (CONFIG_WINDOW_SIBLING | CONFIG_WINDOW_STACK_MODE) != 0
        {
            self.send_error(id, ERROR_VALUE, sequence, value_mask, 12, 0);
            return;
        }
        let values = &request.value_list;
        if values.width == Some(0) || values.height == Some(0) {
            self.send_error(id, ERROR_VALUE, sequence, 0, 12, 0);
            return;
        }
        if request.window == self.root {
            // The root screen geometry is fixed for the instance.
            self.send_error(id, ERROR_MATCH, sequence, request.window, 12, 0);
            return;
        }
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 12, 0);
            return;
        };
        let old = (
            window.x,
            window.y,
            window.width,
            window.height,
            window.border_width,
        );
        let mut new = old;
        if let Some(x) = values.x {
            new.0 = x.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        if let Some(y) = values.y {
            new.1 = y.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
        if let Some(width) = values.width {
            new.2 = width.min(u16::MAX as u32) as u16;
        }
        if let Some(height) = values.height {
            new.3 = height.min(u16::MAX as u32) as u16;
        }
        if let Some(border) = values.border_width {
            new.4 = border.min(u16::MAX as u32) as u16;
        }
        if new == old {
            return;
        }
        // Resizing reallocates the interior backing; the new pixels start
        // zeroed and the old overlap is preserved (C-13, C-25).
        let resized = (old.2, old.3) != (new.2, new.3);
        let mut resized_pixels = None;
        if resized {
            let input_only = self
                .windows
                .get(&request.window)
                .map(|window| window.input_only)
                .unwrap_or(false);
            if !input_only {
                let old_bytes = old.2 as usize * old.3 as usize * 4;
                let new_bytes = new.2 as usize * new.3 as usize * 4;
                if new_bytes > old_bytes
                    && new_bytes - old_bytes
                        > self
                            .host
                            .limits
                            .max_pixmap_bytes
                            .saturating_sub(self.retained_bytes_used)
                {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, 12, 0);
                    return;
                }
                let mut pixels = vec![0u32; new.2 as usize * new.3 as usize];
                if let Some(window) = self.windows.get(&request.window) {
                    let copy_width = old.2.min(new.2) as usize;
                    let copy_height = old.3.min(new.3) as usize;
                    for y in 0..copy_height {
                        let source = y * old.2 as usize;
                        let target = y * new.2 as usize;
                        pixels[target..target + copy_width]
                            .copy_from_slice(&window.pixels[source..source + copy_width]);
                    }
                }
                self.retained_bytes_used = self.retained_bytes_used + new_bytes - old_bytes;
                resized_pixels = Some(pixels);
            }
        }
        if let Some(window) = self.windows.get_mut(&request.window) {
            window.x = new.0;
            window.y = new.1;
            window.width = new.2;
            window.height = new.3;
            window.border_width = new.4;
            if let Some(pixels) = resized_pixels {
                window.pixels = pixels;
            }
        }
        let position_or_size_changed = (old.0, old.1, old.2, old.3) != (new.0, new.1, new.2, new.3);
        let mut targets = Vec::new();
        let window_selections = self
            .windows
            .get(&request.window)
            .map(|window| window.selections.clone())
            .unwrap_or_default();
        for (client, mask) in window_selections {
            if mask & STRUCTURE_NOTIFY != 0 {
                targets.push((client, request.window));
            }
        }
        targets.sort_unstable();
        targets.dedup();
        for (target, event_window) in targets {
            self.send_event(target, Some((id, sequence)), |order, seq| {
                configure_notify(order, seq, event_window, request.window, new)
            });
        }
        if position_or_size_changed {
            self.present_window_configured(request.window);
        }
        self.host_window_configured(request.window);
        self.host_tree_changed();
    }

    fn get_geometry(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_get_geometry_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 14, 0, error);
                return;
            }
        };
        let reply = if let Some(window) = self.windows.get(&request.drawable) {
            GetGeometryReply {
                depth: if window.input_only { 0 } else { window.depth },
                root: self.root,
                x: window.x,
                y: window.y,
                width: window.width,
                height: window.height,
                border_width: if window.input_only {
                    0
                } else {
                    window.border_width
                },
            }
        } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
            GetGeometryReply {
                depth: pixmap.depth,
                root: self.root,
                x: 0,
                y: 0,
                width: pixmap.width,
                height: pixmap.height,
                border_width: 0,
            }
        } else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 14, 0);
            return;
        };
        match encode_get_geometry_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 14, 0, error),
        }
    }

    /// `GetWindowAttributes` (C-138): committed class, visual, gravities,
    /// colormap, backing defaults, map state and per-client event masks.
    fn get_window_attributes(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_window_attributes_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 3, 0, error);
                return;
            }
        };
        let reply = {
            let Some(window) = self.windows.get(&request.window) else {
                self.send_error(id, ERROR_WINDOW, sequence, request.window, 3, 0);
                return;
            };
            let map_state = if !window.mapped {
                0
            } else if self.window_viewable(request.window) {
                2
            } else {
                1
            };
            let mut all_event_masks = 0;
            for mask in window.selections.values() {
                all_event_masks |= *mask;
            }
            GetWindowAttributesReply {
                backing_store: 0,
                visual: setup::ROOT_VISUAL,
                class: if window.input_only { 2 } else { 1 },
                bit_gravity: window.bit_gravity,
                win_gravity: 1,
                backing_planes: 0xFFFF_FFFF,
                backing_pixel: 0,
                save_under: 0,
                map_is_installed: u8::from(!window.input_only),
                map_state,
                override_redirect: u8::from(window.override_redirect),
                colormap: if window.input_only {
                    0
                } else {
                    setup::ROOT_COLORMAP
                },
                all_event_masks,
                your_event_mask: window.selections.get(&id).copied().unwrap_or(0),
                do_not_propagate_mask: 0,
            }
        };
        match encode_get_window_attributes_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 3, 0, error),
        }
    }

    /// `DeleteProperty` (C-139): remove one committed property, keep its atom,
    /// and notify only subscribers on an actual removal.
    fn delete_property(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_delete_property_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 19, 0, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 19, 0);
            return;
        }
        if !self.atoms.is_defined(request.property) {
            self.send_error(id, ERROR_ATOM, sequence, request.property, 19, 0);
            return;
        }
        let removed = self
            .windows
            .get_mut(&request.window)
            .and_then(|window| window.properties.remove(&request.property));
        let Some(property) = removed else {
            return;
        };
        self.retained_bytes_used = self.retained_bytes_used.saturating_sub(property.data.len());
        let targets: Vec<ClientId> = self
            .windows
            .get(&request.window)
            .map(|window| {
                window
                    .selections
                    .iter()
                    .filter(|(_, mask)| (*mask & EVENT_MASK_PROPERTY_CHANGE) != 0)
                    .map(|(client, _)| *client)
                    .collect()
            })
            .unwrap_or_default();
        let now = self.now;
        for target in targets {
            self.send_event(target, Some((id, sequence)), |order, seq| {
                property_notify(order, seq, request.window, request.property, now, 1)
            });
        }
    }

    /// `GetSelectionOwner` (C-140): a defined selection atom always has no
    /// owner; the lookup creates no state.
    fn get_selection_owner(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_get_selection_owner_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 23, 0, error);
                return;
            }
        };
        if !self.atoms.is_defined(request.selection) {
            self.send_error(id, ERROR_ATOM, sequence, request.selection, 23, 0);
            return;
        }
        let reply = GetSelectionOwnerReply { owner: 0 };
        match encode_get_selection_owner_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 23, 0, error),
        }
    }

    /// `GrabServer` consumes a sequence number and changes nothing (C-141).
    fn grab_server(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if let Err(error) = decode_grab_server_request(order, frame) {
            self.send_wire_error(id, order, sequence, 36, 0, error);
        }
    }

    /// `UngrabServer` consumes a sequence number and changes nothing (C-141).
    fn ungrab_server(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if let Err(error) = decode_ungrab_server_request(order, frame) {
            self.send_wire_error(id, order, sequence, 37, 0, error);
        }
    }

    fn list_fonts_with_info(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_list_fonts_with_info_request(order, frame) {
            self.send_wire_error(id, order, sequence, 50, 0, error);
            return;
        }
        // The declared subset serves no fonts: the stream is one terminator
        // record whose name length byte is zero (C-8).
        let reply = ListFontsWithInfoReply::default();
        match encode_list_fonts_with_info_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 50, 0, error),
        }
    }

    fn create_pixmap(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_create_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 53, 0, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !owns_xid(client, request.pid) || self.resource_used(request.pid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.pid, 53, 0);
            return;
        }
        if !self.windows.contains_key(&request.drawable)
            && !self.pixmaps.contains_key(&request.drawable)
        {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 53, 0);
            return;
        }
        // Advertised core pixmap depths in every profile; any other
        // otherwise-valid depth is `BadValue` (C-36, C-61).
        if !matches!(request.depth, 1 | 4 | 8 | 24 | 32) {
            self.send_error(id, ERROR_VALUE, sequence, request.depth as u32, 53, 0);
            return;
        }
        if request.width == 0 || request.height == 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.width as u32, 53, 0);
            return;
        }
        // Preflight the request size before allocating either storage form so
        // an outsized request cannot force a large allocation ahead of
        // `BadAlloc` (C-25, C-36). Depth-1 bitmaps are charged by their padded
        // scanline storage; the budget counts real bytes in either depth.
        let requested_bytes: u64 = match request.depth {
            1 => Bitmap::storage_bytes(request.width, request.height) as u64,
            _ => request.width as u64 * request.height as u64 * 4,
        };
        let budget_left = self
            .host
            .limits
            .max_pixmap_bytes
            .saturating_sub(self.retained_bytes_used);
        if requested_bytes > budget_left as u64 {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 53, 0);
            return;
        }
        let pixel_bytes = requested_bytes as usize;
        let (pixels, bitmap) = if request.depth == 1 {
            (
                Rc::new(RefCell::new(Vec::new())),
                Some(Bitmap::new(request.width, request.height)),
            )
        } else {
            (
                Rc::new(RefCell::new(vec![
                    0;
                    request.width as usize
                        * request.height as usize
                ])),
                None,
            )
        };
        self.retained_bytes_used += pixel_bytes;
        self.pixmaps.insert(
            request.pid,
            Pixmap {
                owner: id,
                width: request.width,
                height: request.height,
                depth: request.depth,
                pixels,
                bitmap,
                bytes: pixel_bytes,
            },
        );
        self.consume_grant(id, request.pid);
    }

    fn free_pixmap(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_free_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 54, 0, error);
                return;
            }
        };
        // Removing the core pixmap ends its monitors even when a picture keeps
        // the pixels charged (C-78, C-64).
        if self.pixmaps.contains_key(&request.pixmap) {
            self.drop_damage_monitors(request.pixmap);
        }
        // A picture keeps the pixels charged until the last one goes (C-64).
        if self.retire_pixmap_if_referenced(request.pixmap) {
            return;
        }
        if let Some(pixmap) = self.pixmaps.remove(&request.pixmap) {
            // Queued Present work keeps reading the admitted allocation; its
            // charge moves to the retained set until that work completes
            // (C-108, C-25).
            let key = Rc::as_ptr(&pixmap.pixels) as usize;
            if let Some(entry) = self.present_retained.get_mut(&key) {
                entry.freed = true;
            } else {
                self.retained_bytes_used = self.retained_bytes_used.saturating_sub(pixmap.bytes);
            }
        } else {
            self.send_error(id, ERROR_PIXMAP, sequence, request.pixmap, 54, 0);
        }
    }

    fn create_gc(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if let Some(mask) = frame_mask(order, frame, 12) {
            if mask & !GC_MASK_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, 55, 0);
                return;
            }
        }
        let request = match decode_create_gc_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 55, 0, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !owns_xid(client, request.cid) || self.resource_used(request.cid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.cid, 55, 0);
            return;
        }
        let drawable_input_only = self
            .windows
            .get(&request.drawable)
            .map(|window| window.input_only)
            .unwrap_or(false);
        let drawable_exists = self.windows.contains_key(&request.drawable)
            || self.pixmaps.contains_key(&request.drawable);
        if !drawable_exists {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 55, 0);
            return;
        }
        if drawable_input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 55, 0);
            return;
        }
        let drawable_depth = self
            .windows
            .get(&request.drawable)
            .map(|window| window.depth)
            .or_else(|| {
                self.pixmaps
                    .get(&request.drawable)
                    .map(|pixmap| pixmap.depth)
            })
            .unwrap_or(24);
        if let Err((code, bad)) = validate_value_mask(
            request.value_mask,
            GC_MASK_DEFINED,
            SUPPORTED_GC,
            frame.len(),
            16,
        ) {
            self.send_error(id, code, sequence, bad, 55, 0);
            return;
        }
        let gc = match gc_from_values(&request) {
            Ok(gc) => gc,
            Err(bad) => {
                self.send_error(id, ERROR_VALUE, sequence, bad, 55, 0);
                return;
            }
        };
        self.gcs.insert(
            request.cid,
            GcResource {
                owner: id,
                gc,
                depth: drawable_depth,
                region_clip: None,
            },
        );
        self.consume_grant(id, request.cid);
    }

    fn change_gc(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if let Some(mask) = frame_mask(order, frame, 8) {
            if mask & !GC_MASK_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, 56, 0);
                return;
            }
        }
        let request = match decode_change_gc_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 56, 0, error);
                return;
            }
        };
        if !self.gcs.contains_key(&request.gc) {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 56, 0);
            return;
        }
        if let Err((code, bad)) = validate_value_mask(
            request.value_mask,
            GC_MASK_DEFINED,
            SUPPORTED_GC,
            frame.len(),
            12,
        ) {
            self.send_error(id, code, sequence, bad, 56, 0);
            return;
        }
        let Some(resource) = self.gcs.get_mut(&request.gc) else {
            return;
        };
        if let Some(value) = request.value_list.function {
            if value > 15 {
                self.send_error(id, ERROR_VALUE, sequence, value, 56, 0);
                return;
            }
            resource.gc.function = value as u8;
        }
        if let Some(value) = request.value_list.plane_mask {
            resource.gc.plane_mask = value;
        }
        if let Some(value) = request.value_list.foreground {
            resource.gc.foreground = value;
        }
        if let Some(value) = request.value_list.background {
            resource.gc.background = value & PIXEL_MASK;
        }
    }

    fn free_gc(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_free_gc_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 60, 0, error);
                return;
            }
        };
        if self.gcs.remove(&request.gc).is_none() {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 60, 0);
        }
    }

    fn poly_fill_rectangle(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_poly_fill_rectangle_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 70, 0, error);
                return;
            }
        };
        let Some((gc, gc_clip)) = self.fill_gc(id, sequence, request.drawable, request.gc, 70)
        else {
            return;
        };
        let rectangles: Vec<Rect> = request
            .rectangles
            .iter()
            .map(|rectangle| Rect {
                x: rectangle.x,
                y: rectangle.y,
                width: rectangle.width,
                height: rectangle.height,
            })
            .collect();
        self.fill_drawable(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            70,
            FillShape::Rectangles(&rectangles),
        );
    }

    fn poly_fill_arc(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_poly_fill_arc_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 71, 0, error);
                return;
            }
        };
        let Some((gc, gc_clip)) = self.fill_gc(id, sequence, request.drawable, request.gc, 71)
        else {
            return;
        };
        let arcs: Vec<Arc> = request
            .arcs
            .iter()
            .map(|arc| Arc {
                x: arc.x,
                y: arc.y,
                width: arc.width,
                height: arc.height,
                angle1: arc.angle1,
                angle2: arc.angle2,
            })
            .collect();
        self.fill_drawable(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            71,
            FillShape::Arcs(&arcs),
        );
    }

    /// Resolve the GC and enforce the drawable's depth (C-36).
    fn fill_gc(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc_id: u32,
        major: u8,
    ) -> Option<(Gc, Option<GcRegionClip>)> {
        let Some(resource) = self.gcs.get(&gc_id) else {
            self.send_error(id, ERROR_GCONTEXT, sequence, gc_id, major, 0);
            return None;
        };
        let gc = resource.gc;
        let gc_depth = resource.depth;
        let region_clip = resource.region_clip.clone();
        let window = self.windows.get(&drawable);
        let drawable_depth = match window {
            Some(window) => {
                if window.input_only {
                    self.send_error(id, ERROR_MATCH, sequence, drawable, major, 0);
                    return None;
                }
                window.depth
            }
            None => match self.pixmaps.get(&drawable) {
                Some(pixmap) => pixmap.depth,
                None => {
                    self.send_error(id, ERROR_DRAWABLE, sequence, drawable, major, 0);
                    return None;
                }
            },
        };
        if gc_depth != drawable_depth {
            self.send_error(id, ERROR_MATCH, sequence, gc_id, major, 0);
            return None;
        }
        Some((gc, region_clip))
    }

    /// The pixels a fill may touch: its geometry intersected with the drawable
    /// bounds, the drawable's effective clip, and the GC region clip (C-76).
    fn fill_damage_region(
        &self,
        drawable: u32,
        gc_clip: Option<&GcRegionClip>,
        shape: &FillShape<'_>,
        clips: &[ClipRect],
        clip_region: Option<&crate::region::Region>,
    ) -> crate::region::Region {
        let Some(bounds) = self.damage_bounds(drawable) else {
            return crate::region::Region::empty();
        };
        let geometry: Vec<crate::region::RegionRect> = match shape {
            FillShape::Rectangles(rectangles) => rectangles
                .iter()
                .map(|rect| {
                    crate::region::RegionRect::new(
                        rect.x as i32,
                        rect.y as i32,
                        rect.width as u32,
                        rect.height as u32,
                    )
                })
                .collect(),
            FillShape::Arcs(arcs) => arcs
                .iter()
                .map(|arc| {
                    crate::region::RegionRect::new(
                        arc.x as i32,
                        arc.y as i32,
                        arc.width as u32,
                        arc.height as u32,
                    )
                })
                .collect(),
        };
        let mut region = crate::region::Region::from_rects(geometry).intersect(&bounds);
        if let Some(clip_region) = clip_region {
            region = region.intersect(clip_region);
        }
        if let Some(clip) = gc_clip {
            region = region.intersect(&clip.region.clone().translate(clip.x, clip.y));
        }
        if !clips.is_empty() {
            let cover = crate::region::Region::from_rects(clips.iter().map(|clip| {
                crate::region::RegionRect::new(
                    clip.x0,
                    clip.y0,
                    (clip.x1 - clip.x0) as u32,
                    (clip.y1 - clip.y0) as u32,
                )
            }));
            region = region.subtract(&cover);
        }
        region
    }

    /// Solid fill under the GC, the GC region clip, and the drawable's
    /// effective clip (C-13, C-46, C-76).
    fn fill_drawable(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        major: u8,
        shape: FillShape<'_>,
    ) {
        let clips = self.child_clip_rects(drawable);
        let clip_region = self
            .windows
            .contains_key(&drawable)
            .then(|| self.effective_clip_region(drawable));
        let damage_region =
            self.fill_damage_region(drawable, gc_clip, &shape, &clips, clip_region.as_ref());
        let covered = |x: i32, y: i32| {
            clips.iter().any(|clip| clip.contains(x, y))
                || clip_region
                    .as_ref()
                    .map(|region| !region.contains(x, y))
                    .unwrap_or(false)
                || gc_clip
                    .map(|clip| !clip.region.contains(x - clip.x, y - clip.y))
                    .unwrap_or(false)
        };
        if let Some(window) = self.windows.get_mut(&drawable) {
            match shape {
                FillShape::Rectangles(rectangles) => fill_rectangles(
                    &mut window.pixels,
                    window.width,
                    window.height,
                    gc,
                    rectangles,
                    covered,
                    PIXEL_MASK,
                ),
                FillShape::Arcs(arcs) => fill_arcs(
                    &mut window.pixels,
                    window.width,
                    window.height,
                    gc,
                    arcs,
                    covered,
                ),
            }
            let damage: Vec<Rect> = match shape {
                FillShape::Rectangles(rectangles) => rectangles.to_vec(),
                FillShape::Arcs(arcs) => arcs.iter().map(arc_bounding_rect).collect(),
            };
            self.host_draw_window(drawable, &damage);
            self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
            return;
        }
        // Depths 4, 8 and 32 gain only solid `PolyFillRectangle` (C-13).
        let pixels_only_depth = self
            .pixmaps
            .get(&drawable)
            .map(|pixmap| matches!(pixmap.depth, 4 | 8 | 32))
            .unwrap_or(false);
        if pixels_only_depth && matches!(&shape, FillShape::Arcs(_)) {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, drawable, major, 0);
            return;
        }
        let Some(pixmap) = self.pixmaps.get_mut(&drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, drawable, major, 0);
            return;
        };
        if let Some(bitmap) = pixmap.bitmap.as_mut() {
            match shape {
                FillShape::Rectangles(rectangles) => {
                    bitmap.fill_rectangles(gc, rectangles, covered)
                }
                FillShape::Arcs(arcs) => bitmap.fill_arcs(gc, arcs, covered),
            }
        } else {
            let mask = depth_mask(pixmap.depth);
            match shape {
                FillShape::Rectangles(rectangles) => fill_rectangles(
                    &mut pixmap.pixels.borrow_mut(),
                    pixmap.width,
                    pixmap.height,
                    gc,
                    rectangles,
                    covered,
                    mask,
                ),
                FillShape::Arcs(arcs) => fill_arcs(
                    &mut pixmap.pixels.borrow_mut(),
                    pixmap.width,
                    pixmap.height,
                    gc,
                    arcs,
                    covered,
                ),
            }
        }
        self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
    }

    fn get_image(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_get_image_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 73, 0, error);
                return;
            }
        };
        match request.format {
            // `XYBitmap` is the depth-1 read-back format (C-37).
            0 => self.get_image_bitmap(id, order, sequence, &request),
            // `XYPixmap` is unsupported at every depth.
            1 => self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.format as u32,
                73,
                0,
            ),
            2 => self.get_image_zpixmap(id, order, sequence, &request),
            other => self.send_error(id, ERROR_VALUE, sequence, other as u32, 73, 0),
        }
    }

    fn get_image_bitmap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        request: &xserver_wire::generated::core::GetImageRequest,
    ) {
        let depth = self
            .pixmaps
            .get(&request.drawable)
            .map(|pixmap| pixmap.depth);
        let Some(depth) = depth else {
            if self.windows.contains_key(&request.drawable) {
                // Depth-24 drawables do not offer this format (C-37).
                self.send_error(id, ERROR_VALUE, sequence, request.format as u32, 73, 0);
            } else {
                self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 73, 0);
            }
            return;
        };
        if depth != 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.format as u32, 73, 0);
            return;
        }
        let (width, height) = self
            .pixmaps
            .get(&request.drawable)
            .map(|pixmap| (pixmap.width, pixmap.height))
            .unwrap_or((0, 0));
        let Some((x0, y0, x1, y1)) = self.image_span(request, width, height) else {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
            return;
        };
        let stride = (request.width as usize).div_ceil(32) * 4;
        let mut data = vec![0u8; stride * request.height as usize];
        if request.plane_mask & 1 != 0 {
            let Some(bitmap) = self
                .pixmaps
                .get(&request.drawable)
                .and_then(|pixmap| pixmap.bitmap.as_ref())
            else {
                self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
                return;
            };
            for y in y0..y1 {
                let row = (y - y0) as usize * stride;
                for x in x0..x1 {
                    if bitmap.get(x, y) {
                        let index = (x - x0) as usize;
                        data[row + index / 8] |= 1 << (index % 8);
                    }
                }
            }
        }
        let reply = GetImageReply {
            depth: 1,
            visual: 0,
            data,
        };
        match encode_get_image_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 73, 0, error),
        }
    }

    fn get_image_zpixmap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        request: &xserver_wire::generated::core::GetImageRequest,
    ) {
        let (width, height, depth, visual, is_window) =
            if let Some(window) = self.windows.get(&request.drawable) {
                if window.input_only {
                    self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
                    return;
                }
                if !self.window_viewable(request.drawable) {
                    self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
                    return;
                }
                (
                    window.width,
                    window.height,
                    window.depth,
                    setup::ROOT_VISUAL,
                    true,
                )
            } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
                (pixmap.width, pixmap.height, pixmap.depth, 0, false)
            } else {
                self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 73, 0);
                return;
            };
        if depth == 1 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.format as u32,
                73,
                0,
            );
            return;
        }
        let Some((x0, y0, x1, y1)) = self.image_span(request, width, height) else {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
            return;
        };
        if is_window {
            let Some((origin_x, origin_y)) = self.window_root_origin(request.drawable) else {
                self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
                return;
            };
            if origin_x + x0 < 0
                || origin_y + y0 < 0
                || origin_x + x1 > self.root_width as i32
                || origin_y + y1 > self.root_height as i32
            {
                self.send_error(id, ERROR_MATCH, sequence, request.drawable, 73, 0);
                return;
            }
        }
        // Depth 4 and 8 rows carry one byte per pixel; depth 24 and 32 rows
        // carry four. Rows are zero-padded to the 32-bit scanline pad (C-61).
        let bytes_per_pixel = if matches!(depth, 4 | 8) { 1 } else { 4 };
        let pixel_mask = depth_mask(depth);
        let row_bytes = request.width as usize * bytes_per_pixel;
        let row_stride = row_bytes.div_ceil(4) * 4;
        let mut data = Vec::with_capacity(row_stride * request.height as usize);
        for y in y0..y1 {
            let row_start = data.len();
            for x in x0..x1 {
                let pixel = if is_window {
                    self.window_pixel(request.drawable, x, y).unwrap_or(0)
                } else {
                    let pixmap = self.pixmaps.get(&request.drawable).expect("pixmap exists");
                    let index = y as usize * width as usize + x as usize;
                    pixmap.pixels.borrow()[index]
                };
                // The setup reply fixes the image byte order to LSBFirst, so
                // pixel bytes never follow the connection order (C-4, C-13).
                let value = pixel & request.plane_mask & pixel_mask;
                if bytes_per_pixel == 1 {
                    data.push(value as u8);
                } else {
                    data.extend_from_slice(&value.to_le_bytes());
                }
            }
            data.resize(row_start + row_stride, 0);
        }
        let reply = GetImageReply {
            depth,
            visual,
            data,
        };
        match encode_get_image_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 73, 0, error),
        }
    }

    /// Clamp-free span check shared by both `GetImage` formats; an out-of-range
    /// request is rejected rather than clipped (C-37).
    fn image_span(
        &self,
        request: &xserver_wire::generated::core::GetImageRequest,
        width: u16,
        height: u16,
    ) -> Option<(i32, i32, i32, i32)> {
        let x0 = request.x.max(0) as i32;
        let y0 = request.y.max(0) as i32;
        let x1 = request.x as i32 + request.width as i32;
        let y1 = request.y as i32 + request.height as i32;
        if x0 != request.x as i32
            || y0 != request.y as i32
            || x1 > width as i32
            || y1 > height as i32
        {
            return None;
        }
        Some((x0, y0, x1, y1))
    }

    fn query_extension(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_query_extension_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 98, 0, error);
                return;
            }
        };
        let reply = match self.registry.find_name(&request.name) {
            Some(extension) => QueryExtensionReply {
                present: 1,
                major_opcode: extension.major_opcode,
                first_event: extension.event_base.unwrap_or(0),
                first_error: extension.error_base.unwrap_or(0),
            },
            None => QueryExtensionReply::default(),
        };
        match encode_query_extension_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 98, 0, error),
        }
    }

    fn list_extensions(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if frame.len() != 4 || order.u16([frame[2], frame[3]]) != 1 {
            self.send_error(id, ERROR_LENGTH, sequence, frame.len() as u32, 99, 0);
            return;
        }
        let names: Vec<&[u8]> = self
            .registry
            .extensions()
            .iter()
            .map(|extension| extension.descriptor.name.as_bytes())
            .collect();
        self.queue(id, list_extensions_reply(order, sequence, &names));
    }

    pub(crate) fn send_event<F>(
        &mut self,
        target: ClientId,
        current: Option<(ClientId, u16)>,
        build: F,
    ) where
        F: FnOnce(ByteOrder, u16) -> [u8; 32],
    {
        let Some(client) = self.clients.get(&target) else {
            return;
        };
        if client.state != ClientState::Active {
            return;
        }
        let Some(order) = client.order else {
            return;
        };
        let sequence = match current {
            Some((sender, sequence)) if sender == target => sequence,
            _ => client.last_sequence,
        };
        let bytes = build(order, sequence);
        let limit = self.host.limits.max_output_bytes;
        if let Some(client) = self.clients.get_mut(&target) {
            if client.output.len() + bytes.len() > limit {
                client.overflow = true;
                return;
            }
            client.output.extend_from_slice(&bytes);
        }
    }

    pub(crate) fn send_error(
        &mut self,
        id: ClientId,
        code: u8,
        sequence: u16,
        bad_value: u32,
        major: u8,
        minor: u16,
    ) {
        let Some(order) = self.clients.get(&id).and_then(|client| client.order) else {
            return;
        };
        let bytes = encode_error(order, code, sequence, bad_value, major, minor);
        self.queue(id, bytes.to_vec());
    }

    pub(crate) fn send_wire_error(
        &mut self,
        id: ClientId,
        _order: ByteOrder,
        sequence: u16,
        major: u8,
        minor: u16,
        error: xserver_wire::WireError,
    ) {
        self.send_error(
            id,
            wire_error_code(error.kind),
            sequence,
            error.bad_value,
            major,
            minor,
        );
    }

    pub(crate) fn queue(&mut self, id: ClientId, bytes: Vec<u8>) {
        let limit = self.host.limits.max_output_bytes;
        if let Some(client) = self.clients.get_mut(&id) {
            if client.output.len() + bytes.len() > limit {
                // The slow recipient is disconnected with cleanup instead of
                // buffering without bound (C-12, C-25).
                client.overflow = true;
                return;
            }
            client.output.extend_from_slice(&bytes);
        }
    }

    pub(crate) fn resource_used(&self, xid: u32) -> bool {
        self.windows.contains_key(&xid)
            || self.pixmaps.contains_key(&xid)
            || self.gcs.contains_key(&xid)
            || self.pictures.contains_key(&xid)
            || self.regions.contains_key(&xid)
            || self.damage_monitors.contains_key(&xid)
            || self.present_contexts.contains_key(&xid)
    }

    /// A window is viewable when it and every ancestor through the root are
    /// mapped (C-11, C-13).
    pub(crate) fn window_viewable(&self, window_id: u32) -> bool {
        let mut current = window_id;
        loop {
            let Some(window) = self.windows.get(&current) else {
                return false;
            };
            if !window.mapped {
                return false;
            }
            if current == self.root {
                return true;
            }
            current = window.parent;
        }
    }

    /// Root-space origin of a window's interior; every ancestor border shifts
    /// its descendants (C-13).
    pub(crate) fn window_root_origin(&self, window_id: u32) -> Option<(i32, i32)> {
        let mut current = window_id;
        let mut x = 0;
        let mut y = 0;
        loop {
            let window = self.windows.get(&current)?;
            if current == self.root {
                return Some((x, y));
            }
            x += window.x as i32 + window.border_width as i32;
            y += window.y as i32 + window.border_width as i32;
            current = window.parent;
        }
    }

    /// Pixels covered by mapped `InputOutput` children clip parent fills; the
    /// extent includes the child border (C-13).
    pub(crate) fn child_clip_rects(&self, window_id: u32) -> Vec<ClipRect> {
        let Some(window) = self.windows.get(&window_id) else {
            return Vec::new();
        };
        let mut clips = Vec::new();
        for child_id in &window.children {
            let Some(child) = self.windows.get(child_id) else {
                continue;
            };
            if child.input_only || !child.mapped {
                continue;
            }
            // The child covers its effective bounding, not its full rectangle,
            // so a shaped child leaves the revealed parent area paintable
            // (C-41, C-42).
            let origin_x = child.x as i32 + child.border_width as i32;
            let origin_y = child.y as i32 + child.border_width as i32;
            for rect in self.effective_bounding_region(*child_id).rects() {
                clips.push(ClipRect {
                    x0: rect.x + origin_x,
                    y0: rect.y + origin_y,
                    x1: rect.x + origin_x + rect.width as i32,
                    y1: rect.y + origin_y + rect.height as i32,
                });
            }
        }
        clips
    }

    /// Topmost mapped inferior wins; recurse into the same-depth child subtree
    /// so read-back composes the child contents over the parent (C-13).
    /// Shape verdicts zero everything outside effective bounding and show the
    /// border pixel where effective clip excludes coverage (C-41, C-42).
    pub(crate) fn window_pixel(&self, window_id: u32, x: i32, y: i32) -> Option<u32> {
        let window = self.windows.get(&window_id)?;
        if window.input_only
            || x < 0
            || y < 0
            || x >= window.width as i32
            || y >= window.height as i32
        {
            return None;
        }
        match crate::shape::window_shape_verdict(window, x, y) {
            crate::shape::ShapeVerdict::Outside => return None,
            crate::shape::ShapeVerdict::Border => return Some(window.border_pixel & PIXEL_MASK),
            crate::shape::ShapeVerdict::Interior => {}
        }
        for child_id in window.children.iter().rev() {
            let child = self.windows.get(child_id)?;
            if child.input_only || !child.mapped {
                continue;
            }
            let border = child.border_width as i32;
            let outer_x = child.x as i32;
            let outer_y = child.y as i32;
            let inner_x = outer_x + border;
            let inner_y = outer_y + border;
            if x < outer_x
                || y < outer_y
                || x >= outer_x + child.width as i32 + border * 2
                || y >= outer_y + child.height as i32 + border * 2
            {
                continue;
            }
            let local_x = x - inner_x;
            let local_y = y - inner_y;
            match crate::shape::window_shape_verdict(child, local_x, local_y) {
                crate::shape::ShapeVerdict::Outside => continue,
                crate::shape::ShapeVerdict::Border => return Some(child.border_pixel & PIXEL_MASK),
                crate::shape::ShapeVerdict::Interior => {
                    if local_x >= 0
                        && local_y >= 0
                        && local_x < child.width as i32
                        && local_y < child.height as i32
                    {
                        if let Some(pixel) = self.window_pixel(*child_id, local_x, local_y) {
                            return Some(pixel);
                        }
                        continue;
                    }
                    return Some(child.border_pixel & PIXEL_MASK);
                }
            }
        }
        let index = y as usize * window.width as usize + x as usize;
        window.pixels.get(index).copied()
    }

    fn destroy_window_tree(&mut self, window_id: u32, current: Option<(ClientId, u16)>) {
        self.retire_window_pictures(window_id);
        let children = self
            .windows
            .get(&window_id)
            .map(|window| window.children.clone())
            .unwrap_or_default();
        for child in children {
            self.destroy_window_tree(child, current);
        }
        self.host_will_destroy_window(window_id);
        let Some(window) = self.windows.remove(&window_id) else {
            return;
        };
        let window_bytes = if window.input_only {
            0
        } else {
            window.width as usize * window.height as usize * 4
        };
        let property_bytes: usize = window
            .properties
            .values()
            .map(|property| property.data.len())
            .sum();
        self.retained_bytes_used = self
            .retained_bytes_used
            .saturating_sub(window_bytes + property_bytes);
        let mut targets = Vec::new();
        for (client, mask) in &window.selections {
            if mask & STRUCTURE_NOTIFY != 0 {
                targets.push((*client, window_id));
            }
        }
        if let Some(parent) = self.windows.get(&window.parent) {
            for (client, mask) in &parent.selections {
                if mask & SUBSTRUCTURE_NOTIFY != 0 {
                    targets.push((*client, window.parent));
                }
            }
        }
        targets.sort_unstable();
        targets.dedup();
        for (target, event) in targets {
            self.send_event(target, current, |order, seq| {
                destroy_notify(order, seq, event, window_id)
            });
        }
        if let Some(parent) = self.windows.get_mut(&window.parent) {
            parent.children.retain(|child| *child != window_id);
        }
        self.drop_damage_monitors(window_id);
        self.present_window_destroyed(window_id);
        self.host_destroyed_window(window_id, window.surface, window.mapped, window.parent);
    }

    pub(crate) fn drop_client(&mut self, id: ClientId) {
        let owned_windows: Vec<u32> = self
            .windows
            .iter()
            .filter(|(_, window)| window.owner == Some(id))
            .map(|(window, _)| *window)
            .collect();
        for window in owned_windows {
            if self.windows.contains_key(&window) {
                self.destroy_window_tree(window, None);
            }
        }
        for window in self.windows.values_mut() {
            window.selections.remove(&id);
            window.shape.selected.remove(&id);
        }
        self.release_client_pictures(id);
        let owned_pixmaps: Vec<u32> = self
            .pixmaps
            .iter()
            .filter(|(_, pixmap)| pixmap.owner == id)
            .map(|(pixmap, _)| *pixmap)
            .collect();
        for pixmap in owned_pixmaps {
            self.drop_damage_monitors(pixmap);
            // Another owner's picture keeps the pixels charged (C-64).
            if self.retire_pixmap_if_referenced(pixmap) {
                continue;
            }
            if let Some(record) = self.pixmaps.remove(&pixmap) {
                self.retained_bytes_used = self.retained_bytes_used.saturating_sub(record.bytes);
            }
        }
        self.gcs.retain(|_, gc| gc.owner != id);
        self.regions.retain(|_, region| region.owner != id);
        self.drop_client_damage(id);
        self.present_client_gone(id);
        self.clients.remove(&id);
        self.host_client_gone(id);
    }
}

/// The solid fill a request carries; both forms share clipping and depth rules.
enum FillShape<'a> {
    Rectangles(&'a [Rect]),
    Arcs(&'a [Arc]),
}

fn arc_bounding_rect(arc: &Arc) -> Rect {
    Rect {
        x: arc.x,
        y: arc.y,
        width: arc.width,
        height: arc.height,
    }
}

fn frame_mask(order: ByteOrder, frame: &[u8], offset: usize) -> Option<u32> {
    let bytes = frame.get(offset..offset + 4)?;
    Some(order.u32([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub(crate) fn owns_xid(client: &Client, xid: u32) -> bool {
    xid != 0 && (xid & !client.mask) == client.base
}

fn wire_error_code(kind: WireErrorKind) -> u8 {
    match kind {
        WireErrorKind::BadLength => ERROR_LENGTH,
        WireErrorKind::BadValue | WireErrorKind::ValueTooLarge => ERROR_VALUE,
        WireErrorKind::BadRequest => ERROR_REQUEST,
    }
}

fn validate_value_mask(
    mask: u32,
    defined: u32,
    supported: u32,
    frame_len: usize,
    prefix_len: usize,
) -> Result<(), (u8, u32)> {
    if mask & !defined != 0 {
        return Err((ERROR_VALUE, mask));
    }
    let slots = frame_len.saturating_sub(prefix_len) / 4;
    if slots != mask.count_ones() as usize {
        return Err((ERROR_LENGTH, slots as u32));
    }
    let unsupported = mask & !supported;
    if unsupported != 0 {
        return Err((ERROR_IMPLEMENTATION, unsupported));
    }
    Ok(())
}

fn gc_from_values(request: &CreateGCRequest) -> Result<Gc, u32> {
    let mut gc = Gc::default();
    if let Some(value) = request.value_list.function {
        if value > 15 {
            return Err(value);
        }
        gc.function = value as u8;
    }
    if let Some(value) = request.value_list.plane_mask {
        gc.plane_mask = value;
    }
    if let Some(value) = request.value_list.foreground {
        gc.foreground = value;
    }
    if let Some(value) = request.value_list.background {
        gc.background = value & PIXEL_MASK;
    }
    Ok(gc)
}

fn list_extensions_reply(order: ByteOrder, sequence: u16, names: &[&[u8]]) -> Vec<u8> {
    let mut body = Vec::new();
    for name in names {
        let short = name.len().min(u8::MAX as usize);
        body.push(short as u8);
        body.extend_from_slice(&name[..short]);
    }
    // The whole name list is padded once; per-name padding would insert a
    // bogus zero-length name for a client that reads the list sequentially.
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    let mut bytes = vec![0u8; 32];
    bytes[0] = 1;
    bytes[1] = names.len() as u8;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    let units = body.len() / 4;
    bytes[4..8].copy_from_slice(&order.put_u32(units as u32));
    bytes.extend_from_slice(&body);
    bytes
}

fn create_notify(order: ByteOrder, sequence: u16, event: &CreateWindowEvent) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 16;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event.parent));
    bytes[8..12].copy_from_slice(&order.put_u32(event.window));
    bytes[12..14].copy_from_slice(&order.put_u16(event.x as u16));
    bytes[14..16].copy_from_slice(&order.put_u16(event.y as u16));
    bytes[16..18].copy_from_slice(&order.put_u16(event.width));
    bytes[18..20].copy_from_slice(&order.put_u16(event.height));
    bytes[20..22].copy_from_slice(&order.put_u16(event.border_width));
    bytes[22] = event.override_redirect as u8;
    bytes
}

fn map_notify(
    order: ByteOrder,
    sequence: u16,
    event: u32,
    window: u32,
    override_redirect: bool,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 19;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes[12] = override_redirect as u8;
    bytes
}
fn unmap_notify(order: ByteOrder, sequence: u16, event: u32, window: u32) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 18;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes
}

fn configure_notify(
    order: ByteOrder,
    sequence: u16,
    event: u32,
    window: u32,
    geometry: (i16, i16, u16, u16, u16),
) -> [u8; 32] {
    let (x, y, width, height, border_width) = geometry;
    let mut bytes = [0u8; 32];
    bytes[0] = 22;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    // `above` is zero: stacking operands are outside the subset.
    bytes[12..16].copy_from_slice(&order.put_u32(0));
    bytes[16..18].copy_from_slice(&order.put_u16(x as u16));
    bytes[18..20].copy_from_slice(&order.put_u16(y as u16));
    bytes[20..22].copy_from_slice(&order.put_u16(width));
    bytes[22..24].copy_from_slice(&order.put_u16(height));
    bytes[24..26].copy_from_slice(&order.put_u16(border_width));
    bytes[26] = 0;
    bytes
}

fn destroy_notify(order: ByteOrder, sequence: u16, event: u32, window: u32) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 17;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes
}

/// `Expose` (12): window-local rectangle and the remaining batch count.
#[allow(clippy::too_many_arguments)]
fn expose(
    order: ByteOrder,
    sequence: u16,
    window: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    count: u16,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 12;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(window));
    bytes[8..10].copy_from_slice(&order.put_u16(x as u16));
    bytes[10..12].copy_from_slice(&order.put_u16(y as u16));
    bytes[12..14].copy_from_slice(&order.put_u16(width));
    bytes[14..16].copy_from_slice(&order.put_u16(height));
    bytes[16..18].copy_from_slice(&order.put_u16(count));
    bytes
}

/// `PropertyNotify` (28) with the passed state, `NewValue` or `Deleted`.
fn property_notify(
    order: ByteOrder,
    sequence: u16,
    window: u32,
    atom: u32,
    time: u32,
    state: u8,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 28;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(window));
    bytes[8..12].copy_from_slice(&order.put_u32(atom));
    bytes[12..16].copy_from_slice(&order.put_u32(time));
    bytes[16] = state;
    bytes
}

/// Store a property payload canonically: format 8 bytes verbatim, format 16
/// and 32 elements little endian so any reader order re-encodes from values
/// (C-49).
fn canonical_property_data(order: ByteOrder, format: u8, data: &[u8]) -> Vec<u8> {
    match format {
        16 => data
            .chunks_exact(2)
            .flat_map(|bytes| order.u16([bytes[0], bytes[1]]).to_le_bytes())
            .collect(),
        32 => data
            .chunks_exact(4)
            .flat_map(|bytes| {
                order
                    .u32([bytes[0], bytes[1], bytes[2], bytes[3]])
                    .to_le_bytes()
            })
            .collect(),
        _ => data.to_vec(),
    }
}

/// Re-encode a canonical payload in the recipient connection's byte order.
fn reorder_property_data(order: ByteOrder, format: u8, data: &[u8]) -> Vec<u8> {
    match format {
        16 => data
            .chunks_exact(2)
            .flat_map(|bytes| order.put_u16(u16::from_le_bytes([bytes[0], bytes[1]])))
            .collect(),
        32 => data
            .chunks_exact(4)
            .flat_map(|bytes| {
                order.put_u32(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            })
            .collect(),
        _ => data.to_vec(),
    }
}

/// TrueColor `QueryColors` record for the setup visual's channel masks.
fn true_color_rgb(pixel: u32) -> RGB {
    // 8-bit-per-channel TrueColor: every channel byte expands to 16 bits by
    // repeating it, so 0xFF becomes 0xFFFF (C-52).
    let channel = |shift: u32| {
        let value = ((pixel >> shift) & 0xFF) as u16;
        value * 0x0101
    };
    RGB {
        red: channel(16),
        green: channel(8),
        blue: channel(0),
    }
}
