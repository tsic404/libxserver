//! Minimal X11 core sessions (C-4 - C-13) driven over local Unix streams.
//!
//! Local-session owners adopt streams and call `run_until_idle`.  The embedded host
//! instead drives `dispatch` with a work budget and drains host events;
//! both share the same request handling, so resources, commits, and cleanup
//! mean the same thing in either mode.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use xserver_wire::generated::core::{
    decode_change_gc_request, decode_change_property_request, decode_change_save_set_request,
    decode_change_window_attributes_request, decode_circulate_window_request,
    decode_clear_area_request, decode_close_font_request, decode_configure_window_request,
    decode_copy_area_request, decode_create_colormap_request, decode_create_cursor_request,
    decode_create_gc_request, decode_create_glyph_cursor_request, decode_create_pixmap_request,
    decode_create_window_request, decode_delete_property_request,
    decode_destroy_subwindows_request, decode_destroy_window_request, decode_fill_poly_request,
    decode_free_colormap_request, decode_free_cursor_request, decode_free_gc_request,
    decode_free_pixmap_request, decode_get_atom_name_request, decode_get_geometry_request,
    decode_get_image_request, decode_get_property_request, decode_get_selection_owner_request,
    decode_get_window_attributes_request, decode_grab_button_request, decode_grab_key_request,
    decode_grab_server_request, decode_image_text8_request, decode_intern_atom_request,
    decode_list_fonts_with_info_request, decode_list_properties_request,
    decode_map_subwindows_request, decode_map_window_request, decode_open_font_request,
    decode_poly_fill_arc_request, decode_poly_fill_rectangle_request, decode_poly_line_request,
    decode_poly_rectangle_request, decode_poly_segment_request, decode_poly_text8_request,
    decode_put_image_request, decode_query_best_size_request, decode_query_colors_request,
    decode_query_extension_request, decode_query_font_request, decode_query_tree_request,
    decode_reparent_window_request, decode_send_event_request, decode_set_clip_rectangles_request,
    decode_set_selection_owner_request, decode_translate_coordinates_request,
    decode_ungrab_button_request, decode_ungrab_key_request, decode_ungrab_server_request,
    decode_unmap_subwindows_request, decode_unmap_window_request, decode_warp_pointer_request,
    encode_get_atom_name_reply, encode_get_geometry_reply, encode_get_image_reply,
    encode_get_property_reply, encode_get_selection_owner_reply,
    encode_get_window_attributes_reply, encode_intern_atom_reply,
    encode_list_fonts_with_info_reply, encode_query_best_size_reply, encode_query_colors_reply,
    encode_query_extension_reply, encode_query_font_reply, encode_query_tree_reply,
    encode_translate_coordinates_reply, ConfigureWindowValueList, GetAtomNameReply,
    GetGeometryReply, GetImageReply, GetPropertyReply, GetSelectionOwnerReply,
    GetWindowAttributesReply, InternAtomReply, ListFontsWithInfoReply, QueryBestSizeReply,
    QueryColorsReply, QueryExtensionReply, QueryFontReply, QueryTreeReply,
    TranslateCoordinatesReply, CHARINFO, CONFIG_WINDOW_MASK_DEFINED, CW_BACK_PIXEL, CW_BACK_PIXMAP,
    CW_BIT_GRAVITY, CW_BORDER_PIXEL, CW_COLORMAP, CW_CURSOR, CW_EVENT_MASK, CW_MASK_DEFINED,
    CW_OVERRIDE_REDIRECT, CW_SAVE_UNDER, ERROR_ACCESS, ERROR_ALLOC, ERROR_ATOM, ERROR_COLORMAP,
    ERROR_CURSOR, ERROR_DRAWABLE, ERROR_FONT, ERROR_GCONTEXT, ERROR_IDCHOICE, ERROR_IMPLEMENTATION,
    ERROR_LENGTH, ERROR_MATCH, ERROR_NAME, ERROR_PIXMAP, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
    EVENT_MASK_COLOR_MAP_CHANGE, EVENT_MASK_EXPOSURE, EVENT_MASK_MASK_DEFINED,
    EVENT_MASK_PROPERTY_CHANGE, GC_BACKGROUND, GC_CAP_STYLE, GC_CLIP_MASK, GC_CLIP_ORIGIN_X,
    GC_CLIP_ORIGIN_Y, GC_FILL_STYLE, GC_FONT, GC_FOREGROUND, GC_FUNCTION, GC_GRAPHICS_EXPOSURES,
    GC_LINE_WIDTH, GC_MASK_DEFINED, GC_PLANE_MASK, GC_SUBWINDOW_MODE, GC_TILE, RGB,
};
use xserver_wire::generated::extension::{
    decode_echo32_request, decode_get_version_request, decode_get_xidlist_request,
    decode_get_xidrange_request, encode_echo32_reply, encode_get_version_reply,
    encode_get_xidlist_reply, encode_get_xidrange_reply, Echo32Reply, GetVersionReply,
    GetXIDListReply, GetXIDRangeReply,
};
use xserver_wire::semantics::encode_error;
use xserver_wire::{
    ByteOrder, FrameDecoder, FramePoll, SetupPoll, WireErrorKind, Writer, ADVERTISED_REQUEST_UNITS,
    BIG_REQUESTS_MAX_UNITS,
};

use crate::bitmap::{Bitmap, BITMAP_SCANLINE_PAD};
use crate::draw::{
    depth_mask, draw_thin_line, fill_arcs, fill_polygon, fill_rectangles, gx, polygon_bounds, Arc,
    Gc, PixelStore, Rect, WideRect, PIXEL_MASK,
};
use crate::glyph::GlyphSet;
use crate::host::{Damage, HostState, Limits};
use crate::poll::PollSet;
use crate::present::{DeferredSourceEnd, PresentContext, PresentWork, RetainedSource};
use crate::registry::{test_extension, ExtensionKind, ExtensionRegistry, RegistryError};
use crate::render::{Picture, RetiredPixmap};
use crate::setup;
use crate::shape::ShapeState;

pub type ClientId = u64;

pub(crate) const STRUCTURE_NOTIFY: u32 = 1 << 17;
pub(crate) const SUBSTRUCTURE_NOTIFY: u32 = 1 << 19;
pub(crate) const SUBSTRUCTURE_REDIRECT: u32 = 1 << 20;

/// Retained bytes charged for one client-created colormap (C-149, C-25).
const COLORMAP_BYTES: usize = 16;
pub(crate) const SUPPORTED_CW: u32 = CW_BACK_PIXMAP
    | CW_BACK_PIXEL
    | CW_BORDER_PIXEL
    | CW_BIT_GRAVITY
    | CW_OVERRIDE_REDIRECT
    | CW_SAVE_UNDER
    | CW_EVENT_MASK
    | CW_COLORMAP
    | CW_CURSOR;
/// `ChangeWindowAttributes` keeps the local-session attribute set, the core
/// `BackgroundPixmap=None` form GTK3 sends before mapping, the live
/// glyph-cursor references C-157 admits and the two bit gravities of C-203.
pub(crate) const SUPPORTED_CW_CHANGE: u32 = CW_BACK_PIXMAP
    | CW_BACK_PIXEL
    | CW_BORDER_PIXEL
    | CW_BIT_GRAVITY
    | CW_OVERRIDE_REDIRECT
    | CW_EVENT_MASK
    | CW_CURSOR;
/// GC values this subset reads (C-147). `CreateGC` additionally admits the
/// calculator's 2x2 tile and its line pair (C-192, C-193) plus the signed
/// clip origins (C-201); `ChangeGC` adds the clip mask but none of those
/// create-only writes.
pub(crate) const SUPPORTED_GC: u32 = GC_FUNCTION
    | GC_PLANE_MASK
    | GC_FOREGROUND
    | GC_BACKGROUND
    | GC_LINE_WIDTH
    | GC_CAP_STYLE
    | GC_FILL_STYLE
    | GC_TILE
    | GC_FONT
    | GC_SUBWINDOW_MODE
    | GC_GRAPHICS_EXPOSURES
    | GC_CLIP_ORIGIN_X
    | GC_CLIP_ORIGIN_Y;
/// `CreateGC` additionally admits the bounded tile rectangle and the
/// admitted line pair.
pub(crate) const SUPPORTED_GC_CREATE: u32 = SUPPORTED_GC | GC_TILE | GC_LINE_WIDTH | GC_CAP_STYLE;
/// `ChangeGC` keeps the shared fields and the clip mask, but C-193 adds no
/// line width or cap writes to it.
pub(crate) const SUPPORTED_GC_CHANGE: u32 =
    SUPPORTED_GC & !(GC_LINE_WIDTH | GC_CAP_STYLE) | GC_CLIP_MASK;

/// C-25 charge for one committed border-band pixel: the key, the value and
/// tree slack, so `IncludeInferiors` border writes stay inside the pixel
/// budget (C-214).
const BORDER_PIXEL_BYTES: usize = 16;

const XID_MASK: u32 = 0x0003_FFFF;
const XID_BASE_START: u32 = 0x0100_0000;
/// Unconsumed XC-MISC grants per connection (C-35).
const XID_GRANT_LIMIT: usize = 4096;
/// Most IDs one XC-MISC reply may grant (C-35).
const XID_GRANT_PER_REPLY: usize = 256;

/// Process-lifetime source of opaque v2 connection references.  Exhaustion
/// fails closed instead of wrapping onto an earlier value.
static NEXT_CONNECTION_REF: AtomicU64 = AtomicU64::new(1);

fn allocate_connection_ref() -> Option<u64> {
    NEXT_CONNECTION_REF
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientState {
    AwaitingSetup,
    Active,
    Closing,
}

/// One registered passive grab.  `device` 0 is a button grab, 1 a key
/// grab; `code` 0 means `AnyButton` or `AnyKey`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PassiveGrabKey {
    pub window: u32,
    pub modifiers: u16,
    pub device: u8,
    pub code: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PassiveGrab {
    pub owner: ClientId,
    pub window: u32,
    pub owner_events: bool,
    pub event_mask: u16,
    pub pointer_mode: u8,
    pub keyboard_mode: u8,
}

pub(crate) const PASSIVE_BUTTON: u8 = 0;
pub(crate) const PASSIVE_KEY: u8 = 1;

/// Adopted connection role: ordinary application or the unique XWM role
/// endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientRole {
    Application,
    Xwm,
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
    /// Unwrapped request count for ABI records; the wire keeps the low 16.
    pub(crate) full_sequence: u64,
    pub(crate) base: u32,
    pub(crate) mask: u32,
    pub(crate) state: ClientState,
    /// Opaque connection reference issued by the ABI v2 adopt entry; `0` for
    /// the XWM role and legacy adoption.
    pub(crate) connection_ref: u64,
    /// Cleared as soon as the library determines this connection ended, before
    /// any deferred lifecycle cleanup.
    pub(crate) connection_live: bool,
    /// Queued output exceeded the configured bound; disconnect after cleanup.
    pub(crate) overflow: bool,
    /// `EPOLLOUT` interest is currently enabled for this client.
    pub(crate) wants_write: bool,
    /// `EPOLLIN` interest is currently enabled for this client.
    pub(crate) wants_read: bool,
    /// A lifecycle request is waiting in this connection's input order for
    /// the host to drain the committed batch (C-V2-LIFECYCLE).
    pub(crate) paused: bool,
    /// The pause comes from this connection's pending display decision, so
    /// lifecycle wakeups must leave it held (C-X06-WRITE).
    pub(crate) display_pause: bool,
    /// The next request is a GPU Present waiting for bounded GPU work,
    /// snapshot or delivered-token credit (C-X03-COMMIT).
    pub(crate) gpu_pause: bool,
    /// A connection released from back-pressure gets its buffered policy work
    /// ahead of new event producers on the next dispatch.
    pub(crate) resumed_priority: bool,
    /// The connection is gone but its cleanup is held back by the same
    /// budget; it keeps its resources until the cleanup commits.
    pub(crate) pending_cleanup: bool,
    /// IDs reserved by XC-MISC replies that no successful create consumed.
    /// Dropping the client drops them with its allocation (C-35).
    pub(crate) grants: BTreeSet<u32>,
    /// Last `RENDER` version this connection negotiated (C-62, C-204, C-205).
    pub(crate) render_version: Option<(u16, u16)>,
    /// Last `XFIXES` version this connection negotiated (C-72).
    pub(crate) xfixes_version: Option<(u16, u16)>,
    /// Last `DAMAGE` version this connection negotiated (C-77).
    pub(crate) damage_version: Option<(u16, u16)>,
    /// XKB negotiation, selections and per-client flags (C-87, C-98, C-97).
    pub(crate) xkb: crate::xkb::XkbClientState,
    /// RANDR negotiation and notification selections (C-116, C-125).
    pub(crate) randr: crate::randr::RandrClientState,
    /// Last `Present` version this connection negotiated (C-103).
    pub(crate) present_version: Option<(u32, u32)>,
    /// Last `DRI3` version this connection negotiated (C-X03-WIRE).
    pub(crate) dri3_version: Option<(u32, u32)>,
    /// Last `SYNC` version this connection negotiated (C-X03-WIRE).
    pub(crate) sync_version: Option<(u8, u8)>,
    /// An `Await`/`AwaitFence` parked this connection; later requests wait in
    /// the bounded decoder buffer without executing (C-X03-WIRE).
    pub(crate) sync_paused: bool,
    /// MIT-SHM attachments; only this connection may name them (C-131).
    pub(crate) shm: crate::shm::ShmClientState,
    /// XI2 version and live subscriptions (C-173, C-175).
    pub(crate) xi2: crate::xinput::Xi2ClientState,
    /// BIG-REQUESTS `Enable` was answered; a zero 16-bit length now carries
    /// a `CARD32` total length.
    pub(crate) big_requests: bool,
    /// Windows this connection added to its save set.
    pub(crate) save_set: BTreeSet<u32>,
    /// Connection role bound by the adopt call.
    pub(crate) role: ClientRole,
    /// Absolute stream offset of the next byte fed to the framer.
    /// Descriptors delivered by `SCM_RIGHTS` are attributed to the request
    /// whose first byte shares this offset.
    pub(crate) stream_offset: usize,
    /// Descriptors that arrived with a stream offset, in arrival order.
    pub(crate) pending_fds: Vec<(usize, Vec<RawFd>)>,
    /// Descriptors attached to queued reply bytes, keyed by their offset in
    /// the output buffer.
    pub(crate) output_fds: Vec<(usize, Vec<RawFd>)>,
}

/// One complete request frame held while its connection is parked on an
/// `Await`/`AwaitFence` (C-X03-WIRE).  The frame and its attributed
/// descriptors execute in order once the wait settles.
pub(crate) struct ParkedRequest {
    pub(crate) frame: Vec<u8>,
    pub(crate) fds: Vec<RawFd>,
    pub(crate) bytes: usize,
    /// Declared length units when the framer rejected an oversized frame.
    pub(crate) bad_length: Option<u32>,
}

pub(crate) struct Window {
    /// Instance-unique identity; a replacement using the same XID gets a new
    /// one, so queued deliveries never follow XID reuse (C-110).
    pub(crate) identity: u64,
    /// Connection reference of this window's creator, fixed at creation.
    pub(crate) creator_ref: u64,
    pub(crate) parent: u32,
    pub(crate) owner: Option<ClientId>,
    pub(crate) x: i16,
    pub(crate) y: i16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) border_width: u16,
    pub(crate) depth: u8,
    /// Advertised visual this window was created with.  `ROOT_VISUAL`
    /// for depth 24; the depth-32 `ARGB_VISUAL` only under `render_argb`.
    pub(crate) visual: u32,
    pub(crate) input_only: bool,
    pub(crate) mapped: bool,
    pub(crate) override_redirect: bool,
    /// `CWSaveUnder` creation hint; reported back, saves no pixels (C-161).
    pub(crate) save_under: bool,
    /// Creation-time `BitGravity`; C-53 windows omit it and report Forget.
    pub(crate) bit_gravity: u8,
    pub(crate) pixels: crate::pixels::WindowPixels,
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
    /// Committed pixels of the border band when an `IncludeInferiors`
    /// operation writes a descendant's visible border; an absent entry keeps
    /// `BorderPixel` (C-147, C-214).
    pub(crate) border_pixels: BTreeMap<(i32, i32), u32>,
    /// Surface identity for a root-child `InputOutput` window (C-16).
    pub(crate) surface: Option<crate::host::SurfaceId>,
    /// Client shape regions and per-connection notification selections (C-39).
    pub(crate) shape: ShapeState,
    /// Colormap bound to this window; `None` after retirement (C-151, C-153).
    pub(crate) colormap: u32,
    /// Bound cursor image; `None` inherits the parent (C-157, C-206). The
    /// image is shared, so `FreeCursor` retires the ID without clearing a
    /// binding and an ID reuse never retargets an older binding.
    pub(crate) cursor: Option<Rc<CursorImage>>,
}

/// Current owner of one selection atom (C-140, C-163).  `None` keeps the
/// last-change time for a cleared selection so stale changes stay ignored.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SelectionOwner {
    pub(crate) client: Option<ClientId>,
    pub(crate) window: u32,
    pub(crate) last_changed: u32,
}

pub(crate) struct Pixmap {
    /// Instance-unique allocation identity; queued work keeps addressing the
    /// pixels it admitted even after XID reuse (C-108).
    pub(crate) identity: u64,
    pub(crate) owner: ClientId,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) depth: u8,
    /// Depth-24 storage; empty for a depth-1 bitmap and for shared storage.
    /// Shared so a queued Present operation keeps reading the admitted
    /// pixels after the XID is freed or reused (C-108).
    pub(crate) pixels: Rc<RefCell<Vec<u32>>>,
    /// Depth-1 storage; `None` for a depth-24 pixmap.
    pub(crate) bitmap: Option<Bitmap>,
    /// Bytes charged against the pixel budget.
    pub(crate) bytes: usize,
    /// SysV-backed pixels instead of `pixels` (C-135).
    pub(crate) shared: Option<crate::shm::SharedPixels>,
    /// DMA-BUF backing of a DRI3-imported or GPU-exported pixmap.
    pub(crate) gpu: Option<crate::gpu::GpuPixmapBacking>,
}

impl Pixmap {
    /// Whether the X11 pixels live only in a GPU backing (DRI3 import or
    /// export).  A software pixmap may cache an export copy, but its X11
    /// storage stays authoritative for later draws.
    pub(crate) fn is_gpu_backed(&self) -> bool {
        self.gpu.is_some() && self.shared.is_none() && self.pixels.borrow().is_empty()
    }

    /// Current pixel value at a row-major index; shared storage is read from
    /// the mapped segment (C-137).
    pub(crate) fn read_pixel(&self, index: usize) -> u32 {
        if let Some(shared) = &self.shared {
            return shared.pixel(index);
        }
        self.pixels.borrow().get(index).copied().unwrap_or(0)
    }

    /// Commit one X write into shared storage so the client observes the
    /// same bytes (C-135, C-137).
    pub(crate) fn write_pixel(&self, index: usize, value: u32) {
        if let Some(shared) = &self.shared {
            shared.set_pixel(index, value);
            return;
        }
        if let Some(slot) = self.pixels.borrow_mut().get_mut(index) {
            *slot = value;
        }
    }
}

/// Copy source storage: a pixmap or a window's own pixels (C-146, C-160).
enum CopySource<'a> {
    Pixmap(&'a Pixmap),
    Window(&'a Window),
}

impl CopySource<'_> {
    /// Pre-copy pixel at a row-major index; the caller applies the drawable
    /// depth mask (C-146).
    fn read(&self, index: usize) -> u32 {
        match self {
            Self::Pixmap(pixmap) => pixmap.read_pixel(index),
            Self::Window(window) => window.pixels.get(index).copied().unwrap_or(0),
        }
    }
}

pub(crate) struct GcResource {
    pub(crate) owner: ClientId,
    pub(crate) gc: Gc,
    /// Drawable depth the GC was created with; drawing elsewhere yields
    /// `BadMatch` (C-36).
    pub(crate) depth: u8,
    /// Snapshot installed by `SetGCClipRegion` with its signed origin (C-76).
    pub(crate) region_clip: Option<GcRegionClip>,
    /// Font a text request uses; the catalog entry outlives `CloseFont`
    /// (C-157).
    pub(crate) font: Option<&'static crate::font::CatalogFont>,
}

/// One client-created TrueColor map (C-149, C-150).
pub(crate) struct ColormapResource {
    pub(crate) owner: ClientId,
    /// Advertised C-60 visual that `CreateWindow` must match (C-151).
    pub(crate) visual: u32,
}

/// One `OpenFont` resource: the owner and the static catalog entry it bound.
pub(crate) struct FontResource {
    pub(crate) owner: ClientId,
    pub(crate) font: &'static crate::font::CatalogFont,
}

/// One cursor image, independent of the ID that names it (C-157, C-205, C-215).
/// The image is retained for the lifetime of the binding; no admitted protocol
/// request reads it, so the fields are write-only today (C-205, C-206).
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct CursorImage {
    pub(crate) owner: ClientId,
    pub(crate) width: u16,
    pub(crate) height: u16,
    /// Unsigned `CARD16` hotspot offsets, kept without truncation or sign
    /// reinterpretation (C-215).
    pub(crate) x_hot: i32,
    pub(crate) y_hot: i32,
    /// Source ink and mask rows in cursor space: a flat row-major run of
    /// `cursor_row_stride(width)` words per row, one bit per column from the
    /// low bit. C-205 cursors leave both empty and carry `argb` instead.
    pub(crate) source: Vec<u32>,
    pub(crate) mask: Vec<u32>,
    /// Premultiplied ARGB32 rows captured from a RENDER picture (C-205).
    pub(crate) argb: Option<Vec<u32>>,
}

impl CursorImage {
    /// Pixel storage charged to C-25 while an ID or binding retains the image.
    pub(crate) fn bytes(&self) -> usize {
        let pixels = self.source.len() + self.mask.len() + self.argb.as_ref().map_or(0, Vec::len);
        pixels.saturating_mul(4)
    }
}

/// One cursor ID: its image and the XFIXES name atom, if any (C-206, C-207).
pub(crate) struct CursorResource {
    pub(crate) image: Rc<CursorImage>,
    pub(crate) name: Option<u32>,
}

/// The stored shape of a client GC clip together with the effective clip
/// origin. `SetClipRectangles` and `ChangeGC` both replace that origin, so
/// the stored pair always equals `Gc::clip_origin` (C-147, C-200).
#[derive(Clone, Debug)]
pub(crate) struct GcRegionClip {
    pub(crate) region: crate::region::Region,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

impl GcRegionClip {
    /// The clip translated by its effective origin (C-147, C-214).
    pub(crate) fn translated(&self, _gc: &Gc) -> crate::region::Region {
        self.region.clone().translate(self.x, self.y)
    }

    /// Point membership in the translated clip (C-147).
    pub(crate) fn contains(&self, _gc: &Gc, x: i32, y: i32) -> bool {
        self.region.contains(x - self.x, y - self.y)
    }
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
    /// ABI major 2 profile bits admitted for this instance (Profile
    /// admission).  `0` keeps the v1 core-only surface.
    pub profiles: u64,
    /// ABI major: `1` for `xsv_create`, `2` for `xsv_create_v2`.
    pub abi_major: u32,
    /// X screen millimetres; `0` means `floor(pixels / 4)`.
    pub root_width_mm: u16,
    pub root_height_mm: u16,
    /// XWM-role resource sub-quota; `0` leaves the instance total as the
    /// only bound.
    pub xwm_max_resources: usize,
    /// Window and Pixmap count quotas from `xsv_config_v2`; `0` keeps the v1
    /// surface free of a count bound.
    pub max_windows: usize,
    pub max_pixmaps: usize,
    /// `input_pairing_v2` capability requested by the creating symbol.
    pub input_pairing: bool,
    /// GPU broker constructed from an explicit render-node authorization.
    pub gpu: Option<crate::gpu::GpuBroker>,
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
            profiles: 0,
            abi_major: 1,
            root_width_mm: 0,
            root_height_mm: 0,
            xwm_max_resources: 0,
            max_windows: 0,
            max_pixmaps: 0,
            input_pairing: false,
            gpu: None,
        }
    }

    /// Register the test extension before service starts (C-9, C-10).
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
    /// The requested connection role is unavailable in this profile.
    RoleUnavailable,
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Registry(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::TooManyClients => write!(f, "client limit reached"),
            Self::RoleUnavailable => write!(f, "connection role is unavailable"),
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
    /// Admitted ABI major 2 profiles; `0` is the core-only surface.
    pub(crate) profiles: u64,
    /// Registered passive grabs keyed by window, modifiers and device code.
    /// A conflicting grab answers `BadAccess` and changes nothing.
    pub(crate) passive_grabs: BTreeMap<PassiveGrabKey, PassiveGrab>,
    /// ABI major of this instance (1 or 2).
    pub(crate) abi_major: u32,
    /// X screen millimetres reported by Setup.
    pub(crate) root_width_mm: u16,
    pub(crate) root_height_mm: u16,
    /// XWM-role resource sub-quota; `0` disables the extra bound.
    pub(crate) xwm_max_resources: usize,
    /// Window and Pixmap count quotas from `xsv_config_v2`; `0` is unbounded.
    pub(crate) max_windows: usize,
    pub(crate) max_pixmaps: usize,
    /// ABI major 2 window/XWM policy state and host event queue.
    pub(crate) wm: crate::wm::WmState,
    /// Logical display topology, configuration stamp and pending decision.
    pub(crate) display: crate::display::DisplayState,
    /// Full sequence of the request currently being handled (C-X06-ABI).
    pub(crate) current_request_sequence: u64,
    /// Test-harness monotonic clock; `None` reads the real clock.
    pub(crate) test_clock_ns: Option<u64>,
    /// Last poll-timer delay computed for the readiness descriptor, kept for
    /// deterministic assertions without waiting on a real timer.
    pub(crate) last_poll_timer_delay_ns: Option<u64>,
    /// Test-harness switch that makes root backing allocation report OOM.
    pub(crate) test_fail_root_backing_allocation: bool,
    pub(crate) windows: BTreeMap<u32, Window>,
    pub(crate) pixmaps: BTreeMap<u32, Pixmap>,
    pub(crate) gcs: BTreeMap<u32, GcResource>,
    /// Client-created TrueColor maps (C-149); the setup default stays in
    /// `setup`.
    pub(crate) colormaps: BTreeMap<u32, ColormapResource>,
    /// Client-open fonts from the shipped catalog (C-157).
    pub(crate) fonts: BTreeMap<u32, FontResource>,
    /// Glyph cursors built from those fonts (C-157).
    pub(crate) cursors: BTreeMap<u32, CursorResource>,
    /// RENDER pictures by owner XID (C-64).
    pub(crate) pictures: BTreeMap<u32, Picture>,
    /// RENDER glyph sets by owner XID (C-208).
    pub(crate) glyph_sets: BTreeMap<u32, GlyphSet>,
    /// Pixmaps freed while a picture still names their pixels (C-64).
    pub(crate) retired_pixmaps: BTreeMap<u64, RetiredPixmap>,
    pub(crate) next_retired_pixmap: u64,
    pub(crate) next_window_identity: u64,
    /// Allocation identities for pixmaps; XID reuse never rebinds one
    /// (C-108, C-131).
    pub(crate) next_pixmap_identity: u64,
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
    /// Current selection owners by atom, including cleared last-change
    /// times (C-140, C-163).
    pub(crate) selection_owners: BTreeMap<u32, SelectionOwner>,
    /// Descriptor-backed MIT-SHM segments bound on this instance.
    pub(crate) fd_attachments: usize,
    /// Descriptors delivered with the request currently being dispatched;
    /// the handler consumes them or `handle_request` closes them.
    pub(crate) request_fds: Vec<RawFd>,
    /// XFIXES `SelectSelectionInput` subscriptions keyed by
    /// `(client, window, selection)` (C-165).
    pub(crate) selection_inputs: BTreeMap<(ClientId, u32, u32), u32>,
    /// DAMAGE monitors, including their per-level accumulation (C-78–C-81).
    pub(crate) damage_monitors: BTreeMap<u32, crate::damage::DamageMonitor>,
    /// Present event selection contexts by client-owned context XID (C-104).
    pub(crate) present_contexts: BTreeMap<u32, PresentContext>,
    /// GPU broker and its unique-allocation ledger.
    pub(crate) gpu: crate::gpu::GpuBroker,
    /// SYNC counters, fences, sync objects and parked waits.
    pub(crate) sync: crate::sync::SyncState,
    /// Next instance-unique Present identifier (C-X03-COMMIT).
    pub(crate) present_next_id: u64,
    /// Queued Present operations ordered by due tick then request order.
    pub(crate) present_work: Vec<PresentWork>,
    /// Source end-of-use notifications held until the GPU reader settles.
    pub(crate) deferred_source_ends: Vec<DeferredSourceEnd>,
    /// Admitted pixmap allocations still read by queued work (C-108, C-25).
    pub(crate) present_retained: BTreeMap<u64, RetainedSource>,
    /// Software bytes reserved by cancelled base fallbacks whose readback
    /// holds are still settling; each entry refunds exactly once
    /// (C-X03-BUDGET).
    pub(crate) pending_software_refunds: Vec<(u64, usize)>,
    pub(crate) next_software_reservation: u64,
    /// Instance creation time for the software presentation clock (C-107).
    pub(crate) present_epoch: Instant,
    pub(crate) present_next_order: u64,
    /// Predefined and interned atoms shared by every connection (C-47).
    pub(crate) atoms: crate::atoms::Atoms,
    /// Logical X server time handed to events; one tick per request (C-50).
    pub(crate) now: u32,
    /// Admitted per-device XI2 grabs (C-178).
    pub(crate) xi2_grabs: BTreeMap<u16, crate::xinput::Xi2Grab>,
    /// Last grab time per concrete device, including released grabs (XI2).
    pub(crate) xi2_last_grab_time: BTreeMap<u16, u64>,
    /// True while replaying an XI2 freeze trigger.
    pub(crate) xi2_replaying: bool,
    /// Original grab window whose ancestors must not re-arm passive grabs
    /// during replay.
    pub(crate) xi2_replay_skip_grab: Option<u32>,
    /// Original modifier state during an XI2 replay for passive-grab matching.
    pub(crate) xi2_replay_mods: Option<u8>,
    pub(crate) xi2_passive_grabs: Vec<crate::xinput::Xi2PassiveGrab>,
    /// XI2 per-window cursor overrides keyed by `(X window, actual master
    /// device)`, shared by every connection (C-178, C-206).
    pub(crate) xi2_cursors: BTreeMap<(u32, u16), Rc<CursorImage>>,
    /// `input_pairing_v2` capability on this instance.
    pub(crate) input_pairing: bool,
    pub(crate) pressing: crate::pairing::PressBook,
    /// Bit 0 ignores the pointer grab, bit 1 the keyboard grab, during an
    /// `AllowEvents` replay.
    pub(crate) replay_ignore: u8,
    /// Grab generation whose owner actually received the last pointer button
    /// transition; used to gate `SyncPointer` freeze/replay latching.
    pub(crate) pointer_reported_generation: Option<u64>,
    /// Grab generation whose owner actually received the last key transition.
    pub(crate) keyboard_reported_generation: Option<u64>,
    /// Re-entrancy guard for the overflow disconnect sweep: cleanup of one
    /// slow client may queue events for another, and the outer sweep picks
    /// that one up.
    draining_overflow: bool,
    pub(crate) host_input: crate::host_input::HostInputState,
}

impl Server {
    pub fn new(config: ServerConfig) -> Result<Self, ServerError> {
        let mut registry = config.registry;
        if !registry.is_sealed() {
            registry.seal()?;
        }
        // Advertise only complete implementations (C-9, C-33).  Registration
        // still accepts metadata-only descriptors so local-session allocation rules keep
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
        // C-186: when both profiles are selected the one XKEYBOARD descriptor
        // must also declare `LatchLockState`; otherwise the selection is
        // incomplete and no instance may serve it.
        if registry.find_name(b"XTEST").is_some() {
            if let Some(xkb) = registry.find_name(b"XKEYBOARD") {
                if !xkb.descriptor.request_minors.contains(&5) {
                    return Err(ServerError::Registry(
                        RegistryError::IncompleteImplementation {
                            name: "XKEYBOARD".to_owned(),
                        },
                    ));
                }
            }
        }
        // The rule is symmetric: a hand-built registry must not expose
        // `LatchLockState` without the XTEST control that admits it.
        if registry.find_name(b"XTEST").is_none()
            && config.profiles & crate::profile::PROFILE_XI2_MODERN == 0
        {
            if let Some(xkb) = registry.find_name(b"XKEYBOARD") {
                if xkb.descriptor.request_minors.contains(&5) {
                    return Err(ServerError::Registry(
                        RegistryError::IncompleteImplementation {
                            name: "XKEYBOARD".to_owned(),
                        },
                    ));
                }
            }
        }
        let root = setup::ROOT_WINDOW;
        let width = config.root_width;
        let height = config.root_height;
        // The X screen may legitimately be configured up to 65535x65535; a
        // 17 GiB eager root buffer would be an out-of-memory abort, so the
        // backing is lazily committed above 16M pixels (see `pixels`).
        let root_pixels = usize::from(width) * usize::from(height);
        let root_backing =
            crate::pixels::WindowPixels::zeroed(root_pixels).map_err(ServerError::Io)?;
        let root_window = Window {
            identity: 1,
            creator_ref: 0,
            parent: root,
            owner: None,
            x: 0,
            y: 0,
            width,
            height,
            border_width: 0,
            depth: 24,
            visual: setup::ROOT_VISUAL,
            input_only: false,
            mapped: true,
            override_redirect: false,
            save_under: false,
            bit_gravity: 0,
            background_pixel: 0,
            border_pixel: 0,
            colormap: setup::ROOT_COLORMAP,
            cursor: None,
            selections: BTreeMap::new(),
            children: Vec::new(),
            border_pixels: BTreeMap::new(),
            pixels: root_backing,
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
        let effective_width_mm = if config.root_width_mm == 0 {
            config.root_width / 4
        } else {
            config.root_width_mm
        };
        let effective_height_mm = if config.root_height_mm == 0 {
            config.root_height / 4
        } else {
            config.root_height_mm
        };
        let display = if config.profiles & crate::profile::PROFILE_RANDR_LOGICAL != 0 {
            crate::display::DisplayState::logical(
                width,
                height,
                effective_width_mm,
                effective_height_mm,
            )
        } else {
            crate::display::DisplayState::inactive()
        };
        Ok(Self {
            cookie: config.cookie,
            registry,
            root,
            root_width: width,
            root_height: height,
            max_request_units: config.max_request_units,
            max_clients: config.max_clients,
            xid_mask: config.xid_mask,
            profiles: config.profiles,
            fd_attachments: 0,
            request_fds: Vec::new(),
            passive_grabs: BTreeMap::new(),
            abi_major: config.abi_major,
            root_width_mm: effective_width_mm,
            root_height_mm: effective_height_mm,
            xwm_max_resources: config.xwm_max_resources,
            max_windows: config.max_windows,
            max_pixmaps: config.max_pixmaps,
            input_pairing: config.input_pairing,
            pressing: crate::pairing::PressBook::default(),
            host_input: crate::host_input::HostInputState::default(),
            replay_ignore: 0,
            pointer_reported_generation: None,
            keyboard_reported_generation: None,
            wm: crate::wm::WmState::new(),
            display,
            current_request_sequence: 0,
            test_clock_ns: None,
            last_poll_timer_delay_ns: None,
            test_fail_root_backing_allocation: false,
            windows,
            pixmaps: BTreeMap::new(),
            gcs: BTreeMap::new(),
            colormaps: BTreeMap::new(),
            fonts: BTreeMap::new(),
            cursors: BTreeMap::new(),
            pictures: BTreeMap::new(),
            glyph_sets: BTreeMap::new(),
            retired_pixmaps: BTreeMap::new(),
            next_retired_pixmap: 1,
            next_window_identity: 2,
            clients: BTreeMap::new(),
            next_client_id: 0,
            host: HostState::new(config.limits, config.embedded),
            poll,
            retained_bytes_used: root_pixels * 4,
            regions: BTreeMap::new(),
            selection_owners: BTreeMap::new(),
            selection_inputs: BTreeMap::new(),
            damage_monitors: BTreeMap::new(),
            present_contexts: BTreeMap::new(),
            gpu: config.gpu.unwrap_or_else(crate::gpu::GpuBroker::disabled),
            sync: crate::sync::SyncState::default(),
            present_next_id: 1,
            present_work: Vec::new(),
            deferred_source_ends: Vec::new(),
            present_retained: BTreeMap::new(),
            pending_software_refunds: Vec::new(),
            next_software_reservation: 1,
            next_pixmap_identity: 1,
            present_epoch: Instant::now(),
            present_next_order: 1,
            atoms: crate::atoms::Atoms::new(),
            now: 0,
            xi2_grabs: BTreeMap::new(),
            xi2_last_grab_time: BTreeMap::new(),
            xi2_replaying: false,
            xi2_replay_skip_grab: None,
            xi2_replay_mods: None,
            xi2_passive_grabs: Vec::new(),
            xi2_cursors: BTreeMap::new(),
            draining_overflow: false,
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
    /// becomes nonblocking; a local-session caller keeps ownership only on error.
    pub fn adopt(&mut self, stream: UnixStream) -> Result<ClientId, ServerError> {
        self.try_adopt(stream).map_err(|(_, error)| error)
    }

    /// Adopt a connected local stream, handing it back unchanged on failure so
    /// the embedded caller retains ownership (C-14).
    pub fn try_adopt(&mut self, stream: UnixStream) -> Result<ClientId, (UnixStream, ServerError)> {
        self.try_adopt_role(stream, ClientRole::Application)
    }

    /// Adopt a connected stream with its connection role.  The XWM
    /// role is unique per instance and only admitted when `xwm_icccm_ewmh`
    /// is enabled.
    pub fn try_adopt_role(
        &mut self,
        stream: UnixStream,
        role: ClientRole,
    ) -> Result<ClientId, (UnixStream, ServerError)> {
        self.try_adopt_role_with_ref(stream, role, 0)
    }

    fn try_adopt_role_with_ref(
        &mut self,
        stream: UnixStream,
        role: ClientRole,
        connection_ref: u64,
    ) -> Result<ClientId, (UnixStream, ServerError)> {
        if role == ClientRole::Xwm
            && (self.profiles & crate::profile::PROFILE_XWM_ICCCM_EWMH == 0
                || self.wm.xwm.is_some())
        {
            let error = if self.profiles & crate::profile::PROFILE_XWM_ICCCM_EWMH == 0 {
                ServerError::RoleUnavailable
            } else {
                ServerError::TooManyClients
            };
            return Err((stream, error));
        }
        if self.clients.len() >= self.max_clients {
            return Err((stream, ServerError::TooManyClients));
        }
        if let Err(error) = stream.set_nonblocking(true) {
            return Err((stream, ServerError::Io(error)));
        }
        let id = self.next_client_id;
        let used: BTreeSet<u32> = self.clients.values().map(|client| client.base).collect();
        let shift = 32 - self.xid_mask.leading_zeros();
        // Keep every client base inside the 29-bit X11 resource space.
        let slot_count = (0x2000_0000u32 - XID_BASE_START) >> shift;
        let Some(slot) =
            (0..slot_count).find(|slot| !used.contains(&(XID_BASE_START + (slot << shift))))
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
        let base = XID_BASE_START + (slot << shift);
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
                full_sequence: 1,
                base,
                mask: self.xid_mask,
                state: ClientState::AwaitingSetup,
                connection_ref,
                connection_live: true,
                overflow: false,
                wants_write: false,
                wants_read: true,
                paused: false,
                display_pause: false,
                gpu_pause: false,
                resumed_priority: false,
                pending_cleanup: false,
                grants: BTreeSet::new(),
                render_version: None,
                xfixes_version: None,
                damage_version: None,
                present_version: None,
                dri3_version: None,
                sync_version: None,
                sync_paused: false,
                xkb: crate::xkb::XkbClientState::default(),
                randr: crate::randr::RandrClientState::default(),
                shm: crate::shm::ShmClientState::default(),
                xi2: crate::xinput::Xi2ClientState::default(),
                big_requests: false,
                save_set: BTreeSet::new(),
                role,
                stream_offset: 0,
                pending_fds: Vec::new(),
                output_fds: Vec::new(),
            },
        );
        if role == ClientRole::Xwm {
            self.wm.xwm = Some(id);
        }
        Ok(id)
    }

    /// Pre-check an ABI major 2 role without touching a descriptor: returns
    /// `0` when the role may be adopted, `3` for an invalid role or profile,
    /// `2` when capacity or the single XWM role is already taken.
    pub fn role_admission(&self, role: u32) -> u32 {
        let role = match role {
            crate::wm::ROLE_APPLICATION => ClientRole::Application,
            crate::wm::ROLE_XWM => ClientRole::Xwm,
            _ => return crate::wm::V2_INVALID,
        };
        if role == ClientRole::Xwm && self.profiles & crate::profile::PROFILE_XWM_ICCCM_EWMH == 0 {
            return crate::wm::V2_INVALID;
        }
        if role == ClientRole::Xwm && self.wm.xwm.is_some() {
            return crate::wm::V2_LIMIT;
        }
        if self.clients.len() >= self.max_clients {
            return crate::wm::V2_LIMIT;
        }
        crate::wm::V2_OK
    }

    /// Adopt a connected stream for the ABI major 2 role code: `1` is an
    /// application and `2` the XWM role.
    pub fn adopt_role_stream(
        &mut self,
        stream: UnixStream,
        role: u32,
    ) -> Result<ClientId, (UnixStream, ServerError)> {
        let role = match role {
            crate::wm::ROLE_APPLICATION => ClientRole::Application,
            crate::wm::ROLE_XWM => ClientRole::Xwm,
            _ => return Err((stream, ServerError::RoleUnavailable)),
        };
        if role == ClientRole::Xwm && self.profiles & crate::profile::PROFILE_XWM_ICCCM_EWMH == 0 {
            return Err((stream, ServerError::RoleUnavailable));
        }
        self.try_adopt_role(stream, role)
    }

    /// Adopt an application stream and issue its connection reference in the
    /// same operation, so a rejected adopt never registers or consumes a ref.
    pub fn adopt_application_ref_stream(
        &mut self,
        stream: UnixStream,
    ) -> Result<u64, (UnixStream, ServerError)> {
        let Some(connection_ref) = allocate_connection_ref() else {
            return Err((stream, ServerError::TooManyClients));
        };
        match self.try_adopt_role_with_ref(stream, ClientRole::Application, connection_ref) {
            Ok(_) => Ok(connection_ref),
            Err((stream, error)) => Err((stream, error)),
        }
    }

    pub fn instance_generation(&self) -> u64 {
        self.wm.instance_generation
    }

    /// Resolve one v2 connection reference against the current instance and
    /// its live connections.  A read-only lookup: it never dispatches or
    /// consumes events.
    pub fn connection_ref_state(&self, instance_generation: u64, connection_ref: u64) -> u32 {
        if self.is_stopped() || self.is_failed() {
            return crate::wm::V2_STALE;
        }
        if connection_ref == 0 || instance_generation != self.wm.instance_generation {
            return crate::wm::V2_STALE;
        }
        let Some(client) = self
            .clients
            .values()
            .find(|client| client.connection_ref == connection_ref)
        else {
            return crate::wm::V2_STALE;
        };
        if !client.connection_live {
            return crate::wm::V2_STALE;
        }
        match client.state {
            ClientState::Active => crate::wm::V2_OK,
            ClientState::AwaitingSetup => crate::wm::V2_AGAIN,
            ClientState::Closing => crate::wm::V2_STALE,
        }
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
        let paused = self.sync_paused(id);
        let allowance = if paused {
            self.sync_read_allowance(id)
        } else {
            buffer.len()
        };
        if allowance == 0 {
            if paused {
                self.sync_output_interest();
            }
            return false;
        }
        let limit = allowance.min(buffer.len());
        let Some(fd) = self
            .clients
            .get(&id)
            .map(|client| client.stream.as_raw_fd())
        else {
            return false;
        };
        // `recvmsg` keeps `SCM_RIGHTS` descriptors with the byte they
        // accompany; each is attributed to the request whose first byte
        // shares that stream offset.
        match recv_with_fds(fd, &mut buffer[..limit]) {
            Ok(None) => false,
            Ok(Some((0, fds))) => {
                close_fds(fds);
                self.drop_client(id);
                true
            }
            Ok(Some((count, fds))) => {
                if let Some(client) = self.clients.get_mut(&id) {
                    let offset = client.stream_offset;
                    client.stream_offset += count;
                    if !fds.is_empty() {
                        client.pending_fds.push((offset, fds));
                    }
                    client.decoder.feed(&buffer[..count]);
                }
                if paused {
                    self.sync_collect_parked(id);
                    self.sync_output_interest();
                }
                true
            }
            Err(_) => {
                self.drop_client(id);
                true
            }
        }
    }

    /// Probe paused or just-resumed connections for a peer close without
    /// consuming their bytes.  A closed peer is removed even when the socket
    /// still holds unread bytes (poll reports `POLLHUP`/`POLLRDHUP`), so an
    /// uncommitted request cannot run later just because a queue slot opened.
    /// Ordinary connections keep their complete buffered requests and are
    /// processed before their EOF cleanup.
    pub(crate) fn prune_disconnected_input(&mut self) -> bool {
        if self.abi_major != 2 {
            return false;
        }
        let ids: Vec<ClientId> = self
            .clients
            .iter()
            .filter(|(_, client)| {
                !client.pending_cleanup
                    && (client.paused || client.resumed_priority || client.sync_paused)
            })
            .map(|(id, _)| *id)
            .collect();
        let mut progressed = false;
        for id in ids {
            let Some(fd) = self
                .clients
                .get(&id)
                .map(|client| client.stream.as_raw_fd())
            else {
                continue;
            };
            if peer_disconnected(fd) {
                self.drop_client(id);
                progressed = true;
            }
        }
        progressed
    }

    /// Handle at most one complete setup frame or request.
    pub(crate) fn process_one(&mut self, id: ClientId) -> bool {
        let Some(state) = self.clients.get(&id).map(|client| client.state) else {
            return false;
        };
        if state == ClientState::Closing {
            return false;
        }
        if self.sync_paused(id) {
            return false;
        }
        if self.clients.get(&id).is_some_and(|client| client.gpu_pause) {
            return false;
        }
        // GPU credit gates a parked connection's replay too: the parked
        // queue head is the next request that would run, so it must clear the
        // same admission a freshly decoded frame needs (C-X03-COMMIT).
        if self.abi_major == 2 && self.gpu.enabled {
            if let Some(request) = self.pending_gpu_present(id) {
                if !self.gpu_admission_open(request.surface) {
                    if let Some(client) = self.clients.get_mut(&id) {
                        client.gpu_pause = true;
                    }
                    return false;
                }
            }
        }
        if let Some(parked) = self
            .sync
            .parked
            .get_mut(&id)
            .and_then(|queue| queue.pop_front())
        {
            if let Some(units) = parked.bad_length {
                let sequence = self.take_sequence(id);
                let (major, minor) = match parked.frame.first() {
                    Some(opcode) => (
                        *opcode,
                        if *opcode >= 128 {
                            parked.frame.get(1).copied().unwrap_or(0) as u16
                        } else {
                            0
                        },
                    ),
                    None => (0, 0),
                };
                close_fds(parked.fds);
                self.send_error(id, ERROR_LENGTH, sequence, units, major, minor);
            } else {
                self.request_fds = parked.fds;
                self.handle_request(id, &parked.frame);
                self.close_request_fd();
                self.disconnect_overflowed_clients();
            }
            return true;
        }
        // A connection holding a pending display decision keeps its later
        // requests in input order until the decision settles (C-X06-WRITE).
        if self
            .clients
            .get(&id)
            .is_some_and(|client| client.paused && client.display_pause)
        {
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
                    // Setup never carries a descriptor; one here is a
                    // transport violation.
                    let carried = self
                        .clients
                        .get_mut(&id)
                        .map(|client| std::mem::take(&mut client.pending_fds))
                        .unwrap_or_default();
                    if !carried.is_empty() {
                        for (_, fds) in carried {
                            close_fds(fds);
                        }
                        self.drop_client(id);
                        return true;
                    }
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
        // A request that cannot commit stays in this connection's input order;
        // only this connection pauses, its peers keep working
        // (C-V2-LIFECYCLE back-pressure).  A request whose validation already
        // fails carries an immediate error and changes nothing, and a request
        // that emits no lifecycle notification needs no budget: both run at
        // once instead of waiting behind a full queue.
        // The whole request decides admission and rejection: a 32-bit value
        // mask and long value lists live past the first words, so a truncated
        // peek would misjudge a legal request as an error.
        if self.abi_major == 2 && Self::is_lifecycle_opcode(header[0]) {
            let declared = match order {
                ByteOrder::Little => u16::from_le_bytes([header[2], header[3]]),
                ByteOrder::Big => u16::from_be_bytes([header[2], header[3]]),
            } as usize;
            let total = (declared * 4).max(8);
            if let Some(frame) = self
                .clients
                .get(&id)
                .filter(|client| client.decoder.pending_bytes() >= total)
                .map(|client| client.decoder.peek(total).to_vec())
            {
                if self.client_complete_frame(id) {
                    let room = self.lifecycle_request_room(id, &frame, order);
                    let open =
                        self.lifecycle_room_open(room, &self.lifecycle_surfaces(id, &frame, order));
                    if !open && !self.lifecycle_request_rejected(id, order, &frame) {
                        if let Some(client) = self.clients.get_mut(&id) {
                            client.paused = true;
                        }
                        return false;
                    }
                }
            }
        }
        let polled: Result<Option<Vec<u8>>, xserver_wire::WireError> = {
            let client = self.clients.get_mut(&id).expect("client exists");
            let big_requests = client.big_requests;
            match client.decoder.poll_with_big_requests(order, big_requests) {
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
                let frame_len = frame.len();
                match self.attribute_frame_fds(id, frame_len) {
                    Some(fds) => {
                        self.request_fds = fds;
                        self.handle_request(id, &frame);
                        self.close_request_fd();
                        self.disconnect_overflowed_clients();
                        true
                    }
                    None => {
                        self.drop_client(id);
                        true
                    }
                }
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
                // A queued descriptor travels with the first byte it
                // accompanies: never write past its offset.
                let fd_at = client.output_fds.first().map(|(offset, _)| *offset);
                let limit = match fd_at {
                    Some(offset) if offset > client.output_pos => offset.min(client.output.len()),
                    _ => client.output.len(),
                };
                if fd_at == Some(client.output_pos) {
                    let (_, fds) = client.output_fds.remove(0);
                    let sent = {
                        let bytes = &client.output[client.output_pos..limit];
                        send_with_fds(client.stream.as_raw_fd(), bytes, &fds)
                    };
                    match sent {
                        Ok(0) => client.output_fds.insert(0, (client.output_pos, fds)),
                        Ok(count) => {
                            client.output_pos += count;
                            progress = true;
                            // SAFETY: the descriptors travelled with the bytes.
                            for fd in fds {
                                unsafe { close(fd) };
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {
                            client.output_fds.insert(0, (client.output_pos, fds));
                        }
                        Err(_) => {
                            // SAFETY: each descriptor is released once.
                            for fd in fds {
                                unsafe { close(fd) };
                            }
                            drop = true;
                        }
                    }
                } else {
                    let written = {
                        let bytes = &client.output[client.output_pos..limit];
                        client.stream.write(bytes)
                    };
                    match written {
                        Ok(0) => {}
                        Ok(count) => {
                            client.output_pos += count;
                            progress = true;
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                        Err(_) => drop = true,
                    }
                }
            }
            if client.output_pos == client.output.len() {
                client.output.clear();
                client.output_pos = 0;
                // A descriptor whose bytes never left cannot be paired with a
                // later reply: close it with the buffer.
                for (_, fds) in std::mem::take(&mut client.output_fds) {
                    for fd in fds {
                        // SAFETY: the queued descriptor is owned by this client.
                        unsafe { close(fd) };
                    }
                }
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
        let full = client.full_sequence;
        client.full_sequence = full.wrapping_add(1);
        self.current_request_sequence = full;
        sequence
    }

    fn handle_setup(&mut self, id: ClientId, frame: &[u8]) -> bool {
        let parsed = setup::parse(frame);
        let order = parsed
            .as_ref()
            .map(|request| request.order)
            .unwrap_or(ByteOrder::Little);
        let role = self
            .clients
            .get(&id)
            .map(|client| client.role)
            .unwrap_or(ClientRole::Application);
        let reason: Option<&'static [u8]> = match &parsed {
            Err(_) => Some(b"malformed setup request"),
            Ok(request) if request.major != 11 || request.minor != 0 => {
                Some(b"X11 protocol 11.0 required")
            }
            // The XWM role endpoint completes standard Setup with empty auth
            // name and data and never reuses an application cookie.
            Ok(request)
                if role == ClientRole::Xwm
                    && (!request.auth_name.is_empty() || !request.auth_data.is_empty()) =>
            {
                Some(b"XWM role requires empty authentication")
            }
            Ok(request)
                if role == ClientRole::Xwm
                    && (self.profiles & crate::profile::PROFILE_XWM_ICCCM_EWMH == 0) =>
            {
                Some(b"XWM role is unavailable")
            }
            Ok(request)
                if role == ClientRole::Application
                    && request.auth_name != b"MIT-MAGIC-COOKIE-1" =>
            {
                Some(b"MIT-MAGIC-COOKIE-1 authorization required")
            }
            Ok(request)
                if role == ClientRole::Application
                    && request.auth_data != self.cookie.as_slice() =>
            {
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
            self.root_width_mm,
            self.root_height_mm,
            self.max_request_units,
            self.profiles & crate::profile::PROFILE_RENDER_ARGB != 0,
        );
        if let Some(client) = self.clients.get_mut(&id) {
            client.order = Some(order);
            client.state = ClientState::Active;
            client.sequence = 1;
            client.last_sequence = 0;
            client.full_sequence = 1;
            client.output.extend_from_slice(&reply);
        }
        true
    }

    fn fail_setup(&mut self, id: ClientId, order: ByteOrder, reason: &[u8]) {
        // A role connection that never completed Setup gives its slot back
        // immediately: it holds no X11 resources and is not an active XWM.
        if self.wm.xwm == Some(id) {
            self.wm.xwm = None;
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.order = Some(order);
            client
                .output
                .extend_from_slice(&setup::failure(order, reason));
            client.state = ClientState::Closing;
            client.connection_live = false;
        }
    }

    /// Run one request.  Window-tree requests commit as one lifecycle
    /// transaction, so their notifications are reserved and delivered as a
    /// batch (C-V2-LIFECYCLE).
    /// Whether this window-tree request already fails its XID validation, so
    /// the handler would only emit an error and commit nothing.  Such a
    /// request must be answered immediately instead of waiting behind the
    /// lifecycle budget (C-V2-LIFECYCLE: validate first, then reserve).
    fn lifecycle_request_rejected(&self, id: ClientId, order: ByteOrder, frame: &[u8]) -> bool {
        if frame.len() < 8 {
            return true;
        }
        let word = |offset: usize| -> Option<u32> {
            let bytes = frame.get(offset..offset + 4)?;
            Some(match order {
                ByteOrder::Little => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                ByteOrder::Big => u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            })
        };
        let half = |offset: usize| -> Option<u16> {
            let bytes = frame.get(offset..offset + 2)?;
            Some(match order {
                ByteOrder::Little => u16::from_le_bytes([bytes[0], bytes[1]]),
                ByteOrder::Big => u16::from_be_bytes([bytes[0], bytes[1]]),
            })
        };
        let opcode = frame[0];
        // CirculateWindow carries its direction in the header's data byte and
        // the handler answers anything above `LowerHighest` with BadValue
        // before it looks at the window, so the decision is taken here too.
        if opcode == 13 && frame.get(1).copied().unwrap_or(u8::MAX) > 1 {
            return true;
        }
        // The core-only surface answers these opcodes with BadRequest before
        // the window-tree handler runs, so they are rejected before the budget.
        if self.profiles & crate::profile::PROFILE_CORE_MODERN == 0
            && matches!(opcode, 5 | 7 | 11 | 13)
        {
            return true;
        }
        // CreateWindow names the new id at 4 and its parent at 8; a duplicate
        // id or a missing parent is answered without touching the tree.
        // ReparentWindow names the moved window at 4 and the new parent at 8.
        if opcode == 1 {
            // Same order and answers as the handler: an undefined value mask is
            // BadValue, a foreign or already used XID is BadIDChoice, a missing
            // parent is BadWindow.
            if let Some(mask) = frame_mask(order, frame, 28) {
                if mask & !CW_MASK_DEFINED != 0 {
                    return true;
                }
            }
            let Some(wid) = word(4) else {
                return true;
            };
            let owned = self
                .clients
                .get(&id)
                .map(|client| owns_xid(client, wid))
                .unwrap_or(false);
            if !owned || self.resource_used(wid) {
                return true;
            }
            return word(8)
                .map(|parent| !self.windows.contains_key(&parent))
                .unwrap_or(true);
        }
        if opcode == 12 {
            // The handler rejects an undefined value mask, a zero width or
            // height and an out-of-range stack mode with BadValue before it
            // touches the tree.
            // The mask is a 16-bit field at offset 8.  Every bit outside the
            // handler's defined set is a BadValue, including the bits above
            // the value mask, so the full word is checked before truncation.
            let Some(mask) = half(8) else {
                return true;
            };
            let value_mask = u32::from(mask);
            if value_mask & !CONFIG_WINDOW_MASK_DEFINED != 0 {
                return true;
            }
            let mask = value_mask;
            // A configure of the root itself is a BadMatch in the handler and
            // never waits for the budget.
            if word(4) == Some(self.root) {
                return true;
            }
            let mut values = Vec::new();
            let mut index = 0usize;
            for bit in 0..7u32 {
                if mask & (1 << bit) != 0 {
                    let Some(value) = word(12 + index * 4) else {
                        return true;
                    };
                    values.push((bit, value));
                    index += 1;
                }
            }
            if values
                .iter()
                .any(|(bit, value)| (*bit == 2 || *bit == 3) && *value == 0)
            {
                return true;
            }
            if values.iter().any(|(bit, value)| *bit == 6 && *value > 4) {
                return true;
            }
        }
        let Some(window) = word(4).filter(|window| self.windows.contains_key(window)) else {
            return true;
        };
        if opcode != 7 {
            return false;
        }
        let Some(parent) = word(8).filter(|parent| self.windows.contains_key(parent)) else {
            return true;
        };
        // The remaining pre-commit rejections belong to the handler and are
        // equally independent of the budget: the root cannot move, the new
        // parent cannot be the window or its descendant, and an input-output
        // window cannot move under an input-only parent.
        window == self.root
            || parent == window
            || self.is_descendant(parent, window)
            || (!self
                .windows
                .get(&window)
                .map(|window| window.input_only)
                .unwrap_or(false)
                && self
                    .windows
                    .get(&parent)
                    .map(|parent| parent.input_only)
                    .unwrap_or(false))
    }

    fn handle_request(&mut self, id: ClientId, frame: &[u8]) {
        let opcode = frame.first().copied().unwrap_or(0);
        let lifecycle = self.abi_major == 2 && Self::is_lifecycle_opcode(opcode);
        if lifecycle {
            let order = self
                .clients
                .get(&id)
                .and_then(|client| client.order)
                .unwrap_or(ByteOrder::Little);
            if self.lifecycle_request_rejected(id, order, frame) {
                // A request that fails its validation returns its error at
                // once: it produces no notification and changes no state.
                self.handle_request_now(id, frame);
            } else {
                match self.lifecycle_request_room(id, frame, order) {
                    crate::wm::LifecycleRoom::None => self.handle_request_now(id, frame),
                    room => {
                        let affected = self.lifecycle_surfaces(id, frame, order);
                        if !self.lifecycle_room_open(room, &affected) {
                            return;
                        }
                        self.open_transaction();
                        self.handle_request_now(id, frame);
                        self.commit_lifecycle_transaction();
                    }
                }
            }
        } else {
            self.handle_request_now(id, frame);
        }
    }

    fn handle_request_now(&mut self, id: ClientId, frame: &[u8]) {
        let (order, sequence, full) = {
            let client = self.clients.get_mut(&id).expect("client exists");
            let sequence = client.sequence;
            client.last_sequence = sequence;
            client.sequence = sequence.wrapping_add(1);
            let full = client.full_sequence;
            client.full_sequence = full.wrapping_add(1);
            (
                client.order.expect("active client has an order"),
                sequence,
                full,
            )
        };
        self.current_request_sequence = full;
        // Host input supplies the session's monotonic clock and clients quote
        // it back in requests (C-163), so once host time is known the server
        // clock follows the live host clock instead of stopping between input
        // events or ticking ahead of real time.
        if self.host.seat.host_time_ms == 0 {
            self.now = self.now.wrapping_add(1);
        } else {
            let monotonic_now = (self.display_now_ns() / 1_000_000) as u32;
            let host_input_now = self.host.seat.time_ms;
            let host_now = if (monotonic_now.wrapping_sub(host_input_now) as i32) > 0 {
                monotonic_now
            } else {
                host_input_now
            };
            if (host_now.wrapping_sub(self.now) as i32) > 0 {
                self.now = host_now;
            }
        }
        if self.abi_major == 2 {
            // A host decision deadline settles before any other request runs
            // (C-X06-WRITE).
            self.display_settle_expired();
        }
        let opcode = frame[0];
        // A request's wire definition fixes how many descriptors it
        // carries.  A missing or extra descriptor closes the extras and
        // refuses the request before it commits.
        let mut expects_fd = 0usize;
        if opcode >= 128 && frame.len() >= 2 {
            if let Some(extension) = self.registry.find_opcode(opcode) {
                let minor = frame[1];
                expects_fd = match extension.descriptor.kind {
                    crate::registry::ExtensionKind::Shm
                        if minor == 6 && self.profiles & crate::profile::PROFILE_SHM_FD != 0 =>
                    {
                        1
                    }
                    crate::registry::ExtensionKind::Dri3 => match minor {
                        2 | 4 | 10 => 1,
                        7 => frame.get(12).copied().unwrap_or(0) as usize,
                        _ => 0,
                    },
                    _ => 0,
                };
            }
        }
        if self.request_fds.len() != expects_fd {
            close_fds(std::mem::take(&mut self.request_fds));
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                opcode as u32,
                opcode,
                frame.get(1).copied().unwrap_or(0) as u16,
            );
            return;
        }
        if opcode >= 128 {
            self.handle_extension(id, order, sequence, frame);
            self.close_request_fd();
            return;
        }
        // The incremental core requests belong to `core_modern` only; the
        // default core-only surface answers BadRequest exactly as before.
        if self.profiles & crate::profile::PROFILE_CORE_MODERN == 0
            && matches!(opcode, 5 | 6 | 7 | 11 | 13 | 21 | 28 | 29 | 33 | 34 | 41)
        {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, 0);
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
            17 => self.get_atom_name(id, order, sequence, frame),
            20 => self.get_property(id, order, sequence, frame),
            22 => self.set_selection_owner(id, order, sequence, frame),
            23 => self.get_selection_owner(id, order, sequence, frame),
            24 => self.convert_selection(id, order, sequence, frame),
            25 => self.send_event_request(id, order, sequence, frame),
            10 => self.unmap_window(id, order, sequence, frame),
            12 => self.configure_window(id, order, sequence, frame),
            14 => self.get_geometry(id, order, sequence, frame),
            15 => self.query_tree(id, order, sequence, frame),
            40 => self.translate_coordinates(id, order, sequence, frame),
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
            45 => self.open_font(id, order, sequence, frame),
            46 => self.close_font(id, order, sequence, frame),
            47 => self.query_font(id, order, sequence, frame),
            49 => self.list_fonts(id, order, sequence, frame),
            50 => self.list_fonts_with_info(id, order, sequence, frame),
            53 => self.create_pixmap(id, order, sequence, frame),
            54 => self.free_pixmap(id, order, sequence, frame),
            55 => self.create_gc(id, order, sequence, frame),
            56 => self.change_gc(id, order, sequence, frame),
            59 => self.set_clip_rectangles(id, order, sequence, frame),
            60 => self.free_gc(id, order, sequence, frame),
            65 => self.poly_line(id, order, sequence, frame),
            66 => self.poly_segment(id, order, sequence, frame),
            69 => self.fill_poly(id, order, sequence, frame),
            70 => self.poly_fill_rectangle(id, order, sequence, frame),
            71 => self.poly_fill_arc(id, order, sequence, frame),
            67 => self.poly_rectangle(id, order, sequence, frame),
            74 => self.poly_text8(id, order, sequence, frame),
            76 => self.image_text8(id, order, sequence, frame),
            73 => self.get_image(id, order, sequence, frame),
            61 => self.clear_area(id, order, sequence, frame),
            72 => self.put_image(id, order, sequence, frame),
            62 => self.copy_area(id, order, sequence, frame),
            91 => self.query_colors(id, order, sequence, frame),
            84 => self.alloc_color(id, order, sequence, frame),
            85 => self.alloc_named_color(id, order, sequence, frame),
            97 => self.query_best_size(id, order, sequence, frame),
            98 => self.query_extension(id, order, sequence, frame),
            78 => self.create_colormap(id, order, sequence, frame),
            79 => self.free_colormap(id, order, sequence, frame),
            99 => self.list_extensions(id, order, sequence, frame),
            93 => self.create_cursor(id, order, sequence, frame),
            94 => self.create_glyph_cursor(id, order, sequence, frame),
            95 => self.free_cursor(id, order, sequence, frame),
            101 => self.get_keyboard_mapping(id, order, sequence, frame),
            117 => self.get_pointer_mapping(id, order, sequence, frame),
            119 => self.get_modifier_mapping(id, order, sequence, frame),
            5 => self.destroy_subwindows(id, order, sequence, frame),
            6 => self.change_save_set(id, order, sequence, frame),
            7 => self.reparent_window(id, order, sequence, frame),
            11 => self.unmap_subwindows(id, order, sequence, frame),
            13 => self.circulate_window(id, order, sequence, frame),
            21 => self.list_properties(id, order, sequence, frame),
            28 => self.grab_button(id, order, sequence, frame),
            29 => self.ungrab_button(id, order, sequence, frame),
            33 => self.grab_key(id, order, sequence, frame),
            34 => self.ungrab_key(id, order, sequence, frame),
            41 => self.warp_pointer(id, order, sequence, frame),
            35 => self.allow_events(id, order, sequence, frame),
            other => self.send_error(id, ERROR_REQUEST, sequence, other as u32, other, 0),
        }
        self.close_request_fd();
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
        if !extension.descriptor.request_minors.contains(&frame[1]) {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
            return;
        }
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
            ExtensionKind::Xkb => self.handle_xkb(id, order, sequence, opcode, minor, frame),
            ExtensionKind::Present => {
                self.handle_present(id, order, sequence, opcode, minor, frame)
            }
            ExtensionKind::Dri3 => self.handle_dri3(id, order, sequence, opcode, minor, frame),
            ExtensionKind::Sync => self.handle_sync(id, order, sequence, opcode, minor, frame),
            ExtensionKind::Randr => {
                if self.logical_display_enabled() {
                    self.handle_randr_logical(id, order, sequence, opcode, minor, frame)
                } else {
                    self.handle_randr(id, order, sequence, opcode, minor, frame)
                }
            }
            ExtensionKind::Xinerama => {
                self.handle_xinerama(id, order, sequence, opcode, minor, frame)
            }
            ExtensionKind::Shm => self.handle_shm(id, order, sequence, opcode, minor, frame),
            ExtensionKind::XInput => self.handle_xinput(id, order, sequence, opcode, minor, frame),
            ExtensionKind::XTest => self.handle_xtest(id, order, sequence, opcode, minor, frame),
            ExtensionKind::BigRequests => self.handle_big_requests(id, order, sequence, frame),
            ExtensionKind::XResource => {
                self.handle_xresource(id, order, sequence, opcode, minor, frame)
            }
            ExtensionKind::MetadataOnly | ExtensionKind::TestEcho32 => {
                self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor)
            }
        }
    }
    /// BIG-REQUESTS 1.0 `Enable`: the one request in the extension.
    /// A successful reply fixes the frame cap at 4 MiB for this connection;
    /// later zero-length frames carry their total length in the next
    /// `CARD32`.
    fn handle_big_requests(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let opcode = frame[0];
        let minor = frame[1];
        if minor != 0 {
            self.send_error(
                id,
                ERROR_REQUEST,
                sequence,
                opcode as u32,
                opcode,
                minor as u16,
            );
            return;
        }
        if frame.len() != 4 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                frame.len() as u32,
                opcode,
                minor as u16,
            );
            return;
        }
        if let Some(client) = self.clients.get_mut(&id) {
            client.big_requests = true;
        }
        let mut reply = vec![0u8; 32];
        reply[0] = 1;
        reply[2..4].copy_from_slice(&order.put_u16(sequence));
        reply[8..12].copy_from_slice(&order.put_u32(BIG_REQUESTS_MAX_UNITS));
        self.queue(id, reply);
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
    // ------------------------------------------------------- startup core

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
        // `core_modern` adds Append; Prepend stays outside the admitted
        // core forms.
        if request.mode == 1 {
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
        if request.mode == 2 && self.profiles & crate::profile::PROFILE_CORE_MODERN == 0 {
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
        if self.property_write_denied(id, request.window, request.property) {
            self.send_error(id, ERROR_ACCESS, sequence, request.property, 18, 0);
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
        let existing = self
            .windows
            .get(&request.window)
            .and_then(|window| window.properties.get(&request.property));
        // Append keeps the payload when type and format agree; otherwise it
        // replaces the property, exactly like the core rule.
        let (replaced, data) = match existing {
            Some(property) if request.mode == 2 => {
                if property.type_atom == request.type_ && property.format == request.format {
                    let mut combined = property.data.clone();
                    combined.extend_from_slice(&data);
                    (property.data.len(), combined)
                } else {
                    (property.data.len(), data)
                }
            }
            Some(property) => (property.data.len(), data),
            None => (0, data),
        };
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
        let (width, height, background_none, background, mask) = (
            window.width as i32,
            window.height as i32,
            window.background_none,
            window.background_pixel,
            depth_mask(window.depth),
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
                        window.pixels[row + x as usize] = background & mask;
                    }
                }
            }
            self.host_draw_window(
                request.window,
                &[Damage {
                    x: x0,
                    y: y0,
                    width: (x1 - x0) as u32,
                    height: (y1 - y0) as u32,
                }],
            );
        }
        if request.exposures == 1 && self.window_viewable(request.window) {
            self.expose_window(
                request.window,
                x0,
                y0,
                (x1 - x0) as u16,
                (y1 - y0) as u16,
                Some((id, sequence)),
            );
        }
    }

    /// Core `PutImage` depth-1 `XYPixmap` uploads (C-51, C-158).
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
        // `XYBitmap` expands one bit plane into the GC colors on a depth-1 or
        // depth-24 pixmap (C-190, C-191).
        if request.format == 0 {
            self.put_image_xybitmap(id, sequence, &request);
            return;
        }
        // `ZPixmap` is the packed upload in every profile (C-126); depth-1
        // `XYPixmap` follows C-158's in-bounds planar form.
        if request.format == 2 {
            self.put_image_zpixmap(id, sequence, &request);
            return;
        }
        if request.format != 1 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 72, 0);
            return;
        }
        let (drawable_depth, drawable_width, drawable_height) =
            if let Some(window) = self.windows.get(&request.drawable) {
                if window.input_only {
                    self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
                    return;
                }
                (window.depth, window.width, window.height)
            } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
                (pixmap.depth, pixmap.width, pixmap.height)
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
        // C-158 admits only uploads whose declared extent fits the drawable;
        // other well-formed planar uploads stay outside the subset (C-126).
        let fits_drawable = request.dst_x >= 0
            && request.dst_y >= 0
            && i32::from(request.dst_x) + i32::from(request.width) <= i32::from(drawable_width)
            && i32::from(request.dst_y) + i32::from(request.height) <= i32::from(drawable_height);
        if !fits_drawable {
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
            let dst_y = i32::from(request.dst_y) + y as i32;
            for x in 0..request.width as i32 {
                let byte = request.data[row + x as usize / 8];
                let bit = byte & (1 << (x as usize % 8)) != 0;
                bitmap.set(i32::from(request.dst_x) + x, dst_y, bit);
            }
        }
    }

    /// Core `PutImage` `XYBitmap` upload (C-190, C-191): one depth-1 plane
    /// written into a depth-1 or depth-24 pixmap under the GC function,
    /// plane mask, destination bounds and GC clip.
    fn put_image_xybitmap(
        &mut self,
        id: ClientId,
        sequence: u16,
        request: &xserver_wire::generated::core::PutImageRequest,
    ) {
        let (drawable_depth, input_only) = if let Some(window) = self.windows.get(&request.drawable)
        {
            (window.depth, window.input_only)
        } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
            (pixmap.depth, false)
        } else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 72, 0);
            return;
        };
        let Some(resource) = self.gcs.get(&request.gc) else {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 72, 0);
            return;
        };
        let gc = resource.gc;
        let gc_depth = resource.depth;
        let gc_clip = resource.region_clip.clone();
        if request.depth != 1
            || request.left_pad as usize >= BITMAP_SCANLINE_PAD
            || input_only
            || gc_depth != drawable_depth
        {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        }
        // Only a depth-1 or depth-24 pixmap is admitted; a window or another
        // pixmap depth is a well-formed upload outside the subset, as is a
        // smaller nonzero left pad (C-191).
        if self.windows.contains_key(&request.drawable) || !matches!(drawable_depth, 1 | 24) {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 72, 0);
            return;
        }
        if request.left_pad != 0 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.left_pad as u32,
                72,
                0,
            );
            return;
        }
        let stride = Bitmap::stride_for(request.width);
        let Some(expected) = stride.checked_mul(request.height as usize) else {
            self.send_error(id, ERROR_LENGTH, sequence, 0, 72, 0);
            return;
        };
        if request.data.len() != expected {
            self.send_error(id, ERROR_LENGTH, sequence, request.data.len() as u32, 72, 0);
            return;
        }
        let bit = |x: u16, y: u16| -> bool {
            let byte = request.data[y as usize * stride + x as usize / 8];
            byte & (1 << (x as usize % 8)) != 0
        };
        if drawable_depth == 24 {
            let source = |x: usize, y: usize| -> u32 {
                if x < usize::from(request.width)
                    && y < usize::from(request.height)
                    && bit(x as u16, y as u16)
                {
                    gc.foreground & PIXEL_MASK
                } else {
                    gc.background & PIXEL_MASK
                }
            };
            if !self.draw_image_rect(
                id,
                sequence,
                request.drawable,
                &gc,
                gc_clip.as_ref(),
                i32::from(request.dst_x),
                i32::from(request.dst_y),
                request.width,
                request.height,
                24,
                0,
                0,
                &source,
            ) {
                self.send_error(id, ERROR_ALLOC, sequence, request.drawable, 72, 0);
                return;
            }
            return;
        }
        let plane = gc.plane_mask & 1;
        let Some(pixmap) = self.pixmaps.get_mut(&request.drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 72, 0);
            return;
        };
        let Some(bitmap) = pixmap.bitmap.as_mut() else {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        };
        let (width, height) = (i32::from(bitmap.width), i32::from(bitmap.height));
        let mut runs: Vec<Rect> = Vec::new();
        for y in 0..i32::from(request.height) {
            let py = i32::from(request.dst_y) + y;
            if py < 0 || py >= height {
                continue;
            }
            let mut run: Option<i32> = None;
            for x in 0..=i32::from(request.width) {
                let px = i32::from(request.dst_x) + x;
                let inside = x < i32::from(request.width)
                    && px >= 0
                    && px < width
                    && gc_clip
                        .as_ref()
                        .map(|clip| clip.region.contains(px - clip.x, py - clip.y))
                        .unwrap_or(true);
                if inside {
                    let source = if bit(x as u16, y as u16) {
                        gc.foreground & 1
                    } else {
                        gc.background & 1
                    };
                    let destination = u32::from(bitmap.get(px, py));
                    let result = gx(gc.function, source, destination) & 1;
                    let value = (result & plane) | (destination & !plane & 1);
                    bitmap.set(px, py, value != 0);
                    if run.is_none() {
                        run = Some(x);
                    }
                } else if let Some(start) = run.take() {
                    runs.push(Rect {
                        x: saturating_i16(i32::from(request.dst_x) + start),
                        y: saturating_i16(py),
                        width: (x - start).min(i32::from(u16::MAX)) as u16,
                        height: 1,
                    });
                }
            }
        }
        let region = crate::region::Region::from_rects(runs.iter().map(|rect| {
            crate::region::RegionRect::new(
                i32::from(rect.x),
                i32::from(rect.y),
                u32::from(rect.width),
                u32::from(rect.height),
            )
        }));
        self.damage_drawable(request.drawable, &region, Some((id, sequence)));
    }

    /// Core packed `PutImage` at depths 4, 8, 24 and 32 (C-126, C-127).
    fn put_image_zpixmap(
        &mut self,
        id: ClientId,
        sequence: u16,
        request: &xserver_wire::generated::core::PutImageRequest,
    ) {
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
        let Some(resource) = self.gcs.get(&request.gc) else {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 72, 0);
            return;
        };
        let gc = resource.gc;
        let gc_clip = resource.region_clip.clone();
        if request.depth != drawable_depth || resource.depth != drawable_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        }
        if drawable_depth == 1 {
            // C-202 admits this one packed depth-1 form.
            if request.left_pad != 0 {
                self.send_error(id, ERROR_MATCH, sequence, request.left_pad as u32, 72, 0);
                return;
            }
            self.put_image_depth_one(id, sequence, request, &gc, gc_clip.as_ref());
            return;
        }
        if !matches!(drawable_depth, 4 | 8 | 24 | 32) {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 72, 0);
            return;
        }
        if request.left_pad != 0 {
            self.send_error(id, ERROR_MATCH, sequence, request.left_pad as u32, 72, 0);
            return;
        }
        let (stride, bytes_per_pixel) = crate::shm::packed_layout(request.width, drawable_depth);
        let Some(expected) = stride.checked_mul(request.height as usize) else {
            self.send_error(id, ERROR_LENGTH, sequence, 0, 72, 0);
            return;
        };
        if request.data.len() != expected {
            self.send_error(id, ERROR_LENGTH, sequence, request.data.len() as u32, 72, 0);
            return;
        }
        let data = &request.data;
        let source = |x: usize, y: usize| -> u32 {
            let offset = y * stride + x * bytes_per_pixel;
            if bytes_per_pixel == 1 {
                u32::from(data[offset])
            } else {
                u32::from_le_bytes([
                    data[offset],
                    data[offset + 1],
                    data[offset + 2],
                    data[offset + 3],
                ])
            }
        };
        if !self.draw_image_rect(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            i32::from(request.dst_x),
            i32::from(request.dst_y),
            request.width,
            request.height,
            drawable_depth,
            0,
            0,
            &source,
        ) {
            self.send_error(id, ERROR_ALLOC, sequence, request.drawable, 72, 0);
            return;
        }
    }

    /// Core depth-1 `PutImage(ZPixmap)` (C-202). Bits are the source values;
    /// the GC function and its low plane-mask bit apply without color mapping.
    fn put_image_depth_one(
        &mut self,
        id: ClientId,
        sequence: u16,
        request: &xserver_wire::generated::core::PutImageRequest,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
    ) {
        let stride = Bitmap::stride_for(request.width);
        let Some(expected) = stride.checked_mul(request.height as usize) else {
            self.send_error(id, ERROR_LENGTH, sequence, 0, 72, 0);
            return;
        };
        if request.data.len() != expected {
            self.send_error(id, ERROR_LENGTH, sequence, request.data.len() as u32, 72, 0);
            return;
        }
        let dst_x = i32::from(request.dst_x);
        let dst_y = i32::from(request.dst_y);
        let Some((width, height)) = self
            .pixmaps
            .get(&request.drawable)
            .map(|pixmap| (pixmap.width, pixmap.height))
        else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 72, 0);
            return;
        };
        let mut written = crate::region::Region::from_rect(crate::region::RegionRect::new(
            dst_x,
            dst_y,
            u32::from(request.width),
            u32::from(request.height),
        ))
        .intersect(&crate::region::Region::from_rect(
            crate::region::RegionRect::new(0, 0, u32::from(width), u32::from(height)),
        ));
        if let Some(clip) = gc_clip {
            written = written.intersect(&clip.translated(gc));
        }
        if written.is_empty() {
            return;
        }
        let Some(pixmap) = self.pixmaps.get_mut(&request.drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 72, 0);
            return;
        };
        let Some(bitmap) = pixmap.bitmap.as_mut() else {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, 72, 0);
            return;
        };
        for y in 0..i32::from(request.height) {
            for x in 0..i32::from(request.width) {
                let px = dst_x + x;
                let py = dst_y + y;
                if !written.contains(px, py) {
                    continue;
                }
                let row = y as usize * stride;
                let bit = (request.data[row + x as usize / 8] >> (x as usize % 8)) & 1;
                bitmap.write_bit(gc, px, py, u32::from(bit));
            }
        }
        self.damage_drawable(request.drawable, &written, Some((id, sequence)));
    }

    /// Apply one packed image rectangle under the GC function, plane mask and
    /// every destination clip; shared `PutImage` and core `PutImage` both use
    /// this path (C-127, C-132). `false` means the request was refused before
    /// any pixel changed, so the caller owns the error and its opcode.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_image_rect(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        dst_x: i32,
        dst_y: i32,
        width: u16,
        height: u16,
        depth: u8,
        source_x: usize,
        source_y: usize,
        source: &dyn Fn(usize, usize) -> u32,
    ) -> bool {
        if width == 0 || height == 0 {
            return true;
        }
        if self.paints_inferiors(drawable, gc) {
            return self.image_visible_inferiors(
                id, sequence, drawable, gc, gc_clip, dst_x, dst_y, width, height, depth, source_x,
                source_y, source,
            );
        }
        let mut clip = self
            .damage_bounds(drawable)
            .unwrap_or_else(crate::region::Region::empty);
        let is_window = self.windows.contains_key(&drawable);
        if is_window {
            clip = clip.intersect(&self.effective_clip_region(drawable));
            let children = self.child_clip_rects(drawable);
            if !children.is_empty() {
                let cover = crate::region::Region::from_rects(children.iter().map(|child| {
                    crate::region::RegionRect::new(
                        child.x0,
                        child.y0,
                        (child.x1 - child.x0) as u32,
                        (child.y1 - child.y0) as u32,
                    )
                }));
                clip = clip.subtract(&cover);
            }
        }
        if let Some(clip_rects) = gc_clip {
            clip = clip.intersect(&clip_rects.translated(gc));
        }
        let requested = crate::region::Region::from_rect(crate::region::RegionRect::new(
            dst_x,
            dst_y,
            u32::from(width),
            u32::from(height),
        ));
        let written = requested.intersect(&clip);
        if written.is_empty() {
            return true;
        }
        let mask = depth_mask(depth);
        let plane = gc.plane_mask & mask;
        let drawable_width = if is_window {
            self.windows
                .get(&drawable)
                .map(|window| window.width as usize)
        } else {
            self.pixmaps
                .get(&drawable)
                .map(|pixmap| pixmap.width as usize)
        }
        .unwrap_or(0);
        if drawable_width == 0 {
            return true;
        }
        let mut updates: Vec<(usize, u32)> = Vec::new();
        for rect in written.rects() {
            for y in rect.y..rect.bottom() as i32 {
                for x in rect.x..rect.right() as i32 {
                    let sx = source_x as i32 + (x - dst_x);
                    let sy = source_y as i32 + (y - dst_y);
                    let value = source(sx as usize, sy as usize) & mask;
                    let index = y as usize * drawable_width + x as usize;
                    let current = if is_window {
                        self.window_pixel(drawable, x, y).unwrap_or(0)
                    } else {
                        self.pixmaps
                            .get(&drawable)
                            .map(|pixmap| pixmap.read_pixel(index))
                            .unwrap_or(0)
                    } & mask;
                    let result = gx(gc.function, value, current) & mask;
                    updates.push((index, (result & plane) | (current & !plane & mask)));
                }
            }
        }
        if is_window {
            if let Some(window) = self.windows.get_mut(&drawable) {
                for (index, value) in updates {
                    if let Some(slot) = window.pixels.get_mut(index) {
                        *slot = value;
                    }
                }
            }
            let rects: Vec<Damage> = written
                .rects()
                .iter()
                .map(|rect| Damage {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                })
                .collect();
            self.host_draw_window(drawable, &rects);
        } else if let Some(pixmap) = self.pixmaps.get(&drawable) {
            match &pixmap.shared {
                Some(shared) => {
                    for (index, value) in updates {
                        shared.set_pixel(index, value);
                    }
                }
                None => {
                    let mut pixels = pixmap.pixels.borrow_mut();
                    for (index, value) in updates {
                        if let Some(slot) = pixels.get_mut(index) {
                            *slot = value;
                        }
                    }
                }
            }
        }
        self.damage_drawable(drawable, &written, Some((id, sequence)));
        true
    }

    /// `QueryColors` for the setup default map (C-52) and live client maps
    /// (C-150).
    fn query_colors(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_query_colors_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 91, 0, error);
                return;
            }
        };
        if request.cmap != setup::ROOT_COLORMAP && !self.colormaps.contains_key(&request.cmap) {
            self.send_error(id, ERROR_COLORMAP, sequence, request.cmap, 91, 0);
            return;
        }
        let default_map = request.cmap == setup::ROOT_COLORMAP;
        let mut colors = Vec::with_capacity(request.pixels.len());
        for pixel in &request.pixels {
            if *pixel > PIXEL_MASK {
                self.send_error(id, ERROR_VALUE, sequence, *pixel, 91, 0);
                return;
            }
            // The default map advertises only setup black and white (C-52);
            // an allocated pixel does not become readable there.
            if default_map && crate::color::default_map_rejects_pixel(*pixel) {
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

    /// `GetAtomName` (C-142): exact shared name bytes without a terminator.
    fn get_atom_name(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_get_atom_name_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 17, 0, error);
                return;
            }
        };
        let Some(name) = self.atoms.name(request.atom) else {
            self.send_error(id, ERROR_ATOM, sequence, request.atom, 17, 0);
            return;
        };
        let reply = GetAtomNameReply {
            name: name.to_vec(),
        };
        match encode_get_atom_name_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 17, 0, error),
        }
    }

    /// The connections one `SendEvent` reaches, or none (C-143).
    pub(crate) fn send_event_targets(
        &self,
        destination: u32,
        event_mask: u32,
        propagate: bool,
    ) -> Vec<ClientId> {
        let mut targets = Vec::new();
        if event_mask == 0 {
            if let Some(owner) = self
                .windows
                .get(&destination)
                .and_then(|window| window.owner)
            {
                targets.push(owner);
            }
            return targets;
        }
        let mut window_id = destination;
        let remaining = event_mask;
        loop {
            let Some(window) = self.windows.get(&window_id) else {
                break;
            };
            for (client, mask) in &window.selections {
                if mask & remaining != 0 {
                    targets.push(*client);
                }
            }
            if !targets.is_empty() {
                return targets;
            }
            if window_id == self.root || !propagate || remaining == 0 {
                break;
            }
            window_id = window.parent;
        }
        targets
    }

    /// Whether `code` falls inside a registered extension's event range.
    fn extension_event_code(&self, code: u8) -> bool {
        self.registry.extensions().iter().any(|extension| {
            extension
                .event_base
                .map(|base| {
                    u16::from(code) >= u16::from(base)
                        && u16::from(code)
                            < u16::from(base) + u16::from(extension.descriptor.event_range)
                })
                .unwrap_or(false)
        })
    }

    /// `SendEvent` (C-143, C-144): validate one event and deliver it with the
    /// synthetic bit set to each eligible connection.
    fn send_event_request(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_send_event_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 25, 0, error);
                return;
            }
        };
        if request.event.len() != 32 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                request.event.len() as u32,
                25,
                0,
            );
            return;
        }
        if request.propagate > 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.propagate as u32, 25, 0);
            return;
        }
        if request.destination <= 1 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.destination,
                25,
                0,
            );
            return;
        }
        if !self.windows.contains_key(&request.destination) {
            self.send_error(id, ERROR_WINDOW, sequence, request.destination, 25, 0);
            return;
        }
        if request.event_mask & !EVENT_MASK_MASK_DEFINED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.event_mask, 25, 0);
            return;
        }
        // The bounded ICCCM withdrawal notice C-144 admits in every profile
        // (ADR-015); a refusal keeps the generic type-18 answer below.
        if let Some(notice) = withdrawal_notice(
            self.root,
            order,
            request.destination,
            request.propagate == 1,
            request.event_mask,
            &request.event,
        ) {
            let targets = self.send_event_targets(request.destination, request.event_mask, false);
            for target in targets {
                self.send_event(target, Some((id, sequence)), |recipient, seq| {
                    withdrawal_notice_event(recipient, seq, &notice)
                });
            }
            return;
        }
        let code = request.event[0] & 0x7F;
        let shm_completion = self
            .registry
            .find_name(b"MIT-SHM")
            .and_then(|entry| entry.event_base);
        // `SelectionNotify` is the owner's answer in the `ConvertSelection`
        // handshake, so it is the one non-ClientMessage layout `SendEvent`
        // carries (C-164).
        if code == 31 {
            self.send_synthetic_selection_notify(
                id,
                order,
                sequence,
                request.destination,
                request.event_mask,
                request.propagate == 1,
                &request.event,
            );
            return;
        }
        if code != 33 && Some(code) != shm_completion {
            let error = if (2..=34).contains(&code) || self.extension_event_code(code) {
                ERROR_IMPLEMENTATION
            } else {
                ERROR_VALUE
            };
            self.send_error(id, error, sequence, u32::from(code), 25, 0);
            return;
        }
        if Some(code) == shm_completion && code != 33 {
            // Ordinary Completion at the registered MIT-SHM event code: keep
            // the layout, set the synthetic bit and never touch SHM state
            // (C-144).
            let targets = self.send_event_targets(
                request.destination,
                request.event_mask,
                request.propagate == 1,
            );
            for target in targets {
                self.send_event(target, Some((id, sequence)), |recipient, seq| {
                    synthetic_completion_event(recipient, order, seq, &request.event)
                });
            }
            return;
        }
        let format = request.event[1];
        if !matches!(format, 8 | 16 | 32) {
            self.send_error(id, ERROR_VALUE, sequence, u32::from(format), 25, 0);
            return;
        }
        if request.destination == self.root {
            self.wm_client_message(id, order, sequence, &request.event);
        }
        let targets = self.send_event_targets(
            request.destination,
            request.event_mask,
            request.propagate == 1,
        );
        for target in targets {
            self.send_event(target, Some((id, sequence)), |recipient, seq| {
                client_message_event(recipient, order, seq, &request.event)
            });
        }
    }

    /// `TranslateCoordinates` (C-145): committed interior origins and the
    /// topmost mapped child containing the point.
    fn translate_coordinates(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_translate_coordinates_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 40, 0, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.src_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.src_window, 40, 0);
            return;
        }
        if !self.windows.contains_key(&request.dst_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.dst_window, 40, 0);
            return;
        }
        let (Some(src_origin), Some(dst_origin)) = (
            self.window_root_origin(request.src_window),
            self.window_root_origin(request.dst_window),
        ) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.dst_window, 40, 0);
            return;
        };
        let dst_x = src_origin.0 + request.src_x as i32 - dst_origin.0;
        let dst_y = src_origin.1 + request.src_y as i32 - dst_origin.1;
        let child = self.translate_child(request.dst_window, dst_x, dst_y);
        let reply = TranslateCoordinatesReply {
            same_screen: 1,
            child,
            dst_x: dst_x as i16,
            dst_y: dst_y as i16,
        };
        match encode_translate_coordinates_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 40, 0, error),
        }
    }

    /// Topmost mapped immediate child containing the destination point,
    /// including its border and subject to bounding and input shapes (C-145).
    pub(crate) fn translate_child(&self, destination: u32, x: i32, y: i32) -> u32 {
        let Some(window) = self.windows.get(&destination) else {
            return 0;
        };
        for child_id in window.children.iter().rev() {
            let Some(child) = self.windows.get(child_id) else {
                continue;
            };
            if !child.mapped {
                continue;
            }
            let border = i32::from(child.border_width);
            let local_x = x - (i32::from(child.x) + border);
            let local_y = y - (i32::from(child.y) + border);
            if crate::shape::window_input_contains(child, local_x, local_y) {
                return *child_id;
            }
        }
        0
    }

    /// `CreateColormap` (C-149): a read-only TrueColor map that is never
    /// installed.
    fn create_colormap(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_create_colormap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 78, 0, error);
                return;
            }
        };
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 78, 0);
            return;
        }
        if request.alloc > 1 {
            self.send_error(id, ERROR_VALUE, sequence, u32::from(request.alloc), 78, 0);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 78, 0);
            return;
        }
        // A depth-32 window binds a Colormap for the ARGB visual; the
        // depth-24 root visual keeps its existing map.
        let visual_known = request.visual == setup::ROOT_VISUAL
            || (request.visual == setup::ARGB_VISUAL
                && self.profiles & crate::profile::PROFILE_RENDER_ARGB != 0);
        if !visual_known || request.alloc == 1 {
            self.send_error(id, ERROR_MATCH, sequence, request.visual, 78, 0);
            return;
        }
        let owned = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.mid))
            .unwrap_or(false);
        if !owned || self.resource_used(request.mid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.mid, 78, 0);
            return;
        }
        if self.retained_bytes_used + COLORMAP_BYTES > self.host.limits.max_pixmap_bytes {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 78, 0);
            return;
        }
        self.retained_bytes_used += COLORMAP_BYTES;
        self.colormaps.insert(
            request.mid,
            ColormapResource {
                owner: id,
                visual: request.visual,
            },
        );
        self.consume_grant(id, request.mid);
    }

    /// `FreeColormap` (C-152): the setup default is a no-op and a retired map
    /// clears every surviving reference (C-153).
    fn free_colormap(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_free_colormap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 79, 0, error);
                return;
            }
        };
        if request.cmap == setup::ROOT_COLORMAP {
            return;
        }
        if !self.colormaps.contains_key(&request.cmap) {
            self.send_error(id, ERROR_COLORMAP, sequence, request.cmap, 79, 0);
            return;
        }
        self.retire_colormap(request.cmap, Some((id, sequence)));
    }

    /// Retire one client map and detach it from every window that still names
    /// it, notifying each `ColormapChange` subscriber (C-152, C-153).
    fn retire_colormap(&mut self, colormap: u32, current: Option<(ClientId, u16)>) {
        if self.colormaps.remove(&colormap).is_none() {
            return;
        }
        self.retained_bytes_used = self.retained_bytes_used.saturating_sub(COLORMAP_BYTES);
        let affected: Vec<u32> = self
            .windows
            .iter()
            .filter(|(_, window)| window.colormap == colormap)
            .map(|(window, _)| *window)
            .collect();
        for window_id in affected {
            let targets: Vec<ClientId> = {
                let Some(window) = self.windows.get_mut(&window_id) else {
                    continue;
                };
                window.colormap = 0;
                window
                    .selections
                    .iter()
                    .filter(|(_, mask)| (*mask & EVENT_MASK_COLOR_MAP_CHANGE) != 0)
                    .map(|(client, _)| *client)
                    .collect()
            };
            for target in targets {
                self.send_event(target, current, |order, seq| {
                    colormap_notify(order, seq, window_id, 0)
                });
            }
        }
    }

    /// `CopyArea` (C-146-C-148): snapshot-consistent copy under the GC
    /// function, plane mask and every destination clip.  A depth-24 window
    /// source contributes only its visible pixels (C-160).
    fn copy_area(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_copy_area_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 62, 0, error);
                return;
            }
        };
        let src_is_window = self.windows.contains_key(&request.src_drawable);
        if !src_is_window && !self.pixmaps.contains_key(&request.src_drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.src_drawable, 62, 0);
            return;
        }
        let dst_is_window = self.windows.contains_key(&request.dst_drawable);
        if !dst_is_window && !self.pixmaps.contains_key(&request.dst_drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.dst_drawable, 62, 0);
            return;
        }
        let Some(resource) = self.gcs.get(&request.gc) else {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 62, 0);
            return;
        };
        let gc = resource.gc;
        let gc_depth = resource.depth;
        let gc_clip = resource.region_clip.clone();
        let src_input_only = self
            .windows
            .get(&request.src_drawable)
            .map(|window| window.input_only)
            .unwrap_or(false);
        if src_input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.src_drawable, 62, 0);
            return;
        }
        let dst_input_only = self
            .windows
            .get(&request.dst_drawable)
            .map(|window| window.input_only)
            .unwrap_or(false);
        if dst_input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.dst_drawable, 62, 0);
            return;
        }
        let src_depth = self
            .windows
            .get(&request.src_drawable)
            .map(|window| window.depth)
            .or_else(|| {
                self.pixmaps
                    .get(&request.src_drawable)
                    .map(|pixmap| pixmap.depth)
            })
            .unwrap_or(0);
        let dst_depth = self
            .windows
            .get(&request.dst_drawable)
            .map(|window| window.depth)
            .or_else(|| {
                self.pixmaps
                    .get(&request.dst_drawable)
                    .map(|pixmap| pixmap.depth)
            })
            .unwrap_or(0);
        if src_depth != dst_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.gc, 62, 0);
            return;
        }
        // Same-depth copies cover the advertised depths 4, 8, 24 and 32; a
        // depth-1 bitmap keeps planar storage and stays out (C-146). A window
        // source keeps C-160's depth-24 available-pixel path.
        if !matches!(src_depth, 4 | 8 | 24 | 32) || (src_is_window && src_depth != 24) {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.src_drawable,
                62,
                0,
            );
            return;
        }
        if gc_depth != src_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.gc, 62, 0);
            return;
        }
        let (src_width, src_height) = if let Some(window) = self.windows.get(&request.src_drawable)
        {
            (window.width, window.height)
        } else {
            let pixmap = self
                .pixmaps
                .get(&request.src_drawable)
                .expect("source drawable");
            (pixmap.width, pixmap.height)
        };
        let dst_width = if let Some(window) = self.windows.get(&request.dst_drawable) {
            window.width
        } else {
            self.pixmaps
                .get(&request.dst_drawable)
                .map(|pixmap| pixmap.width)
                .unwrap_or(0)
        };
        let background = self
            .windows
            .get(&request.dst_drawable)
            .map(|window| (window.background_pixel, window.background_none))
            .unwrap_or((0, true));

        let inferiors_src = src_is_window && gc.subwindow_mode == 1;
        let inferiors_dst = dst_is_window && gc.subwindow_mode == 1;
        let mut destination_clip = self
            .damage_bounds(request.dst_drawable)
            .unwrap_or_else(crate::region::Region::empty);
        if dst_is_window {
            destination_clip =
                destination_clip.intersect(&self.effective_clip_region(request.dst_drawable));
            if !inferiors_dst {
                let children = self.child_clip_rects(request.dst_drawable);
                if !children.is_empty() {
                    let cover = crate::region::Region::from_rects(children.iter().map(|clip| {
                        crate::region::RegionRect::new(
                            clip.x0,
                            clip.y0,
                            (clip.x1 - clip.x0) as u32,
                            (clip.y1 - clip.y0) as u32,
                        )
                    }));
                    destination_clip = destination_clip.subtract(&cover);
                }
            }
        }
        if let Some(clip) = &gc_clip {
            destination_clip = destination_clip.intersect(&clip.translated(&gc));
        }
        let requested = crate::region::Region::from_rect(crate::region::RegionRect::new(
            i32::from(request.dst_x),
            i32::from(request.dst_y),
            u32::from(request.width),
            u32::from(request.height),
        ));
        // An inferior write reaches only the pixels the screen shows of the
        // destination, so an obscured area is neither written nor a source
        // hole worth a `GraphicsExposure` (C-146, C-214).
        let destination = if dst_is_window && inferiors_dst {
            let visible = match self.window_root_origin(request.dst_drawable) {
                Some((origin_x, origin_y)) => self
                    .visible_interior_root(request.dst_drawable)
                    .translate(-origin_x, -origin_y),
                None => crate::region::Region::empty(),
            };
            requested.intersect(&destination_clip).intersect(&visible)
        } else {
            requested.intersect(&destination_clip)
        };
        let source_available = if src_is_window {
            if inferiors_src {
                // C-214: the source's visible pixels include its inferiors.
                // Obscured, nonviewable and out-of-bounds regions stay
                // unavailable (C-146, C-148).
                let mut region = self.visible_interior_root(request.src_drawable);
                region = match self.window_root_origin(request.src_drawable) {
                    Some((origin_x, origin_y)) => region.translate(-origin_x, -origin_y),
                    None => crate::region::Region::empty(),
                };
                region
                    .intersect(&self.effective_bounding_region(request.src_drawable))
                    .intersect(&crate::region::Region::from_rect(
                        crate::region::RegionRect::new(
                            0,
                            0,
                            u32::from(src_width),
                            u32::from(src_height),
                        ),
                    ))
            } else {
                self.copy_source_region(request.src_drawable)
            }
        } else {
            crate::region::Region::from_rect(crate::region::RegionRect::new(
                0,
                0,
                u32::from(src_width),
                u32::from(src_height),
            ))
        };
        let available = source_available.translate(
            i32::from(request.dst_x) - i32::from(request.src_x),
            i32::from(request.dst_y) - i32::from(request.src_y),
        );
        let holes = destination.subtract(&available);
        let repaint_holes = dst_is_window && !background.1;
        let written = if repaint_holes {
            destination.clone()
        } else {
            destination.subtract(&holes)
        };
        // Only bits inside the drawable depth take part (C-13, C-146); a
        // depth-24 window keeps the 24-bit mask.
        let mask = depth_mask(src_depth);
        let plane = gc.plane_mask & mask;
        let source_x = i32::from(request.src_x);
        let source_y = i32::from(request.src_y);
        let dest_x = i32::from(request.dst_x);
        let dest_y = i32::from(request.dst_y);

        let source_storage = if let Some(pixmap) = self.pixmaps.get(&request.src_drawable) {
            CopySource::Pixmap(pixmap)
        } else {
            CopySource::Window(
                self.windows
                    .get(&request.src_drawable)
                    .expect("source drawable"),
            )
        };
        let dest_window = self.windows.get(&request.dst_drawable);
        let dest_pixmap = self.pixmaps.get(&request.dst_drawable);
        // Every value reads pre-copy pixels, so an overlapping self-copy sees
        // the source row it was asked for (C-160).
        let mut updates: Vec<(i32, i32, u32)> = Vec::new();
        for rect in written.rects() {
            for y in rect.y..rect.bottom() as i32 {
                for x in rect.x..rect.right() as i32 {
                    let index = y as usize * usize::from(dst_width) + x as usize;
                    let value = if available.contains(x, y) {
                        let sx = source_x + (x - dest_x);
                        let sy = source_y + (y - dest_y);
                        let source = if inferiors_src {
                            self.window_pixel(request.src_drawable, sx, sy).unwrap_or(0) & mask
                        } else {
                            let source_index = sy as usize * usize::from(src_width) + sx as usize;
                            source_storage.read(source_index) & mask
                        };
                        let current = if inferiors_dst {
                            self.window_pixel(request.dst_drawable, x, y).unwrap_or(0) & mask
                        } else if let Some(window) = dest_window {
                            window.pixels.get(index).copied().unwrap_or(0) & mask
                        } else if let Some(pixmap) = dest_pixmap {
                            pixmap.read_pixel(index) & mask
                        } else {
                            0
                        };
                        let result = gx(gc.function, source, current) & mask;
                        (result & plane) | (current & !plane & mask)
                    } else {
                        background.0 & mask
                    };
                    updates.push((x, y, value));
                }
            }
        }
        if dst_is_window && inferiors_dst {
            let owners = self.visible_inferiors(request.dst_drawable);
            let planned: Vec<(usize, crate::region::Region)> = owners
                .iter()
                .enumerate()
                .filter_map(|(index, owner)| {
                    let damage = written.intersect(&owner.region);
                    (!damage.is_empty()).then_some((index, damage))
                })
                .collect();
            if !self.visible_write_budget_fits(&owners, &planned) {
                self.send_error(id, ERROR_ALLOC, sequence, request.dst_drawable, 62, 0);
                return;
            }
            for (index, damage) in &planned {
                let owner = &owners[*index];
                let shift = (owner.shift.0 + owner.border, owner.shift.1 + owner.border);
                let border_before = self
                    .windows
                    .get(&owner.window)
                    .map(|window| window.border_pixels.len())
                    .unwrap_or(0);
                let Some(window) = self.windows.get_mut(&owner.window) else {
                    continue;
                };
                let mut grid = WindowGrid {
                    window,
                    width: owner.outer_width,
                    border: owner.border,
                };
                for (x, y, value) in &updates {
                    if !damage.contains(*x, *y) {
                        continue;
                    }
                    let index = (*y + shift.1) as usize * owner.outer_width as usize
                        + (*x + shift.0) as usize;
                    grid.set_pixel(index, *value);
                }
                drop(grid);
                self.charge_border_pixels(owner.window, border_before);
                self.finish_visible_write(owner, damage, Some((id, sequence)));
            }
        } else if dst_is_window {
            let window = self.windows.get_mut(&request.dst_drawable).expect("window");
            for (x, y, value) in updates {
                let index = y as usize * usize::from(dst_width) + x as usize;
                window.pixels[index] = value;
            }
        } else if let Some(pixmap) = self.pixmaps.get(&request.dst_drawable) {
            for (x, y, value) in updates {
                let index = y as usize * usize::from(dst_width) + x as usize;
                pixmap.write_pixel(index, value);
            }
        }

        // Each visible owner reported its own damage and host refresh above,
        // so the named drawable's whole block would repeat every named-owned
        // rectangle.
        if !(dst_is_window && inferiors_dst) {
            self.damage_drawable(request.dst_drawable, &written, Some((id, sequence)));
        }
        if dst_is_window && !written.is_empty() && !inferiors_dst {
            let rects: Vec<Damage> = written
                .rects()
                .iter()
                .map(|rect| Damage {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                })
                .collect();
            self.host_draw_window(request.dst_drawable, &rects);
        }
        if gc.graphics_exposures {
            if holes.is_empty() {
                self.send_event(id, Some((id, sequence)), |order, seq| {
                    no_exposure_event(order, seq, request.dst_drawable)
                });
            } else {
                let rects = holes.rects();
                let total = rects.len();
                for (index, rect) in rects.iter().enumerate() {
                    let count = (total - 1 - index) as u16;
                    let x = rect.x;
                    let y = rect.y;
                    let width = rect.width as u16;
                    let height = rect.height as u16;
                    self.send_event(id, Some((id, sequence)), |order, seq| {
                        graphics_exposure_event(
                            order,
                            seq,
                            request.dst_drawable,
                            x,
                            y,
                            width,
                            height,
                            count,
                        )
                    });
                }
            }
        }
    }

    /// Available pixels of a window source: its own interior inside the
    /// effective clip, limited to what is actually visible, with mapped
    /// children removed.  Obscured, nonviewable and out-of-bounds regions
    /// stay unavailable (C-41, C-146, C-160).
    fn copy_source_region(&self, window_id: u32) -> crate::region::Region {
        let Some(window) = self.windows.get(&window_id) else {
            return crate::region::Region::empty();
        };
        let Some((origin_x, origin_y)) = self.window_root_origin(window_id) else {
            return crate::region::Region::empty();
        };
        let mut region = self
            .visible_interior_root(window_id)
            .translate(-origin_x, -origin_y);
        let bounds = crate::region::Region::from_rect(crate::region::RegionRect::new(
            0,
            0,
            u32::from(window.width),
            u32::from(window.height),
        ));
        region = region
            .intersect(&bounds)
            .intersect(&self.effective_clip_region(window_id));
        let children = self.child_clip_rects(window_id);
        if !children.is_empty() {
            let cover = crate::region::Region::from_rects(children.iter().map(|clip| {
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

    /// Root-space region of what the screen shows of this window's own
    /// interior: its effective clip, every ancestor's effective clip and
    /// minus every window stacked above it (C-13, C-41, C-160, C-214).
    fn visible_interior_root(&self, window_id: u32) -> crate::region::Region {
        let Some(window) = self.windows.get(&window_id) else {
            return crate::region::Region::empty();
        };
        if !self.window_viewable(window_id) {
            return crate::region::Region::empty();
        }
        let Some((origin_x, origin_y)) = self.window_root_origin(window_id) else {
            return crate::region::Region::empty();
        };
        let mut region = crate::region::Region::from_rect(crate::region::RegionRect::new(
            origin_x,
            origin_y,
            u32::from(window.width),
            u32::from(window.height),
        ))
        .intersect(
            &self
                .effective_clip_region(window_id)
                .translate(origin_x, origin_y),
        );
        let mut current = window_id;
        while current != self.root {
            let Some(node) = self.windows.get(&current) else {
                return crate::region::Region::empty();
            };
            let parent_id = node.parent;
            let Some(parent) = self.windows.get(&parent_id) else {
                return crate::region::Region::empty();
            };
            let Some(position) = parent.children.iter().position(|child| *child == current) else {
                return crate::region::Region::empty();
            };
            for sibling_id in &parent.children[position + 1..] {
                let Some(sibling) = self.windows.get(sibling_id) else {
                    continue;
                };
                if sibling.input_only || !sibling.mapped {
                    continue;
                }
                let Some((sibling_x, sibling_y)) = self.window_root_origin(*sibling_id) else {
                    continue;
                };
                for rect in self.effective_bounding_region(*sibling_id).rects() {
                    region = region.subtract(&crate::region::Region::from_rect(
                        crate::region::RegionRect::new(
                            sibling_x + rect.x,
                            sibling_y + rect.y,
                            rect.width,
                            rect.height,
                        ),
                    ));
                }
            }
            let Some((parent_x, parent_y)) = self.window_root_origin(parent_id) else {
                return crate::region::Region::empty();
            };
            // A child exists only inside the parent's interior and its
            // effective clip; the default clip region also spans the parent's
            // physical border, where `window_pixel` never composes a child
            // (C-41, C-214).
            region = region
                .intersect(&crate::region::Region::from_rect(
                    crate::region::RegionRect::new(
                        parent_x,
                        parent_y,
                        u32::from(parent.width),
                        u32::from(parent.height),
                    ),
                ))
                .intersect(
                    &self
                        .effective_clip_region(parent_id)
                        .translate(parent_x, parent_y),
                );
            current = parent_id;
        }
        region
    }

    /// Ordinary `Expose` batch for one window; a single rectangle ends the
    /// batch with `count = 0` (C-56).
    fn expose_window(
        &mut self,
        window: u32,
        x: i32,
        y: i32,
        width: u16,
        height: u16,
        sequence: Option<(ClientId, u16)>,
    ) {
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
            self.send_event(target, sequence, |order, seq| {
                expose(order, seq, window, x as i16, y as i16, width, height, 0)
            });
        }
    }

    /// One ordinary `Expose` batch for several rectangles of the same window:
    /// every event except the last carries the remaining count and only the
    /// final one identifies the batch end (C-56, C-203).
    fn expose_window_batch(
        &mut self,
        window: u32,
        rectangles: &[crate::region::RegionRect],
        sequence: Option<(ClientId, u16)>,
    ) {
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
            for (index, rectangle) in rectangles.iter().enumerate() {
                let count = (rectangles.len() - 1 - index) as u16;
                self.send_event(target, sequence, |order, seq| {
                    expose(
                        order,
                        seq,
                        window,
                        rectangle.x as i16,
                        rectangle.y as i16,
                        rectangle.width as u16,
                        rectangle.height as u16,
                        count,
                    )
                });
            }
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
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 1, 0);
            return;
        }
        // `max_windows` bounds the client windows of the instance (the root
        // is not counted); an over-quota request changes nothing.
        if self.max_windows > 0 && self.windows.len().saturating_sub(1) >= self.max_windows {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 1, 0);
            return;
        }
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
        let parent = self.windows.get(&request.parent).expect("parent exists");
        let parent_input_only = parent.input_only;
        let parent_depth = parent.depth;
        let parent_visual = parent.visual;
        let parent_colormap = parent.colormap;
        // `class=CopyFromParent` inherits the live parent's class and then
        // follows the same validation as that explicit class (C-154).
        let class = if request.class == 0 {
            if parent_input_only {
                2
            } else {
                1
            }
        } else {
            request.class
        };
        if class != 1 && class != 2 {
            // The error carries the supplied value, not the resolved class
            // (C-154, C-6).
            self.send_error(id, ERROR_VALUE, sequence, request.class as u32, 1, 0);
            return;
        }
        let input_only = class == 2;
        if input_only && (request.depth != 0 || request.border_width != 0) {
            self.send_error(id, ERROR_MATCH, sequence, request.wid, 1, 0);
            return;
        }
        if !input_only && parent_input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.parent, 1, 0);
            return;
        }
        let depth = if request.depth == 0 {
            parent_depth
        } else {
            request.depth
        };
        // The server admits exactly two `InputOutput` depths: the depth-24 root
        // visual and, only under `render_argb`, the depth-32 ARGB visual.
        // Depth 32 without the profile stays a `BadMatch`, and a depth-32
        // Pixmap is never a Window substitute.
        let argb_enabled = self.profiles & crate::profile::PROFILE_RENDER_ARGB != 0;
        if !input_only && depth != 24 && !(argb_enabled && depth == 32) {
            self.send_error(id, ERROR_MATCH, sequence, request.depth as u32, 1, 0);
            return;
        }
        // `visual=CopyFromParent` inherits the parent's visual, so a window
        // whose depth differs from its parent's must name the visual
        // explicitly (no cross-depth window through `CopyFromParent`).
        let visual = if request.visual == 0 {
            parent_visual
        } else {
            request.visual
        };
        let visual_depth = if input_only {
            0
        } else if visual == setup::ROOT_VISUAL {
            24
        } else if argb_enabled && visual == setup::ARGB_VISUAL {
            32
        } else {
            self.send_error(id, ERROR_MATCH, sequence, request.visual, 1, 0);
            return;
        };
        if !input_only && visual_depth != depth {
            self.send_error(id, ERROR_MATCH, sequence, request.depth as u32, 1, 0);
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
        // `CWColormap` names the setup default, a live client map with the
        // matching C-60 visual, or `CopyFromParent` inheriting the parent's
        // live map; `InputOnly` windows report no map (C-53, C-151, C-162).
        let colormap = match request.value_list.colormap {
            None => {
                if input_only {
                    0
                } else {
                    setup::ROOT_COLORMAP
                }
            }
            Some(0) => {
                // The inherited map must match this window's visual and
                // still be live; a retired parent map is `None` (C-153).
                let parent_map = if parent_colormap == setup::ROOT_COLORMAP {
                    Some(setup::ROOT_VISUAL)
                } else {
                    self.colormaps.get(&parent_colormap).map(|map| map.visual)
                };
                if input_only {
                    self.send_error(id, ERROR_MATCH, sequence, 0, 1, 0);
                    return;
                }
                if parent_colormap == 0 || parent_map != Some(visual) {
                    self.send_error(id, ERROR_MATCH, sequence, request.parent, 1, 0);
                    return;
                }
                parent_colormap
            }
            Some(value) if value == setup::ROOT_COLORMAP => {
                if input_only {
                    0
                } else if visual == setup::ROOT_VISUAL {
                    value
                } else {
                    self.send_error(id, ERROR_MATCH, sequence, value, 1, 0);
                    return;
                }
            }
            Some(value) => {
                let Some(map) = self.colormaps.get(&value) else {
                    self.send_error(id, ERROR_COLORMAP, sequence, value, 1, 0);
                    return;
                };
                if input_only || map.visual != visual {
                    self.send_error(id, ERROR_MATCH, sequence, value, 1, 0);
                    return;
                }
                value
            }
        };
        let cursor = match request.value_list.cursor {
            None | Some(0) => None,
            Some(value) => match self.cursors.get(&value) {
                Some(resource) => Some(resource.image.clone()),
                None => {
                    self.send_error(id, ERROR_CURSOR, sequence, value, 1, 0);
                    return;
                }
            },
        };
        // A solid `BackgroundPixel` is the window background; a bitmap
        // background stays outside the subset (C-53, C-148).
        let background_none = match request.value_list.background_pixmap {
            None | Some(0) => request.value_list.background_pixel.is_none(),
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
        let save_under = match request.value_list.save_under {
            None | Some(0) => false,
            Some(1) => true,
            Some(value) => {
                self.send_error(id, ERROR_VALUE, sequence, value, 1, 0);
                return;
            }
        };
        if request.width == 0 || request.height == 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.width as u32, 1, 0);
            return;
        }
        // A depth-32 window keeps its alpha channel, so the creation
        // colours are masked to the window's depth rather than 24 bits.
        let pixel_mask = depth_mask(depth);
        let background = request.value_list.background_pixel.unwrap_or(0) & pixel_mask;
        let border = request.value_list.border_pixel.unwrap_or(0) & pixel_mask;
        let override_redirect = request.value_list.override_redirect.unwrap_or(0) != 0;
        let bit_gravity = request.value_list.bit_gravity.unwrap_or(0) as u8;
        let pixel_bytes = request.width as usize * request.height as usize * 4;
        if !input_only && self.retained_bytes_used + pixel_bytes > self.host.limits.max_pixmap_bytes
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 1, 0);
            return;
        }
        let pixels = if input_only {
            crate::pixels::WindowPixels::dense(Vec::new())
        } else {
            crate::pixels::WindowPixels::dense(vec![
                background;
                request.width as usize * request.height as usize
            ])
        };
        let mut selections = BTreeMap::new();
        if let Some(mask) = request.value_list.event_mask {
            selections.insert(id, mask);
        }
        let window = Window {
            identity: self.next_window_identity,
            creator_ref: self
                .clients
                .get(&id)
                .map(|client| client.connection_ref)
                .unwrap_or(0),
            parent: request.parent,
            owner: Some(id),
            x: request.x,
            y: request.y,
            width: request.width,
            height: request.height,
            border_width: request.border_width,
            depth,
            input_only,
            visual: if input_only {
                setup::ROOT_VISUAL
            } else {
                visual
            },
            mapped: false,
            override_redirect,
            save_under,
            bit_gravity,
            background_pixel: background,
            border_pixel: border,
            background_none,
            colormap,
            cursor,
            properties: BTreeMap::new(),
            selections,
            children: Vec::new(),
            pixels,
            border_pixels: BTreeMap::new(),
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
        if let Some(value) = request.value_list.background_pixmap {
            if value != 0 {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, value, 2, 0);
                return;
            }
        }
        let cursor = match request.value_list.cursor {
            None => None,
            Some(0) => Some(None),
            Some(cursor) => match self.cursors.get(&cursor) {
                Some(resource) => Some(Some(resource.image.clone())),
                None => {
                    self.send_error(id, ERROR_CURSOR, sequence, cursor, 2, 0);
                    return;
                }
            },
        };
        // C-203 slots are validated before any attribute is touched so an
        // invalid mixed request changes nothing.
        let gravity = match request.value_list.bit_gravity {
            None => None,
            Some(gravity) => {
                let window = self.windows.get(&request.window).expect("window exists");
                if window.input_only {
                    self.send_error(id, ERROR_MATCH, sequence, request.window, 2, 0);
                    return;
                }
                if gravity > 10 {
                    self.send_error(id, ERROR_VALUE, sequence, gravity, 2, 0);
                    return;
                }
                if gravity != 0 && gravity != 1 {
                    self.send_error(id, ERROR_IMPLEMENTATION, sequence, gravity, 2, 0);
                    return;
                }
                if request.window == self.root {
                    self.send_error(id, ERROR_IMPLEMENTATION, sequence, gravity, 2, 0);
                    return;
                }
                Some(gravity as u8)
            }
        };
        if let Some(mask) = request.value_list.event_mask {
            if request.window == self.root
                && self.xwm_enabled()
                && mask & SUBSTRUCTURE_REDIRECT != 0
            {
                // The unique XWM role owns root SubstructureRedirect; a
                // selection by any other connection (or while another owner
                // holds it) is BadAccess and leaves every attribute intact.
                let other_owner = self
                    .windows
                    .get(&self.root)
                    .map(|window| {
                        window.selections.iter().any(|(owner, existing)| {
                            *owner != id && existing & SUBSTRUCTURE_REDIRECT != 0
                        })
                    })
                    .unwrap_or(false);
                if !self.is_xwm_client(id) || other_owner {
                    self.send_error(id, ERROR_ACCESS, sequence, 0, 2, 0);
                    return;
                }
            }
        }
        let mut border_changed = false;
        let window = self
            .windows
            .get_mut(&request.window)
            .expect("window exists");
        if request.value_list.background_pixmap.is_some() {
            window.background_none = true;
        }
        let pixel_mask = depth_mask(window.depth);
        if let Some(value) = request.value_list.background_pixel {
            window.background_pixel = value & pixel_mask;
            window.background_none = false;
        }
        if let Some(value) = request.value_list.border_pixel {
            let pixel = value & pixel_mask;
            border_changed = window.border_pixel != pixel;
            window.border_pixel = pixel;
        }
        if let Some(value) = request.value_list.override_redirect {
            window.override_redirect = value != 0;
        }
        if let Some(gravity) = gravity {
            window.bit_gravity = gravity;
        }
        if let Some(mask) = request.value_list.event_mask {
            window.selections.insert(id, mask);
        }
        if let Some(cursor) = cursor {
            self.bind_window_cursor(request.window, cursor);
        }
        if border_changed {
            // A repainted border starts from the new attribute and returns the
            // storage it held; composition reads the border pixel (C-42)
            // instead of drawing it, so no request's damage covers the change.
            self.release_border_pixels(request.window);
            self.damage_ancestor_surface(request.window);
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
        match self.defer_map_window(id, sequence, request.window) {
            Some(true) => return,
            Some(false) => {
                self.send_error(id, ERROR_ALLOC, sequence, 0, 8, 0);
                return;
            }
            None => {}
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
            match self.defer_map_window(id, sequence, child) {
                Some(true) => continue,
                Some(false) => {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, 9, 0);
                    return;
                }
                None => {}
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
    pub(crate) fn map_window_entry(
        &mut self,
        id: ClientId,
        sequence: u16,
        window_id: u32,
        major: u8,
    ) -> bool {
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
    pub(crate) fn expose_newly_visible(&mut self, id: ClientId, sequence: u16, window_id: u32) {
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

    /// Projection of a `ConfigureWindow` request's geometry values: the
    /// handler and the lifecycle admission check share this rule (C-13,
    /// C-V2-LIFECYCLE).
    pub(crate) fn configured_geometry(
        old: (i16, i16, u16, u16, u16),
        values: &ConfigureWindowValueList,
    ) -> (i16, i16, u16, u16, u16) {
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
        new
    }

    /// Whether the request carries the geometry fields that make a managed
    /// window configure a host policy decision (a `WINDOW_REQUEST` event).
    pub(crate) fn configure_defers_geometry(values: &ConfigureWindowValueList) -> bool {
        values.x.is_some()
            || values.y.is_some()
            || values.width.is_some()
            || values.height.is_some()
    }

    /// Core `ConfigureWindow` for interior geometry and sibling/stack-mode
    /// restacking. Stacking is a real core operation GTK3 uses before draw.
    pub(crate) fn configure_window(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_configure_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 12, 0, error);
                return;
            }
        };
        let value_mask = u32::from(request.value_mask);
        if value_mask & !CONFIG_WINDOW_MASK_DEFINED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, value_mask, 12, 0);
            return;
        }
        let values = &request.value_list;
        if values.width == Some(0) || values.height == Some(0) {
            self.send_error(id, ERROR_VALUE, sequence, 0, 12, 0);
            return;
        }
        if let Some(mode) = values.stack_mode {
            if mode > 4 {
                self.send_error(id, ERROR_VALUE, sequence, mode, 12, 0);
                return;
            }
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
        let parent = window.parent;
        let sibling = values.sibling.unwrap_or(0);
        if sibling != 0 {
            let valid = sibling != request.window
                && self
                    .windows
                    .get(&sibling)
                    .map(|sibling| sibling.parent == parent)
                    .unwrap_or(false);
            if !valid {
                self.send_error(id, ERROR_MATCH, sequence, sibling, 12, 0);
                return;
            }
            if values.stack_mode.is_none() {
                // A sibling is meaningful only with a stack-mode.
                self.send_error(id, ERROR_MATCH, sequence, sibling, 12, 0);
                return;
            }
        }
        let old = (
            window.x,
            window.y,
            window.width,
            window.height,
            window.border_width,
        );
        let new = Server::configured_geometry(old, values);
        if Server::configure_defers_geometry(values) {
            match self.defer_configure_window(
                id,
                sequence,
                request.window,
                (
                    i32::from(new.0),
                    i32::from(new.1),
                    u32::from(new.2),
                    u32::from(new.3),
                ),
            ) {
                Some(true) => return,
                Some(false) => {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, 12, 0);
                    return;
                }
                None => {}
            }
        }
        let geometry_changed = new != old;
        let mut resized_pixels = None;
        if geometry_changed {
            // Resizing reallocates the interior backing (C-13, C-25).
            // `NorthWest` keeps the upper-left overlap; `Forget` discards the
            // old interior; newly uncovered pixels take the window background
            // (C-203).
            let resized = (old.2, old.3) != (new.2, new.3);
            if resized {
                let state = self.windows.get(&request.window);
                let input_only = state.map(|window| window.input_only).unwrap_or(false);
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
                    let background = state
                        .filter(|window| !window.background_none)
                        .map(|window| window.background_pixel & depth_mask(window.depth))
                        .unwrap_or(0);
                    let keep_overlap = state.map(|window| window.bit_gravity == 1).unwrap_or(false);
                    let mut pixels = vec![background; new.2 as usize * new.3 as usize];
                    if keep_overlap {
                        if let Some(window) = state {
                            let copy_width = old.2.min(new.2) as usize;
                            let copy_height = old.3.min(new.3) as usize;
                            for y in 0..copy_height {
                                let source = y * old.2 as usize;
                                let target = y * new.2 as usize;
                                pixels[target..target + copy_width]
                                    .copy_from_slice(&window.pixels[source..source + copy_width]);
                            }
                        }
                    }
                    self.retained_bytes_used = self.retained_bytes_used + new_bytes - old_bytes;
                    resized_pixels = Some(crate::pixels::WindowPixels::dense(pixels));
                }
            }
            let border_freed = self
                .windows
                .get(&request.window)
                .filter(|window| window.border_width != new.4)
                .map(|window| {
                    window
                        .border_pixels
                        .len()
                        .saturating_mul(BORDER_PIXEL_BYTES)
                })
                .unwrap_or(0);
            if let Some(window) = self.windows.get_mut(&request.window) {
                window.x = new.0;
                window.y = new.1;
                window.width = new.2;
                window.height = new.3;
                if window.border_width != new.4 {
                    // The band moved; committed C-214 writes no longer apply.
                    window.border_pixels.clear();
                }
                window.border_width = new.4;
                if let Some(pixels) = resized_pixels {
                    window.pixels = pixels;
                }
            }
            self.retained_bytes_used = self.retained_bytes_used.saturating_sub(border_freed);
        }
        let stacking_changed = values
            .stack_mode
            .map(|mode| self.restack_window(request.window, sibling, mode))
            .unwrap_or(false);
        if !geometry_changed && !stacking_changed {
            return;
        }
        let above = self.above_sibling(request.window);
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
                configure_notify(order, seq, event_window, request.window, new, above)
            });
        }
        if (old.2, old.3) != (new.2, new.3) && self.window_viewable(request.window) {
            let new_region = crate::region::Region::from_rect(crate::region::RegionRect::new(
                0,
                0,
                u32::from(new.2),
                u32::from(new.3),
            ));
            // `Forget` discarded the old interior, so every new pixel needs a
            // repaint. `NorthWest` kept the upper-left overlap and exposes only
            // the newly uncovered strips (C-203).
            let forgotten = self
                .windows
                .get(&request.window)
                .map(|window| window.bit_gravity != 1)
                .unwrap_or(true);
            let fresh = if forgotten {
                new_region
            } else {
                new_region.subtract(&crate::region::Region::from_rect(
                    crate::region::RegionRect::new(0, 0, u32::from(old.2), u32::from(old.3)),
                ))
            };
            let visible = fresh.intersect(&self.effective_clip_region(request.window));
            self.expose_window_batch(request.window, visible.rects(), Some((id, sequence)));
        }
        if position_or_size_changed {
            self.present_window_configured(request.window);
        }
        self.host_window_configured(request.window);
        self.host_tree_changed();
    }

    /// The child order a `ConfigureWindow` stack-mode change would produce,
    /// or `None` when it leaves the stacking order unchanged.  The handler
    /// applies this plan and the lifecycle admission check asks the same
    /// question, so both agree on whether the restack changes state.
    pub(crate) fn restack_plan(
        &self,
        window_id: u32,
        sibling: u32,
        mode: u32,
    ) -> Option<(u32, Vec<u32>)> {
        let window = self.windows.get(&window_id)?;
        let parent_id = window.parent;
        let parent = self.windows.get(&parent_id)?;
        let index = parent
            .children
            .iter()
            .position(|child| *child == window_id)?;
        let sibling_index = if sibling == 0 {
            None
        } else {
            parent.children.iter().position(|child| *child == sibling)
        };
        let mut order = parent.children.clone();
        order.remove(index);
        let target = match mode {
            0 => order
                .iter()
                .position(|child| *child == sibling)
                .map(|position| position + 1)
                .unwrap_or(order.len()),
            1 => order
                .iter()
                .position(|child| *child == sibling)
                .unwrap_or(0),
            2 => {
                if sibling == 0 {
                    if !self.any_sibling_occludes(window_id, true) {
                        return None;
                    }
                    order.len()
                } else if sibling_index
                    .map(|sibling_index| sibling_index > index)
                    .unwrap_or(false)
                    && self.window_occluded_by(window_id, sibling)
                {
                    order.len()
                } else {
                    return None;
                }
            }
            3 => {
                if sibling == 0 {
                    if !self.any_sibling_occludes(window_id, false) {
                        return None;
                    }
                    0
                } else if sibling_index
                    .map(|sibling_index| sibling_index < index)
                    .unwrap_or(false)
                    && self.window_occluded_by(sibling, window_id)
                {
                    0
                } else {
                    return None;
                }
            }
            4 => {
                if sibling == 0 {
                    if self.any_sibling_occludes(window_id, true) {
                        order.len()
                    } else if self.any_sibling_occludes(window_id, false) {
                        0
                    } else {
                        return None;
                    }
                } else {
                    match sibling_index {
                        Some(sibling_index)
                            if sibling_index > index
                                && self.window_occluded_by(window_id, sibling) =>
                        {
                            order.len()
                        }
                        Some(sibling_index)
                            if sibling_index < index
                                && self.window_occluded_by(sibling, window_id) =>
                        {
                            0
                        }
                        _ => return None,
                    }
                }
            }
            _ => return None,
        };
        if target == index {
            return None;
        }
        order.insert(target, window_id);
        Some((parent_id, order))
    }

    /// Move one window within its parent's bottom-to-top child order.
    fn restack_window(&mut self, window_id: u32, sibling: u32, mode: u32) -> bool {
        let Some((parent_id, order)) = self.restack_plan(window_id, sibling, mode) else {
            return false;
        };
        if let Some(parent) = self.windows.get_mut(&parent_id) {
            parent.children = order;
        }
        true
    }

    /// Whether any sibling above or below `window_id` occludes it, used by
    /// the sibling-less TopIf, BottomIf and Opposite stack modes.
    fn any_sibling_occludes(&self, window_id: u32, above: bool) -> bool {
        let Some(window) = self.windows.get(&window_id) else {
            return false;
        };
        let Some(parent) = self.windows.get(&window.parent) else {
            return false;
        };
        let Some(index) = parent.children.iter().position(|child| *child == window_id) else {
            return false;
        };
        parent
            .children
            .iter()
            .enumerate()
            .filter(|(position, _)| *position != index && (*position > index) == above)
            .any(|(_, sibling)| {
                if above {
                    self.window_occluded_by(window_id, *sibling)
                } else {
                    self.window_occluded_by(*sibling, window_id)
                }
            })
    }

    /// Whether `occluder` is stacked above and viewably covers part of
    /// `window`'s interior, the condition TopIf, BottomIf and Opposite test.
    fn window_occluded_by(&self, window: u32, occluder: u32) -> bool {
        if !self.window_viewable(window) || !self.window_viewable(occluder) {
            return false;
        }
        let (Some((wx, wy)), Some((ox, oy))) = (
            self.window_root_origin(window),
            self.window_root_origin(occluder),
        ) else {
            return false;
        };
        let (Some(window), Some(occluder)) =
            (self.windows.get(&window), self.windows.get(&occluder))
        else {
            return false;
        };
        let (ww, wh) = (window.width as i32, window.height as i32);
        let (ow, oh) = (occluder.width as i32, occluder.height as i32);
        wx < ox + ow && ox < wx + ww && wy < oy + oh && oy < wy + wh
    }

    /// The sibling immediately above `window_id`, or `None` (C-138 `above`).
    pub(crate) fn above_sibling(&self, window_id: u32) -> u32 {
        let Some(window) = self.windows.get(&window_id) else {
            return 0;
        };
        let Some(parent) = self.windows.get(&window.parent) else {
            return 0;
        };
        let Some(index) = parent.children.iter().position(|child| *child == window_id) else {
            return 0;
        };
        parent.children.get(index + 1).copied().unwrap_or(0)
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

    /// `QueryTree` (C-171): the instance root, the window's parent (`None`
    /// on the root) and its immediate children in bottom-to-top stacking
    /// order. Unmapped and `InputOnly` windows stay in the tree; host
    /// surfaces are presentation records derived from these windows, never
    /// extra tree nodes.
    fn query_tree(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_query_tree_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 15, 0, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 15, 0);
            return;
        };
        let reply = QueryTreeReply {
            root: self.root,
            parent: if request.window == self.root {
                0
            } else {
                window.parent
            },
            // The stored child order is bottom-to-top, like the wire reply.
            children: window.children.clone(),
        };
        match encode_query_tree_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 15, 0, error),
        }
    }

    /// `QueryBestSize` (C-155, C-156): report the software screen's best
    /// cursor size, or echo the requested tile and stipple sizes unchanged.
    fn query_best_size(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_query_best_size_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 97, 0, error);
                return;
            }
        };
        // C-156 orders the class check before any drawable lookup.
        if request.class > 2 {
            self.send_error(id, ERROR_VALUE, sequence, request.class as u32, 97, 0);
            return;
        }
        let input_only = if let Some(window) = self.windows.get(&request.drawable) {
            window.input_only
        } else if self.pixmaps.contains_key(&request.drawable) {
            false
        } else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, 97, 0);
            return;
        };
        let (width, height) = if request.class == 0 {
            // LargestCursor accepts every live drawable and caps each axis at
            // the setup screen, not at the drawable extent (C-155).
            (
                request.width.min(self.root_width),
                request.height.min(self.root_height),
            )
        } else {
            if input_only {
                self.send_error(id, ERROR_MATCH, sequence, request.drawable, 97, 0);
                return;
            }
            (request.width, request.height)
        };
        let reply = QueryBestSizeReply { width, height };
        match encode_query_best_size_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 97, 0, error),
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
                visual: window.visual,
                class: if window.input_only { 2 } else { 1 },
                bit_gravity: window.bit_gravity,
                win_gravity: 1,
                backing_planes: 0xFFFF_FFFF,
                backing_pixel: 0,
                save_under: u8::from(window.save_under),
                // A client map is bound but never installed; the setup
                // default keeps its installed true (C-151).
                map_is_installed: u8::from(
                    !window.input_only && window.colormap == setup::ROOT_COLORMAP,
                ),
                map_state,
                override_redirect: u8::from(window.override_redirect),
                colormap: window.colormap,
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
        if self.property_write_denied(id, request.window, request.property) {
            self.send_error(id, ERROR_ACCESS, sequence, request.property, 19, 0);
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
    /// Release the role-owned root state when the unique XWM disconnects or
    /// exits.  The management properties were written by the XWM, and the
    /// policy state derived from them; neither outlives the role, so a new
    /// XWM starts from the live compositor tree.
    pub(crate) fn release_xwm_root_state(&mut self) {
        let root = self.root;
        let atoms: Vec<u32> = self
            .windows
            .get(&root)
            .map(|window| window.properties.keys().copied().collect())
            .unwrap_or_default();
        for atom in atoms {
            if !self.protected_root_property(atom) {
                continue;
            }
            let removed = self
                .windows
                .get_mut(&root)
                .and_then(|window| window.properties.remove(&atom));
            let Some(property) = removed else {
                continue;
            };
            self.retained_bytes_used = self.retained_bytes_used.saturating_sub(property.data.len());
            let targets: Vec<ClientId> = self
                .windows
                .get(&root)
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
                self.send_event(target, None, |order, seq| {
                    property_notify(order, seq, root, atom, now, 1)
                });
            }
        }
        self.wm.window_states.clear();
    }

    /// `SetSelectionOwner` (C-140, C-163): record or clear the owner, send
    /// `SelectionClear` to a replaced owner, and notify XFIXES subscribers.
    fn set_selection_owner(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_set_selection_owner_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 22, 0, error);
                return;
            }
        };
        if request.owner != 0 && !self.windows.contains_key(&request.owner) {
            self.send_error(id, ERROR_WINDOW, sequence, request.owner, 22, 0);
            return;
        }
        if !self.atoms.is_defined(request.selection) {
            self.send_error(id, ERROR_ATOM, sequence, request.selection, 22, 0);
            return;
        }
        if self.selection_owner_denied(id, request.selection) {
            self.send_error(id, ERROR_ACCESS, sequence, request.selection, 22, 0);
            return;
        }
        let now = self.now;
        let time = if request.time == 0 { now } else { request.time };
        // Wire times wrap every 2^32 ms; the signed difference is the X11
        // half-period ordering that keeps stale and future checks correct
        // across the wrap.
        let relative = |value: u32, reference: u32| -> i32 { value.wrapping_sub(reference) as i32 };
        let previous = self.selection_owners.get(&request.selection).copied();
        if let Some(previous) = previous {
            // A change before the recorded last-change time or after the
            // server clock has no effect (C-163).
            if relative(time, previous.last_changed) < 0 || relative(time, now) > 0 {
                return;
            }
            if let Some(previous_client) = previous.client {
                if request.owner == 0 || previous_client != id {
                    let owner = previous.window;
                    let selection = request.selection;
                    self.send_event(previous_client, Some((id, sequence)), |order, seq| {
                        selection_clear(order, seq, time, owner, selection)
                    });
                }
            }
        } else if relative(time, now) > 0 {
            return;
        }
        self.selection_owners.insert(
            request.selection,
            SelectionOwner {
                client: (request.owner != 0).then_some(id),
                window: request.owner,
                last_changed: time,
            },
        );
        self.notify_selection_change(
            Some((id, sequence)),
            request.selection,
            crate::xfixes::SELECTION_SET_OWNER,
            request.owner,
            time,
        );
    }

    /// `GetSelectionOwner` (C-140): report the recorded owner or `None`; the
    /// lookup creates no state.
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
        let reply = GetSelectionOwnerReply {
            owner: self
                .selection_owners
                .get(&request.selection)
                .map(|owner| owner.window)
                .unwrap_or(0),
        };
        match encode_get_selection_owner_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 23, 0, error),
        }
    }

    /// Clear ownership held through a destroyed window and tell XFIXES
    /// subscribers (C-163, C-165).
    fn drop_selection_owners_for_window(&mut self, window: u32, current: Option<(ClientId, u16)>) {
        let dropped: Vec<(u32, u32)> = self
            .selection_owners
            .iter()
            .filter(|(_, owner)| owner.window == window)
            .map(|(atom, owner)| (*atom, owner.last_changed))
            .collect();
        for (selection, last_changed) in dropped {
            if let Some(owner) = self.selection_owners.get_mut(&selection) {
                owner.window = 0;
                owner.client = None;
            }
            self.notify_selection_change(
                current,
                selection,
                crate::xfixes::SELECTION_WINDOW_DESTROY,
                0,
                last_changed,
            );
        }
    }

    /// Clear the ownership a closing connection held and tell XFIXES
    /// subscribers (C-163, C-165).
    fn drop_selection_owners_for_client(&mut self, id: ClientId) {
        let dropped: Vec<(u32, u32)> = self
            .selection_owners
            .iter()
            .filter(|(_, owner)| owner.client == Some(id))
            .map(|(atom, owner)| (*atom, owner.last_changed))
            .collect();
        for (selection, last_changed) in dropped {
            if let Some(owner) = self.selection_owners.get_mut(&selection) {
                owner.window = 0;
                owner.client = None;
            }
            self.notify_selection_change(
                None,
                selection,
                crate::xfixes::SELECTION_CLIENT_CLOSE,
                0,
                last_changed,
            );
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

    // --------------------------------------------------- core bitmap fonts

    fn open_font(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_open_font_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 45, 0, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !owns_xid(client, request.fid) || self.resource_used(request.fid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.fid, 45, 0);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 45, 0);
            return;
        }
        let Some(font) = crate::font::resolve(&request.name) else {
            // A missing name claims no XID (C-157).
            self.send_error(id, ERROR_NAME, sequence, request.fid, 45, 0);
            return;
        };
        self.fonts
            .insert(request.fid, FontResource { owner: id, font });
        self.consume_grant(id, request.fid);
    }

    fn close_font(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_close_font_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 46, 0, error);
                return;
            }
        };
        // Live GCs keep the catalog entry, so only the ID retires (C-157).
        if self.fonts.remove(&request.font).is_none() {
            self.send_error(id, ERROR_FONT, sequence, request.font, 46, 0);
        }
    }

    fn query_font(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_query_font_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 47, 0, error);
                return;
            }
        };
        let font = self
            .fonts
            .get(&request.font)
            .map(|resource| resource.font)
            .or_else(|| {
                self.gcs
                    .get(&request.font)
                    .and_then(|resource| resource.font)
            });
        let Some(font) = font else {
            self.send_error(id, ERROR_FONT, sequence, request.font, 47, 0);
            return;
        };
        let reply = QueryFontReply {
            min_bounds: charinfo(font.min_bounds),
            max_bounds: charinfo(font.max_bounds),
            min_char_or_byte2: font.first_char,
            max_char_or_byte2: font.last_char,
            default_char: font.default_char,
            draw_direction: 0,
            min_byte1: 0,
            max_byte1: 0,
            all_chars_exist: u8::from(font.all_chars_exist),
            font_ascent: font.ascent,
            font_descent: font.descent,
            properties: Vec::new(),
            char_infos: (font.first_char..=font.last_char)
                .map(|code| charinfo(crate::font::char_bounds(font, code)))
                .collect(),
        };
        match encode_query_font_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 47, 0, error),
        }
    }

    /// `ListFonts` names the shipped catalog; the reply list is a bounded
    /// `STR` sequence the flat generator cannot express (C-8, C-157).
    fn list_fonts(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        if frame.len() < 8 {
            self.send_error(id, ERROR_LENGTH, sequence, frame.len() as u32, 49, 0);
            return;
        }
        let max_names = order.u16([frame[4], frame[5]]) as usize;
        let pattern_len = order.u16([frame[6], frame[7]]) as usize;
        let pattern_end = 8 + pattern_len;
        let padded_end = 8 + pattern_len.div_ceil(4) * 4;
        if padded_end != frame.len() || pattern_end > frame.len() {
            self.send_error(id, ERROR_LENGTH, sequence, frame.len() as u32, 49, 0);
            return;
        }
        let names = crate::font::list_names(&frame[8..pattern_end], max_names);
        let mut payload = Vec::new();
        for name in &names {
            let bytes = name.as_bytes();
            payload.push(bytes.len() as u8);
            payload.extend_from_slice(bytes);
        }
        while !payload.len().is_multiple_of(4) {
            payload.push(0);
        }
        let mut bytes = vec![0u8; 32];
        bytes[0] = 1;
        bytes[2..4].copy_from_slice(&order.put_u16(sequence));
        bytes[4..8].copy_from_slice(&order.put_u32((payload.len() / 4) as u32));
        bytes[8..10].copy_from_slice(&order.put_u16(names.len() as u16));
        bytes.extend_from_slice(&payload);
        self.queue(id, bytes);
    }

    /// Resolve the drawable, the GC depth and the GC's font in request order.
    fn text_context(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc_id: u32,
        major: u8,
    ) -> Option<(Gc, &'static crate::font::CatalogFont, Option<GcRegionClip>)> {
        let (gc, gc_clip) = self.fill_gc(id, sequence, drawable, gc_id, major)?;
        let Some(font) = self.gcs.get(&gc_id).and_then(|resource| resource.font) else {
            self.send_error(id, ERROR_FONT, sequence, 0, major, 0);
            return None;
        };
        Some((gc, font, gc_clip))
    }

    fn poly_text8(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_poly_text8_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 74, 0, error);
                return;
            }
        };
        let Some((gc, mut font, gc_clip)) =
            self.text_context(id, sequence, request.drawable, request.gc, 74)
        else {
            return;
        };
        let items = match parse_text_items(&request.items, &self.fonts) {
            Ok(items) => items,
            Err(TextItemError::Length) => {
                self.send_error(
                    id,
                    ERROR_LENGTH,
                    sequence,
                    request.items.len() as u32,
                    74,
                    0,
                );
                return;
            }
            Err(TextItemError::Font(font_id)) => {
                self.send_error(id, ERROR_FONT, sequence, font_id, 74, 0);
                return;
            }
        };
        let mut glyphs = Vec::new();
        let mut pen_x = request.x as i32;
        let baseline = request.y as i32;
        for item in items {
            match item {
                TextItem::Font(shifted) => font = shifted,
                TextItem::Text { chars, delta } => {
                    // C-197: the delta moves the pen before this item's text.
                    pen_x += delta;
                    for code in chars {
                        let Some(glyph) = font.text_glyph(u16::from(*code)) else {
                            continue;
                        };
                        glyphs.push(crate::font::TextGlyph {
                            x: pen_x + i32::from(glyph.left),
                            top: baseline - i32::from(glyph.ascent),
                            glyph,
                        });
                        pen_x += i32::from(glyph.advance);
                    }
                }
            }
        }
        self.paint_text_glyphs(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            None,
            &glyphs,
            74,
        );
    }

    fn image_text8(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_image_text8_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 76, 0, error);
                return;
            }
        };
        let Some((gc, font, gc_clip)) =
            self.text_context(id, sequence, request.drawable, request.gc, 76)
        else {
            return;
        };
        let mut glyphs = Vec::new();
        let mut pen_x = request.x as i32;
        let mut advance = 0i32;
        for code in &request.string {
            let Some(glyph) = font.text_glyph(u16::from(*code)) else {
                continue;
            };
            glyphs.push(crate::font::TextGlyph {
                x: pen_x + i32::from(glyph.left),
                top: request.y as i32 - i32::from(glyph.ascent),
                glyph,
            });
            pen_x += i32::from(glyph.advance);
            advance += i32::from(glyph.advance);
        }
        // Image text fills the font cell first, then paints the ink (C-157).
        let background = Rect {
            x: request.x,
            y: saturating_i16(i32::from(request.y) - i32::from(font.ascent)),
            width: advance.max(0).min(u16::MAX as i32) as u16,
            height: (i32::from(font.ascent) + i32::from(font.descent))
                .max(0)
                .min(u16::MAX as i32) as u16,
        };
        self.paint_text_glyphs(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            Some(background),
            &glyphs,
            76,
        );
    }

    fn create_glyph_cursor(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_create_glyph_cursor_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 94, 0, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !owns_xid(client, request.cid) || self.resource_used(request.cid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.cid, 94, 0);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 94, 0);
            return;
        }
        let Some(source) = self.fonts.get(&request.source_font) else {
            self.send_error(id, ERROR_FONT, sequence, request.source_font, 94, 0);
            return;
        };
        let source = source.font;
        let mask_font = if request.mask_font == 0 {
            None
        } else {
            match self.fonts.get(&request.mask_font) {
                Some(resource) => Some(resource.font),
                None => {
                    self.send_error(id, ERROR_FONT, sequence, request.mask_font, 94, 0);
                    return;
                }
            }
        };
        let Some(source_glyph) = source.glyph(request.source_char) else {
            self.send_error(id, ERROR_VALUE, sequence, request.source_char as u32, 94, 0);
            return;
        };
        let mask_glyph = match mask_font {
            Some(mask) => match mask.glyph(request.mask_char) {
                Some(glyph) => Some(glyph),
                None => {
                    self.send_error(id, ERROR_VALUE, sequence, request.mask_char as u32, 94, 0);
                    return;
                }
            },
            None => None,
        };
        // Cursor metrics follow the mask glyph when one is supplied; the
        // source ink is placed at the resulting hot spot.
        let metrics = mask_glyph.unwrap_or(source_glyph);
        let mut width = i32::from(metrics.right) - i32::from(metrics.left);
        let mut height = i32::from(metrics.descent) + i32::from(metrics.ascent);
        let x_hot = if metrics.left > 0 {
            width += i32::from(metrics.left);
            0
        } else {
            let hot = -i32::from(metrics.left);
            if metrics.right < 0 {
                width -= i32::from(metrics.right);
            }
            hot
        };
        let y_hot = if metrics.ascent < 0 {
            height -= i32::from(metrics.ascent);
            0
        } else {
            let hot = i32::from(metrics.ascent);
            if metrics.descent < 0 {
                height -= i32::from(metrics.descent);
            }
            hot
        };
        let width = width.max(0).min(u16::MAX as i32) as u16;
        let height = height.max(0).min(u16::MAX as i32) as u16;
        let source_rows = cursor_rows(source_glyph, width, height, x_hot, y_hot);
        let mask_rows = match mask_glyph {
            Some(glyph) => cursor_rows(glyph, width, height, x_hot, y_hot),
            None => vec![u32::MAX; height as usize * cursor_row_stride(width)],
        };
        let cursor_bytes = source_rows
            .len()
            .saturating_add(mask_rows.len())
            .saturating_mul(4);
        if self.retained_bytes_used.saturating_add(cursor_bytes) > self.host.limits.max_pixmap_bytes
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 94, 0);
            return;
        }
        self.cursors.insert(
            request.cid,
            CursorResource {
                image: Rc::new(CursorImage {
                    owner: id,
                    width,
                    height,
                    x_hot,
                    y_hot,
                    source: source_rows,
                    mask: mask_rows,
                    argb: None,
                }),
                name: None,
            },
        );
        self.retained_bytes_used += cursor_bytes;
        self.consume_grant(id, request.cid);
    }

    /// Core `CreateCursor` (93): snapshot a live depth-1 source bitmap and an
    /// optional same-size depth-1 mask into one retained cursor image (C-215).
    /// Hotspots are unsigned `CARD16` offsets accepted inclusively: a value
    /// equal to the source extent is kept, one above either bound is
    /// `BadMatch`. Colors are ignored and the mask is stored explicitly.
    fn create_cursor(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_create_cursor_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 93, 0, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !owns_xid(client, request.cid) || self.resource_used(request.cid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.cid, 93, 0);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 93, 0);
            return;
        }
        // A missing, retired, foreign or wrong-type pixmap is `BadPixmap`; a
        // live foreign one is indistinguishable from a missing ID here (C-11).
        let source_extent = match self.pixmaps.get(&request.source) {
            Some(pixmap) if pixmap.owner == id && pixmap.depth == 1 => {
                Ok((pixmap.width, pixmap.height))
            }
            Some(pixmap) if pixmap.owner == id => Err(ERROR_MATCH),
            _ => Err(ERROR_PIXMAP),
        };
        let (width, height) = match source_extent {
            Ok(extent) => extent,
            Err(code) => {
                self.send_error(id, code, sequence, request.source, 93, 0);
                return;
            }
        };
        if request.mask != 0 {
            let mask = match self.pixmaps.get(&request.mask) {
                Some(pixmap) if pixmap.owner == id && pixmap.depth == 1 => {
                    if pixmap.width != width || pixmap.height != height {
                        Err(ERROR_MATCH)
                    } else {
                        Ok(())
                    }
                }
                Some(pixmap) if pixmap.owner == id => Err(ERROR_MATCH),
                _ => Err(ERROR_PIXMAP),
            };
            if let Err(code) = mask {
                self.send_error(id, code, sequence, request.mask, 93, 0);
                return;
            }
        }
        // Inclusive bounds: equality on either axis is accepted (C-215).
        if u32::from(request.x) > u32::from(width) || u32::from(request.y) > u32::from(height) {
            self.send_error(id, ERROR_MATCH, sequence, request.source, 93, 0);
            return;
        }
        // Preflight the source and the effective mask against C-25 before
        // allocating or claiming the ID (C-215).
        let row_words = cursor_row_stride(width).saturating_mul(height as usize);
        let cursor_bytes = row_words.saturating_mul(2).saturating_mul(4);
        if self.retained_bytes_used.saturating_add(cursor_bytes) > self.host.limits.max_pixmap_bytes
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 93, 0);
            return;
        }
        let source_rows = match self.pixmaps[&request.source].bitmap.as_ref() {
            Some(bitmap) => bitmap_cursor_rows(bitmap),
            // A depth-1 pixmap without bitmap storage cannot occur here.
            None => vec![0; row_words],
        };
        // `mask=None` supplies a display bit for every pixel in the extent; an
        // explicit zero mask hides it (C-215).
        let mask_rows = if request.mask == 0 {
            vec![u32::MAX; row_words]
        } else {
            match self.pixmaps[&request.mask].bitmap.as_ref() {
                Some(bitmap) => bitmap_cursor_rows(bitmap),
                None => vec![0; row_words],
            }
        };
        self.cursors.insert(
            request.cid,
            CursorResource {
                image: Rc::new(CursorImage {
                    owner: id,
                    width,
                    height,
                    x_hot: i32::from(request.x),
                    y_hot: i32::from(request.y),
                    source: source_rows,
                    mask: mask_rows,
                    argb: None,
                }),
                name: None,
            },
        );
        self.retained_bytes_used += cursor_bytes;
        self.consume_grant(id, request.cid);
    }

    pub(crate) fn free_cursor(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_free_cursor_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 95, 0, error);
                return;
            }
        };
        // Retiring the ID leaves images a window already binds live (C-206);
        // a later create with the same ID gets a distinct image. Its pixels
        // stay charged until the last binding goes (C-25).
        let Some(resource) = self.cursors.remove(&request.cursor) else {
            self.send_error(id, ERROR_CURSOR, sequence, request.cursor, 95, 0);
            return;
        };
        self.release_cursor_image(resource.image);
    }

    /// Drop one retained reference to a cursor image. Only the last holder
    /// releases its pixel charge; ID retirement alone keeps it live (C-25,
    /// C-206).
    pub(crate) fn release_cursor_image(&mut self, image: Rc<CursorImage>) {
        if Rc::strong_count(&image) == 1 {
            self.retained_bytes_used = self.retained_bytes_used.saturating_sub(image.bytes());
        }
    }

    /// Bind or clear one window's cursor through the CWCursor lifecycle.
    pub(crate) fn bind_window_cursor(&mut self, window: u32, cursor: Option<Rc<CursorImage>>) {
        let replaced = self
            .windows
            .get_mut(&window)
            .and_then(|record| std::mem::replace(&mut record.cursor, cursor));
        if let Some(image) = replaced {
            self.release_cursor_image(image);
        }
    }

    /// One text request's committed pixels: background cell first (for image
    /// text), then glyph ink, under the same clip and damage rules as fills.
    fn paint_text_glyphs(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        background: Option<Rect>,
        glyphs: &[crate::font::TextGlyph<'_>],
        major: u8,
    ) {
        let clips = self.child_clip_rects(drawable);
        let clip_region = self
            .windows
            .contains_key(&drawable)
            .then(|| self.effective_clip_region(drawable));
        let mut rects: Vec<Rect> = Vec::new();
        if let Some(rect) = background {
            if rect.width > 0 && rect.height > 0 {
                rects.push(rect);
            }
        }
        for text in glyphs {
            let width = i32::from(text.glyph.right) - i32::from(text.glyph.left);
            let height = text.glyph.height();
            if width <= 0 || height <= 0 {
                continue;
            }
            rects.push(Rect {
                x: saturating_i16(text.x),
                y: saturating_i16(text.top),
                width: width.min(u16::MAX as i32) as u16,
                height: height.min(u16::MAX as i32) as u16,
            });
        }
        if self.paints_inferiors(drawable, gc) {
            let geometry = crate::region::Region::from_rects(rects.iter().map(|rect| {
                crate::region::RegionRect::new(
                    rect.x as i32,
                    rect.y as i32,
                    u32::from(rect.width),
                    u32::from(rect.height),
                )
            }));
            self.text_visible_inferiors(
                id, sequence, major, drawable, gc, gc_clip, &geometry, background, glyphs,
            );
            return;
        }
        let damage_region = self.fill_damage_region(
            drawable,
            gc,
            gc_clip,
            &FillShape::Rectangles(&rects),
            &clips,
            clip_region.as_ref(),
        );
        let covered = |x: i32, y: i32| {
            clips.iter().any(|clip| clip.contains(x, y))
                || clip_region
                    .as_ref()
                    .map(|region| !region.contains(x, y))
                    .unwrap_or(false)
                || gc_clip
                    .map(|clip| !clip.contains(gc, x, y))
                    .unwrap_or(false)
        };
        if let Some(window) = self.windows.get_mut(&drawable) {
            let mask = depth_mask(window.depth);
            crate::font::paint_text(
                &mut window.pixels,
                u32::from(window.width),
                u32::from(window.height),
                gc,
                background,
                glyphs,
                &covered,
                mask,
            );
            let damage: Vec<Damage> = rects.iter().map(damage_rect).collect();
            self.host_draw_window(drawable, &damage);
            self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
            return;
        }
        let Some(pixmap) = self.pixmaps.get_mut(&drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, drawable, major, 0);
            return;
        };
        if let Some(bitmap) = pixmap.bitmap.as_mut() {
            bitmap.paint_text(gc, background, glyphs, &covered);
        } else if let Some(shared) = pixmap.shared.as_mut() {
            let (width, height, depth) = (
                u32::from(pixmap.width),
                u32::from(pixmap.height),
                pixmap.depth,
            );
            crate::font::paint_text(
                shared,
                width,
                height,
                gc,
                background,
                glyphs,
                &covered,
                depth_mask(depth),
            );
        } else {
            let mask = depth_mask(pixmap.depth);
            crate::font::paint_text(
                &mut *pixmap.pixels.borrow_mut(),
                u32::from(pixmap.width),
                u32::from(pixmap.height),
                gc,
                background,
                glyphs,
                &covered,
                mask,
            );
        }
        self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
    }

    fn create_pixmap(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_create_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 53, 0, error);
                return;
            }
        };
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 53, 0);
            return;
        }
        // `max_pixmaps` bounds the live Pixmaps of the instance; an
        // over-quota request claims no ID and allocates nothing.
        if self.max_pixmaps > 0 && self.pixmaps.len() >= self.max_pixmaps {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 53, 0);
            return;
        }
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
        let identity = self.next_pixmap_identity;
        self.next_pixmap_identity += 1;
        self.pixmaps.insert(
            request.pid,
            Pixmap {
                identity,
                owner: id,
                width: request.width,
                height: request.height,
                depth: request.depth,
                pixels,
                bitmap,
                bytes: pixel_bytes,
                shared: None,
                gpu: None,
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
            let key = pixmap.identity;
            if let Some(entry) = self.present_retained.get_mut(&key) {
                entry.freed = true;
            } else {
                self.retained_bytes_used = self.retained_bytes_used.saturating_sub(pixmap.bytes);
                self.wake_base_fallbacks();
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
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, 55, 0);
            return;
        }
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
            SUPPORTED_GC_CREATE,
            frame.len(),
            16,
        ) {
            self.send_error(id, code, sequence, bad, 55, 0);
            return;
        }
        // C-192: the calculator's tile is a live 2x2 depth-24 pixmap supplied
        // with `FillStyle=Tiled` on a depth-24 drawable.
        if let Some(tile) = request.value_list.tile {
            let admitted = request.value_list.fill_style == Some(1) && drawable_depth == 24;
            if !admitted {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, tile, 55, 0);
                return;
            }
            let Some(pixmap) = self.pixmaps.get(&tile) else {
                self.send_error(id, ERROR_PIXMAP, sequence, tile, 55, 0);
                return;
            };
            if pixmap.depth != 24 {
                self.send_error(id, ERROR_MATCH, sequence, tile, 55, 0);
                return;
            }
            if pixmap.width != 2 || pixmap.height != 2 {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, tile, 55, 0);
                return;
            }
        }
        // C-193: on a depth-24 drawable with `Solid` fill, admit exactly
        // `LineWidth=2` with `CapStyle=Projecting` in the same create.
        if request.value_mask & (GC_LINE_WIDTH | GC_CAP_STYLE) != 0 {
            // Each value slot is a LISTofVALUE word: the low 16 bits carry
            // the line width and the low 8 the cap, so unused high bits are
            // ignored by the classification (C-147).
            let width = request.value_list.line_width.map(|value| value & 0xFFFF);
            let cap = request.value_list.cap_style.map(|value| value & 0xFF);
            if let Some(cap) = cap {
                if cap > 3 {
                    self.send_error(id, ERROR_VALUE, sequence, cap, 55, 0);
                    return;
                }
            }
            let (Some(width), Some(cap)) = (width, cap) else {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 55, 0);
                return;
            };
            if drawable_depth != 24
                || width != 2
                || cap != 3
                || request.value_list.fill_style == Some(1)
            {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, width, 55, 0);
                return;
            }
        }
        let font = match request.value_list.font {
            None | Some(0) => None,
            Some(font_id) => match self.fonts.get(&font_id) {
                Some(resource) => Some(resource.font),
                None => {
                    self.send_error(id, ERROR_FONT, sequence, font_id, 55, 0);
                    return;
                }
            },
        };
        let values = GcValues {
            function: request.value_list.function,
            plane_mask: request.value_list.plane_mask,
            foreground: request.value_list.foreground,
            background: request.value_list.background,
            line_width: request.value_list.line_width,
            cap_style: request.value_list.cap_style,
            fill_style: request.value_list.fill_style,
            tile: request.value_list.tile,
            subwindow_mode: request.value_list.subwindow_mode,
            graphics_exposures: request.value_list.graphics_exposures,
            clip_x_origin: request.value_list.clip_x_origin,
            clip_y_origin: request.value_list.clip_y_origin,
        };
        let mut gc = Gc::default();
        if let Err((code, bad)) = apply_gc_values(&mut gc, &values, true) {
            self.send_error(id, code, sequence, bad, 55, 0);
            return;
        }
        self.gcs.insert(
            request.cid,
            GcResource {
                owner: id,
                gc,
                depth: drawable_depth,
                region_clip: None,
                font,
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
        if self.gcs.get(&request.gc).is_none() {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 56, 0);
            return;
        }
        if let Err((code, bad)) = validate_value_mask(
            request.value_mask,
            GC_MASK_DEFINED,
            SUPPORTED_GC_CHANGE,
            frame.len(),
            12,
        ) {
            self.send_error(id, code, sequence, bad, 56, 0);
            return;
        }
        // C-201 admits only the reset form. A nonzero mask is still
        // classified by its operand before it is refused: the only legal
        // clip-mask depth is 1, so another depth is a match failure while a
        // depth-1 mask is a syntactically valid form outside the subset.
        let clear_clip = match request.value_list.clip_mask {
            None => false,
            Some(0) => true,
            Some(mask_pixmap) => match self.pixmaps.get(&mask_pixmap) {
                None => {
                    self.send_error(id, ERROR_PIXMAP, sequence, mask_pixmap, 56, 0);
                    return;
                }
                Some(pixmap) if pixmap.depth != 1 => {
                    self.send_error(id, ERROR_MATCH, sequence, mask_pixmap, 56, 0);
                    return;
                }
                Some(_) => {
                    self.send_error(id, ERROR_IMPLEMENTATION, sequence, mask_pixmap, 56, 0);
                    return;
                }
            },
        };
        let values = GcValues {
            function: request.value_list.function,
            plane_mask: request.value_list.plane_mask,
            foreground: request.value_list.foreground,
            background: request.value_list.background,
            line_width: request.value_list.line_width,
            cap_style: request.value_list.cap_style,
            fill_style: request.value_list.fill_style,
            tile: request.value_list.tile,
            subwindow_mode: request.value_list.subwindow_mode,
            graphics_exposures: request.value_list.graphics_exposures,
            clip_x_origin: request.value_list.clip_x_origin,
            clip_y_origin: request.value_list.clip_y_origin,
        };
        // A mask without GCFont leaves the GC's font alone; only a named
        // value replaces it, so an unrelated attribute change cannot turn a
        // text GC fontless (C-157).
        let font = match request.value_list.font {
            None => None,
            Some(0) => Some(None),
            Some(font_id) => match self.fonts.get(&font_id) {
                Some(resource) => Some(Some(resource.font)),
                None => {
                    self.send_error(id, ERROR_FONT, sequence, font_id, 56, 0);
                    return;
                }
            },
        };
        let Some(resource) = self.gcs.get_mut(&request.gc) else {
            return;
        };
        let previous_origin = resource.gc.clip_origin;
        if let Err((code, bad)) = apply_gc_values(&mut resource.gc, &values, false) {
            self.send_error(id, code, sequence, bad, 56, 0);
            return;
        }
        if let Some(font) = font {
            resource.font = font;
        }
        // The clip keeps the GC's effective origin, so a `ChangeGC` origin
        // moves an installed clip by the same delta (C-201).
        if let Some(clip) = resource.region_clip.as_mut() {
            clip.x += i32::from(resource.gc.clip_origin.0) - i32::from(previous_origin.0);
            clip.y += i32::from(resource.gc.clip_origin.1) - i32::from(previous_origin.1);
        }
        if clear_clip {
            resource.region_clip = None;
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

    /// `SetClipRectangles` (59) replaces the GC clip with the rectangle
    /// union at the signed drawable-relative origin (C-200).
    fn set_clip_rectangles(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_set_clip_rectangles_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 59, 0, error);
                return;
            }
        };
        let owner = self.gcs.get(&request.gc).map(|resource| resource.owner);
        if owner != Some(id) {
            self.send_error(id, ERROR_GCONTEXT, sequence, request.gc, 59, 0);
            return;
        }
        if request.ordering > 3 {
            self.send_error(id, ERROR_VALUE, sequence, request.ordering as u32, 59, 0);
            return;
        }
        if !clip_ordering_valid(request.ordering, &request.rectangles) {
            self.send_error(id, ERROR_MATCH, sequence, request.ordering as u32, 59, 0);
            return;
        }
        // The union drops overlaps so an overlapping list still writes each
        // pixel once (C-200).
        let region =
            crate::region::Region::from_rects(request.rectangles.iter().map(|rectangle| {
                crate::region::RegionRect::new(
                    i32::from(rectangle.x),
                    i32::from(rectangle.y),
                    u32::from(rectangle.width),
                    u32::from(rectangle.height),
                )
            }));
        if let Some(resource) = self.gcs.get_mut(&request.gc) {
            // `SetClipRectangles` replaces the clip and its origin together
            // (C-200): the GC origin is that request's signed origin.
            resource.region_clip = Some(GcRegionClip {
                region,
                x: i32::from(request.clip_x_origin),
                y: i32::from(request.clip_y_origin),
            });
            resource.gc.clip_origin = (request.clip_x_origin, request.clip_y_origin);
        }
    }

    fn poly_line(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_poly_line_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 65, 0, error);
                return;
            }
        };
        let Some((gc, gc_clip)) = self.line_gc(id, sequence, request.drawable, request.gc, 65)
        else {
            return;
        };
        match request.coordinate_mode {
            0 => {}
            1 => {
                // `Previous` is well framed but outside the admitted form.
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, 1, 65, 0);
                return;
            }
            other => {
                self.send_error(id, ERROR_VALUE, sequence, other as u32, 65, 0);
                return;
            }
        }
        // Adjacent duplicate coordinates add no segment. Collapsing them keeps
        // the join at one vertex and lets a trailing duplicate close the real
        // closing segment instead of being treated as that segment itself
        // (C-198). A list that collapses to one point still writes it once.
        let mut points: Vec<(i32, i32)> = Vec::with_capacity(request.points.len());
        for point in &request.points {
            let next = (i32::from(point.x), i32::from(point.y));
            if points.last() != Some(&next) {
                points.push(next);
            }
        }
        if points.len() == 1 && request.points.len() > 1 {
            points.push(points[0]);
        }
        if points.len() < 2 {
            return;
        }
        // Successive segments join: the shared vertex of the previous segment
        // is already written, and a closed path also keeps the first vertex
        // from being written a second time (C-198).
        let closed = points.len() > 2 && points[0] == points[points.len() - 1];
        let last_segment = points.len() - 2;
        let mut strokes = Vec::with_capacity(last_segment + 1);
        for index in 0..=last_segment {
            let start = points[index];
            let end = points[index + 1];
            let include_start = index == 0;
            let include_end = !(index == last_segment && closed);
            if start == end {
                if include_start {
                    strokes.push(LineStroke {
                        start,
                        end,
                        include_start: true,
                        // A zero-length first segment still owns its join
                        // vertex; the next segment suppresses the shared
                        // start, so this is the only write at that pixel.
                        include_end: true,
                    });
                }
                continue;
            }
            strokes.push(LineStroke {
                start,
                end,
                include_start,
                include_end,
            });
        }
        self.draw_line_strokes(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            65,
            &strokes,
        );
    }

    fn poly_segment(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_poly_segment_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 66, 0, error);
                return;
            }
        };
        let Some((gc, gc_clip)) = self.line_gc(id, sequence, request.drawable, request.gc, 66)
        else {
            return;
        };
        // Independent segments repeat a shared pixel in list order (C-198).
        let strokes: Vec<LineStroke> = request
            .segments
            .iter()
            .map(|segment| LineStroke {
                start: (i32::from(segment.x1), i32::from(segment.y1)),
                end: (i32::from(segment.x2), i32::from(segment.y2)),
                include_start: true,
                include_end: true,
            })
            .collect();
        self.draw_line_strokes(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            66,
            &strokes,
        );
    }

    /// Resolve a line request's GC and enforce the depth-24 form (C-198,
    /// C-199).
    fn line_gc(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc: u32,
        major: u8,
    ) -> Option<(Gc, Option<GcRegionClip>)> {
        let resolved = self.fill_gc(id, sequence, drawable, gc, major)?;
        let depth = if let Some(window) = self.windows.get(&drawable) {
            window.depth
        } else {
            self.pixmaps
                .get(&drawable)
                .map(|pixmap| pixmap.depth)
                .unwrap_or(0)
        };
        if resolved.0.fill_style != 0 {
            // Only solid thin lines are in the frozen subset; a Tiled GC is a
            // valid C-147 setting for other callers but not for these requests.
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, gc, major, 0);
            return None;
        }
        if resolved.0.line_width != 0 || resolved.0.cap_style != 1 {
            // C-198 admits only zero-width butt lines (cap 1 is `Butt`; 0 is
            // `NotLast`); the C-193 wide pair belongs to `PolyRectangle`,
            // which the thin-line requests do not serve.
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, gc, major, 0);
            return None;
        }
        if depth != 24 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, drawable, major, 0);
            return None;
        }
        Some(resolved)
    }

    /// Stroke thin lines under the GC, stacking and every GC clip (C-198).
    #[allow(clippy::too_many_arguments)]
    fn draw_line_strokes(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        major: u8,
        strokes: &[LineStroke],
    ) {
        let clips = self.child_clip_rects(drawable);
        let clip_region = self
            .windows
            .contains_key(&drawable)
            .then(|| self.effective_clip_region(drawable));
        let (drawable_width, drawable_height) = if let Some(window) = self.windows.get(&drawable) {
            (window.width, window.height)
        } else if let Some(pixmap) = self.pixmaps.get(&drawable) {
            (pixmap.width, pixmap.height)
        } else {
            (0, 0)
        };
        if self.paints_inferiors(drawable, gc) {
            self.line_visible_inferiors(
                id,
                sequence,
                major,
                drawable,
                gc,
                gc_clip,
                drawable_width,
                drawable_height,
                strokes,
            );
            return;
        }
        let rectangles: Vec<Rect> = strokes
            .iter()
            .filter_map(|stroke| stroke.bounds(drawable_width, drawable_height))
            .collect();
        let damage_region = self.fill_damage_region(
            drawable,
            gc,
            gc_clip,
            &FillShape::Rectangles(&rectangles),
            &clips,
            clip_region.as_ref(),
        );
        let covered = |x: i32, y: i32| {
            clips.iter().any(|clip| clip.contains(x, y))
                || clip_region
                    .as_ref()
                    .map(|region| !region.contains(x, y))
                    .unwrap_or(false)
                || gc_clip
                    .map(|clip| !clip.contains(gc, x, y))
                    .unwrap_or(false)
        };
        if let Some(window) = self.windows.get_mut(&drawable) {
            let mask = depth_mask(window.depth);
            for stroke in strokes {
                draw_thin_line(
                    &mut window.pixels,
                    u32::from(window.width),
                    u32::from(window.height),
                    gc,
                    &covered,
                    mask,
                    stroke.start,
                    stroke.end,
                    stroke.include_start,
                    stroke.include_end,
                );
            }
            let damage: Vec<Damage> = rectangles.iter().map(damage_rect).collect();
            self.host_draw_window(drawable, &damage);
            self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
            return;
        }
        let Some(pixmap) = self.pixmaps.get_mut(&drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, drawable, major, 0);
            return;
        };
        if let Some(shared) = pixmap.shared.as_mut() {
            let (width, height, depth) = (
                u32::from(pixmap.width),
                u32::from(pixmap.height),
                pixmap.depth,
            );
            let mask = depth_mask(depth);
            for stroke in strokes {
                draw_thin_line(
                    shared,
                    width,
                    height,
                    gc,
                    covered,
                    mask,
                    stroke.start,
                    stroke.end,
                    stroke.include_start,
                    stroke.include_end,
                );
            }
        } else {
            let mask = depth_mask(pixmap.depth);
            let (width, height) = (u32::from(pixmap.width), u32::from(pixmap.height));
            let mut pixels = pixmap.pixels.borrow_mut();
            for stroke in strokes {
                draw_thin_line(
                    &mut *pixels,
                    width,
                    height,
                    gc,
                    covered,
                    mask,
                    stroke.start,
                    stroke.end,
                    stroke.include_start,
                    stroke.include_end,
                );
            }
        }
        self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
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

    /// `PolyRectangle` (67): the calculator's two-pixel button outline under
    /// the C-193 line pair (C-195).
    fn poly_rectangle(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_poly_rectangle_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 67, 0, error);
                return;
            }
        };
        let Some((gc, gc_clip)) = self.fill_gc(id, sequence, request.drawable, request.gc, 67)
        else {
            return;
        };
        // C-195 admits a depth-24 `InputOutput` window and the solid C-193
        // line pair only.
        let Some((depth, input_only, drawable_width, drawable_height)) = self
            .windows
            .get(&request.drawable)
            .map(|window| (window.depth, window.input_only, window.width, window.height))
        else {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 67, 0);
            return;
        };
        if depth != 24
            || input_only
            || gc.fill_style != 0
            || gc.line_width != 2
            || gc.cap_style != 3
        {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 67, 0);
            return;
        }
        // Clamp the row expansion to the drawable and the GC clip's bounding
        // box first.  A legal rectangle far outside the target would otherwise
        // expand one run per row before the fill clips it away.
        let drawable_width = i32::from(drawable_width);
        let drawable_height = i32::from(drawable_height);
        let mut limit_left = 0;
        let mut limit_top = 0;
        let mut limit_right = drawable_width;
        let mut limit_bottom = drawable_height;
        if let Some(clip) = gc_clip.as_ref() {
            match clip.region.extents() {
                Some(ext) => {
                    limit_left = limit_left.max(ext.x.saturating_add(clip.x));
                    limit_top = limit_top.max(ext.y.saturating_add(clip.y));
                    limit_right = limit_right.min(
                        (ext.right() + i64::from(clip.x)).clamp(0, i64::from(drawable_width))
                            as i32,
                    );
                    limit_bottom = limit_bottom.min(
                        (ext.bottom() + i64::from(clip.y)).clamp(0, i64::from(drawable_height))
                            as i32,
                    );
                }
                None => limit_right = 0,
            }
        }
        // Each outline is the rectangle grown by one pixel on every side
        // minus its interior inset by one.  For an interior at least one pixel
        // wide and tall that is four disjoint blocks (two full rows top and
        // bottom, two side strips), so the request materialises at most four
        // rectangles instead of one run per source row.
        let Some(runs) = ring_blocks(
            &request.rectangles,
            (limit_left, limit_top, limit_right, limit_bottom),
        ) else {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.drawable, 67, 0);
            return;
        };
        self.fill_drawable(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            67,
            FillShape::WideRectangles(&runs),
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

    fn fill_poly(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_fill_poly_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 69, 0, error);
                return;
            }
        };
        // `Complex` and `Nonconvex` are hints, not alternate geometries; the
        // scanline fill draws every admitted path the same way.
        if request.shape > 2 {
            self.send_error(id, ERROR_VALUE, sequence, request.shape as u32, 69, 0);
            return;
        }
        match request.coordinate_mode {
            0 => {}
            1 => {
                // C-159 admits `Origin` only; `Previous` is well framed but
                // outside the subset (C-13).
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, 1, 69, 0);
                return;
            }
            other => {
                self.send_error(id, ERROR_VALUE, sequence, other as u32, 69, 0);
                return;
            }
        }
        let Some((gc, gc_clip)) = self.fill_gc(id, sequence, request.drawable, request.gc, 69)
        else {
            return;
        };
        if request.points.len() < 3 {
            return;
        }
        let points: Vec<(i16, i16)> = request
            .points
            .iter()
            .map(|point| (point.x, point.y))
            .collect();
        self.fill_drawable(
            id,
            sequence,
            request.drawable,
            &gc,
            gc_clip.as_ref(),
            69,
            FillShape::Polygon(&points),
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
        // C-194: a GC that bound the calculator's explicit tile never paints
        // it; the refusal is not substituted with the foreground.  A Tiled
        // GC without a tile stays the C-147 form (TC-247).
        if gc.fill_style == 1 && gc.has_tile {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, gc_id, major, 0);
            return None;
        }
        Some((gc, region_clip))
    }

    /// The pixels a fill may touch: its geometry intersected with the drawable
    /// bounds, the drawable's effective clip, and the GC region clip (C-76).
    fn fill_damage_region(
        &self,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        shape: &FillShape<'_>,
        clips: &[ClipRect],
        clip_region: Option<&crate::region::Region>,
    ) -> crate::region::Region {
        let Some(bounds) = self.damage_bounds(drawable) else {
            return crate::region::Region::empty();
        };
        let geometry: Vec<crate::region::RegionRect> = match shape {
            FillShape::WideRectangles(rectangles) => rectangles
                .iter()
                .map(|rect| crate::region::RegionRect::new(rect.x, rect.y, rect.width, rect.height))
                .collect(),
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
            FillShape::Polygon(points) => polygon_bounds(points)
                .map(|rect| {
                    crate::region::RegionRect::new(
                        rect.x as i32,
                        rect.y as i32,
                        rect.width as u32,
                        rect.height as u32,
                    )
                })
                .into_iter()
                .collect(),
        };
        let mut region = crate::region::Region::from_rects(geometry).intersect(&bounds);
        if let Some(clip_region) = clip_region {
            region = region.intersect(clip_region);
        }
        if let Some(clip) = gc_clip {
            region = region.intersect(&clip.translated(gc));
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
        if self.paints_inferiors(drawable, gc) {
            self.fill_visible_inferiors(id, sequence, major, drawable, gc, gc_clip, &shape);
            return;
        }
        let clips = self.child_clip_rects(drawable);
        let clip_region = self
            .windows
            .contains_key(&drawable)
            .then(|| self.effective_clip_region(drawable));
        let damage_region =
            self.fill_damage_region(drawable, gc, gc_clip, &shape, &clips, clip_region.as_ref());
        let covered = |x: i32, y: i32| {
            clips.iter().any(|clip| clip.contains(x, y))
                || clip_region
                    .as_ref()
                    .map(|region| !region.contains(x, y))
                    .unwrap_or(false)
                || gc_clip
                    .map(|clip| !clip.contains(gc, x, y))
                    .unwrap_or(false)
        };
        if let Some(window) = self.windows.get_mut(&drawable) {
            // A depth-32 window keeps its alpha channel, so every fill
            // masks to the drawable's depth instead of a fixed 24 bits.
            let window_mask = depth_mask(window.depth);
            match shape {
                FillShape::WideRectangles(rectangles) => {
                    fill_rectangles(
                        &mut window.pixels,
                        u32::from(window.width),
                        u32::from(window.height),
                        gc,
                        rectangles,
                        covered,
                        window_mask,
                    );
                }
                FillShape::Rectangles(rectangles) => {
                    fill_rectangles(
                        &mut window.pixels,
                        u32::from(window.width),
                        u32::from(window.height),
                        gc,
                        rectangles,
                        covered,
                        window_mask,
                    );
                }
                FillShape::Arcs(arcs) => {
                    fill_arcs(
                        &mut window.pixels,
                        u32::from(window.width),
                        u32::from(window.height),
                        gc,
                        arcs,
                        covered,
                        window_mask,
                    );
                }
                FillShape::Polygon(points) => {
                    fill_polygon(
                        &mut window.pixels,
                        u32::from(window.width),
                        u32::from(window.height),
                        gc,
                        points,
                        covered,
                        window_mask,
                    );
                }
            }
            // One damage pass per request: each shape contributes its own
            // rectangles, widened to the surface's 32-bit damage space before
            // they reach the host.
            let damage: Vec<Damage> = match shape {
                FillShape::WideRectangles(rectangles) => {
                    rectangles.iter().map(damage_wide_rect).collect()
                }
                FillShape::Rectangles(rectangles) => rectangles.iter().map(damage_rect).collect(),
                FillShape::Arcs(arcs) => arcs
                    .iter()
                    .map(|arc| damage_rect(&arc_bounding_rect(arc)))
                    .collect(),
                FillShape::Polygon(points) => polygon_bounds(points)
                    .into_iter()
                    .map(|rect| damage_rect(&rect))
                    .collect(),
            };
            self.host_draw_window(drawable, &damage);
            self.damage_drawable(drawable, &damage_region, Some((id, sequence)));
            return;
        }
        // C-159 admits polygons on `InputOutput` windows only; a pixmap is a
        // valid drawable but outside the subset (C-13).
        let Some(shape) = shape.into_pixmap() else {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, drawable, major, 0);
            return;
        };
        // Depths 4, 8 and 32 gain only solid `PolyFillRectangle` (C-13).
        let pixels_only_depth = self
            .pixmaps
            .get(&drawable)
            .map(|pixmap| matches!(pixmap.depth, 4 | 8 | 32))
            .unwrap_or(false);
        if pixels_only_depth && matches!(&shape, PixmapShape::Arcs(_)) {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, drawable, major, 0);
            return;
        }
        let Some(pixmap) = self.pixmaps.get_mut(&drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, drawable, major, 0);
            return;
        };
        if let Some(bitmap) = pixmap.bitmap.as_mut() {
            match shape {
                PixmapShape::Rectangles(rectangles) => {
                    bitmap.fill_rectangles(gc, rectangles, covered)
                }
                PixmapShape::Arcs(arcs) => bitmap.fill_arcs(gc, arcs, covered),
            }
        } else if let Some(shared) = pixmap.shared.as_mut() {
            let (width, height, depth) = (
                u32::from(pixmap.width),
                u32::from(pixmap.height),
                pixmap.depth,
            );
            let mask = depth_mask(depth);
            match shape {
                PixmapShape::Rectangles(rectangles) => {
                    fill_rectangles(shared, width, height, gc, rectangles, covered, mask);
                }
                PixmapShape::Arcs(arcs) => {
                    fill_arcs(shared, width, height, gc, arcs, covered, mask);
                }
            }
        } else {
            let mask = depth_mask(pixmap.depth);
            match shape {
                PixmapShape::Rectangles(rectangles) => {
                    fill_rectangles(
                        &mut *pixmap.pixels.borrow_mut(),
                        u32::from(pixmap.width),
                        u32::from(pixmap.height),
                        gc,
                        rectangles,
                        covered,
                        mask,
                    );
                }
                PixmapShape::Arcs(arcs) => {
                    fill_arcs(
                        &mut *pixmap.pixels.borrow_mut(),
                        u32::from(pixmap.width),
                        u32::from(pixmap.height),
                        gc,
                        arcs,
                        covered,
                        mask,
                    );
                }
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
        let Some((x0, y0, x1, y1)) = self.image_span(
            request.x,
            request.y,
            request.width,
            request.height,
            width,
            height,
        ) else {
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
        let (depth, visual, data) = match self.read_packed_image(
            request.drawable,
            request.x,
            request.y,
            request.width,
            request.height,
            request.plane_mask,
        ) {
            Ok(result) => result,
            Err(error) => {
                let code = match error {
                    ImageReadError::Drawable => ERROR_DRAWABLE,
                    ImageReadError::Match => ERROR_MATCH,
                    ImageReadError::Implementation => ERROR_IMPLEMENTATION,
                };
                let bad = match error {
                    ImageReadError::Drawable | ImageReadError::Match => request.drawable,
                    ImageReadError::Implementation => request.format as u32,
                };
                self.send_error(id, code, sequence, bad, 73, 0);
                return;
            }
        };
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

    /// Packed `ZPixmap` bytes for one drawable rectangle (C-37, C-61, C-134).
    /// Core `GetImage` and the shared read-back share this path so both see
    /// the same composition and row padding.
    pub(crate) fn read_packed_image(
        &mut self,
        drawable: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        plane_mask: u32,
    ) -> Result<(u8, u32, Vec<u8>), ImageReadError> {
        let (drawable_width, drawable_height, depth, visual, is_window) =
            if let Some(window) = self.windows.get(&drawable) {
                if window.input_only || !self.window_viewable(drawable) {
                    return Err(ImageReadError::Match);
                }
                (
                    window.width,
                    window.height,
                    window.depth,
                    setup::ROOT_VISUAL,
                    true,
                )
            } else if let Some(pixmap) = self.pixmaps.get(&drawable) {
                (pixmap.width, pixmap.height, pixmap.depth, 0, false)
            } else {
                return Err(ImageReadError::Drawable);
            };
        if depth == 1 {
            return Err(ImageReadError::Implementation);
        }
        let Some((x0, y0, x1, y1)) =
            self.image_span(x, y, width, height, drawable_width, drawable_height)
        else {
            return Err(ImageReadError::Match);
        };
        if is_window {
            let Some((origin_x, origin_y)) = self.window_root_origin(drawable) else {
                return Err(ImageReadError::Match);
            };
            if origin_x + x0 < 0
                || origin_y + y0 < 0
                || origin_x + x1 > self.root_width as i32
                || origin_y + y1 > self.root_height as i32
            {
                return Err(ImageReadError::Match);
            }
        }
        // Depth 4 and 8 rows carry one byte per pixel; depth 24 and 32 rows
        // carry four. Rows are zero-padded to the 32-bit scanline pad (C-61).
        let (_, bytes_per_pixel) = crate::shm::packed_layout(width, depth);
        let pixel_mask = depth_mask(depth);
        let row_bytes = width as usize * bytes_per_pixel;
        let row_stride = row_bytes.div_ceil(4) * 4;
        let mut data = Vec::with_capacity(row_stride * height as usize);
        for row in y0..y1 {
            let row_start = data.len();
            for column in x0..x1 {
                let pixel = if is_window {
                    self.window_pixel(drawable, column, row).unwrap_or(0)
                } else {
                    let pixmap = self.pixmaps.get(&drawable).expect("pixmap exists");
                    let index = row as usize * drawable_width as usize + column as usize;
                    pixmap.read_pixel(index)
                };
                // The setup reply fixes the image byte order to LSBFirst, so
                // pixel bytes never follow the connection order (C-4, C-13).
                let value = pixel & plane_mask & pixel_mask;
                if bytes_per_pixel == 1 {
                    data.push(value as u8);
                } else {
                    data.extend_from_slice(&value.to_le_bytes());
                }
            }
            data.resize(row_start + row_stride, 0);
        }
        Ok((depth, visual, data))
    }

    /// Clamp-free span check shared by both `GetImage` formats; an out-of-range
    /// request is rejected rather than clipped (C-37).
    fn image_span(
        &self,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        drawable_width: u16,
        drawable_height: u16,
    ) -> Option<(i32, i32, i32, i32)> {
        let x0 = x.max(0) as i32;
        let y0 = y.max(0) as i32;
        let x1 = x as i32 + width as i32;
        let y1 = y as i32 + height as i32;
        if x0 != x as i32
            || y0 != y as i32
            || x1 > drawable_width as i32
            || y1 > drawable_height as i32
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
        let mut overflowed = false;
        if let Some(client) = self.clients.get_mut(&target) {
            if client.output.len() + bytes.len() > limit {
                client.overflow = true;
                overflowed = true;
            } else {
                client.output.extend_from_slice(&bytes);
            }
        }
        if overflowed {
            self.disconnect_overflowed_clients();
        }
    }

    /// Disconnect every client whose queued output exceeded
    /// `max_output_bytes`.  Runs after any enqueue, so a slow recipient
    /// pushed over the bound by another connection's events is dropped
    /// immediately instead of silently losing output.
    pub(crate) fn disconnect_overflowed_clients(&mut self) {
        if self.draining_overflow {
            return;
        }
        self.draining_overflow = true;
        loop {
            let next = self
                .clients
                .iter()
                .find(|(_, client)| client.overflow)
                .map(|(id, _)| *id);
            let Some(id) = next else {
                break;
            };
            self.drop_client(id);
            if self.clients.contains_key(&id) {
                // The disconnect is held back by the lifecycle budget; its
                // deferred cleanup runs when the host drains the batch.
                break;
            }
        }
        self.draining_overflow = false;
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

    /// Attribute the descriptors that arrived before the frame ending at the
    /// current stream position.  A descriptor whose control message did
    /// not accompany the request's first byte is a framing violation and
    /// closes the connection.
    pub(crate) fn attribute_frame_fds(
        &mut self,
        id: ClientId,
        frame_len: usize,
    ) -> Option<Vec<RawFd>> {
        let Some(client) = self.clients.get_mut(&id) else {
            return Some(Vec::new());
        };
        let end = client
            .stream_offset
            .saturating_sub(client.decoder.pending_bytes());
        let start = end.saturating_sub(frame_len);
        let pending = std::mem::take(&mut client.pending_fds);
        let mut kept = Vec::new();
        let mut frame_fds = Vec::new();
        let mut violation = false;
        for (offset, fds) in pending {
            if offset >= end {
                kept.push((offset, fds));
            } else if offset == start {
                frame_fds.extend(fds);
            } else {
                violation = true;
                close_fds(fds);
            }
        }
        client.pending_fds = kept;
        if violation {
            close_fds(frame_fds);
            return None;
        }
        Some(frame_fds)
    }

    /// Take the descriptor the current request carries, if any.
    pub(crate) fn take_request_fd(&mut self) -> Option<RawFd> {
        if self.request_fds.is_empty() {
            None
        } else {
            Some(self.request_fds.remove(0))
        }
    }

    /// Close a descriptor the handler did not consume.
    pub(crate) fn close_request_fd(&mut self) {
        close_fds(std::mem::take(&mut self.request_fds));
    }

    /// Queue a reply whose first byte carries one descriptor.
    pub(crate) fn queue_reply_with_fd(&mut self, id: ClientId, bytes: Vec<u8>, fd: RawFd) {
        self.queue_reply_with_fds(id, bytes, vec![fd]);
    }

    /// Queue a reply whose first byte carries `fds` through `SCM_RIGHTS`.
    pub(crate) fn queue_reply_with_fds(&mut self, id: ClientId, bytes: Vec<u8>, fds: Vec<RawFd>) {
        let limit = self.host.limits.max_output_bytes;
        let mut overflowed = false;
        let mut fds = Some(fds);
        if let Some(client) = self.clients.get_mut(&id) {
            if client.output.len() + bytes.len() > limit {
                client.overflow = true;
                overflowed = true;
            } else {
                let offset = client.output.len();
                client.output.extend_from_slice(&bytes);
                let queued = fds.take().expect("descriptor list present");
                if !queued.is_empty() {
                    client.output_fds.push((offset, queued));
                }
            }
        }
        if let Some(orphan) = fds {
            // SAFETY: the descriptors were created for this reply only.
            for fd in orphan {
                unsafe { close(fd) };
            }
        }
        if overflowed {
            self.disconnect_overflowed_clients();
        }
    }

    pub(crate) fn queue(&mut self, id: ClientId, bytes: Vec<u8>) {
        let limit = self.host.limits.max_output_bytes;
        let mut overflowed = false;
        if let Some(client) = self.clients.get_mut(&id) {
            if client.output.len() + bytes.len() > limit {
                // The slow recipient is disconnected with cleanup instead of
                // buffering without bound (C-12, C-25).
                client.overflow = true;
                overflowed = true;
            } else {
                client.output.extend_from_slice(&bytes);
            }
        }
        if overflowed {
            self.disconnect_overflowed_clients();
        }
    }

    pub(crate) fn resource_used(&self, xid: u32) -> bool {
        self.windows.contains_key(&xid)
            || self.pixmaps.contains_key(&xid)
            || self.gcs.contains_key(&xid)
            || self.colormaps.contains_key(&xid)
            || self.fonts.contains_key(&xid)
            || self.cursors.contains_key(&xid)
            || self.pictures.contains_key(&xid)
            || self.glyph_sets.contains_key(&xid)
            || self.regions.contains_key(&xid)
            || self.damage_monitors.contains_key(&xid)
            || self.present_contexts.contains_key(&xid)
            || self.sync.counters.contains_key(&xid)
            || self.sync.fences.contains_key(&xid)
            || self.sync.syncobjs.contains_key(&xid)
            || self
                .clients
                .values()
                .any(|client| client.shm.attachments.contains_key(&xid))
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

    /// Whether `id` names a live Window or Pixmap drawable.
    pub(crate) fn drawable_exists(&self, id: u32) -> bool {
        self.windows.contains_key(&id) || self.pixmaps.contains_key(&id)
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
            crate::shape::ShapeVerdict::Border => return Some(border_pixel_at(window, x, y)),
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
                crate::shape::ShapeVerdict::Border => {
                    return Some(border_pixel_at(child, local_x, local_y));
                }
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
                    return Some(border_pixel_at(child, local_x, local_y));
                }
            }
        }
        let index = y as usize * window.width as usize + x as usize;
        window.pixels.get(index).copied()
    }

    /// `true` when a window operand paints each visible inferior's pixels
    /// instead of clipping its children out (C-147, C-214).
    fn paints_inferiors(&self, drawable: u32, gc: &Gc) -> bool {
        gc.subwindow_mode == 1 && self.windows.contains_key(&drawable)
    }

    /// Every window whose visible pixels an `IncludeInferiors` operation on
    /// `drawable` may write, in drawable-local coordinates (C-214). The
    /// named window must be viewable; ancestor SHAPE clips and every window
    /// stacked above it bound the result.
    fn visible_inferiors(&self, drawable: u32) -> Vec<VisibleOwner> {
        let Some(named_origin) = self.window_root_origin(drawable) else {
            return Vec::new();
        };
        if !self.window_viewable(drawable) {
            return Vec::new();
        }
        let available = self
            .visible_interior_root(drawable)
            .translate(-named_origin.0, -named_origin.1);
        let mut owners = Vec::new();
        self.collect_visible_owners(drawable, named_origin, &available, &mut owners);
        owners
    }

    /// Split one window's visible area into its own pixels and each child
    /// subtree's, topmost sibling first, so overlapping windows claim a pixel
    /// once (C-214).
    fn collect_visible_owners(
        &self,
        window_id: u32,
        named_origin: (i32, i32),
        available: &crate::region::Region,
        owners: &mut Vec<VisibleOwner>,
    ) {
        let Some(window) = self.windows.get(&window_id) else {
            return;
        };
        let Some(origin) = self.window_root_origin(window_id) else {
            return;
        };
        let shift = (named_origin.0 - origin.0, named_origin.1 - origin.1);
        let local = available.clone().translate(shift.0, shift.1);
        let bounding = local.intersect(&self.effective_bounding_region(window_id));
        // Children exist only inside this window's interior and its own clip;
        // a SHAPE cutout shows this window's border pixel instead, and the
        // default clip region's physical border band holds no children
        // (C-41, C-42, C-214).
        let interior = crate::region::Region::from_rect(crate::region::RegionRect::new(
            0,
            0,
            u32::from(window.width),
            u32::from(window.height),
        ));
        let children_area = local
            .intersect(&self.effective_clip_region(window_id))
            .intersect(&interior);
        let mut claimed = crate::region::Region::empty();
        for child_id in window.children.iter().rev() {
            let Some(child) = self.windows.get(child_id) else {
                continue;
            };
            if child.input_only || !child.mapped || !self.window_viewable(*child_id) {
                continue;
            }
            let origin_x = child.x as i32 + child.border_width as i32;
            let origin_y = child.y as i32 + child.border_width as i32;
            let extents = crate::region::Region::from_rects(
                self.effective_bounding_region(*child_id)
                    .rects()
                    .iter()
                    .map(|rect| {
                        crate::region::RegionRect::new(
                            rect.x + origin_x,
                            rect.y + origin_y,
                            rect.width,
                            rect.height,
                        )
                    }),
            )
            .intersect(&children_area);
            let visible = extents.subtract(&claimed);
            if visible.is_empty() {
                continue;
            }
            claimed = claimed.union(&extents);
            let drawable_local = visible.translate(-shift.0, -shift.1);
            self.collect_visible_owners(*child_id, named_origin, &drawable_local, owners);
        }
        let region = bounding.subtract(&claimed).translate(-shift.0, -shift.1);
        if !region.is_empty() {
            owners.push(VisibleOwner {
                window: window_id,
                shift,
                border: window.border_width as i32,
                outer_width: u32::from(window.width) + u32::from(window.border_width) * 2,
                outer_height: u32::from(window.height) + u32::from(window.border_width) * 2,
                region,
            });
        }
    }

    /// Surface refresh and C-79 damage for one owner's committed writes, in
    /// that owner's own interior-local coordinates (C-214).
    fn finish_visible_write(
        &mut self,
        owner: &VisibleOwner,
        region: &crate::region::Region,
        current: Option<(ClientId, u16)>,
    ) {
        if region.is_empty() {
            return;
        }
        // `owner.shift` maps the named drawable's coordinates onto the
        // owner's interior, so adding it yields the owner-local region.
        let local = region.clone().translate(owner.shift.0, owner.shift.1);
        let rects: Vec<Damage> = local
            .rects()
            .iter()
            .map(|rect| Damage {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            })
            .collect();
        self.host_draw_window(owner.window, &rects);
        self.damage_drawable(owner.window, &local, current);
    }

    /// Interior extent of a live drawable, used to bound a raster preflight.
    fn drawable_extent(&self, drawable: u32) -> Option<(u32, u32)> {
        if let Some(window) = self.windows.get(&drawable) {
            Some((u32::from(window.width), u32::from(window.height)))
        } else {
            self.pixmaps
                .get(&drawable)
                .map(|pixmap| (u32::from(pixmap.width), u32::from(pixmap.height)))
        }
    }

    /// Pixels of `region` that a write may retain as committed border
    /// storage: the band outside the interior and the window's own SHAPE
    /// cutouts (C-25, C-214).
    fn border_write_region(
        &self,
        owner: &VisibleOwner,
        region: &crate::region::Region,
    ) -> crate::region::Region {
        let Some(window) = self.windows.get(&owner.window) else {
            return crate::region::Region::empty();
        };
        let border = window.border_width as i32;
        let interior = crate::region::Region::from_rect(crate::region::RegionRect::new(
            0,
            0,
            u32::from(window.width),
            u32::from(window.height),
        ));
        let band = crate::region::Region::from_rect(crate::region::RegionRect::new(
            -border,
            -border,
            u32::from(window.width) + u32::from(window.border_width) * 2,
            u32::from(window.height) + u32::from(window.border_width) * 2,
        ))
        .subtract(&interior);
        let cut = interior
            .intersect(&self.effective_bounding_region(owner.window))
            .subtract(&self.effective_clip_region(owner.window));
        // `region` arrives in the named drawable's coordinates; the band and
        // the stored border keys are owner-local (C-214, C-25).
        let local = region.clone().translate(owner.shift.0, owner.shift.1);
        local.intersect(&band.union(&cut))
    }

    /// C-25 preflight: every owner's planned write must fit its possible new
    /// border storage before any pixel changes.
    fn visible_write_budget_fits(
        &self,
        owners: &[VisibleOwner],
        planned: &[(usize, crate::region::Region)],
    ) -> bool {
        let mut needed = 0usize;
        for (index, region) in planned {
            let owner = &owners[*index];
            let retained = self.border_write_region(owner, region);
            let Some(window) = self.windows.get(&owner.window) else {
                continue;
            };
            let area: u64 = retained
                .rects()
                .iter()
                .map(|rect| u64::from(rect.width) * u64::from(rect.height))
                .sum();
            let existing = window
                .border_pixels
                .keys()
                .filter(|(x, y)| retained.contains(*x, *y))
                .count() as u64;
            let fresh = area.saturating_sub(existing);
            needed = needed.saturating_add(
                usize::try_from(fresh)
                    .unwrap_or(usize::MAX)
                    .saturating_mul(BORDER_PIXEL_BYTES),
            );
        }
        self.host
            .limits
            .max_pixmap_bytes
            .saturating_sub(self.retained_bytes_used)
            >= needed
    }

    /// Charge border pixels committed since `before` to the C-25 pixel
    /// budget.
    fn charge_border_pixels(&mut self, window_id: u32, before: usize) {
        let Some(window) = self.windows.get(&window_id) else {
            return;
        };
        let added = window.border_pixels.len().saturating_sub(before);
        if added > 0 {
            self.retained_bytes_used = self
                .retained_bytes_used
                .saturating_add(added.saturating_mul(BORDER_PIXEL_BYTES));
        }
    }

    /// Return the C-25 charge a window holds for committed border pixels and
    /// drop that storage (C-25, C-214).
    fn release_border_pixels(&mut self, window_id: u32) {
        let Some(window) = self.windows.get_mut(&window_id) else {
            return;
        };
        let released = window
            .border_pixels
            .len()
            .saturating_mul(BORDER_PIXEL_BYTES);
        window.border_pixels.clear();
        self.retained_bytes_used = self.retained_bytes_used.saturating_sub(released);
    }

    /// Owners that receive part of `geometry`, with each one's damage in the
    /// named drawable's coordinates (C-79, C-214).
    fn plan_visible_writes(
        &self,
        owners: &[VisibleOwner],
        geometry: &crate::region::Region,
        gc_clip: Option<&GcRegionClip>,
        gc: &Gc,
    ) -> Vec<(usize, crate::region::Region)> {
        owners
            .iter()
            .enumerate()
            .filter_map(|(index, owner)| {
                let mut damage = geometry.intersect(&owner.region);
                if let Some(clip) = gc_clip {
                    damage = damage.intersect(&clip.translated(gc));
                }
                (!damage.is_empty()).then_some((index, damage))
            })
            .collect()
    }

    /// Paint one fill shape through every visible inferior of a window
    /// operand (C-214).
    #[allow(clippy::too_many_arguments)]
    fn fill_visible_inferiors(
        &mut self,
        id: ClientId,
        sequence: u16,
        major: u8,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        shape: &FillShape<'_>,
    ) {
        let geometry = fill_shape_region(shape);
        let owners = self.visible_inferiors(drawable);
        let mut planned = self.plan_visible_writes(&owners, &geometry, gc_clip, gc);
        // A shape whose raster pixels all miss an owner commits nothing there,
        // so it must not report DAMAGE for that owner either (C-46, C-79).
        match shape {
            FillShape::Arcs(arcs) if !planned.is_empty() => {
                if let Some((width, height)) = self.drawable_extent(drawable) {
                    // Only the planned writable pixels can change, so the arc
                    // scan is bounded by their union instead of its box.
                    let area = crate::region::Region::from_rects(
                        planned
                            .iter()
                            .flat_map(|(_, region)| region.rects().iter().copied()),
                    );
                    let painted = arc_paint_pixels(arcs, width, height, &area);
                    planned
                        .retain(|(_, region)| painted.iter().any(|(x, y)| region.contains(*x, *y)));
                }
            }
            FillShape::Polygon(points) if points.len() < 3 => planned.clear(),
            _ => {}
        }
        if !self.visible_write_budget_fits(&owners, &planned) {
            self.send_error(id, ERROR_ALLOC, sequence, drawable, major, 0);
            return;
        }
        for (index, damage) in planned {
            let owner = &owners[index];
            let shift = (owner.shift.0 + owner.border, owner.shift.1 + owner.border);
            let covered = visible_covered(owner, gc, gc_clip);
            let border_before = self
                .windows
                .get(&owner.window)
                .map(|window| window.border_pixels.len())
                .unwrap_or(0);
            let owner_mask = self
                .windows
                .get(&owner.window)
                .map(|window| depth_mask(window.depth))
                .unwrap_or(PIXEL_MASK);
            let Some(window) = self.windows.get_mut(&owner.window) else {
                continue;
            };
            let mut grid = WindowGrid {
                window,
                width: owner.outer_width,
                border: owner.border,
            };
            let written = match shape {
                FillShape::Rectangles(rectangles) => {
                    let translated: Vec<crate::draw::WideRect> = rectangles
                        .iter()
                        .map(|rect| crate::draw::WideRect {
                            x: i32::from(rect.x) + shift.0,
                            y: i32::from(rect.y) + shift.1,
                            width: u32::from(rect.width),
                            height: u32::from(rect.height),
                        })
                        .collect();
                    fill_rectangles(
                        &mut grid,
                        owner.outer_width,
                        owner.outer_height,
                        gc,
                        &translated,
                        covered,
                        owner_mask,
                    )
                }
                FillShape::WideRectangles(rectangles) => {
                    let translated: Vec<crate::draw::WideRect> = rectangles
                        .iter()
                        .map(|rect| crate::draw::WideRect {
                            x: rect.x + shift.0,
                            y: rect.y + shift.1,
                            width: rect.width,
                            height: rect.height,
                        })
                        .collect();
                    fill_rectangles(
                        &mut grid,
                        owner.outer_width,
                        owner.outer_height,
                        gc,
                        &translated,
                        covered,
                        owner_mask,
                    )
                }
                FillShape::Arcs(arcs) => {
                    let translated: Vec<crate::draw::WideArc> = arcs
                        .iter()
                        .map(|arc| crate::draw::WideArc {
                            x: i32::from(arc.x) + shift.0,
                            y: i32::from(arc.y) + shift.1,
                            width: arc.width,
                            height: arc.height,
                            angle1: arc.angle1,
                            angle2: arc.angle2,
                        })
                        .collect();
                    fill_arcs(
                        &mut grid,
                        owner.outer_width,
                        owner.outer_height,
                        gc,
                        &translated,
                        covered,
                        owner_mask,
                    )
                }
                FillShape::Polygon(points) => {
                    let translated: Vec<(i32, i32)> = points
                        .iter()
                        .map(|(x, y)| (i32::from(*x) + shift.0, i32::from(*y) + shift.1))
                        .collect();
                    fill_polygon(
                        &mut grid,
                        owner.outer_width,
                        owner.outer_height,
                        gc,
                        &translated,
                        covered,
                        owner_mask,
                    )
                }
            };
            drop(grid);
            self.charge_border_pixels(owner.window, border_before);
            if written > 0 {
                self.finish_visible_write(owner, &damage, Some((id, sequence)));
            }
        }
    }

    /// Stroke thin lines through every visible inferior of a window operand
    /// (C-198, C-214).
    #[allow(clippy::too_many_arguments)]
    fn line_visible_inferiors(
        &mut self,
        id: ClientId,
        sequence: u16,
        major: u8,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        width: u16,
        height: u16,
        strokes: &[LineStroke],
    ) {
        let geometry = crate::region::Region::from_rects(
            strokes
                .iter()
                .filter_map(|stroke| stroke.bounds(width, height))
                .map(|rect| {
                    crate::region::RegionRect::new(
                        rect.x as i32,
                        rect.y as i32,
                        u32::from(rect.width),
                        u32::from(rect.height),
                    )
                }),
        );
        let owners = self.visible_inferiors(drawable);
        let planned = self.plan_visible_writes(&owners, &geometry, gc_clip, gc);
        if !self.visible_write_budget_fits(&owners, &planned) {
            self.send_error(id, ERROR_ALLOC, sequence, drawable, major, 0);
            return;
        }
        for (index, damage) in planned {
            let owner = &owners[index];
            let shift = (owner.shift.0 + owner.border, owner.shift.1 + owner.border);
            let covered = visible_covered(owner, gc, gc_clip);
            let translated: Vec<LineStroke> = strokes
                .iter()
                .map(|stroke| LineStroke {
                    start: (stroke.start.0 + shift.0, stroke.start.1 + shift.1),
                    end: (stroke.end.0 + shift.0, stroke.end.1 + shift.1),
                    include_start: stroke.include_start,
                    include_end: stroke.include_end,
                })
                .collect();
            let border_before = self
                .windows
                .get(&owner.window)
                .map(|window| window.border_pixels.len())
                .unwrap_or(0);
            let owner_mask = self
                .windows
                .get(&owner.window)
                .map(|window| depth_mask(window.depth))
                .unwrap_or(PIXEL_MASK);
            let Some(window) = self.windows.get_mut(&owner.window) else {
                continue;
            };
            let mut grid = WindowGrid {
                window,
                width: owner.outer_width,
                border: owner.border,
            };
            let mut written = 0usize;
            for stroke in &translated {
                written += draw_thin_line(
                    &mut grid,
                    owner.outer_width,
                    owner.outer_height,
                    gc,
                    &covered,
                    owner_mask,
                    stroke.start,
                    stroke.end,
                    stroke.include_start,
                    stroke.include_end,
                );
            }
            drop(grid);
            self.charge_border_pixels(owner.window, border_before);
            if written > 0 {
                self.finish_visible_write(owner, &damage, Some((id, sequence)));
            }
        }
    }

    /// Paint the image-text background and glyph ink through every visible
    /// inferior of a window operand (C-214).
    #[allow(clippy::too_many_arguments)]
    fn text_visible_inferiors(
        &mut self,
        id: ClientId,
        sequence: u16,
        major: u8,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        geometry: &crate::region::Region,
        background: Option<Rect>,
        glyphs: &[crate::font::TextGlyph<'_>],
    ) {
        let owners = self.visible_inferiors(drawable);
        let planned = self.plan_visible_writes(&owners, geometry, gc_clip, gc);
        if !self.visible_write_budget_fits(&owners, &planned) {
            self.send_error(id, ERROR_ALLOC, sequence, drawable, major, 0);
            return;
        }
        for (index, damage) in planned {
            let owner = &owners[index];
            let shift = (owner.shift.0 + owner.border, owner.shift.1 + owner.border);
            let covered = visible_covered(owner, gc, gc_clip);
            let translated_background = background.map(|rect| crate::draw::WideRect {
                x: i32::from(rect.x) + shift.0,
                y: i32::from(rect.y) + shift.1,
                width: u32::from(rect.width),
                height: u32::from(rect.height),
            });
            let translated_glyphs: Vec<crate::font::TextGlyph<'_>> = glyphs
                .iter()
                .map(|text| crate::font::TextGlyph {
                    x: text.x + shift.0,
                    top: text.top + shift.1,
                    glyph: text.glyph,
                })
                .collect();
            let border_before = self
                .windows
                .get(&owner.window)
                .map(|window| window.border_pixels.len())
                .unwrap_or(0);
            let owner_mask = self
                .windows
                .get(&owner.window)
                .map(|window| depth_mask(window.depth))
                .unwrap_or(PIXEL_MASK);
            let Some(window) = self.windows.get_mut(&owner.window) else {
                continue;
            };
            let mut grid = WindowGrid {
                window,
                width: owner.outer_width,
                border: owner.border,
            };
            let written = crate::font::paint_text(
                &mut grid,
                owner.outer_width,
                owner.outer_height,
                gc,
                translated_background,
                &translated_glyphs,
                &covered,
                owner_mask,
            );
            drop(grid);
            self.charge_border_pixels(owner.window, border_before);
            if written > 0 {
                self.finish_visible_write(owner, &damage, Some((id, sequence)));
            }
        }
    }

    /// Apply one packed image rectangle through every visible inferior of a
    /// window operand (C-214).
    #[allow(clippy::too_many_arguments)]
    fn image_visible_inferiors(
        &mut self,
        id: ClientId,
        sequence: u16,
        drawable: u32,
        gc: &Gc,
        gc_clip: Option<&GcRegionClip>,
        dst_x: i32,
        dst_y: i32,
        width: u16,
        height: u16,
        depth: u8,
        source_x: usize,
        source_y: usize,
        source: &dyn Fn(usize, usize) -> u32,
    ) -> bool {
        let requested = crate::region::Region::from_rect(crate::region::RegionRect::new(
            dst_x,
            dst_y,
            u32::from(width),
            u32::from(height),
        ));
        let mask = depth_mask(depth);
        let plane = gc.plane_mask & mask;
        let owners = self.visible_inferiors(drawable);
        let planned = self.plan_visible_writes(&owners, &requested, gc_clip, gc);
        if !self.visible_write_budget_fits(&owners, &planned) {
            return false;
        }
        for (index, written) in planned {
            let owner = &owners[index];
            let shift = (owner.shift.0 + owner.border, owner.shift.1 + owner.border);
            let mut updates: Vec<(usize, u32)> = Vec::new();
            for rect in written.rects() {
                for y in rect.y..rect.bottom() as i32 {
                    for x in rect.x..rect.right() as i32 {
                        let sx = source_x as i32 + (x - dst_x);
                        let sy = source_y as i32 + (y - dst_y);
                        let value = source(sx as usize, sy as usize) & mask;
                        let current = self.window_pixel(drawable, x, y).unwrap_or(0) & mask;
                        let result = gx(gc.function, value, current) & mask;
                        let index = (y + shift.1) as usize * owner.outer_width as usize
                            + (x + shift.0) as usize;
                        updates.push((index, (result & plane) | (current & !plane & mask)));
                    }
                }
            }
            let border_before = self
                .windows
                .get(&owner.window)
                .map(|window| window.border_pixels.len())
                .unwrap_or(0);
            let Some(window) = self.windows.get_mut(&owner.window) else {
                continue;
            };
            let mut grid = WindowGrid {
                window,
                width: owner.outer_width,
                border: owner.border,
            };
            for (index, value) in updates {
                grid.set_pixel(index, value);
            }
            drop(grid);
            self.charge_border_pixels(owner.window, border_before);
            self.finish_visible_write(owner, &written, Some((id, sequence)));
        }
        true
    }

    pub(crate) fn destroy_window_tree(&mut self, window_id: u32, current: Option<(ClientId, u16)>) {
        self.drop_passive_grabs_on(window_id);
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
        let Some(mut window) = self.windows.remove(&window_id) else {
            return;
        };
        self.wm_window_destroyed(
            window_id,
            window.identity,
            window.creator_ref,
            window.surface.map(|id| id.0),
        );
        for client in self.clients.values_mut() {
            client.randr.selections.remove(&window_id);
        }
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
        let border_bytes = window
            .border_pixels
            .len()
            .saturating_mul(BORDER_PIXEL_BYTES);
        self.retained_bytes_used = self
            .retained_bytes_used
            .saturating_sub(window_bytes + property_bytes + border_bytes);
        if let Some(image) = window.cursor.take() {
            self.release_cursor_image(image);
        }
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
        self.drop_selection_inputs_for_window(window_id);
        self.drop_selection_owners_for_window(window_id, current);
        self.xi2_window_destroyed(window_id);
        self.present_window_destroyed(window_id);
        self.host_destroyed_window(window_id, window.surface, window.mapped, window.parent);
    }

    /// Close one connection.  An ABI v2 disconnect cancels its unsettled
    /// policy requests first.  Its cleanup is a lifecycle transaction and
    /// is held back while the notification budget is closed; a cleanup with
    /// no lifecycle-producing surface runs without waiting for queue room
    /// (C-V2-WINDOW-REQUEST cancellation).
    pub(crate) fn drop_client(&mut self, id: ClientId) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.connection_live = false;
        }
        if self.abi_major == 2 {
            self.cancel_display_for_client(id);
            self.cancel_client_policy_requests(id);
            let affected = self.client_surfaces(id);
            if affected.is_empty() {
                self.drop_client_now(id);
                return;
            }
            if !self.lifecycle_admission_open_for(&affected) {
                if let Some(client) = self.clients.get_mut(&id) {
                    client.pending_cleanup = true;
                }
                return;
            }
            self.begin_lifecycle_transaction(&affected);
        }
        self.drop_client_now(id);
        if self.abi_major == 2 {
            self.commit_lifecycle_transaction();
        }
    }

    /// Every Surface this connection still owns, directly or through a
    /// subtree it created.
    fn client_surfaces(&self, id: ClientId) -> Vec<u64> {
        let mut out = Vec::new();
        let roots: Vec<u32> = self
            .windows
            .iter()
            .filter(|(_, window)| window.owner == Some(id))
            .map(|(xid, _)| *xid)
            .collect();
        for xid in roots {
            self.subtree_surfaces(xid, &mut out);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Run the deferred cleanup of a connection whose disconnect was held back.
    pub(crate) fn finish_deferred_cleanup(&mut self, id: ClientId) {
        if self.abi_major == 2 {
            let affected = self.client_surfaces(id);
            if !self.lifecycle_admission_open_for(&affected) {
                return;
            }
            self.begin_lifecycle_transaction(&affected);
        }
        self.drop_client_now(id);
        if self.abi_major == 2 {
            self.commit_lifecycle_transaction();
        }
    }

    pub(crate) fn drop_client_now(&mut self, id: ClientId) {
        // Attachment IDs retire with the connection; shared pixmap pixels
        // keep their mapping until the last reference goes (C-131).
        // Ownership and subscriptions end with the connection before its
        // windows retire, so the close is reported once as a client close
        // (C-163, C-165).
        if let Some(client) = self.clients.get_mut(&id) {
            client.connection_live = false;
            for (_, fds) in std::mem::take(&mut client.pending_fds) {
                close_fds(fds);
            }
            for (_, fds) in std::mem::take(&mut client.output_fds) {
                for fd in fds {
                    // SAFETY: the queued descriptor is owned by this client.
                    unsafe { close(fd) };
                }
            }
        }
        self.sync_client_gone(id);
        self.drop_client_selection_inputs(id);
        self.drop_selection_owners_for_client(id);
        self.release_shm_attachments(id);
        // Cleanup: passive grabs end with the connection, and save-set
        // windows move to the closest ancestor that is not being destroyed.
        self.drop_passive_grabs_for(id);
        self.release_save_set(id);
        self.wm_client_gone(id);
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
        // Close-down retires this connection's maps after its own selections
        // are gone, so surviving windows clear without notifying it (C-152).
        let owned_colormaps: Vec<u32> = self
            .colormaps
            .iter()
            .filter(|(_, map)| map.owner == id)
            .map(|(map, _)| *map)
            .collect();
        for colormap in owned_colormaps {
            self.retire_colormap(colormap, None);
        }
        self.release_client_pictures(id);
        self.release_client_glyph_sets(id);
        let owned_pixmaps: Vec<u32> = self
            .pixmaps
            .iter()
            .filter(|(_, pixmap)| pixmap.owner == id)
            .map(|(pixmap, _)| *pixmap)
            .collect();
        let mut freed_pixmap = false;
        for pixmap in owned_pixmaps {
            self.drop_damage_monitors(pixmap);
            // Another owner's picture keeps the pixels charged (C-64).
            if self.retire_pixmap_if_referenced(pixmap) {
                continue;
            }
            if let Some(record) = self.pixmaps.remove(&pixmap) {
                self.retained_bytes_used = self.retained_bytes_used.saturating_sub(record.bytes);
                freed_pixmap = true;
            }
        }
        if freed_pixmap {
            self.wake_base_fallbacks();
        }
        self.gcs.retain(|_, gc| gc.owner != id);
        self.fonts.retain(|_, font| font.owner != id);
        let retired_cursors: Vec<u32> = self
            .cursors
            .iter()
            .filter(|(_, cursor)| cursor.image.owner == id)
            .map(|(cursor, _)| *cursor)
            .collect();
        let mut retired_images = Vec::new();
        for cursor_id in retired_cursors {
            if let Some(resource) = self.cursors.remove(&cursor_id) {
                retired_images.push(resource.image);
            }
        }
        // A window binding belongs to the window, not to the image's creator;
        // surviving windows keep their cursor until they are rebound or
        // destroyed (C-11, C-206).
        for image in retired_images {
            self.release_cursor_image(image);
        }
        self.regions.retain(|_, region| region.owner != id);
        self.drop_client_damage(id);
        self.xi2_client_gone(id);
        self.present_client_gone(id);
        self.clients.remove(&id);
        self.host_client_gone(id);
    }
}

/// The solid fill a request carries; both forms share clipping and depth rules.
/// Why one packed read-back could not run; each maps to its X error (C-134).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageReadError {
    Drawable,
    Match,
    Implementation,
}

/// Clipped block outline of each `PolyRectangle` rectangle.  A ring becomes at
/// most four blocks (top, bottom, left, right), and coordinates above the
/// signed 16-bit wire range stay intact until fill and damage computation
/// (C-195).  `None` reports a zero-extent rectangle, which the request rejects.
fn ring_blocks(
    rectangles: &[xserver_wire::generated::core::RECTANGLE],
    limits: (i32, i32, i32, i32),
) -> Option<Vec<WideRect>> {
    let (limit_left, limit_top, limit_right, limit_bottom) = limits;
    let mut runs = Vec::new();
    let mut push_block = |x0: i32, y0: i32, x1: i32, y1: i32| {
        let start_x = x0.max(limit_left);
        let end_x = x1.min(limit_right);
        let start_y = y0.max(limit_top);
        let end_y = y1.min(limit_bottom);
        if end_x > start_x && end_y > start_y {
            runs.push(WideRect {
                x: start_x,
                y: start_y,
                width: (end_x - start_x) as u32,
                height: (end_y - start_y) as u32,
            });
        }
    };
    for rectangle in rectangles {
        if rectangle.width == 0 || rectangle.height == 0 {
            return None;
        }
        let left = i32::from(rectangle.x) - 1;
        let top = i32::from(rectangle.y) - 1;
        let right = i32::from(rectangle.x) + i32::from(rectangle.width) + 1;
        let bottom = i32::from(rectangle.y) + i32::from(rectangle.height) + 1;
        let inner_left = i32::from(rectangle.x) + 1;
        let inner_top = i32::from(rectangle.y) + 1;
        let inner_right = i32::from(rectangle.x) + i32::from(rectangle.width) - 1;
        let inner_bottom = i32::from(rectangle.y) + i32::from(rectangle.height) - 1;
        if rectangle.width <= 2 || rectangle.height <= 2 {
            // The interior inset vanishes; the grown rectangle is solid.
            push_block(left, top, right, bottom);
        } else {
            push_block(left, top, right, inner_top);
            push_block(left, inner_bottom, right, bottom);
            push_block(left, inner_top, inner_left, inner_bottom);
            push_block(inner_right, inner_top, inner_right + 2, inner_bottom);
        }
    }
    Some(runs)
}

enum FillShape<'a> {
    /// `PolyRectangle` runs keep their unclipped coordinates until fill and
    /// damage computation (C-195).
    WideRectangles(&'a [WideRect]),
    Rectangles(&'a [Rect]),
    Arcs(&'a [Arc]),
    /// One closed path in drawable coordinates (C-159).
    Polygon(&'a [(i16, i16)]),
}

/// Rectangle and arc fills keep the C-13 pixmap set; polygons are window-only
/// (C-159).
enum PixmapShape<'a> {
    Rectangles(&'a [Rect]),
    Arcs(&'a [Arc]),
}

impl<'a> FillShape<'a> {
    fn into_pixmap(self) -> Option<PixmapShape<'a>> {
        match self {
            FillShape::Rectangles(rectangles) => Some(PixmapShape::Rectangles(rectangles)),
            FillShape::Arcs(arcs) => Some(PixmapShape::Arcs(arcs)),
            FillShape::WideRectangles(_) | FillShape::Polygon(_) => None,
        }
    }
}

/// One thin-line span with the join pixels it may write (C-198).
#[derive(Clone, Copy, Debug)]
struct LineStroke {
    start: (i32, i32),
    end: (i32, i32),
    include_start: bool,
    include_end: bool,
}

impl LineStroke {
    /// Damage and host extents of every pixel the stroke may write, already
    /// clipped to the drawable so a full protocol span stays representable.
    /// Endpoints are pixels: an axis-aligned stroke still covers one column or
    /// row and a diagonal covers both ends (C-198).
    fn bounds(&self, width: u16, height: u16) -> Option<Rect> {
        let left = i64::from(self.start.0.min(self.end.0)).max(0);
        let top = i64::from(self.start.1.min(self.end.1)).max(0);
        let right = (i64::from(self.start.0.max(self.end.0)) + 1).min(i64::from(width));
        let bottom = (i64::from(self.start.1.max(self.end.1)) + 1).min(i64::from(height));
        if right <= left || bottom <= top {
            return None;
        }
        Some(Rect {
            x: left as i16,
            y: top as i16,
            width: (right - left) as u16,
            height: (bottom - top) as u16,
        })
    }
}

/// `SetClipRectangles` ordering constraints (C-200). Each accepted value
/// states a stronger order than the one before it.
fn clip_ordering_valid(
    ordering: u8,
    rectangles: &[xserver_wire::generated::core::RECTANGLE],
) -> bool {
    rectangles.windows(2).all(|pair| {
        let (previous, rectangle) = (&pair[0], &pair[1]);
        let y_sorted = rectangle.y >= previous.y;
        match ordering {
            0 => true,
            1 => y_sorted,
            2 => y_sorted && (rectangle.y > previous.y || rectangle.x >= previous.x),
            3 => {
                if rectangle.y == previous.y {
                    // One band covers the same scanlines: equal height and
                    // increasing x, with gaps allowed (X.Org VerifyRectOrder).
                    rectangle.height == previous.height
                        && i64::from(rectangle.x)
                            >= i64::from(previous.x) + i64::from(previous.width)
                } else {
                    // A later band starts at or after the previous band's end,
                    // so rectangles never share a scanline vertically.
                    i64::from(rectangle.y) >= i64::from(previous.y) + i64::from(previous.height)
                }
            }
            _ => false,
        }
    })
}

/// One `PolyText8` item: a font shift or a byte string with its signed
/// advance adjustment.  Font shifts carry a big-endian font ID on the wire
/// regardless of the connection order.
enum TextItem<'a> {
    Font(&'static crate::font::CatalogFont),
    Text { chars: &'a [u8], delta: i32 },
}

enum TextItemError {
    Length,
    Font(u32),
}

fn parse_text_items<'a>(
    items: &'a [u8],
    fonts: &BTreeMap<u32, FontResource>,
) -> Result<Vec<TextItem<'a>>, TextItemError> {
    let mut parsed = Vec::new();
    let mut at = 0;
    // The request pads the item list to a 4-byte boundary; a tail shorter
    // than an item header is that padding, not an item (C-157).  Only a
    // declared item length that overruns the request is `BadLength`.
    while items.len() - at > 2 {
        let length = items[at] as usize;
        if length == 255 {
            let Some(id) = items.get(at + 1..at + 5) else {
                return Err(TextItemError::Length);
            };
            let font_id = u32::from_be_bytes([id[0], id[1], id[2], id[3]]);
            let Some(resource) = fonts.get(&font_id) else {
                return Err(TextItemError::Font(font_id));
            };
            parsed.push(TextItem::Font(resource.font));
            at += 5;
            continue;
        }
        let Some(body) = items.get(at..at + 2 + length) else {
            return Err(TextItemError::Length);
        };
        parsed.push(TextItem::Text {
            chars: &body[2..],
            delta: i32::from(body[1] as i8),
        });
        at += 2 + length;
    }
    Ok(parsed)
}

fn charinfo(bounds: crate::font::Bounds) -> CHARINFO {
    CHARINFO {
        left_side_bearing: bounds.left,
        right_side_bearing: bounds.right,
        character_width: bounds.width,
        ascent: bounds.ascent,
        descent: bounds.descent,
        attributes: bounds.attributes,
    }
}

fn saturating_i16(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

/// Words per cursor image row: one bit per column from the low bit of each
/// word (C-157, C-215).
fn cursor_row_stride(width: u16) -> usize {
    (usize::from(width) + 31) / 32
}

/// Cursor-space rows for one glyph: source ink shifted to the hot spot and
/// clipped to the cursor bitmap.
fn cursor_rows(
    glyph: &'static crate::font::CatalogGlyph,
    width: u16,
    height: u16,
    x_hot: i32,
    y_hot: i32,
) -> Vec<u32> {
    let stride = cursor_row_stride(width);
    let mut rows = vec![0u32; stride * height as usize];
    let ink_width = i32::from(glyph.right) - i32::from(glyph.left);
    for (row, bits) in glyph.rows.iter().enumerate() {
        let target_row = y_hot + row as i32;
        if target_row < 0 || target_row >= i32::from(height) {
            continue;
        }
        for column in 0..ink_width.max(0) {
            if bits & (1 << column) == 0 {
                continue;
            }
            let target_column = x_hot + column;
            if target_column < 0 || target_column >= i32::from(width) {
                continue;
            }
            let word = target_row as usize * stride + target_column as usize / 32;
            rows[word] |= 1 << (target_column as usize % 32);
        }
    }
    rows
}

/// Cursor-space rows for one depth-1 bitmap, copied at admission so later
/// pixmap writes or release leave the snapshot alone (C-215).
fn bitmap_cursor_rows(bitmap: &Bitmap) -> Vec<u32> {
    let stride = cursor_row_stride(bitmap.width);
    let mut rows = vec![0u32; stride * bitmap.height as usize];
    for y in 0..bitmap.height as usize {
        for x in 0..bitmap.width as usize {
            if bitmap.get(x as i32, y as i32) {
                rows[y * stride + x / 32] |= 1 << (x % 32);
            }
        }
    }
    rows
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

/// Close every descriptor of one list exactly once.
pub(crate) fn close_fds(fds: Vec<RawFd>) {
    for fd in fds {
        // SAFETY: each descriptor is owned by the list it came from.
        unsafe { close(fd) };
    }
}

#[repr(C)]
struct Iovec {
    base: *mut u8,
    len: usize,
}

#[repr(C)]
struct MsgHdr {
    name: *mut u8,
    namelen: u32,
    iov: *mut Iovec,
    iovlen: usize,
    control: *mut u8,
    controllen: usize,
    flags: i32,
}

const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;
const MSG_CTRUNC: i32 = 0x0008;
const POLLHUP: i16 = 0x0010;
const POLLERR: i16 = 0x0008;
const POLLRDHUP: i16 = 0x2000;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

extern "C" {
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn poll(fds: *mut PollFd, count: u64, timeout: i32) -> i32;
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn close(fd: i32) -> i32;
}

fn peer_disconnected(fd: i32) -> bool {
    let mut entry = PollFd {
        fd,
        events: POLLRDHUP,
        revents: 0,
    };
    // SAFETY: `entry` is a live C-layout record; timeout zero never blocks.
    let ready = unsafe { poll(&mut entry, 1, 0) };
    ready > 0 && (entry.revents & (POLLHUP | POLLERR | POLLRDHUP)) != 0
}

/// One nonblocking `recvmsg`: the bytes and the descriptors that arrived with
/// them.  `None` is `EAGAIN`.
fn recv_with_fds(fd: i32, buffer: &mut [u8]) -> std::io::Result<Option<(usize, Vec<RawFd>)>> {
    let mut control = [0u8; 256];
    let mut iov = Iovec {
        base: buffer.as_mut_ptr(),
        len: buffer.len(),
    };
    let mut message = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: control.as_mut_ptr(),
        controllen: control.len(),
        flags: 0,
    };
    // SAFETY: every pointer above is live for this call.
    let count = unsafe { recvmsg(fd, &mut message, MSG_CMSG_CLOEXEC) };
    if count < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() == ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(error);
    }
    let mut fds = Vec::new();
    let mut truncated = message.flags & MSG_CTRUNC != 0 || message.controllen > control.len();
    let control_len = message.controllen.min(control.len());
    let mut offset = 0usize;
    while offset + 16 <= control_len {
        // `cmsghdr` on Linux: `cmsg_len` (size_t), `cmsg_level`, `cmsg_type`.
        let len = usize::from_ne_bytes(control[offset..offset + 8].try_into().expect("cmsg len"));
        let level = i32::from_ne_bytes(control[offset + 8..offset + 12].try_into().expect("level"));
        let kind = i32::from_ne_bytes(control[offset + 12..offset + 16].try_into().expect("type"));
        if len < 16 || offset + len > control_len {
            truncated = true;
            break;
        }
        if level != SOL_SOCKET || kind != SCM_RIGHTS || (len - 16) % 4 != 0 {
            truncated = true;
            break;
        }
        let mut cursor = offset + 16;
        while cursor + 4 <= offset + len {
            fds.push(i32::from_ne_bytes(
                control[cursor..cursor + 4].try_into().expect("fd"),
            ));
            cursor += 4;
        }
        offset += (len + 7) & !7;
    }
    if offset < control_len && !truncated {
        truncated = true;
    }
    if truncated {
        close_fds(fds);
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "truncated or unsupported SCM_RIGHTS control message",
        ));
    }
    Ok(Some((count as usize, fds)))
}

/// Send `bytes` with `carried` descriptors attached to their first byte.
fn send_with_fds(fd: i32, bytes: &[u8], carried: &[RawFd]) -> std::io::Result<usize> {
    let cmsg_len: usize = 16 + 4 * carried.len();
    let mut control = vec![0u8; (cmsg_len + 7) & !7];
    control[0..8].copy_from_slice(&cmsg_len.to_ne_bytes());
    control[8..12].copy_from_slice(&SOL_SOCKET.to_ne_bytes());
    control[12..16].copy_from_slice(&SCM_RIGHTS.to_ne_bytes());
    for (index, carried) in carried.iter().enumerate() {
        let offset = 16 + index * 4;
        control[offset..offset + 4].copy_from_slice(&carried.to_ne_bytes());
    }
    let mut iov = Iovec {
        base: bytes.as_ptr() as *mut u8,
        len: bytes.len(),
    };
    let message = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: control.as_mut_ptr(),
        controllen: cmsg_len,
        flags: 0,
    };
    // SAFETY: every pointer above is live for this call.
    let count = unsafe { sendmsg(fd, &message, 0) };
    if count < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(count as usize)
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

/// The GC values this subset reads; each field is present only when the
/// request mask named it.
#[derive(Default)]
struct GcValues {
    function: Option<u32>,
    plane_mask: Option<u32>,
    foreground: Option<u32>,
    background: Option<u32>,
    line_width: Option<u32>,
    cap_style: Option<u32>,
    fill_style: Option<u32>,
    tile: Option<u32>,
    subwindow_mode: Option<u32>,
    graphics_exposures: Option<u32>,
    clip_x_origin: Option<i32>,
    clip_y_origin: Option<i32>,
}

/// Validate and apply one GC value list atomically (C-147): invalid booleans
/// and enums are `BadValue`, defined-but-unsupported values are
/// `BadImplementation`.
fn apply_gc_values(gc: &mut Gc, values: &GcValues, allow_tile: bool) -> Result<(), (u8, u32)> {
    let mut next = *gc;
    if let Some(value) = values.function {
        if value > 15 {
            return Err((ERROR_VALUE, value));
        }
        next.function = value as u8;
    }
    if let Some(value) = values.plane_mask {
        next.plane_mask = value;
    }
    if let Some(value) = values.foreground {
        next.foreground = value;
    }
    if let Some(value) = values.background {
        next.background = value & PIXEL_MASK;
    }
    if let Some(value) = values.fill_style {
        // 0=Solid and 1=Tiled are the admitted styles; the other defined
        // styles need stipple or tile resources (C-147). Thin lines reject
        // Tiled at their own entry (C-198/C-199).
        if value > 3 {
            return Err((ERROR_VALUE, value));
        }
        if value > 1 {
            return Err((ERROR_IMPLEMENTATION, value));
        }
        next.fill_style = value as u8;
    }
    if let Some(value) = values.tile {
        // Only `CreateGC` admits a tile, and only after resolving it (C-192).
        if !allow_tile {
            return Err((ERROR_IMPLEMENTATION, value));
        }
        next.has_tile = true;
    }
    if let Some(value) = values.line_width {
        // `LineWidth` is the low 16 bits of its slot; high bits are ignored.
        next.line_width = (value & 0xFFFF) as u16;
    }
    if let Some(value) = values.cap_style {
        // `CapStyle` is the low byte; an undefined low byte is `BadValue`.
        let cap = value & 0xFF;
        if cap > 3 {
            return Err((ERROR_VALUE, cap));
        }
        next.cap_style = cap as u8;
    }
    if let Some(value) = values.line_width {
        next.line_width = (value & 0xFFFF) as u16;
    }
    if let Some(value) = values.cap_style {
        next.cap_style = (value & 0xFF) as u8;
    }
    if let Some(value) = values.clip_x_origin {
        next.clip_origin.0 = signed_low_16(value);
    }
    if let Some(value) = values.clip_y_origin {
        next.clip_origin.1 = signed_low_16(value);
    }
    if let Some(value) = values.subwindow_mode {
        // The mode is the low byte of its slot; unused upper bits do not
        // matter and any defined mode other than C-214's two is `BadValue`
        // (C-147).
        let mode = value & 0xFF;
        if mode > 1 {
            return Err((ERROR_VALUE, mode));
        }
        next.subwindow_mode = mode as u8;
    }
    if let Some(value) = values.graphics_exposures {
        if value > 1 {
            return Err((ERROR_VALUE, value));
        }
        next.graphics_exposures = value == 1;
    }
    *gc = next;
    Ok(())
}

/// The low 16 bits of one four-byte GC slot as a signed `INT16` (C-147).
fn signed_low_16(value: i32) -> i16 {
    (value & 0xFFFF) as u16 as i16
}

/// One window an `IncludeInferiors` operation may write, with the pixels it
/// actually shows inside the named drawable (C-214).
struct VisibleOwner {
    window: u32,
    /// Drawable-local coordinates minus this window's interior-local ones.
    shift: (i32, i32),
    border: i32,
    outer_width: u32,
    outer_height: u32,
    /// This window's visible pixels in drawable-local coordinates.
    region: crate::region::Region,
}

/// The visible pixel of one border position: a committed C-214 write,
/// otherwise the window's `BorderPixel` attribute.
fn border_pixel_at(window: &Window, x: i32, y: i32) -> u32 {
    window
        .border_pixels
        .get(&(x, y))
        .copied()
        .unwrap_or(window.border_pixel & depth_mask(window.depth))
}

/// Border-inclusive index view of one window, so `IncludeInferiors` writes
/// address interior pixels and the visible border through one row-major grid
/// (C-214).
struct WindowGrid<'a> {
    window: &'a mut Window,
    width: u32,
    border: i32,
}

impl WindowGrid<'_> {
    fn coords(&self, index: usize) -> (i32, i32) {
        (
            (index % self.width as usize) as i32 - self.border,
            (index / self.width as usize) as i32 - self.border,
        )
    }

    fn interior_index(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && x < self.window.width as i32 && y < self.window.height as i32)
            .then(|| y as usize * self.window.width as usize + x as usize)
    }
}

impl PixelStore for WindowGrid<'_> {
    fn pixel(&self, index: usize) -> u32 {
        let (x, y) = self.coords(index);
        match self.interior_index(x, y) {
            Some(slot) => match crate::shape::window_shape_verdict(self.window, x, y) {
                crate::shape::ShapeVerdict::Outside => 0,
                crate::shape::ShapeVerdict::Border => border_pixel_at(self.window, x, y),
                crate::shape::ShapeVerdict::Interior => {
                    self.window.pixels.get(slot).copied().unwrap_or(0)
                }
            },
            None => border_pixel_at(self.window, x, y),
        }
    }

    fn set_pixel(&mut self, index: usize, value: u32) {
        let (x, y) = self.coords(index);
        let verdict = crate::shape::window_shape_verdict(self.window, x, y);
        match (self.interior_index(x, y), verdict) {
            (Some(slot), crate::shape::ShapeVerdict::Interior) => {
                if let Some(pixel) = self.window.pixels.get_mut(slot) {
                    *pixel = value;
                }
            }
            (Some(_), crate::shape::ShapeVerdict::Outside) => {}
            _ => {
                self.window.border_pixels.insert((x, y), value);
            }
        }
    }
}

/// Eligibility in one owner's border-inclusive coordinates: its own visible
/// pixels only, then the destination clip (C-147, C-214).
fn visible_covered<'a>(
    owner: &'a VisibleOwner,
    gc: &'a Gc,
    gc_clip: Option<&'a GcRegionClip>,
) -> impl Fn(i32, i32) -> bool + 'a {
    let shift = (owner.shift.0 + owner.border, owner.shift.1 + owner.border);
    move |x: i32, y: i32| {
        let (dx, dy) = (x - shift.0, y - shift.1);
        !owner.region.contains(dx, dy)
            || gc_clip
                .map(|clip| !clip.contains(gc, dx, dy))
                .unwrap_or(false)
    }
}

/// Pixels an arc fill actually paints, in the operand's own coordinates, so a
/// fully clipped arc reports no DAMAGE (C-46, C-79).
fn arc_paint_pixels(
    arcs: &[Arc],
    width: u32,
    height: u32,
    area: &crate::region::Region,
) -> Vec<(i32, i32)> {
    let mut painted = Vec::new();
    for arc in arcs {
        for rect in area.rects() {
            painted.extend(crate::draw::arc_pixels_at_within(
                i32::from(arc.x),
                i32::from(arc.y),
                arc.width,
                arc.height,
                arc.angle1,
                arc.angle2,
                width,
                height,
                (
                    rect.x,
                    rect.y,
                    rect.x.saturating_add(rect.width as i32),
                    rect.y.saturating_add(rect.height as i32),
                ),
            ));
        }
    }
    painted
}

/// Bounding region of one fill shape, which is also its damage extent
/// (C-79, C-214).
fn fill_shape_region(shape: &FillShape<'_>) -> crate::region::Region {
    match shape {
        FillShape::Rectangles(rectangles) => {
            crate::region::Region::from_rects(rectangles.iter().map(|rect| {
                crate::region::RegionRect::new(
                    rect.x as i32,
                    rect.y as i32,
                    u32::from(rect.width),
                    u32::from(rect.height),
                )
            }))
        }
        FillShape::Arcs(arcs) => crate::region::Region::from_rects(arcs.iter().map(|arc| {
            crate::region::RegionRect::new(
                arc.x as i32,
                arc.y as i32,
                u32::from(arc.width),
                u32::from(arc.height),
            )
        })),
        FillShape::WideRectangles(rectangles) => {
            crate::region::Region::from_rects(rectangles.iter().map(|rect| {
                crate::region::RegionRect::new(rect.x, rect.y, rect.width, rect.height)
            }))
        }
        FillShape::Polygon(points) => {
            crate::region::Region::from_rects(polygon_bounds(points).map(|rect| {
                crate::region::RegionRect::new(
                    rect.x as i32,
                    rect.y as i32,
                    u32::from(rect.width),
                    u32::from(rect.height),
                )
            }))
        }
    }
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

pub(crate) fn map_notify(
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
pub(crate) fn unmap_notify(order: ByteOrder, sequence: u16, event: u32, window: u32) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 18;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes
}

pub(crate) fn configure_notify(
    order: ByteOrder,
    sequence: u16,
    event: u32,
    window: u32,
    geometry: (i16, i16, u16, u16, u16),
    above: u32,
) -> [u8; 32] {
    let (x, y, width, height, border_width) = geometry;
    let mut bytes = [0u8; 32];
    bytes[0] = 22;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes[12..16].copy_from_slice(&order.put_u32(above));
    bytes[16..18].copy_from_slice(&order.put_u16(x as u16));
    bytes[18..20].copy_from_slice(&order.put_u16(y as u16));
    bytes[20..22].copy_from_slice(&order.put_u16(width));
    bytes[22..24].copy_from_slice(&order.put_u16(height));
    bytes[24..26].copy_from_slice(&order.put_u16(border_width));
    bytes[26] = 0;
    bytes
}

pub(crate) fn destroy_notify(order: ByteOrder, sequence: u16, event: u32, window: u32) -> [u8; 32] {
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

/// `SelectionClear` (29) to the connection that was replaced as owner.
fn selection_clear(
    order: ByteOrder,
    sequence: u16,
    time: u32,
    owner: u32,
    selection: u32,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 29;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(time));
    bytes[8..12].copy_from_slice(&order.put_u32(owner));
    bytes[12..16].copy_from_slice(&order.put_u32(selection));
    bytes
}

/// The sender's `window` field of an admitted withdrawal notice, kept as
/// opaque data: no lookup, map-state check or lifetime requirement (C-144).
struct WithdrawalNotice {
    event: u32,
    window: u32,
}

/// Match the ADR-015 withdrawal form in sender byte order: a synthetic
/// `UnmapNotify` (18) aimed at the screen root with `propagate=False`, the
/// exact `SubstructureNotify | SubstructureRedirect` mask, payload `event`
/// equal to that root and `from_configure=False`.  Anything else keeps the
/// generic event-layout answer.
fn withdrawal_notice(
    root: u32,
    order: ByteOrder,
    destination: u32,
    propagate: bool,
    event_mask: u32,
    payload: &[u8],
) -> Option<WithdrawalNotice> {
    if payload[0] & 0x7F != 18
        || destination != root
        || propagate
        || event_mask != SUBSTRUCTURE_NOTIFY | SUBSTRUCTURE_REDIRECT
        || payload[12] != 0
    {
        return None;
    }
    let event = order.u32([payload[4], payload[5], payload[6], payload[7]]);
    if event != root {
        return None;
    }
    Some(WithdrawalNotice {
        event,
        window: order.u32([payload[8], payload[9], payload[10], payload[11]]),
    })
}

/// 32-byte synthetic `UnmapNotify` for one recipient: byte 0 is `0x92`, bytes
/// 2–3 carry the recipient's sequence, and `from_configure` stays zero.  Every
/// unused byte is zero; the sender's sequence is not forwarded (C-144).
fn withdrawal_notice_event(
    recipient: ByteOrder,
    sequence: u16,
    notice: &WithdrawalNotice,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 18 | 0x80;
    bytes[2..4].copy_from_slice(&recipient.put_u16(sequence));
    bytes[4..8].copy_from_slice(&recipient.put_u32(notice.event));
    bytes[8..12].copy_from_slice(&recipient.put_u32(notice.window));
    bytes
}

/// `ClientMessage` (33) re-encoded for the recipient with the synthetic bit
/// and recipient sequence; format-8 payloads stay byte-identical (C-144).
fn client_message_event(
    recipient: ByteOrder,
    sender: ByteOrder,
    sequence: u16,
    payload: &[u8],
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 33 | 0x80;
    bytes[1] = payload[1];
    bytes[2..4].copy_from_slice(&recipient.put_u16(sequence));
    let window = sender.u32([payload[4], payload[5], payload[6], payload[7]]);
    let message_type = sender.u32([payload[8], payload[9], payload[10], payload[11]]);
    bytes[4..8].copy_from_slice(&recipient.put_u32(window));
    bytes[8..12].copy_from_slice(&recipient.put_u32(message_type));
    match payload[1] {
        16 => {
            for index in 0..10 {
                let offset = 12 + index * 2;
                let value = sender.u16([payload[offset], payload[offset + 1]]);
                bytes[offset..offset + 2].copy_from_slice(&recipient.put_u16(value));
            }
        }
        32 => {
            for index in 0..5 {
                let offset = 12 + index * 4;
                let value = sender.u32([
                    payload[offset],
                    payload[offset + 1],
                    payload[offset + 2],
                    payload[offset + 3],
                ]);
                bytes[offset..offset + 4].copy_from_slice(&recipient.put_u32(value));
            }
        }
        _ => bytes[12..32].copy_from_slice(&payload[12..32]),
    }
    bytes
}

/// Ordinary MIT-SHM `Completion` re-encoded for the recipient with the
/// synthetic bit and recipient sequence.  Every field keeps its value; the
/// event is not executed and no SHM state is read (C-144).
fn synthetic_completion_event(
    recipient: ByteOrder,
    sender: ByteOrder,
    sequence: u16,
    payload: &[u8],
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = payload[0] | 0x80;
    bytes[1] = payload[1];
    bytes[2..4].copy_from_slice(&recipient.put_u16(sequence));
    let minor = sender.u16([payload[8], payload[9]]);
    bytes[8..10].copy_from_slice(&recipient.put_u16(minor));
    // `majorEvent` is a single byte followed by one pad byte; neither is a
    // CARD16 and both stay byte-identical across byte orders.
    bytes[10..12].copy_from_slice(&payload[10..12]);
    for offset in [4_usize, 12, 16, 20, 24, 28] {
        let value = sender.u32([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ]);
        bytes[offset..offset + 4].copy_from_slice(&recipient.put_u32(value));
    }
    bytes
}

/// `ColormapNotify` (32) with `NewValue` and the uninstalled state (C-153).
fn colormap_notify(order: ByteOrder, sequence: u16, window: u32, colormap: u32) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 32;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(window));
    bytes[8..12].copy_from_slice(&order.put_u32(colormap));
    bytes[12] = 1;
    bytes[13] = 0;
    bytes
}

/// `GraphicsExposure` (13): one destination-local hole rectangle with the
/// number of events that follow it (C-148).
#[allow(clippy::too_many_arguments)]
fn graphics_exposure_event(
    order: ByteOrder,
    sequence: u16,
    drawable: u32,
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    count: u16,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 13;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(drawable));
    bytes[8..10].copy_from_slice(&order.put_u16(x as u16));
    bytes[10..12].copy_from_slice(&order.put_u16(y as u16));
    bytes[12..14].copy_from_slice(&order.put_u16(width));
    bytes[14..16].copy_from_slice(&order.put_u16(height));
    bytes[16..18].copy_from_slice(&order.put_u16(0));
    bytes[18..20].copy_from_slice(&order.put_u16(count));
    bytes[20] = 62;
    bytes
}

/// `NoExposure` (14) for a copy with no holes (C-148).
fn no_exposure_event(order: ByteOrder, sequence: u16, drawable: u32) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 14;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(drawable));
    bytes[8..10].copy_from_slice(&order.put_u16(0));
    bytes[10] = 62;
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

/// Widen a draw-request rectangle into surface damage.  The request rectangle
/// is already clipped to the drawable, so only the protocol's narrower field
/// width is relaxed here.
fn damage_rect(rect: &Rect) -> Damage {
    Damage {
        x: i32::from(rect.x),
        y: i32::from(rect.y),
        width: u32::from(rect.width),
        height: u32::from(rect.height),
    }
}

/// Widen a `PolyRectangle` rectangle into surface damage.  This path keeps the
/// request's own 32-bit origin (C-195), so nothing is narrowed here.
fn damage_wide_rect(rect: &WideRect) -> Damage {
    Damage {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm::V2Event;
    use xserver_wire::generated::core::RECTANGLE;

    // ------------------------------------------------ lifecycle request entry

    fn v2_entry_server(max_pending_events: usize, max_windows: usize) -> Server {
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = max_pending_events;
        config.max_windows = max_windows;
        // The window-tree handlers belong to `core_modern`; the default
        // core-only surface answers BadRequest before them.
        config.profiles = crate::profile::PROFILE_CORE_MODERN;
        Server::new(config).expect("v2 instance")
    }

    /// Drain the stream, settling every frame so the lease budget stays clean.
    fn drain_and_settle(server: &mut Server) -> Vec<V2Event> {
        let mut out = Vec::new();
        while let Some(queued) = server.pop_v2_event() {
            if let V2Event::Frame(frame) = &queued.event {
                let _ = server.finish_lease_v2(frame.token, -1);
            }
            out.push(queued.event);
        }
        out
    }

    /// Adopt one application connection and make it usable without a setup
    /// handshake: the request entry only needs its order and XID base.
    fn active_client(server: &mut Server) -> (ClientId, u32, UnixStream) {
        active_client_with(server, ByteOrder::Little)
    }

    fn active_client_with(server: &mut Server, order: ByteOrder) -> (ClientId, u32, UnixStream) {
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        let id = server
            .try_adopt_role(server_end, ClientRole::Application)
            .expect("adopt");
        let client = server.clients.get_mut(&id).expect("client");
        client.state = ClientState::Active;
        client.order = Some(order);
        (id, client.base, client_end)
    }

    fn create_window_frame(order: ByteOrder, xid: u32, parent: u32) -> Vec<u8> {
        let mut frame = vec![0u8; 32];
        frame[0] = 1;
        frame[1] = 24;
        frame[2..4].copy_from_slice(&order.put_u16(8));
        frame[4..8].copy_from_slice(&order.put_u32(xid));
        frame[8..12].copy_from_slice(&order.put_u32(parent));
        frame[16..18].copy_from_slice(&order.put_u16(8));
        frame[18..20].copy_from_slice(&order.put_u16(8));
        frame[22..24].copy_from_slice(&order.put_u16(1));
        frame
    }

    fn window_frame(order: ByteOrder, opcode: u8, window: u32) -> Vec<u8> {
        let mut frame = vec![0u8; 8];
        frame[0] = opcode;
        frame[2..4].copy_from_slice(&order.put_u16(2));
        frame[4..8].copy_from_slice(&order.put_u32(window));
        frame
    }

    /// `ConfigureWindow`: window at 4, value mask at 8, values from 12.
    fn configure_size_frame(order: ByteOrder, window: u32, size: u16) -> Vec<u8> {
        let mut frame = vec![0u8; 20];
        frame[0] = 12;
        frame[2..4].copy_from_slice(&order.put_u16(5));
        frame[4..8].copy_from_slice(&order.put_u32(window));
        frame[8..10].copy_from_slice(&order.put_u16((1 << 2) | (1 << 3)));
        frame[12..16].copy_from_slice(&order.put_u32(u32::from(size)));
        frame[16..20].copy_from_slice(&order.put_u32(u32::from(size)));
        frame
    }

    /// `ReparentWindow`: window at 4, new parent at 8, offsets at 12/14.
    fn reparent_frame(order: ByteOrder, window: u32, parent: u32) -> Vec<u8> {
        let mut frame = vec![0u8; 16];
        frame[0] = 7;
        frame[2..4].copy_from_slice(&order.put_u16(4));
        frame[4..8].copy_from_slice(&order.put_u32(window));
        frame[8..12].copy_from_slice(&order.put_u32(parent));
        frame
    }

    fn configure_stack_frame(order: ByteOrder, window: u32) -> Vec<u8> {
        let mut frame = vec![0u8; 16];
        frame[0] = 12;
        frame[2..4].copy_from_slice(&order.put_u16(4));
        frame[4..8].copy_from_slice(&order.put_u32(window));
        frame[8..10].copy_from_slice(&order.put_u16(1 << 6));
        frame[12..16].copy_from_slice(&order.put_u32(0));
        frame
    }

    fn drain_queue(server: &mut Server) -> Vec<V2Event> {
        let mut out = Vec::new();
        while let Some(queued) = server.pop_v2_event() {
            out.push(queued.event);
        }
        out
    }

    /// Issue a real `QueryTree` on the client and parse the reply's children in
    /// bottom-to-top stacking order.
    fn query_tree_children(server: &mut Server, id: ClientId) -> Vec<u32> {
        let order = ByteOrder::Little;
        let mut frame = vec![0u8; 8];
        frame[0] = 15;
        frame[2..4].copy_from_slice(&order.put_u16(2));
        frame[4..8].copy_from_slice(&order.put_u32(server.root));
        let baseline = server.clients.get(&id).expect("client").output.len();
        server.handle_request(id, &frame);
        let output = &server.clients.get(&id).expect("client").output;
        let reply =
            xserver_wire::generated::core::decode_query_tree_reply(order, &output[baseline..])
                .expect("QueryTree reply");
        reply.children
    }

    /// Six mapped top levels whose stacking order differs from their XID order.
    fn six_stacked(server: &mut Server, id: ClientId, base: u32) -> Vec<u32> {
        six_stacked_with(server, id, base, ByteOrder::Little)
    }

    fn six_stacked_with(
        server: &mut Server,
        id: ClientId,
        base: u32,
        order: ByteOrder,
    ) -> Vec<u32> {
        let root = server.root;
        let mut created = Vec::new();
        for index in 1..=6u32 {
            let xid = base | index;
            created.push(xid);
            server.handle_request(id, &create_window_frame(order, xid, root));
            server.handle_request(id, &window_frame(order, 8, xid));
            drain_queue(server);
        }
        let stacked = vec![
            created[1], created[3], created[5], created[0], created[2], created[4],
        ];
        for xid in &stacked {
            server.handle_request(id, &configure_stack_frame(order, *xid));
            drain_queue(server);
        }
        stacked
    }

    /// A disconnect reaches the real cleanup entry: a full queue holds the
    /// whole batch back (the connection keeps its resources), and once the host
    /// drains the head the cleanup commits as `Q=1` plus `S=5` in the
    /// pre-commit root order.
    #[test]
    fn lifecycle_entry__disconnect_holds_back_then_commits_in_pre_commit_order() {
        let mut server = v2_entry_server(1, 8);
        let (id, base, peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        let root = server.root;

        // One geometry UPSERT stays unread at the head of the queue.
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1);
        assert_eq!(server.backlog_events(), 0);

        // The disconnect cannot commit while the slot is taken: the client and
        // its windows stay, and no notification is generated.
        peer.shutdown(std::net::Shutdown::Both).expect("disconnect");
        drop(peer);
        server.drop_client(id);
        assert_eq!(server.dequeueable_events(), 1, "the head keeps its slot");
        assert_eq!(
            server.backlog_events(),
            0,
            "nothing commits under back-pressure"
        );
        assert!(
            server.clients.get(&id).is_some(),
            "the client is still held"
        );
        assert_eq!(
            server
                .windows
                .get(&root)
                .map(|window| window.children.len()),
            Some(6),
            "the cleanup batch must not apply partially"
        );

        drain_queue(&mut server);
        server.finish_deferred_cleanup(id);
        assert_eq!(
            server.dequeueable_events(),
            1,
            "one notification takes the slot"
        );
        assert_eq!(server.backlog_events(), 5, "the batch remainder waits");
        assert_eq!(
            server
                .windows
                .get(&root)
                .map(|window| window.children.len()),
            Some(0),
            "the committed cleanup removed every child"
        );
        assert!(
            server.clients.get(&id).is_none(),
            "the cleanup closed the client"
        );
        // One notification per read, each dequeue backfilling exactly one
        // remainder slot, in the pre-commit stacking order.
        let mut destroyed = Vec::new();
        for step in 0..stacked.len() {
            let event = server.pop_v2_event().expect("a batch notification");
            let more = step + 1 < stacked.len();
            // Each dequeue backfills one remainder slot, so the queue stays at
            // one and the remainder shrinks by one.
            assert_eq!(
                server.dequeueable_events(),
                usize::from(more),
                "step {step} Q"
            );
            assert_eq!(
                server.backlog_events(),
                if more { stacked.len() - 2 - step } else { 0 },
                "step {step} S"
            );
            match event.event {
                V2Event::SurfaceDestroy { xid, .. } => destroyed.push(xid),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(destroyed, stacked, "pre-commit root stacking order");
        assert_eq!(server.backlog_events(), 0);
        assert!(server.pop_v2_event().is_none(), "the batch drained");
    }

    /// Validation runs before the budget: with the queue full, an unknown XID
    /// is answered with its error at once, a valid request behind it is parked,
    /// and draining the head then commits that request.
    #[test]
    fn lifecycle_entry__rejected_request_is_answered_before_the_budget() {
        use std::io::Write;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        // One UPSERT takes the only slot.
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1);
        assert_eq!(server.backlog_events(), 0);

        // An unknown XID, then a valid resize, arrive in one write.
        let mut wire = window_frame(order, 4, base | 0x3f);
        wire.extend_from_slice(&configure_size_frame(order, stacked[1], 20));
        peer.write_all(&wire).expect("write requests");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        // The invalid request was answered immediately, not parked.
        let output = server.clients.get(&id).expect("client").output.clone();
        assert_eq!(output.first().copied(), Some(0), "an error packet");
        assert!(
            output[1] != 0,
            "the XID error is returned immediately, got {}",
            output[1]
        );
        assert_eq!(
            u32::from_le_bytes([output[4], output[5], output[6], output[7]]),
            base | 0x3f,
            "the error names the unknown window"
        );
        // It changed neither the queue nor the batch remainder.
        assert_eq!(server.dequeueable_events(), 1);
        assert_eq!(server.backlog_events(), 0);
        // The valid request behind it waits for the slot.
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the valid request must be parked"
        );
        assert_eq!(
            server.windows.get(&stacked[1]).map(|window| window.width),
            Some(8),
            "the parked request changed nothing"
        );

        // Draining the head releases the connection; the request then commits.
        drain_queue(&mut server);
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the freed slot releases the parked connection"
        );
        assert!(server.process_one(id), "the parked request commits");
        assert_eq!(server.dequeueable_events(), 1);
        assert_eq!(server.backlog_events(), 0);
        let delivered = drain_queue(&mut server);
        assert!(
            matches!(delivered.first(), Some(V2Event::SurfaceUpsert { xid, .. }) if *xid == stacked[1]),
            "the committed resize announced its surface: {delivered:?}"
        );
    }

    /// A legal `CreateWindow` whose transaction emits no lifecycle
    /// notification commits at once even at a full queue: it is not parked,
    /// returns no error and leaves `Q`/`S` untouched.  A lifecycle request
    /// behind it in the same write still waits for the slot.
    #[test]
    fn lifecycle_entry__notification_free_create_commits_under_full_queue() {
        use std::io::Write;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        let before = (server.dequeueable_events(), server.backlog_events());
        assert_eq!(before, (1, 0), "the queue is full");
        let baseline = server.clients.get(&id).expect("client").output.len();
        let fresh = base | 0x40;
        // CreateWindow, then a legal lifecycle request in one write.
        let mut wire = create_window_frame(order, fresh, server.root);
        wire.extend_from_slice(&configure_size_frame(order, stacked[1], 20));
        peer.write_all(&wire).expect("write requests");
        assert!(server.read_chunk(id), "read the stream");
        assert!(server.process_one(id), "the create commits at once");
        assert!(
            server.windows.contains_key(&fresh),
            "the notification-free CreateWindow committed"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            before,
            "the create changes neither the queue nor the remainder"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "the create produced no error packet"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "a notification-free request is never parked"
        );
        // The lifecycle request behind it is held back as usual.
        assert!(!server.process_one(id), "the resize behind it waits");
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the lifecycle request keeps its input order"
        );
        assert_eq!(
            server.windows.get(&stacked[1]).map(|window| window.width),
            Some(8),
            "the parked resize changed nothing"
        );
        drain_queue(&mut server);
        assert!(server.process_one(id), "the parked resize commits");
        assert_eq!(
            server.windows.get(&stacked[1]).map(|window| window.width),
            Some(20),
            "the committed resize applied"
        );
    }

    /// Adopt the unique XWM role connection (no Setup handshake needed for
    /// the entry tests): host decisions commit as the window manager's.
    fn xwm_client(server: &mut Server) -> (ClientId, UnixStream) {
        let (server_end, client_end) = UnixStream::pair().expect("socketpair");
        let id = server
            .try_adopt_role(server_end, ClientRole::Xwm)
            .expect("adopt the XWM role");
        let client = server.clients.get_mut(&id).expect("client");
        client.state = ClientState::Active;
        client.order = Some(ByteOrder::Little);
        (id, client_end)
    }

    /// Map a managed root child through the host decision: the deferred
    /// `WINDOW_REQUEST` is read, accepted and drained before the next window.
    fn map_managed_via_decision(server: &mut Server, id: ClientId, xid: u32) {
        let order = ByteOrder::Little;
        server.handle_request(id, &create_window_frame(order, xid, server.root));
        drain_and_settle(server);
        server.handle_request(id, &window_frame(order, 8, xid));
        assert_eq!(
            server.dequeueable_events(),
            1,
            "a managed map raises its policy event"
        );
        let queued = server.pop_v2_event().expect("WINDOW_REQUEST");
        let request = match queued.event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        let result = crate::wm::ResolveWindow {
            decision: 1,
            state_mask: 0,
            instance_generation: request.instance_generation,
            request_id: request.request_id,
            window_generation: request.window_generation,
            xid: request.xid,
            x: 0,
            y: 0,
            width: request.width,
            height: request.height,
            state: 0,
            focus: 0,
        };
        assert_eq!(
            server.resolve_window_v2(&result),
            crate::wm::V2_OK,
            "the host decision commits the map"
        );
        drain_and_settle(server);
    }

    /// A managed unmapped root child's geometry ConfigureWindow becomes a
    /// host policy event; at a full queue it waits for room instead of
    /// answering `BadAlloc`, while a visible root child with no geometry or
    /// stacking change commits at once without pausing its connection.
    #[test]
    fn lifecycle_entry__configure_admission_matches_policy_and_effect() {
        use std::io::Write;
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = 1;
        config.max_windows = 8;
        config.profiles =
            crate::profile::PROFILE_CORE_MODERN | crate::profile::PROFILE_XWM_ICCCM_EWMH;
        let mut server = Server::new(config).expect("v2 instance");
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        // A mapped, exported window fills the only slot.
        let visible = base | 2;
        server.handle_request(id, &create_window_frame(order, visible, root));
        drain_queue(&mut server);
        server.handle_request(id, &window_frame(order, 8, visible));
        drain_queue(&mut server);
        // An unmapped managed root child owns no Surface yet.
        let managed = base | 3;
        server.handle_request(id, &create_window_frame(order, managed, root));
        drain_queue(&mut server);
        server.handle_request(id, &configure_size_frame(order, visible, 16));
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the queue is full"
        );
        let baseline = server.clients.get(&id).expect("client").output.len();
        // The geometry request for the managed window waits for room.
        peer.write_all(&configure_size_frame(order, managed, 24))
            .expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "a policy ConfigureWindow waits for queue room"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the policy request keeps its input order"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "no BadAlloc while the request is held back"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the held request changed neither the queue nor the remainder"
        );
        assert_eq!(
            server.windows.get(&managed).map(|window| window.width),
            Some(8),
            "the held geometry did not apply"
        );
        // After the drain the request raises its policy event, not an error.
        drain_queue(&mut server);
        assert!(server.process_one(id), "the policy request proceeds");
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "an admitted policy request answers no error"
        );
        assert_eq!(
            server.windows.get(&managed).map(|window| window.width),
            Some(8),
            "the policy geometry is still pending the host decision"
        );
        let events = drain_queue(&mut server);
        assert!(
            matches!(events.first(), Some(V2Event::WindowRequest(_))),
            "the policy request is queued as a WINDOW_REQUEST: {events:?}"
        );

        // On a second instance a no-change ConfigureWindow does not notify.
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1, "the queue is full");
        let baseline = server.clients.get(&id).expect("client").output.len();
        // Width/height equal the committed geometry: no notification follows.
        peer.write_all(&configure_size_frame(order, stacked[1], 8))
            .expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            server.process_one(id),
            "a no-change ConfigureWindow commits at once"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "a no-change ConfigureWindow is never parked"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "a no-change ConfigureWindow answers no error"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "a no-change ConfigureWindow changes neither the queue nor the remainder"
        );
        // A stack-mode that cannot move the top window is likewise no-op.
        let top = stacked[5];
        let before = server.windows.get(&server.root).map(|w| w.children.clone());
        peer.write_all(&configure_stack_frame(order, top))
            .expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            server.process_one(id),
            "a stack-mode with no movement commits at once"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "a no-movement restack is never parked"
        );
        assert_eq!(
            server.windows.get(&server.root).map(|w| w.children.clone()),
            before,
            "a no-movement restack changes nothing"
        );
    }

    /// A managed window's geometry ConfigureWindow becomes a host policy
    /// event that needs a genuinely empty queue slot: the window's own queued
    /// frame stays valid and is not admission room, the held request answers no
    /// error and keeps its input order, and draining that frame releases the
    /// unique WINDOW_REQUEST.
    #[test]
    fn lifecycle_entry__policy_configure_waits_for_a_real_empty_slot() {
        use std::io::Write;
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = 1;
        config.max_windows = 8;
        config.profiles =
            crate::profile::PROFILE_CORE_MODERN | crate::profile::PROFILE_XWM_ICCCM_EWMH;
        let mut server = Server::new(config).expect("v2 instance");
        let (_xwm_id, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let window = base | 2;
        map_managed_via_decision(&mut server, id, window);

        // A host-accepted resize announces the window; with one slot the UPSERT
        // is read and the window's frame backfills into the queue.
        server.handle_request(id, &configure_size_frame(order, window, 16));
        let request = match server.pop_v2_event().expect("policy request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        let result = crate::wm::ResolveWindow {
            decision: 1,
            state_mask: 0,
            instance_generation: request.instance_generation,
            request_id: request.request_id,
            window_generation: request.window_generation,
            xid: request.xid,
            x: 0,
            y: 0,
            width: 16,
            height: 16,
            state: 0,
            focus: 0,
        };
        assert_eq!(
            server.resolve_window_v2(&result),
            crate::wm::V2_OK,
            "the host decision commits the resize"
        );
        assert!(
            matches!(
                server.pop_v2_event().expect("the resize UPSERT").event,
                V2Event::SurfaceUpsert { .. }
            ),
            "the resize announced its Surface"
        );
        let queued = server.peek_v2_event().expect("the window's queued frame");
        let (frame_sequence, frame_token) = match &queued.event {
            V2Event::Frame(frame) => (queued.sequence, frame.token),
            other => panic!("expected the window's queued FRAME, got {other:?}"),
        };
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the window's frame fills the only slot"
        );

        // The next geometry ConfigureWindow is a policy request: it must wait
        // for a real empty slot, not count its own still-valid frame.
        let baseline = server.clients.get(&id).expect("client").output.len();
        peer.write_all(&configure_size_frame(order, window, 24))
            .expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "a policy ConfigureWindow waits behind a real slot"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the policy request keeps its input order"
        );
        assert!(
            server.client_complete_frame(id),
            "the held policy request stays buffered"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "the held policy request answers no BadAlloc"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the held policy request changes nothing"
        );
        assert_eq!(
            server.windows.get(&window).map(|window| window.width),
            Some(16),
            "the held geometry did not apply"
        );
        let still = server.peek_v2_event().expect("the queued frame survives");
        assert_eq!(
            still.sequence, frame_sequence,
            "the original frame is the same queued event"
        );
        assert!(
            matches!(still.event, V2Event::Frame(frame) if frame.token == frame_token),
            "the original frame survived the held policy request"
        );

        // Draining the original frame releases the request: the frame is
        // delivered first, and only then the unique policy event is queued.
        let popped = server.pop_v2_event().expect("the original frame");
        assert!(
            matches!(popped.event, V2Event::Frame(frame) if frame.token == frame_token),
            "the original frame was delivered intact"
        );
        assert_eq!(
            server.finish_lease_v2(frame_token, -1),
            crate::wm::V2_OK,
            "the original frame settles"
        );
        assert!(server.process_one(id), "the policy request proceeds");
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "the admitted policy request answers no error"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "exactly one policy event takes the freed slot"
        );
        let policy = server.peek_v2_event().expect("the WINDOW_REQUEST");
        assert!(
            matches!(&policy.event, V2Event::WindowRequest(request) if request.xid == window
                && request.width == 24
                && request.height == 24),
            "the unique event is the policy ConfigureWindow: {:?}",
            policy.event
        );
        assert!(
            server.pop_v2_event().is_some() && server.peek_v2_event().is_none(),
            "no second policy event was queued"
        );
    }

    /// `MapSubwindows(root)` maps only unmapped children.  A mapped managed
    /// child's queued frame is not room for the policy WINDOW_REQUEST of an
    /// unmapped managed child: at a full queue the request waits, keeps its
    /// input and the original frame, and after that frame drains raises only
    /// the new child's policy event.
    #[test]
    fn lifecycle_entry__map_subwindows_waits_for_policy_room_without_counting_mapped_frames() {
        use std::io::Write;
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = 1;
        config.max_windows = 8;
        config.profiles =
            crate::profile::PROFILE_CORE_MODERN | crate::profile::PROFILE_XWM_ICCCM_EWMH;
        let mut server = Server::new(config).expect("v2 instance");
        let (_xwm_id, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let mapped = base | 2;
        map_managed_via_decision(&mut server, id, mapped);
        // A second managed root child stays unmapped for the batch.
        let pending = base | 3;
        server.handle_request(id, &create_window_frame(order, pending, root));
        drain_queue(&mut server);

        // A host-accepted resize announces the mapped child; with one slot the
        // UPSERT is read and the mapped child's frame backfills into the queue.
        server.handle_request(id, &configure_size_frame(order, mapped, 16));
        let request = match server.pop_v2_event().expect("policy request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        let result = crate::wm::ResolveWindow {
            decision: 1,
            state_mask: 0,
            instance_generation: request.instance_generation,
            request_id: request.request_id,
            window_generation: request.window_generation,
            xid: request.xid,
            x: 0,
            y: 0,
            width: 16,
            height: 16,
            state: 0,
            focus: 0,
        };
        assert_eq!(
            server.resolve_window_v2(&result),
            crate::wm::V2_OK,
            "the host decision commits the resize"
        );
        assert!(
            matches!(
                server.pop_v2_event().expect("the resize UPSERT").event,
                V2Event::SurfaceUpsert { .. }
            ),
            "the resize announced its Surface"
        );
        let queued = server.peek_v2_event().expect("the mapped child's frame");
        let (frame_sequence, frame_token) = match &queued.event {
            V2Event::Frame(frame) => (queued.sequence, frame.token),
            other => panic!("expected the mapped child's queued FRAME, got {other:?}"),
        };
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the mapped child's frame fills the only slot"
        );

        // MapSubwindows(root) must wait for a real empty slot for the unmapped
        // managed child; the mapped child's frame is not room.
        let baseline = server.clients.get(&id).expect("client").output.len();
        peer.write_all(&window_frame(order, 9, root))
            .expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "MapSubwindows with an unmapped managed child waits for a real slot"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the held MapSubwindows keeps its input order"
        );
        assert!(
            server.client_complete_frame(id),
            "the held MapSubwindows stays buffered"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "the held MapSubwindows answers no BadAlloc"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the held MapSubwindows changes nothing"
        );
        assert_eq!(
            server.windows.get(&mapped).map(|window| window.mapped),
            Some(true),
            "the mapped child is still mapped"
        );
        assert_eq!(
            server.windows.get(&pending).map(|window| window.mapped),
            Some(false),
            "the deferred child is still unmapped"
        );
        let still = server.peek_v2_event().expect("the original frame survives");
        assert_eq!(
            still.sequence, frame_sequence,
            "the mapped child's frame is the same queued event"
        );
        assert!(
            matches!(still.event, V2Event::Frame(frame) if frame.token == frame_token),
            "the mapped child's frame survived the held MapSubwindows"
        );

        // Draining the original frame releases the batch: the original frame
        // is delivered intact and only then the unmapped child's unique policy
        // event is queued, with no re-notification of the mapped child.
        let popped = server.pop_v2_event().expect("the original frame");
        assert!(
            matches!(popped.event, V2Event::Frame(frame) if frame.token == frame_token),
            "the original frame was delivered intact"
        );
        assert_eq!(
            server.finish_lease_v2(frame_token, -1),
            crate::wm::V2_OK,
            "the original frame settles"
        );
        assert!(server.process_one(id), "the held MapSubwindows proceeds");
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "the admitted MapSubwindows answers no error"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "only the new child's policy event is queued"
        );
        let policy = server.peek_v2_event().expect("the WINDOW_REQUEST");
        assert!(
            matches!(&policy.event, V2Event::WindowRequest(request) if request.xid == pending),
            "the unique event is the unmapped child's policy request: {:?}",
            policy.event
        );
        assert_eq!(
            server.windows.get(&mapped).map(|window| window.mapped),
            Some(true),
            "the mapped child stayed mapped"
        );
        assert_eq!(
            server.windows.get(&pending).map(|window| window.mapped),
            Some(false),
            "the policy request leaves the child unmapped until the host decides"
        );
        assert!(
            server.pop_v2_event().is_some() && server.peek_v2_event().is_none(),
            "the mapped child was not re-notified and no second policy event exists"
        );
    }

    /// CirculateWindow only notifies when an exported root surface's stacking
    /// index really moves: a single mapped child is no-op, while a real
    /// reorder still waits for the slot.
    #[test]
    fn lifecycle_entry__circulate_admission_matches_actual_stacking() {
        use std::io::Write;
        // One mapped child: raising or lowering it changes no stacking index.
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let only = base | 2;
        server.handle_request(id, &create_window_frame(order, only, root));
        drain_queue(&mut server);
        server.handle_request(id, &window_frame(order, 8, only));
        drain_queue(&mut server);
        server.handle_request(id, &configure_size_frame(order, only, 16));
        assert_eq!(server.dequeueable_events(), 1, "the queue is full");
        let before = server.windows.get(&root).map(|w| w.children.clone());
        let baseline = server.clients.get(&id).expect("client").output.len();
        let mut raise = window_frame(order, 13, root);
        raise[1] = 0;
        peer.write_all(&raise).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            server.process_one(id),
            "a no-change circulate commits at once"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "a no-change circulate is never parked"
        );
        assert_eq!(
            server.windows.get(&root).map(|w| w.children.clone()),
            before,
            "a no-change circulate reorders nothing"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "a no-change circulate answers no error"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "a no-change circulate changes neither the queue nor the remainder"
        );

        // Two mapped children: lowering the top one really reorders them.
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let low = base | 2;
        let high = base | 3;
        for xid in [low, high] {
            server.handle_request(id, &create_window_frame(order, xid, root));
            drain_queue(&mut server);
            server.handle_request(id, &window_frame(order, 8, xid));
            drain_queue(&mut server);
        }
        assert_eq!(
            server.windows.get(&root).map(|w| w.children.clone()),
            Some(vec![low, high])
        );
        server.handle_request(id, &configure_size_frame(order, low, 16));
        assert_eq!(server.dequeueable_events(), 1, "the queue is full");
        let mut lower = window_frame(order, 13, root);
        lower[1] = 1;
        peer.write_all(&lower).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(!server.process_one(id), "a real restack waits for the slot");
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the restack keeps its input order"
        );
        assert_eq!(
            server.windows.get(&root).map(|w| w.children.clone()),
            Some(vec![low, high]),
            "the parked restack changed nothing"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the parked restack started no batch"
        );
        drain_queue(&mut server);
        assert!(
            server.process_one(id),
            "the restack commits after the drain"
        );
        assert_eq!(
            server.windows.get(&root).map(|w| w.children.clone()),
            Some(vec![high, low]),
            "the committed restack lowered the top child"
        );
        let events = drain_queue(&mut server);
        let announced: Vec<u32> = events
            .iter()
            .filter_map(|event| match event {
                V2Event::SurfaceUpsert { xid, .. } => Some(*xid),
                _ => None,
            })
            .collect();
        assert_eq!(
            announced,
            vec![high, low],
            "the moved root surfaces are re-announced: {events:?}"
        );
    }

    /// At a full queue the connection that is parked on a lifecycle request
    /// has withdrawn its read interest and still holds the complete following
    /// request in its decoder; dequeuing the head event restores both without
    /// a dispatch call.
    #[test]
    fn lifecycle_entry__paused_connection_state_and_dequeue_resumption() {
        use std::io::Write;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let window = base | 2;
        server.handle_request(id, &create_window_frame(order, window, root));
        drain_queue(&mut server);
        server.handle_request(id, &window_frame(order, 8, window));
        drain_queue(&mut server);
        server.handle_request(id, &configure_size_frame(order, window, 16));
        assert_eq!(server.dequeueable_events(), 1, "the queue is full");
        // One lifecycle request and one complete request behind it, in one
        // write.
        let held = configure_size_frame(order, window, 24);
        let held_len = held.len();
        let mut wire = held;
        wire.extend_from_slice(&window_frame(order, 15, root));
        peer.write_all(&wire).expect("write requests");
        assert_eq!(server.dispatch(4096), crate::host::Status::Ok, "dispatch");
        let client = server.clients.get(&id).expect("client");
        assert!(client.paused, "the lifecycle request is held back");
        assert!(
            !client.wants_read,
            "a paused connection must withdraw its read interest"
        );
        assert_eq!(
            client.decoder.pending_bytes(),
            held_len + 8,
            "the complete follow-up request stays buffered in the decoder"
        );
        assert!(
            server.client_complete_frame(id),
            "a complete frame is buffered"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the held request started no batch"
        );
        // The host reads the head event directly: the connection is released
        // and its read interest returns at once.
        server.pop_v2_event().expect("the queued event");
        let client = server.clients.get(&id).expect("client");
        assert!(!client.paused, "dequeue releases the paused connection");
        assert!(client.wants_read, "dequeue restores the read interest");
        assert_eq!(
            client.decoder.pending_bytes(),
            held_len + 8,
            "the buffered request survives the dequeue"
        );
        // One dispatch carries the buffered requests to their end.
        assert_eq!(server.dispatch(4096), crate::host::Status::Ok, "dispatch");
        assert_eq!(
            server.windows.get(&window).map(|window| window.width),
            Some(24),
            "the held geometry applies after the resume"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the resumed connection is no longer parked"
        );
    }

    /// The decision round reports Q/S at each step: the held disconnect waits
    /// while a policy event takes the slot, the cleanup commits one
    /// notification to the queue and the rest to the remainder, the decision
    /// answers LIMIT while that holds, and the identical decision commits once
    /// the batch has drained.
    #[test]
    fn lifecycle_entry__decision_round_reports_q_s_at_each_step() {
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = 1;
        config.max_windows = 8;
        config.profiles =
            crate::profile::PROFILE_CORE_MODERN | crate::profile::PROFILE_XWM_ICCCM_EWMH;
        let mut server = Server::new(config).expect("v2 instance");
        let (_xwm_id, _xwm_peer) = xwm_client(&mut server);
        let (a_id, a_base, _a_peer) = active_client(&mut server);
        let (b_id, b_base, _b_peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let a_windows: Vec<u32> = (0..6u32).map(|index| a_base | 0x10 + index).collect();
        let map_order = [
            a_windows[1],
            a_windows[3],
            a_windows[5],
            a_windows[0],
            a_windows[2],
            a_windows[4],
        ];
        for xid in map_order {
            map_managed_via_decision(&mut server, a_id, xid);
        }
        let b_window = b_base | 0x20;
        map_managed_via_decision(&mut server, b_id, b_window);
        // B's configure request takes the single slot.
        server.handle_request(b_id, &configure_size_frame(order, b_window, 40));
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the policy event takes the slot"
        );
        // A's disconnect cannot commit while the slot is taken.
        server.drop_client(a_id);
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 0),
            "the cleanup holds back"
        );
        assert!(
            server
                .clients
                .get(&a_id)
                .is_some_and(|client| client.pending_cleanup),
            "A's cleanup is deferred"
        );
        assert!(
            a_windows.iter().all(|xid| server.windows.contains_key(xid)),
            "the deferred cleanup left A's six windows in the tree"
        );
        // The independent QueryTree order and Surface identities captured
        // before reading B are the DESTROY sequence the batch must match.
        let children = query_tree_children(&mut server, b_id);
        assert_eq!(
            children.len(),
            7,
            "the root still holds A's six windows and B: {children:?}"
        );
        let expected: Vec<(u32, u64)> = children
            .iter()
            .copied()
            .filter(|xid| a_windows.contains(xid))
            .map(|xid| {
                let surface = server
                    .windows
                    .get(&xid)
                    .and_then(|window| window.surface)
                    .map(|surface| surface.0)
                    .expect("A's window owns a Surface");
                (xid, surface)
            })
            .collect();
        assert_eq!(expected.len(), 6, "QueryTree lists A's six windows");
        // Dequeue B's request: Q=0/S=0, and no cleanup commits before dispatch.
        let queued = server.pop_v2_event().expect("B's policy event");
        let request = match queued.event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (0, 0),
            "dequeuing the policy event committed nothing"
        );
        assert!(
            a_windows.iter().all(|xid| server.windows.contains_key(xid)),
            "the cleanup still waits for the dispatch"
        );
        // One dispatch commits the held cleanup.
        assert_eq!(server.dispatch(4096), crate::host::Status::Ok, "dispatch");
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 5),
            "one DESTROY takes the queue and the rest wait"
        );
        assert!(
            a_windows
                .iter()
                .all(|xid| !server.windows.contains_key(xid)),
            "the committed cleanup removed A's windows"
        );
        // The decision answers LIMIT while the batch holds, keeping Q/S.
        let result = crate::wm::ResolveWindow {
            decision: 1,
            state_mask: 0,
            instance_generation: request.instance_generation,
            request_id: request.request_id,
            window_generation: request.window_generation,
            xid: request.xid,
            x: 0,
            y: 0,
            width: 40,
            height: 40,
            state: 0,
            focus: 0,
        };
        assert_eq!(
            server.resolve_window_v2(&result),
            crate::wm::V2_LIMIT,
            "the decision waits for the batch"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            (1, 5),
            "the LIMIT decision changed neither the queue nor the remainder"
        );
        // Each dequeue backfills one remainder slot: Q stays 1 and S counts
        // down to 0; every DESTROY matches the QueryTree identity and order.
        for step in 0..6usize {
            let event = server.pop_v2_event().expect("a batch notification");
            match event.event {
                V2Event::SurfaceDestroy { surface, xid, .. } => {
                    assert_eq!(
                        (xid, surface),
                        expected[step],
                        "step {step} DESTROY identity/order"
                    );
                }
                other => panic!("step {step} delivered a non-DESTROY notification: {other:?}"),
            }
            if step < 5 {
                assert_eq!(
                    (server.dequeueable_events(), server.backlog_events()),
                    (1, 4 - step),
                    "step {step} Q/S"
                );
            } else {
                assert_eq!(
                    (server.dequeueable_events(), server.backlog_events()),
                    (0, 0),
                    "step {step} drained the batch"
                );
            }
        }
        // The identical decision commits once the batch drained.
        assert_eq!(
            server.resolve_window_v2(&result),
            crate::wm::V2_OK,
            "the retried decision commits"
        );
        assert_eq!(
            server.windows.get(&b_window).map(|w| (w.width, w.height)),
            Some((40, 40)),
            "the accepted geometry applied"
        );
    }

    /// `ReparentWindow` decides every pre-commit rejection before the budget:
    /// an unknown moved window, an unknown new parent and the root as target
    /// are answered at once even with the queue full, while a legal reparent
    /// is parked, then committed with its tree change and its notifications.
    #[test]
    fn lifecycle_entry__reparent_validates_both_ends_before_the_budget() {
        use std::io::Write;
        // X11 error codes: BadWindow and BadMatch.
        const BAD_WINDOW: u8 = 3;
        const BAD_MATCH: u8 = 8;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        let host = base | 0x30;
        let moved = base | 0x31;
        for window in [host, moved] {
            server.handle_request(id, &create_window_frame(order, window, server.root));
            drain_queue(&mut server);
            server.handle_request(id, &window_frame(order, 8, window));
            drain_queue(&mut server);
        }
        // The moved window's own Surface, captured while it is still a mapped
        // root child.
        let moved_surface = server
            .windows
            .get(&moved)
            .and_then(|window| window.surface)
            .map(|surface| surface.0)
            .expect("the moved window exported a surface before the move");
        assert_ne!(moved_surface, 0);
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1);
        let baseline = server.clients.get(&id).expect("client").output.len();
        let unknown = base | 0x3f;

        // Both ends are checked before the budget, in one write.
        let mut wire = reparent_frame(order, unknown, host);
        wire.extend_from_slice(&reparent_frame(order, moved, unknown));
        wire.extend_from_slice(&reparent_frame(order, server.root, host));
        // A self-parent is a BadMatch the handler decides before any tree
        // change, so it must answer at once too.
        wire.extend_from_slice(&reparent_frame(order, host, host));
        peer.write_all(&wire).expect("write requests");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        let output = server.clients.get(&id).expect("client").output.clone();
        // Each rejection is decided on its own, so the four answers are
        // checked as a set: a missing branch fails here.
        let mut packets: Vec<(u8, u32)> = output[baseline..]
            .chunks(32)
            .map(|packet| {
                assert_eq!(packet[0], 0, "an error packet");
                assert_eq!(packet[10], 7, "ReparentWindow's error");
                (
                    packet[1],
                    u32::from_le_bytes([packet[4], packet[5], packet[6], packet[7]]),
                )
            })
            .collect();
        packets.sort_unstable();
        let mut expected = vec![
            (BAD_WINDOW, unknown),
            (BAD_WINDOW, unknown),
            (BAD_MATCH, server.root),
            (BAD_MATCH, host),
        ];
        expected.sort_unstable();
        assert_eq!(packets, expected, "all four rejections are answered now");
        assert_eq!(server.dequeueable_events(), 1, "the head keeps its slot");
        assert_eq!(server.backlog_events(), 0, "no batch was committed");
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "rejected requests are never parked"
        );
        assert_eq!(
            server.windows.get(&moved).map(|window| window.parent),
            Some(server.root),
            "the rejected reparent left the tree alone"
        );

        // A legal reparent of a mapped sibling: parked, then committed.
        let mut wire = reparent_frame(order, moved, host);
        peer.write_all(&wire).expect("write requests");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the legal reparent waits for the slot"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline + 4 * 32),
            "the parked request produced no error"
        );
        assert_eq!(
            server.windows.get(&moved).map(|window| window.parent),
            Some(server.root),
            "the parked reparent changed nothing yet"
        );

        drain_queue(&mut server);
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the freed slot releases the parked connection"
        );
        assert!(
            server.process_one(id),
            "the parked reparent is processed after the drain"
        );
        assert_eq!(
            server.windows.get(&moved).map(|window| window.parent),
            Some(host),
            "the committed reparent moved the window"
        );
        assert_eq!(
            server
                .windows
                .get(&host)
                .map(|window| window.children.clone()),
            Some(vec![moved]),
            "the new parent owns the moved window"
        );
        assert!(
            !server
                .windows
                .get(&server.root)
                .map(|window| window.children.contains(&moved))
                .unwrap_or(true),
            "the old parent no longer lists the moved window"
        );
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline + 4 * 32),
            "the committed reparent added no error response"
        );
        // Leaving the root retires the moved window's own Surface: the commit
        // owes exactly that notification to the host.
        assert!(
            server.dequeueable_events() + server.backlog_events() >= 1,
            "the move committed its host notifications"
        );
        let events = drain_queue(&mut server);
        // One event must carry both the identity and the retirement tag: the
        // moved Surface itself is hidden or destroyed, not merely re-announced
        // while some other Surface happens to be retired.
        // The identity is permanently retired, so the host must see exactly one
        // `DESTROY` for it and never a `HIDE` that would imply a temporary hide.
        // The identity is retired with a `HIDE` today; the frozen clause wants
        // a `DESTROY` here, which is still outstanding (recorded as a gap).
        // The identity is permanently retired: exactly one `DESTROY` for it,
        // and never a `HIDE` that would read as a temporary hide.
        let destroys = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    V2Event::SurfaceDestroy { surface, .. } if *surface == moved_surface
                )
            })
            .count();
        let hidden = events.iter().any(|event| {
            matches!(
                event,
                V2Event::SurfaceHide { surface, .. } if *surface == moved_surface
            )
        });
        let retired = destroys == 1 && !hidden;
        let announced: Vec<u32> = events
            .iter()
            .map(|event| match event {
                V2Event::SurfaceUpsert { xid, .. } => *xid,
                _ => 0,
            })
            .collect();
        assert!(
            retired,
            "the moved Surface {moved_surface} carries a DESTROY/HIDE event: {:?}",
            events
                .iter()
                .map(|event| match event {
                    V2Event::SurfaceUpsert { surface, .. } => ("upsert", *surface),
                    V2Event::SurfaceHide { surface, .. } => ("hide", *surface),
                    V2Event::SurfaceDestroy { surface, .. } => ("destroy", *surface),
                    _ => ("frame", 0),
                })
                .collect::<Vec<_>>()
        );
        assert!(
            !events.iter().any(|event| matches!(
                event,
                V2Event::SurfaceUpsert { surface, .. } if *surface == moved_surface
            )),
            "the moved Surface is not re-announced instead of retired"
        );
        // The core-only surface answers ReparentWindow with BadRequest before
        // the window-tree handler runs, even at a full queue.
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = 1;
        config.max_windows = 8;
        let mut bare = Server::new(config).expect("v2 core-only instance");
        let (bare_id, bare_base, mut bare_peer) = active_client(&mut bare);
        let bare_window = bare_base | 2;
        bare.handle_request(bare_id, &create_window_frame(order, bare_window, bare.root));
        drain_queue(&mut bare);
        // Mapping the only window fills the single slot with its UPSERT.
        bare.handle_request(bare_id, &window_frame(order, 8, bare_window));
        assert_eq!(bare.dequeueable_events(), 1);
        assert_eq!(bare.backlog_events(), 0);
        let bare_baseline = bare.clients.get(&bare_id).expect("client").output.len();
        bare_peer
            .write_all(&reparent_frame(order, bare_window, bare.root))
            .expect("write request");
        assert!(bare.read_chunk(bare_id), "read the stream");
        for _ in 0..8 {
            if !bare.process_one(bare_id) {
                break;
            }
        }
        let output = bare.clients.get(&bare_id).expect("client").output.clone();
        let packet = &output[bare_baseline..];
        assert_eq!(packet.len(), 32, "the core-only reparent answers at once");
        assert_eq!(packet[0], 0, "an error packet");
        assert_eq!(packet[1], 1, "BadRequest");
        assert_eq!(packet[10], 7, "ReparentWindow's error");
        assert_eq!(
            (bare.dequeueable_events(), bare.backlog_events()),
            (1, 0),
            "the rejection changes neither the queue nor the remainder"
        );
        assert!(
            !bare
                .clients
                .get(&bare_id)
                .is_some_and(|client| client.paused),
            "the core-only rejection is never parked"
        );
    }

    /// The handler's own value and XID rejections answer before the budget:
    /// a zero-size `ConfigureWindow` and a foreign `CreateWindow` id are errors
    /// at a full queue, while the legal requests behind them wait and commit
    /// after the drain.
    #[test]
    fn lifecycle_entry__value_and_xid_errors_answer_before_the_budget() {
        use std::io::Write;
        const BAD_VALUE: u8 = 2;
        const BAD_ID_CHOICE: u8 = 14;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        // A zero width is BadValue in the handler.
        let mut zero = vec![0u8; 20];
        zero[0] = 12;
        zero[2..4].copy_from_slice(&order.put_u16(5));
        zero[4..8].copy_from_slice(&order.put_u32(stacked[1]));
        zero[8..10].copy_from_slice(&order.put_u16((1 << 2) | (1 << 3)));
        zero[12..16].copy_from_slice(&order.put_u32(0));
        zero[16..20].copy_from_slice(&order.put_u32(16));

        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        let before = (server.dequeueable_events(), server.backlog_events());
        assert_eq!(before, (1, 0), "the queue is full");
        let baseline = server.clients.get(&id).expect("client").output.len();
        let mut wire = zero.clone();
        // A foreign XID cannot be created by this connection.
        wire.extend_from_slice(&create_window_frame(order, 0x0BAD_0001, server.root));
        peer.write_all(&wire).expect("write requests");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        let output = server.clients.get(&id).expect("client").output.clone();
        let packets: Vec<(u8, u8)> = output[baseline..]
            .chunks(32)
            .map(|packet| (packet[1], packet[10]))
            .collect();
        assert_eq!(
            packets,
            vec![(BAD_VALUE, 12), (BAD_ID_CHOICE, 1)],
            "both handler rejections answer at once"
        );
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            before,
            "the rejections change neither the queue nor the remainder"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "rejected requests are never parked"
        );

        // The legal resize behind them waits, then commits after the drain.
        let mut wire = configure_size_frame(order, stacked[1], 20);
        peer.write_all(&wire).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(!server.process_one(id), "the legal resize waits");
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the legal resize keeps its input order"
        );
        drain_queue(&mut server);
        assert!(server.process_one(id), "the legal resize commits");
        assert_eq!(
            server.windows.get(&stacked[1]).map(|window| window.width),
            Some(20),
            "the committed resize applied"
        );
    }

    /// A `ReparentWindow` that leaves the root releases its Surface record in
    /// the same transaction, so the window quota is free again when it moves
    /// back and its new identity can be announced and painted.
    #[test]
    fn lifecycle_entry__reparent_off_root_releases_the_surface_quota() {
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = 4;
        config.limits.max_surfaces = 2;
        config.max_windows = 8;
        config.profiles = crate::profile::PROFILE_CORE_MODERN;
        let mut server = Server::new(config).expect("v2 instance");
        let (id, base, _peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let host = base | 0x20;
        let moved = base | 0x21;
        for window in [host, moved] {
            server.handle_request(id, &create_window_frame(order, window, server.root));
            drain_and_settle(&mut server);
            server.handle_request(id, &window_frame(order, 8, window));
            drain_and_settle(&mut server);
        }
        assert_eq!(server.host.surface_count(), 2, "both tops own a Surface");
        // Take a frame of the moved window and hold its ticket across the move.
        server.handle_request(id, &configure_size_frame(order, moved, 16));
        // The resize announces itself, then its snapshot becomes the ticket.
        let _ = server.pop_v2_event();
        let mut held = server.pop_v2_event();
        let token = match &held {
            Some(queued) => match &queued.event {
                V2Event::Frame(frame) => frame.token,
                other => panic!("expected a frame, got {other:?}"),
            },
            None => panic!("the moved window delivered no frame"),
        };
        let retired = server
            .windows
            .get(&moved)
            .and_then(|window| window.surface)
            .map(|surface| surface.0)
            .expect("the moved window exported a surface");

        // Move it under the other top: the old identity is hidden and retired.
        server.handle_request(id, &reparent_frame(order, moved, host));
        let hidden = drain_and_settle(&mut server);
        assert_eq!(
            hidden
                .iter()
                .filter(|event| matches!(
                    event,
                    V2Event::SurfaceDestroy { surface, .. } if *surface == retired
                ))
                .count(),
            1,
            "the retired identity gets exactly one DESTROY: {hidden:?}"
        );
        assert!(
            !hidden.iter().any(|event| matches!(
                event,
                V2Event::SurfaceHide { surface, .. } if *surface == retired
            )),
            "a permanently retired identity is not announced as hidden"
        );
        assert_eq!(
            server.host.surface_count(),
            1,
            "the retired Surface releases its slot in the same transaction"
        );
        assert_eq!(
            server.host.surface_of(moved),
            None,
            "the old XID index goes with the record"
        );
        // The identity is retired, so its held ticket settles as STALE.
        assert_eq!(
            server.finish_lease_v2(token, -1),
            crate::wm::V2_STALE,
            "a ticket on a retired Surface is STALE, not OK"
        );

        // Move it back to the root: the freed slot lets the new identity be
        // announced and painted.
        server.handle_request(id, &reparent_frame(order, moved, server.root));
        let announced = drain_and_settle(&mut server);
        let fresh = server
            .windows
            .get(&moved)
            .and_then(|window| window.surface)
            .map(|surface| surface.0)
            .expect("the moved-back window exports a surface again");
        assert_ne!(fresh, retired, "the move back uses a new identity");
        assert!(
            announced.iter().any(|event| matches!(
                event,
                V2Event::SurfaceUpsert { surface, .. } if *surface == fresh
            )),
            "the new identity is announced: {announced:?}"
        );
        // Release the tickets the drain took so the lease budget stays clean;
        // the first frame of the new identity is deferred by the test harness's
        // synthetic paint path and is not asserted here.
        for event in &announced {
            if let V2Event::Frame(frame) = event {
                let _ = server.finish_lease_v2(frame.token, -1);
            }
        }
        assert_eq!(server.host.surface_count(), 2, "the quota is used again");
        assert_eq!(
            server.host.surface_of(moved).map(|surface| surface.0),
            Some(fresh),
            "the XID index points at the new identity"
        );
        // The window survives a later destroy of its old generation.
        server.handle_request(id, &window_frame(order, 4, moved));
        drain_and_settle(&mut server);
        assert!(
            !server.windows.contains_key(&moved),
            "the moved-back window can be destroyed"
        );
    }

    /// An undefined `ConfigureWindow` value-mask bit is a BadValue in the
    /// handler, so it answers before the budget at a full queue.
    #[test]
    fn lifecycle_entry__undefined_configure_mask_answers_before_the_budget() {
        use std::io::Write;
        const BAD_VALUE: u8 = 2;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        // bit 9 of the value mask is outside the defined set.
        // An undefined-only mask carries no value slot: 12 bytes.
        let mut frame = vec![0u8; 12];
        frame[0] = 12;
        frame[2..4].copy_from_slice(&order.put_u16(3));
        frame[4..8].copy_from_slice(&order.put_u32(stacked[1]));
        frame[8..10].copy_from_slice(&order.put_u16(1 << 9));

        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        let before = (server.dequeueable_events(), server.backlog_events());
        assert_eq!(before, (1, 0), "the queue is full");
        let baseline = server.clients.get(&id).expect("client").output.len();
        peer.write_all(&frame).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        let output = server.clients.get(&id).expect("client").output.clone();
        let packet = &output[baseline..];
        assert_eq!(packet.len(), 32, "the undefined mask is answered at once");
        assert_eq!(packet[0], 0, "an error packet");
        assert_eq!(packet[10], 12, "ConfigureWindow's error");
        // The decoder owns the undefined-mask answer (a length/`BadValue`
        // layer) and the pre-check only guarantees it is never parked; the
        // handler's own `BadValue` for a defined mask with a zero width is
        // covered by the value/XID test.
        assert_eq!(packet[1], BAD_VALUE, "BadValue");
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            before,
            "the rejection changes neither the queue nor the remainder"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the rejected request is not parked"
        );
        // The legal resize behind it waits and commits after the drain.
        let mut wire = configure_size_frame(order, stacked[1], 20);
        peer.write_all(&wire).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(!server.process_one(id), "the legal resize waits");
        drain_queue(&mut server);
        assert!(server.process_one(id), "the legal resize commits");
        assert_eq!(
            server.windows.get(&stacked[1]).map(|window| window.width),
            Some(20),
            "the committed resize applied"
        );
    }

    /// Big-endian clients get the same treatment: the `ConfigureWindow` mask
    /// is read in their byte order, an undefined bit answers at once, and a
    /// legal restack counts its sibling Surfaces as admission room.
    #[test]
    fn lifecycle_entry__big_endian_configure_mask_and_restack() {
        use std::io::Write;
        const BAD_VALUE: u8 = 2;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client_with(&mut server, ByteOrder::Big);
        let order = ByteOrder::Big;
        let stacked = six_stacked_with(&mut server, id, base, order);
        let root = server.root;
        // Fill the only slot.
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1);
        let baseline = server.clients.get(&id).expect("client").output.len();
        // Undefined mask bit 9, one value slot: the frame the decoder expects.
        // An undefined-only mask carries no value slot: 12 bytes.
        let mut frame = vec![0u8; 12];
        frame[0] = 12;
        frame[2..4].copy_from_slice(&order.put_u16(3));
        frame[4..8].copy_from_slice(&order.put_u32(stacked[1]));
        frame[8..10].copy_from_slice(&order.put_u16(1 << 9));
        peer.write_all(&frame).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        let output = server.clients.get(&id).expect("client").output.clone();
        let packet = &output[baseline..];
        assert_eq!(packet.len(), 32, "the undefined mask is answered at once");
        assert_eq!(packet[0], 0, "an error packet");
        assert_eq!(packet[1], BAD_VALUE, "BadValue");
        assert_eq!(packet[10], 12, "ConfigureWindow's error");
        assert_eq!(server.dequeueable_events(), 1);
        assert_eq!(server.backlog_events(), 0);
        assert!(!server.clients.get(&id).is_some_and(|client| client.paused));

        // A sibling's queued frame is admission room for a restack: the
        // affected set must include the parent's children in this order too.
        drain_queue(&mut server);
        server.handle_request(id, &configure_size_frame(order, stacked[1], 16));
        // Read the notification, leaving the sibling's frame in the slot.
        let _ = server.pop_v2_event();
        assert_eq!(server.dequeueable_events(), 1);
        let before: Vec<u32> = server
            .windows
            .get(&root)
            .map(|window| window.children.clone())
            .unwrap_or_default();
        let mut restack = vec![0u8; 16];
        restack[0] = 12;
        restack[2..4].copy_from_slice(&order.put_u16(4));
        restack[4..8].copy_from_slice(&order.put_u32(stacked[0]));
        restack[8..10].copy_from_slice(&order.put_u16(1 << 6));
        restack[12..16].copy_from_slice(&order.put_u32(0));
        peer.write_all(&restack).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            server.process_one(id),
            "the sibling's frame is room for the restack"
        );
        let after: Vec<u32> = server
            .windows
            .get(&root)
            .map(|window| window.children.clone())
            .unwrap_or_default();
        assert_ne!(before, after, "the restack changed the root order");
    }

    /// A valid 28-byte `ConfigureWindow(x,y,width,height)` is admitted by the
    /// whole frame: it waits behind a full queue and commits exactly once, while
    /// a deterministic root-target error still answers at once.
    #[test]
    fn lifecycle_entry__long_configure_waits_then_commits_once() {
        use std::io::Write;
        const BAD_MATCH: u8 = 8;
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        let target = stacked[1];
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1);

        // Four values: x, y, width, height.
        let mut long = vec![0u8; 28];
        long[0] = 12;
        long[2..4].copy_from_slice(&order.put_u16(7));
        long[4..8].copy_from_slice(&order.put_u32(target));
        long[8..10].copy_from_slice(&order.put_u16(0xF));
        long[12..16].copy_from_slice(&order.put_u32(4)); // x
        long[16..20].copy_from_slice(&order.put_u32(5)); // y
        long[20..24].copy_from_slice(&order.put_u32(24)); // width
        long[24..28].copy_from_slice(&order.put_u32(26)); // height
        peer.write_all(&long).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "the long legal request is held back, not dropped"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the held request keeps its input order"
        );
        assert_eq!(
            server.windows.get(&target).map(|window| window.width),
            Some(8),
            "the held request changed nothing"
        );
        drain_queue(&mut server);
        assert!(server.process_one(id), "the held request commits");
        assert_eq!(
            server.windows.get(&target).map(|window| window.width),
            Some(24),
            "the width applied"
        );
        assert_eq!(
            server.windows.get(&target).map(|window| window.height),
            Some(26),
            "the height applied"
        );
        assert_eq!(
            server
                .windows
                .get(&target)
                .map(|window| (window.x, window.y)),
            Some((4, 5)),
            "the origin applied"
        );
        // It committed exactly once: no second notification is owed.
        drain_queue(&mut server);
        assert!(server.pop_v2_event().is_none(), "no duplicate commit");
        // A deterministic root-target error answers immediately.
        let baseline = server.clients.get(&id).expect("client").output.len();
        server.handle_request(id, &configure_size_frame(order, stacked[0], 30));
        assert_eq!(server.dequeueable_events(), 1);
        let mut root_frame = vec![0u8; 20];
        root_frame[0] = 12;
        root_frame[2..4].copy_from_slice(&order.put_u16(5));
        root_frame[4..8].copy_from_slice(&order.put_u32(server.root));
        root_frame[8..10].copy_from_slice(&order.put_u16((1 << 2) | (1 << 3)));
        root_frame[12..16].copy_from_slice(&order.put_u32(16));
        root_frame[16..20].copy_from_slice(&order.put_u32(16));
        peer.write_all(&root_frame).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        let output = server.clients.get(&id).expect("client").output.clone();
        let packet = &output[baseline..];
        assert_eq!(packet.len(), 32, "the root target answers at once");
        assert_eq!(packet[1], BAD_MATCH, "BadMatch");
        assert_eq!(packet[10], 12, "ConfigureWindow's error");
        assert!(!server.clients.get(&id).is_some_and(|client| client.paused));
    }

    /// The subwindow families and `CirculateWindow` open the same transaction,
    /// so a full queue holds them back instead of letting several batches
    /// accumulate in one remainder.
    #[test]
    fn lifecycle_entry__subwindow_families_and_circulate_hold_back() {
        for opcode in [9u8, 11, 13] {
            assert!(Server::is_lifecycle_opcode(opcode), "opcode {opcode}");
        }
        let mut server = v2_entry_server(1, 8);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let stacked = six_stacked(&mut server, id, base);
        let root = server.root;
        server.handle_request(id, &configure_size_frame(order, stacked[0], 16));
        assert_eq!(server.dequeueable_events(), 1);
        // CirculateWindow is an 8-byte request: the direction lives in the
        // header's data byte, not in a trailing field.
        let mut circulate = window_frame(order, 13, root);
        circulate[1] = 0; // RaiseLowest
        for opcode in [9u8, 11, 13] {
            let frame = if opcode == 13 {
                circulate.clone()
            } else {
                window_frame(order, opcode, root)
            };
            server.handle_request(id, &frame);
            assert_eq!(
                server.dequeueable_events(),
                1,
                "opcode {opcode} must not commit while the queue is full"
            );
            assert_eq!(
                server.backlog_events(),
                0,
                "opcode {opcode} stayed held back"
            );
            assert_eq!(
                server
                    .windows
                    .get(&root)
                    .map(|window| window.children.len()),
                Some(6)
            );
            assert_eq!(
                server.clients.get(&id).map(|client| client.output.len()),
                Some(0),
                "opcode {opcode} produced no error while it waits"
            );
        }
        // Draining the head lets each held request commit: the circulation
        // changes the root stacking order while every child is still mapped.
        let before: Vec<u32> = server
            .windows
            .get(&root)
            .map(|window| window.children.clone())
            .unwrap_or_default();
        drain_queue(&mut server);
        // The circulation also waits behind a full queue and commits after the
        // drain, over the same real stream.
        server.handle_request(id, &configure_size_frame(order, stacked[0], 28));
        assert_eq!(server.dequeueable_events(), 1);
        peer.write_all(&circulate).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "the circulation waits while the queue is full"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the held circulation keeps its input order"
        );
        drain_queue(&mut server);
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the drain releases the circulation"
        );
        assert!(server.process_one(id), "the held circulation commits");
        let mut after: Vec<u32> = server
            .windows
            .get(&root)
            .map(|window| window.children.clone())
            .unwrap_or_default();
        assert_eq!(after.len(), before.len());
        assert_ne!(after, before, "the circulation changed the root order");
        // RaiseLowest moved the bottom child to the top.
        assert_eq!(after.pop(), before.first().copied());
        // The same fixture proves the held-back input order for
        // `MapSubwindows` on children that are not yet visible: over the real
        // stream the request waits while the queue is full, draining then
        // commits every mapping as one batch.
        // An invalid circulation direction is rejected before the budget, with
        // the queue already full so the request would otherwise be parked.
        let before = (server.dequeueable_events(), server.backlog_events());
        assert!(
            before.0 >= 1,
            "the queue holds an event when the request lands"
        );
        let baseline = server.clients.get(&id).expect("client").output.len();
        let mut bad_circulate = window_frame(order, 13, root);
        bad_circulate[1] = 7;
        peer.write_all(&bad_circulate).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        for _ in 0..8 {
            if !server.process_one(id) {
                break;
            }
        }
        let output = server.clients.get(&id).expect("client").output.clone();
        let packet = &output[baseline..];
        assert_eq!(
            packet.len(),
            32,
            "the invalid direction is answered at once"
        );
        assert_eq!(packet[0], 0, "an error packet");
        assert_eq!(packet[1], 2, "BadValue");
        assert_eq!(packet[10], 13, "CirculateWindow's error");
        assert_eq!(
            (server.dequeueable_events(), server.backlog_events()),
            before,
            "the rejection changes neither the queue nor the batch remainder"
        );
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the rejected request is not parked"
        );
        assert_eq!(
            server
                .clients
                .get(&id)
                .map(|client| client.decoder.pending_bytes()),
            Some(0),
            "the rejected request was consumed, not kept in the input order"
        );

        // Hide the children first so the mapping batch has real work, then
        // refill the only slot so that batch has to wait.
        drain_queue(&mut server);
        server.handle_request(id, &window_frame(order, 11, root));
        let unmapped = drain_queue(&mut server);
        assert_eq!(
            unmapped
                .iter()
                .filter(|event| matches!(event, V2Event::SurfaceHide { .. }))
                .count(),
            6,
            "the children are hidden before the mapping round"
        );
        assert!(
            stacked.iter().all(|child| !server
                .windows
                .get(child)
                .map(|window| window.mapped)
                .unwrap_or(true)),
            "the pre-state hides every child"
        );
        // Keep one child mapped so the resize can fill the only slot.
        server.handle_request(id, &window_frame(order, 8, stacked[5]));
        let mapped_back = drain_queue(&mut server);
        assert!(
            mapped_back.iter().any(
                |event| matches!(event, V2Event::SurfaceUpsert { xid, .. } if *xid == stacked[5])
            ),
            "the one remap announces itself: {mapped_back:?}"
        );
        server.handle_request(id, &configure_size_frame(order, stacked[5], 24));
        assert_eq!(server.dequeueable_events(), 1);
        let mut wire = window_frame(order, 9, root);
        peer.write_all(&wire).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "MapSubwindows waits while the queue is full"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the held request keeps its input order"
        );
        assert!(
            server
                .clients
                .get(&id)
                .is_some_and(|client| client.decoder.pending_bytes() > 0),
            "the held request is not consumed"
        );
        drain_queue(&mut server);
        assert!(
            !server.clients.get(&id).is_some_and(|client| client.paused),
            "the drain releases the held request"
        );
        assert!(server.process_one(id), "the held MapSubwindows commits");
        assert_eq!(
            server.backlog_events(),
            4,
            "the five hidden children's mappings commit as one batch"
        );
        let announced = drain_queue(&mut server);
        for child in &stacked[..5] {
            assert!(
                announced.iter().any(
                    |event| matches!(event, V2Event::SurfaceUpsert { xid, .. } if xid == child)
                ),
                "child {child:#x} announced its mapping: {announced:?}"
            );
        }
        assert_eq!(server.backlog_events(), 0, "the batch drained");
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline + 32),
            "the batch produced no new error"
        );

        // The subwindow family then unmaps every child as one batch, again
        // through the real stream behind a full queue.
        drain_queue(&mut server);
        server.handle_request(id, &configure_size_frame(order, stacked[5], 32));
        assert_eq!(server.dequeueable_events(), 1);
        let unmaps = window_frame(order, 11, root);
        peer.write_all(&unmaps).expect("write request");
        assert!(server.read_chunk(id), "read the stream");
        assert!(
            !server.process_one(id),
            "UnmapSubwindows waits while the queue is full"
        );
        assert!(
            server.clients.get(&id).is_some_and(|client| client.paused),
            "the held unmap keeps its input order"
        );
        drain_queue(&mut server);
        assert!(server.process_one(id), "the held unmap commits");
        assert_eq!(
            server.backlog_events(),
            5,
            "UnmapSubwindows holds its batch"
        );
        let hidden = drain_queue(&mut server);
        let hides = hidden
            .iter()
            .filter(|event| matches!(event, V2Event::SurfaceHide { .. }))
            .count();
        assert_eq!(hides, 6, "every child was unmapped");
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline + 32),
            "the committed requests produced no new error"
        );
    }

    #[test]
    fn ring_blocks__bounds_an_intersecting_batch_to_block_rows() {
        let rectangles = vec![
            RECTANGLE {
                x: 10,
                y: -30000,
                width: 20,
                height: 65000,
            };
            512
        ];
        let blocks = ring_blocks(&rectangles, (0, 0, 60, 40)).expect("non-zero extents");
        assert_eq!(blocks.len(), 2 * 512);
        for block in blocks {
            assert!(block.x >= 0 && block.y >= 0);
            assert!(block.x + block.width as i32 <= 60);
            assert!(block.y + block.height as i32 <= 40);
        }
    }

    #[test]
    fn ring_blocks__keeps_a_wide_start_coordinate() {
        let rectangles = vec![RECTANGLE {
            x: 4,
            y: 32760,
            width: 10,
            height: 20,
        }];
        let blocks = ring_blocks(&rectangles, (0, 0, 24, 40000)).expect("non-zero extents");
        assert_eq!(blocks.len(), 4);
        assert!(
            blocks.iter().any(|block| block.x == 3
                && block.y == 32779
                && block.width == 12
                && block.height == 2),
            "bottom block kept its wide origin: {blocks:?}"
        );
    }

    fn withdrawal_payload(order: ByteOrder, root: u32, window: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 32];
        payload[0] = 18;
        payload[4..8].copy_from_slice(&order.put_u32(root));
        payload[8..12].copy_from_slice(&order.put_u32(window));
        payload
    }

    const WITHDRAWAL_MASK: u32 = SUBSTRUCTURE_NOTIFY | SUBSTRUCTURE_REDIRECT;

    #[test]
    fn withdrawal_notice__matches_only_the_bounded_icccm_form() {
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let root = 0x25;
            let payload = withdrawal_payload(order, root, 0x0108_0002);
            let notice = withdrawal_notice(root, order, root, false, WITHDRAWAL_MASK, &payload)
                .expect("the ADR-015 form is admitted");
            assert_eq!(notice.event, root);
            assert_eq!(notice.window, 0x0108_0002);

            // Either input setting of the synthetic bit is the same layout.
            let mut synthetic = payload.clone();
            synthetic[0] = 18 | 0x80;
            assert!(
                withdrawal_notice(root, order, root, false, WITHDRAWAL_MASK, &synthetic).is_some(),
                "the synthetic bit must not change the layout"
            );

            // Every other field is part of the form.
            assert!(
                withdrawal_notice(root, order, root, true, WITHDRAWAL_MASK, &payload).is_none(),
                "propagate=True is outside the form"
            );
            assert!(
                withdrawal_notice(root, order, 0x0100_0001, false, WITHDRAWAL_MASK, &payload)
                    .is_none(),
                "a non-root destination is outside the form"
            );
            assert!(
                withdrawal_notice(root, order, root, false, SUBSTRUCTURE_NOTIFY, &payload)
                    .is_none(),
                "a mask without SubstructureRedirect is outside the form"
            );
            assert!(
                withdrawal_notice(
                    root,
                    order,
                    root,
                    false,
                    WITHDRAWAL_MASK | STRUCTURE_NOTIFY,
                    &payload
                )
                .is_none(),
                "an extra mask bit is outside the form"
            );
            let mut other_event = payload.clone();
            other_event[4..8].copy_from_slice(&order.put_u32(0x0100_0001));
            assert!(
                withdrawal_notice(root, order, root, false, WITHDRAWAL_MASK, &other_event)
                    .is_none(),
                "payload event must be the root"
            );
            let mut from_configure = payload.clone();
            from_configure[12] = 1;
            assert!(
                withdrawal_notice(root, order, root, false, WITHDRAWAL_MASK, &from_configure)
                    .is_none(),
                "from_configure=True is outside the form"
            );
            let mut other_code = payload;
            other_code[0] = 19;
            assert!(
                withdrawal_notice(root, order, root, false, WITHDRAWAL_MASK, &other_code).is_none(),
                "another core event code is outside the form"
            );
        }
    }

    #[test]
    fn withdrawal_notice_event__encodes_recipient_order_and_zeroes_unused_bytes() {
        let notice = WithdrawalNotice {
            event: 0x25,
            window: 0x0108_0002,
        };
        for (recipient, sequence) in [(ByteOrder::Little, 0x1234), (ByteOrder::Big, 0x1234)] {
            let bytes = withdrawal_notice_event(recipient, sequence, &notice);
            assert_eq!(bytes[0], 0x92);
            assert_eq!(recipient.u16([bytes[2], bytes[3]]), sequence);
            assert_eq!(
                recipient.u32([bytes[4], bytes[5], bytes[6], bytes[7]]),
                notice.event
            );
            assert_eq!(
                recipient.u32([bytes[8], bytes[9], bytes[10], bytes[11]]),
                notice.window
            );
            assert_eq!(bytes[1], 0, "pad byte must stay zero");
            assert_eq!(bytes[12], 0, "from_configure must stay false");
            assert!(
                bytes[13..].iter().all(|byte| *byte == 0),
                "unused bytes must stay zero"
            );
        }
    }

    fn bitmap_cursor_frame(
        order: ByteOrder,
        cid: u32,
        source: u32,
        mask: u32,
        x: u16,
        y: u16,
    ) -> Vec<u8> {
        let mut frame = vec![93u8, 0];
        frame.extend_from_slice(&order.put_u16(8));
        frame.extend_from_slice(&order.put_u32(cid));
        frame.extend_from_slice(&order.put_u32(source));
        frame.extend_from_slice(&order.put_u32(mask));
        for _ in 0..6 {
            frame.extend_from_slice(&order.put_u16(0));
        }
        frame.extend_from_slice(&order.put_u16(x));
        frame.extend_from_slice(&order.put_u16(y));
        frame
    }

    fn bitmap_cursor_server() -> (Server, ClientId) {
        let mut server = Server::new(ServerConfig::new(b"bitmap cursor module".to_vec()))
            .expect("core profile starts");
        let (_peer, stream) = UnixStream::pair().expect("local stream pair");
        let client = server.adopt(stream).expect("adopt a local client");
        server.clients.get_mut(&client).unwrap().order = Some(ByteOrder::Little);
        (server, client)
    }

    fn depth_one_bitmap(owner: ClientId, identity: u64, width: u16, height: u16) -> Pixmap {
        Pixmap {
            identity,
            owner,
            width,
            height,
            depth: 1,
            pixels: Rc::new(RefCell::new(Vec::new())),
            bitmap: Some(Bitmap::new(width, height)),
            bytes: Bitmap::storage_bytes(width, height),
            shared: None,
            gpu: None,
        }
    }

    fn deep_pixmap(owner: ClientId, identity: u64, width: u16, height: u16) -> Pixmap {
        Pixmap {
            identity,
            owner,
            width,
            height,
            depth: 24,
            pixels: Rc::new(RefCell::new(vec![0; width as usize * height as usize])),
            bitmap: None,
            bytes: width as usize * height as usize * 4,
            shared: None,
            gpu: None,
        }
    }

    fn queued_code(server: &Server, client: ClientId) -> Option<u8> {
        server.clients[&client].output.get(1).copied()
    }

    #[test]
    fn bitmap_cursor__keeps_zero_source_bits_unsigned_hotspots_and_both_mask_forms() {
        let (mut server, client) = bitmap_cursor_server();
        let base = server.clients[&client].base;
        let source = base | 0x11;
        let wide_source = base | 0x12;
        let tall_source = base | 0x13;
        server
            .pixmaps
            .insert(source, depth_one_bitmap(client, 1, 1, 1));
        server
            .pixmaps
            .insert(wide_source, depth_one_bitmap(client, 2, 32768, 1));
        server
            .pixmaps
            .insert(tall_source, depth_one_bitmap(client, 3, 1, 32768));
        let before = server.retained_bytes_used;

        // The source may be its own mask; the hotspot sits on the far edge.
        let explicit = base | 0x21;
        server.create_cursor(
            client,
            ByteOrder::Little,
            1,
            &bitmap_cursor_frame(ByteOrder::Little, explicit, source, source, 1, 1),
        );
        let image = Rc::clone(&server.cursors[&explicit].image);
        assert_eq!(image.source, vec![0]);
        assert_eq!(image.mask, vec![0]);
        assert_eq!((image.x_hot, image.y_hot), (1, 1));
        assert_eq!(server.retained_bytes_used, before + 8);

        // An omitted mask displays every pixel; the color pair is not stored.
        let omitted = base | 0x22;
        server.create_cursor(
            client,
            ByteOrder::Little,
            2,
            &bitmap_cursor_frame(ByteOrder::Little, omitted, source, 0, 1, 1),
        );
        let image = Rc::clone(&server.cursors[&omitted].image);
        assert_eq!(image.source, vec![0]);
        assert_eq!(image.mask, vec![u32::MAX]);
        assert_eq!((image.x_hot, image.y_hot), (1, 1));
        assert_eq!(server.retained_bytes_used, before + 16);

        // Hotspots above 32767 stay unsigned at the extent edge.
        let wide = base | 0x23;
        server.create_cursor(
            client,
            ByteOrder::Little,
            3,
            &bitmap_cursor_frame(ByteOrder::Little, wide, wide_source, 0, 32768, 1),
        );
        let image = Rc::clone(&server.cursors[&wide].image);
        assert_eq!((image.x_hot, image.y_hot), (32768, 1));
        assert_eq!(image.source.len(), 1024);
        assert_eq!(image.mask.len(), 1024);

        let tall = base | 0x24;
        server.create_cursor(
            client,
            ByteOrder::Little,
            4,
            &bitmap_cursor_frame(ByteOrder::Little, tall, tall_source, 0, 1, 32768),
        );
        let image = Rc::clone(&server.cursors[&tall].image);
        assert_eq!((image.x_hot, image.y_hot), (1, 32768));
        assert_eq!(image.source.len(), 32768);
        assert_eq!(image.mask.len(), 32768);
    }

    #[test]
    fn bitmap_cursor__rejections_are_atomic_and_release_budget() {
        let (mut server, client) = bitmap_cursor_server();
        let base = server.clients[&client].base;
        let source = base | 0x11;
        let wide = base | 0x12;
        let deep = base | 0x13;
        let missing = base | 0x40;
        server
            .pixmaps
            .insert(source, depth_one_bitmap(client, 1, 1, 1));
        server
            .pixmaps
            .insert(wide, depth_one_bitmap(client, 2, 2, 1));
        server.pixmaps.insert(deep, deep_pixmap(client, 3, 1, 1));
        let before = server.retained_bytes_used;
        let rejected: [(u8, u32, u32, u32, u16, u16); 6] = [
            // Hotspot one past either extent.
            (ERROR_MATCH, base | 0x21, source, 0, 2, 0),
            (ERROR_MATCH, base | 0x22, source, source, 0, 2),
            // Depth and mask size mismatches.
            (ERROR_MATCH, base | 0x23, deep, 0, 0, 0),
            (ERROR_MATCH, base | 0x24, source, deep, 0, 0),
            (ERROR_MATCH, base | 0x25, source, wide, 0, 0),
            // A missing operand and an occupied new ID.
            (ERROR_PIXMAP, base | 0x26, missing, 0, 0, 0),
        ];
        for (code, cid, source_id, mask, x, y) in rejected {
            server.clients.get_mut(&client).unwrap().output.clear();
            server.create_cursor(
                client,
                ByteOrder::Little,
                1,
                &bitmap_cursor_frame(ByteOrder::Little, cid, source_id, mask, x, y),
            );
            assert_eq!(
                queued_code(&server, client),
                Some(code),
                "operand ({source_id:#x}, {mask:#x}, {x}, {y}) answered the wrong error"
            );
            assert!(server.cursors.get(&cid).is_none());
            assert!(!server.resource_used(cid));
            assert_eq!(server.retained_bytes_used, before);
        }
        server.clients.get_mut(&client).unwrap().output.clear();
        server.create_cursor(
            client,
            ByteOrder::Little,
            2,
            &bitmap_cursor_frame(ByteOrder::Little, source, source, 0, 0, 0),
        );
        assert_eq!(
            queued_code(&server, client),
            Some(ERROR_IDCHOICE),
            "a live pixmap ID was claimed as a cursor"
        );
        assert_eq!(server.retained_bytes_used, before);
        server.clients.get_mut(&client).unwrap().output.clear();
        // A corrected request reuses the candidate ID the rejection left free.
        let candidate = base | 0x21;
        server.create_cursor(
            client,
            ByteOrder::Little,
            3,
            &bitmap_cursor_frame(ByteOrder::Little, candidate, source, 0, 1, 1),
        );
        assert!(server.cursors.contains_key(&candidate));
        assert_eq!(server.retained_bytes_used, before + 8);

        // A full retained budget rejects without a charge, then recovers.
        let budgeted = base | 0x31;
        let charged = server.retained_bytes_used;
        server.host.limits.max_pixmap_bytes = charged + 7;
        server.clients.get_mut(&client).unwrap().output.clear();
        server.create_cursor(
            client,
            ByteOrder::Little,
            4,
            &bitmap_cursor_frame(ByteOrder::Little, budgeted, source, 0, 1, 1),
        );
        assert_eq!(queued_code(&server, client), Some(ERROR_ALLOC));
        assert!(server.cursors.get(&budgeted).is_none());
        assert_eq!(server.retained_bytes_used, charged);
        server.clients.get_mut(&client).unwrap().output.clear();
        server.host.limits.max_pixmap_bytes = charged + 8;
        server.create_cursor(
            client,
            ByteOrder::Little,
            5,
            &bitmap_cursor_frame(ByteOrder::Little, budgeted, source, 0, 1, 1),
        );
        assert!(server.cursors.contains_key(&budgeted));
        assert_eq!(server.retained_bytes_used, charged + 8);
    }

    #[test]
    fn bitmap_cursor__a_bound_image_survives_its_id_and_charges_until_unbound() {
        let (mut server, client) = bitmap_cursor_server();
        let base = server.clients[&client].base;
        let source = base | 0x11;
        server
            .pixmaps
            .insert(source, depth_one_bitmap(client, 1, 1, 1));
        let before = server.retained_bytes_used;
        let cursor = base | 0x21;
        server.create_cursor(
            client,
            ByteOrder::Little,
            1,
            &bitmap_cursor_frame(ByteOrder::Little, cursor, source, 0, 1, 1),
        );
        assert_eq!(server.retained_bytes_used, before + 8);
        let image = Rc::clone(&server.cursors[&cursor].image);
        let root = server.root;
        server.bind_window_cursor(root, Some(image));
        // Retiring the ID leaves the image charged through its binding (C-206).
        let mut frame = vec![95u8, 0];
        frame.extend_from_slice(&ByteOrder::Little.put_u16(2));
        frame.extend_from_slice(&ByteOrder::Little.put_u32(cursor));
        server.free_cursor(client, ByteOrder::Little, 2, &frame);
        assert!(server.cursors.get(&cursor).is_none());
        assert_eq!(server.retained_bytes_used, before + 8);
        assert!(server.windows[&root].cursor.is_some());
        // The last binding releases the image and its charge.
        server.bind_window_cursor(root, None);
        assert_eq!(server.retained_bytes_used, before);
    }

    #[test]
    fn bitmap_cursor__keeps_the_admission_snapshot_across_operand_writes_and_release() {
        let (mut server, client) = bitmap_cursor_server();
        let base = server.clients[&client].base;
        let source = base | 0x11;
        let mask = base | 0x12;
        let mut source_bitmap = depth_one_bitmap(client, 1, 4, 2);
        for (x, y) in [(0, 0), (3, 0), (1, 1)] {
            source_bitmap.bitmap.as_mut().unwrap().set(x, y, true);
        }
        server.pixmaps.insert(source, source_bitmap);
        let mut mask_bitmap = depth_one_bitmap(client, 2, 4, 2);
        for (x, y) in [(0, 0), (2, 1)] {
            mask_bitmap.bitmap.as_mut().unwrap().set(x, y, true);
        }
        server.pixmaps.insert(mask, mask_bitmap);
        let before = server.retained_bytes_used;

        // The admitted cursor keeps the source and mask bits it saw.
        let first = base | 0x21;
        server.create_cursor(
            client,
            ByteOrder::Little,
            1,
            &bitmap_cursor_frame(ByteOrder::Little, first, source, mask, 3, 2),
        );
        let image = Rc::clone(&server.cursors[&first].image);
        assert_eq!(image.source, vec![0b1001, 0b0010]);
        assert_eq!(image.mask, vec![0b0001, 0b0100]);
        assert_eq!((image.x_hot, image.y_hot), (3, 2));
        assert_eq!(server.retained_bytes_used, before + 16);

        // Repainting both operands changes a later cursor but not the snapshot.
        for pixmap in [source, mask] {
            let bitmap = server
                .pixmaps
                .get_mut(&pixmap)
                .unwrap()
                .bitmap
                .as_mut()
                .unwrap();
            for y in 0..2 {
                for x in 0..4 {
                    bitmap.set(x, y, true);
                }
            }
        }
        let second = base | 0x22;
        server.create_cursor(
            client,
            ByteOrder::Little,
            2,
            &bitmap_cursor_frame(ByteOrder::Little, second, source, mask, 0, 0),
        );
        assert_eq!(server.cursors[&second].image.source, vec![0b1111, 0b1111]);
        assert_eq!(server.cursors[&second].image.mask, vec![0b1111, 0b1111]);
        assert_eq!(server.cursors[&first].image.source, vec![0b1001, 0b0010]);
        assert_eq!(server.cursors[&first].image.mask, vec![0b0001, 0b0100]);

        // Releasing both operands leaves the retained snapshots unchanged.
        for pixmap in [source, mask] {
            let mut frame = vec![54u8, 0];
            frame.extend_from_slice(&ByteOrder::Little.put_u16(2));
            frame.extend_from_slice(&ByteOrder::Little.put_u32(pixmap));
            server.free_pixmap(client, ByteOrder::Little, 3, &frame);
            assert!(!server.pixmaps.contains_key(&pixmap));
        }
        assert_eq!(server.cursors[&first].image.source, vec![0b1001, 0b0010]);
        assert_eq!(server.cursors[&first].image.mask, vec![0b0001, 0b0100]);
        assert_eq!(server.cursors[&second].image.source, vec![0b1111, 0b1111]);
        assert_eq!(server.cursors[&second].image.mask, vec![0b1111, 0b1111]);
    }

    fn batch_entry_server(n: usize, w: usize) -> Server {
        let mut config = ServerConfig::new(b"lifecycle-entry".to_vec());
        config.abi_major = 2;
        config.embedded = true;
        config.limits.max_pending_events = n;
        config.max_windows = w;
        config.profiles =
            crate::profile::PROFILE_CORE_MODERN | crate::profile::PROFILE_XWM_ICCCM_EWMH;
        Server::new(config).expect("v2 instance")
    }

    fn override_window_frame(order: ByteOrder, xid: u32, parent: u32) -> Vec<u8> {
        let mut frame = vec![0u8; 36];
        frame[0] = 1;
        frame[2..4].copy_from_slice(&order.put_u16(9));
        frame[4..8].copy_from_slice(&order.put_u32(xid));
        frame[8..12].copy_from_slice(&order.put_u32(parent));
        frame[16..18].copy_from_slice(&order.put_u16(8));
        frame[18..20].copy_from_slice(&order.put_u16(8));
        frame[22..24].copy_from_slice(&order.put_u16(1));
        frame[28..32].copy_from_slice(&order.put_u32(1 << 9));
        frame[32..36].copy_from_slice(&order.put_u32(1));
        frame
    }

    fn resolve_map_decision(server: &mut Server, request: crate::wm::WindowRequest) -> u32 {
        server.resolve_window_v2(&crate::wm::ResolveWindow {
            decision: 1,
            state_mask: 0,
            instance_generation: request.instance_generation,
            request_id: request.request_id,
            window_generation: request.window_generation,
            xid: request.xid,
            x: 0,
            y: 0,
            width: request.width,
            height: request.height,
            state: 0,
            focus: 0,
        })
    }

    /// MapSubwindows with a mixed policy/lifecycle result commits atomically
    /// into Q, P and S; consecutive reads see policy events first, then the
    /// lifecycle notification and finally its frame.
    #[test]
    fn window_request_entry__mixed_batch_fills_q_p_then_s() {
        use std::io::Write;
        let mut server = batch_entry_server(1, 3);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let b = base | 0x11;
        let c = base | 0x12;
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        server.handle_request(id, &override_window_frame(order, c, root));
        // Root children are bottom-to-top; move A, then B above C so the
        // top-down order is B, A, C.
        server.handle_request(id, &configure_stack_frame(order, a));
        server.handle_request(id, &configure_stack_frame(order, b));
        assert_eq!(query_tree_children(&mut server, id), vec![c, a, b]);
        drain_queue(&mut server);

        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(server.process_one(id), "the batch commits in one step");
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 1, 1)
        );
        assert_eq!(
            server.windows.get(&c).map(|window| window.mapped),
            Some(true)
        );
        assert_eq!(
            server.windows.get(&a).map(|window| window.mapped),
            Some(false)
        );
        assert_eq!(
            server.windows.get(&b).map(|window| window.mapped),
            Some(false)
        );

        let first = server.pop_v2_event().expect("queued policy event");
        assert!(
            matches!(&first.event, V2Event::WindowRequest(request) if request.xid == b),
            "the top-down first policy event opened the queue"
        );
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 1, 0)
        );
        let second = server.pop_v2_event().expect("backfilled policy event");
        assert!(
            matches!(&second.event, V2Event::WindowRequest(request) if request.xid == a),
            "the second policy event backfilled the queue ahead of S"
        );
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        let third = server.pop_v2_event().expect("lifecycle notification");
        assert!(
            matches!(&third.event, V2Event::SurfaceUpsert { xid, .. } if *xid == c),
            "the lifecycle notification followed both policy events"
        );
        let fourth = server.pop_v2_event().expect("mapped lifecycle's frame");
        assert!(
            matches!(&fourth.event, V2Event::Frame(frame) if frame.xid == c),
            "the frame followed its UPSERT"
        );
    }

    /// A full queue holds MapSubwindows without BadAlloc; the mapped child's
    /// frame is not policy room and is not re-notified, while draining the
    /// original frame lets one dispatch deliver only the unmapped children.
    #[test]
    fn window_request_entry__full_queue_waits_and_skips_mapped_child() {
        use std::io::Write;
        let mut server = batch_entry_server(1, 3);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let f = base | 0x10;
        let a = base | 0x11;
        let b = base | 0x12;
        map_managed_via_decision(&mut server, id, f);
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        server.handle_request(id, &configure_size_frame(order, f, 16));
        let request = match server.pop_v2_event().expect("resize request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(resolve_map_decision(&mut server, request), crate::wm::V2_OK);
        assert!(matches!(
            server.pop_v2_event().expect("resize UPSERT").event,
            V2Event::SurfaceUpsert { .. }
        ));
        let frame_seq = server.peek_v2_event().expect("frame").sequence;
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        let children = query_tree_children(&mut server, id);
        let expected: Vec<u32> = children
            .iter()
            .rev()
            .copied()
            .filter(|xid| *xid == a || *xid == b)
            .collect();
        assert_eq!(expected.len(), 2);

        let baseline = server.clients.get(&id).expect("client").output.len();
        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(
            !server.process_one(id),
            "a full queue pauses the whole batch without BadAlloc"
        );
        assert!(server.clients.get(&id).is_some_and(|client| client.paused));
        assert_eq!(
            server.clients.get(&id).map(|client| client.output.len()),
            Some(baseline),
            "the paused batch produced no wire reply"
        );
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        assert_eq!(
            server.peek_v2_event().map(|queued| queued.sequence),
            Some(frame_seq)
        );
        assert_eq!(
            server.windows.get(&f).map(|window| window.mapped),
            Some(true)
        );
        assert_eq!(
            server.windows.get(&a).map(|window| window.mapped),
            Some(false)
        );
        assert_eq!(
            server.windows.get(&b).map(|window| window.mapped),
            Some(false)
        );

        let frame = server.pop_v2_event().expect("original frame");
        if let V2Event::Frame(frame) = &frame.event {
            let _ = server.finish_lease_v2(frame.token, -1);
        }
        assert_eq!(server.dispatch(4096), crate::host::Status::Ok);
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1)
        );
        let mut delivered = Vec::new();
        for _ in 0..2 {
            let queued = server.pop_v2_event().expect("policy event");
            match queued.event {
                V2Event::WindowRequest(request) => delivered.push(request.xid),
                other => panic!("expected WINDOW_REQUEST, got {other:?}"),
            }
        }
        assert_eq!(delivered, expected);
        assert!(
            !delivered.contains(&f),
            "the mapped child is not re-notified"
        );
    }

    /// Disconnect cancels the unqueued P remainder immediately while leaving
    /// the already queued request delivered and its original id stale.
    #[test]
    fn window_request_entry__disconnect_drops_p_and_keeps_q_stale() {
        use std::io::Write;
        let mut server = batch_entry_server(1, 3);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let b = base | 0x11;
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        server.handle_request(id, &configure_stack_frame(order, a));
        drain_queue(&mut server);
        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(server.process_one(id));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1)
        );
        server.drop_client(id);
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0),
            "disconnect removes only P immediately"
        );
        let queued = server.pop_v2_event().expect("queued request survives");
        let request = match queued.event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(request.xid, a);
        assert_eq!(
            resolve_map_decision(&mut server, request),
            crate::wm::V2_STALE,
            "the delivered id resolves stale after its client disconnected"
        );
        assert!(server.peek_v2_event().is_none(), "P was not reissued");
    }

    fn queue_mapped_frame(server: &mut Server, id: ClientId, window: u32) {
        let order = ByteOrder::Little;
        map_managed_via_decision(server, id, window);
        server.handle_request(id, &configure_size_frame(order, window, 16));
        let request = match server.pop_v2_event().expect("resize request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(
            resolve_map_decision(server, request),
            crate::wm::V2_OK,
            "the resize request commits"
        );
        assert!(matches!(
            server.pop_v2_event().expect("resize UPSERT").event,
            V2Event::SurfaceUpsert { .. }
        ));
        assert!(matches!(
            server.peek_v2_event().expect("queued frame").event,
            V2Event::Frame(frame) if frame.xid == window
        ));
    }

    fn input_only_window_frame(order: ByteOrder, xid: u32, parent: u32) -> Vec<u8> {
        let mut frame = create_window_frame(order, xid, parent);
        frame[1] = 0;
        frame[22..24].copy_from_slice(&order.put_u16(2));
        frame
    }

    /// `N=1, W=2`: the batch crosses the tight `P <= W - 1` bound, and each
    /// dequeue checks the exact Q/P/S transition.
    #[test]
    fn window_request_entry__single_slot_queue_spills_second_request_to_policy_backlog() {
        use std::io::Write;
        let mut server = batch_entry_server(1, 2);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let b = base | 0x11;
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        drain_queue(&mut server);
        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(server.process_one(id));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1),
            "commit fills Q=1 and P=1 within W-1"
        );
        let first = match server.pop_v2_event().expect("A").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0),
            "P backfills the freed slot immediately"
        );
        let second = match server.pop_v2_event().expect("B").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_ne!(first.xid, second.xid);
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (0, 0, 0)
        );
    }

    /// `N=2, W=3`: an existing FRAME plus the first policy event fill Q and the
    /// second policy event occupies P before the first dequeue.
    #[test]
    fn window_request_entry__existing_frame_policy_events_fill_queue_and_backlog() {
        use std::io::Write;
        let mut server = batch_entry_server(2, 3);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let b = base | 0x11;
        let f = base | 0x12;
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        queue_mapped_frame(&mut server, id, f);
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(server.process_one(id));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (2, 0, 1),
            "existing FRAME + A fill Q=2 while B waits in P=1"
        );
        let frame = server.pop_v2_event().expect("original frame");
        assert!(matches!(&frame.event, V2Event::Frame(frame) if frame.xid == f));
        if let V2Event::Frame(frame) = &frame.event {
            let _ = server.finish_lease_v2(frame.token, -1);
        }
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (2, 0, 0),
            "P backfills the freed slot before the next read"
        );
        assert!(matches!(
            server.pop_v2_event().expect("A").event,
            V2Event::WindowRequest(_)
        ));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        assert!(matches!(
            server.pop_v2_event().expect("B").event,
            V2Event::WindowRequest(_)
        ));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (0, 0, 0)
        );
    }

    /// Destroying a target after commit marks settlement stale but keeps the
    /// committed Q/P delivery order intact.
    #[test]
    fn window_request_entry__post_commit_destroy_keeps_p_delivery() {
        use std::io::Write;
        let mut server = batch_entry_server(1, 2);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let b = base | 0x11;
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        let topdown: Vec<u32> = query_tree_children(&mut server, id)
            .into_iter()
            .rev()
            .filter(|xid| *xid == a || *xid == b)
            .collect();
        assert_eq!(topdown.len(), 2);
        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(server.process_one(id));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1)
        );
        let target = topdown[1];
        server.handle_request(id, &window_frame(order, 4, target));
        assert!(!server.windows.contains_key(&target));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1),
            "target destroy must not delete the committed P record"
        );
        let first = match server.pop_v2_event().expect("first policy event").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(first.xid, topdown[0]);
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        let second = match server
            .pop_v2_event()
            .expect("destroyed target record")
            .event
        {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(second.xid, target);
        assert_eq!(
            resolve_map_decision(&mut server, second),
            crate::wm::V2_STALE,
            "the delivered destroyed-target record resolves stale"
        );
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (0, 0, 0)
        );
    }

    /// Dequeue must not commit cleanup; a paused EOF with unread kernel bytes
    /// is recognized on the first dispatch and cannot release buffered work.
    #[test]
    fn window_request_entry__dequeue_defers_cleanup_and_detects_unread_eof() {
        use std::io::Write;
        use std::net::Shutdown;
        for (label, extra_unread, shutdown) in [
            ("both", false, Shutdown::Both),
            ("both-unread", true, Shutdown::Both),
            ("write-half", false, Shutdown::Write),
            ("write-half-unread", true, Shutdown::Write),
        ] {
            let mut server = batch_entry_server(1, 4);
            let (_xwm, _xwm_peer) = xwm_client(&mut server);
            let (online_id, online_base, _online_peer) = active_client(&mut server);
            let (init_id, init_base, mut init_peer) = active_client(&mut server);
            let order = ByteOrder::Little;
            let root = server.root;
            let a = online_base | 0x10;
            let b = online_base | 0x11;
            let f = online_base | 0x12;
            let aux = init_base | 0x10;
            server.handle_request(online_id, &create_window_frame(order, a, root));
            server.handle_request(online_id, &create_window_frame(order, b, root));
            server.handle_request(init_id, &input_only_window_frame(order, aux, a));
            queue_mapped_frame(&mut server, online_id, f);
            assert!(server.windows.contains_key(&aux));
            init_peer
                .write_all(&window_frame(order, 9, root))
                .expect("write MapSubwindows");
            assert!(server.read_chunk(init_id));
            assert!(
                !server.process_one(init_id),
                "the full queue pauses the uncommitted batch"
            );
            assert!(server
                .clients
                .get(&init_id)
                .is_some_and(|client| client.paused));
            if extra_unread {
                init_peer
                    .write_all(&[43, 0, 1, 0])
                    .expect("write extra unread request");
            }
            init_peer.shutdown(shutdown).expect("shutdown initiator");
            let popped = server.pop_v2_event().expect("original frame");
            assert!(matches!(&popped.event, V2Event::Frame(frame) if frame.xid == f));
            if let V2Event::Frame(frame) = &popped.event {
                let _ = server.finish_lease_v2(frame.token, -1);
            }
            assert!(
                server.windows.contains_key(&aux),
                "dequeue must not commit cleanup (case={label})"
            );
            assert!(
                server.clients.contains_key(&init_id),
                "dequeue must not remove the connection"
            );
            assert_eq!(server.dispatch(4096), crate::host::Status::Ok);
            assert!(
                !server.windows.contains_key(&aux),
                "first dispatch must clean the aux window (case={label})"
            );
            assert!(!server.clients.contains_key(&init_id));
            let drained = drain_and_settle(&mut server);
            assert!(
                !drained
                    .iter()
                    .any(|event| matches!(event, V2Event::WindowRequest(_))),
                "uncommitted input generated policy events (case={label})"
            );
            assert!(server.windows.contains_key(&a) && server.windows.contains_key(&b));
        }
    }

    /// Target destruction after commit keeps the record owned by its
    /// initiator: a later initiator disconnect cancels only the unqueued P
    /// remainder, while the already queued Q record stays deliverable and
    /// resolves stale under its original id.
    #[test]
    fn window_request_entry__post_commit_destroy_then_disconnect_drops_p_keeps_q() {
        use std::io::Write;
        let mut server = batch_entry_server(1, 2);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, mut peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let b = base | 0x11;
        server.handle_request(id, &create_window_frame(order, a, root));
        server.handle_request(id, &create_window_frame(order, b, root));
        let topdown: Vec<u32> = query_tree_children(&mut server, id)
            .into_iter()
            .rev()
            .filter(|xid| *xid == a || *xid == b)
            .collect();
        assert_eq!(topdown.len(), 2);
        peer.write_all(&window_frame(order, 9, root))
            .expect("write MapSubwindows");
        assert!(server.read_chunk(id));
        assert!(server.process_one(id));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1)
        );

        let target = topdown[1];
        server.handle_request(id, &window_frame(order, 4, target));
        assert!(!server.windows.contains_key(&target));
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 1),
            "target destruction keeps both committed records deliverable"
        );

        server.drop_client(id);
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0),
            "initiator disconnect cancels only the unqueued P remainder"
        );
        let queued = server.pop_v2_event().expect("queued request survives");
        let request = match queued.event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(request.xid, topdown[0]);
        assert_eq!(
            resolve_map_decision(&mut server, request),
            crate::wm::V2_STALE,
            "the delivered original id resolves stale"
        );
        assert!(
            server.peek_v2_event().is_none(),
            "the cancelled P record is not reissued"
        );
    }

    /// An ordinary connection with a complete buffered request is processed
    /// before its EOF is cleaned up; only a later dispatch removes it.
    #[test]
    fn ordinary_connection_processes_buffered_request_before_eof_cleanup() {
        use std::io::Write;
        use std::net::Shutdown;
        let mut server = batch_entry_server(1, 3);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (owner, base, _owner_peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let window = base | 0x10;
        server.handle_request(owner, &create_window_frame(order, window, root));
        drain_and_settle(&mut server);

        let (id, _base, mut peer) = active_client(&mut server);
        peer.write_all(&window_frame(order, 4, window))
            .expect("write DestroyWindow");
        assert!(server.read_chunk(id));
        assert!(server
            .clients
            .get(&id)
            .is_some_and(|client| client.decoder.pending_bytes() > 0));
        assert!(!server.clients.get(&id).is_some_and(|client| client.paused));
        peer.shutdown(Shutdown::Both)
            .expect("shutdown ordinary peer");

        assert_eq!(server.dispatch(4096), crate::host::Status::Ok);
        assert!(
            !server.windows.contains_key(&window),
            "the complete buffered request must be dispatched before EOF cleanup"
        );
        assert!(
            !server.clients.contains_key(&id),
            "the same dispatch processes the request before its EOF cleanup"
        );
    }

    /// A stale decision returns STALE before any capacity gate, leaves a
    /// same-XID replacement and the queued frame untouched, and preserves the
    /// normal duplicate NOT_FOUND and live-request LIMIT contracts.
    #[test]
    fn window_request_entry__stale_resolve_precedes_capacity_and_preserves_replacement() {
        let mut server = batch_entry_server(1, 8);
        let (_xwm, _xwm_peer) = xwm_client(&mut server);
        let (id, base, _peer) = active_client(&mut server);
        let order = ByteOrder::Little;
        let root = server.root;
        let a = base | 0x10;
        let f = base | 0x11;
        let c = base | 0x12;
        let d = base | 0x13;
        let g = base | 0x14;

        // A's map request is committed and delivered, but remains pending
        // until the host resolves it.
        server.handle_request(id, &create_window_frame(order, a, root));
        drain_and_settle(&mut server);
        server.handle_request(id, &window_frame(order, 8, a));
        let request_a = match server.pop_v2_event().expect("A map request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(request_a.xid, a);

        // Fill the single queue slot with an unrelated frame while A's
        // request stays pending.
        queue_mapped_frame(&mut server, id, f);
        let frame_seq = server.peek_v2_event().expect("queued frame").sequence;
        let original_identity = server.windows.get(&a).map(|window| window.identity);

        // Destroy A and create a same-XID replacement with distinct policy
        // state; stale resolution must not touch either the replacement or
        // the queued frame.
        server.handle_request(id, &window_frame(order, 4, a));
        assert!(!server.windows.contains_key(&a));
        server.handle_request(id, &create_window_frame(order, a, root));
        let replacement_identity = server.windows.get(&a).map(|window| window.identity);
        assert_ne!(replacement_identity, original_identity);
        server.wm.window_states.insert(
            a,
            crate::wm::WindowPolicyState {
                state: 0x2,
                state_version: 9,
            },
        );
        let replacement_state = server.wm.window_states.get(&a).copied().expect("state");

        assert_eq!(
            resolve_map_decision(&mut server, request_a.clone()),
            crate::wm::V2_STALE,
            "a stale decision must precede the full queue capacity gate"
        );
        assert_eq!(
            resolve_map_decision(&mut server, request_a.clone()),
            crate::wm::V2_STALE,
            "retrying the same stale decision stays STALE"
        );
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0),
            "stale resolution must not consume or add queued events"
        );
        assert_eq!(
            server.peek_v2_event().map(|queued| queued.sequence),
            Some(frame_seq),
            "the queued event sequence is unchanged"
        );
        assert_eq!(
            server.windows.get(&a).map(|window| window.identity),
            replacement_identity,
            "the same-XID replacement window survives stale resolution"
        );
        let after_state = server
            .wm
            .window_states
            .get(&a)
            .copied()
            .expect("replacement state");
        assert_eq!(
            (after_state.state, after_state.state_version),
            (replacement_state.state, replacement_state.state_version),
            "stale resolution must not clear the replacement's policy state"
        );
        drain_and_settle(&mut server);

        // A normally settled request still answers NOT_FOUND on repeat.
        server.handle_request(id, &create_window_frame(order, c, root));
        drain_and_settle(&mut server);
        server.handle_request(id, &window_frame(order, 8, c));
        let request_c = match server.pop_v2_event().expect("C map request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        assert_eq!(
            resolve_map_decision(&mut server, request_c.clone()),
            crate::wm::V2_OK
        );
        assert_eq!(
            resolve_map_decision(&mut server, request_c.clone()),
            crate::wm::V2_NOT_FOUND,
            "a settled request is no longer pending"
        );
        drain_and_settle(&mut server);

        // A live request still obeys the capacity gate and is not consumed.
        server.handle_request(id, &create_window_frame(order, d, root));
        drain_and_settle(&mut server);
        server.handle_request(id, &window_frame(order, 8, d));
        let request_d = match server.pop_v2_event().expect("D map request").event {
            V2Event::WindowRequest(request) => request,
            other => panic!("expected WINDOW_REQUEST, got {other:?}"),
        };
        queue_mapped_frame(&mut server, id, g);
        let live_frame_seq = server.peek_v2_event().expect("queued live frame").sequence;
        assert_eq!(
            resolve_map_decision(&mut server, request_d.clone()),
            crate::wm::V2_LIMIT,
            "a live request under back-pressure still answers LIMIT"
        );
        assert_eq!(
            (
                server.dequeueable_events(),
                server.backlog_events(),
                server.policy_backlog_events()
            ),
            (1, 0, 0)
        );
        assert_eq!(
            server.peek_v2_event().map(|queued| queued.sequence),
            Some(live_frame_seq)
        );
        drain_and_settle(&mut server);
        assert_eq!(
            resolve_map_decision(&mut server, request_d.clone()),
            crate::wm::V2_OK,
            "the live request remained pending and commits after draining"
        );
    }
}

#[cfg(test)]
mod arc_plan_tests {
    use super::*;

    /// The fixed arc's raster pixels never meet the clip cell that its
    /// bounding box overlaps, so a plan filtered by real pixels is empty
    /// there while a bounding-box plan is not (C-46, C-79).
    #[test]
    fn arc_pixels_miss_the_intersecting_clip_cell() {
        let arcs = [Arc {
            x: 3,
            y: 1,
            width: 6,
            height: 4,
            angle1: 0,
            angle2: 90 * 64,
        }];
        let whole = crate::region::Region::from_rect(crate::region::RegionRect::new(0, 0, 12, 6));
        let painted = arc_paint_pixels(&arcs, 12, 6, &whole);
        assert!(
            !painted.is_empty(),
            "the arc raster must paint somewhere for this observation to mean anything"
        );
        assert!(
            !painted.iter().any(|(x, y)| *x == 3 && *y == 1),
            "no arc pixel may land in the clip cell (3,1): {painted:?}"
        );
        let bbox = crate::region::Region::from_rect(crate::region::RegionRect::new(3, 1, 6, 4));
        let clip = crate::region::Region::from_rect(crate::region::RegionRect::new(3, 1, 1, 1));
        assert!(
            !bbox.intersect(&clip).is_empty(),
            "the bounding box and the clip must overlap for this observation to mean anything"
        );
        // The same arc scanned only inside the clip cell finds nothing, and
        // the scan is bounded by that cell rather than by the arc's box.
        let inside_clip = arc_paint_pixels(&arcs, 12, 6, &clip);
        assert!(
            inside_clip.is_empty(),
            "the bounded scan may only report pixels inside the planned area: {inside_clip:?}"
        );
    }

    /// A huge arc whose planned area is tiny must cost the planned area, not
    /// the bounding box: the bounded scan can never return more pixels than
    /// the area holds, while a full-box scan returns orders of magnitude more.
    #[test]
    fn arc_scan_is_bounded_by_the_planned_area() {
        let arcs = [Arc {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
            angle1: 0,
            angle2: 360 * 64,
        }];
        let area = crate::region::Region::from_rect(crate::region::RegionRect::new(150, 100, 3, 3));
        let painted = arc_paint_pixels(&arcs, 640, 480, &area);
        assert!(
            painted.len() <= 9,
            "the bounded scan returned {} pixels for a 3x3 planned area",
            painted.len()
        );
        for (x, y) in &painted {
            assert!(
                (150..153).contains(x) && (100..103).contains(y),
                "the bounded scan left the planned area at ({x},{y})"
            );
        }
        let whole =
            crate::region::Region::from_rect(crate::region::RegionRect::new(0, 0, 640, 480));
        let full = arc_paint_pixels(&arcs, 640, 480, &whole);
        assert!(
            full.len() > painted.len(),
            "the full-box scan must see more pixels than the bounded one"
        );
    }
}
