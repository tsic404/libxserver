//! Independent RANDR 1.6 wire fixtures and parsers (C-114-C-125).
//!
//! Requests are assembled and replies decoded from fixed byte offsets here;
//! the tests never call the library's own codecs.

use xserver_core::{Server, ENABLED_RANDR};

use crate::session::{server_with_extensions, ErrorPacket};
use crate::wirebytes::{Order, Raw};

// Request minors.
pub const QUERY_VERSION: u8 = 0;
pub const SELECT_INPUT: u8 = 4;
pub const GET_SCREEN_INFO: u8 = 5;
pub const GET_SCREEN_SIZE_RANGE: u8 = 6;
pub const GET_SCREEN_RESOURCES: u8 = 8;
pub const GET_OUTPUT_INFO: u8 = 9;
pub const LIST_OUTPUT_PROPERTIES: u8 = 10;
pub const QUERY_OUTPUT_PROPERTY: u8 = 11;
pub const GET_OUTPUT_PROPERTY: u8 = 15;
pub const GET_CRTC_INFO: u8 = 20;
pub const GET_CRTC_GAMMA_SIZE: u8 = 22;
pub const GET_CRTC_GAMMA: u8 = 23;
pub const GET_SCREEN_RESOURCES_CURRENT: u8 = 25;
pub const GET_CRTC_TRANSFORM: u8 = 27;
pub const GET_PANNING: u8 = 28;
pub const GET_OUTPUT_PRIMARY: u8 = 31;
pub const GET_MONITORS: u8 = 42;

pub const ADMITTED_MINORS: [u8; 17] =
    [0, 4, 5, 6, 8, 9, 10, 11, 15, 20, 22, 23, 25, 27, 28, 31, 42];

/// The 28 XML minors outside the subset plus a few unknown minors.
pub const EXCLUDED_MINORS: [u8; 28] = [
    2, 7, 12, 13, 14, 16, 17, 18, 19, 21, 24, 26, 29, 30, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41,
    43, 44, 45, 46,
];

pub const ROTATE_0: u16 = 1;
pub const SUCCESS: u8 = 0;
pub const INVALID_CONFIG_TIME: u8 = 1;

pub fn server() -> Server {
    server_with_extensions(ENABLED_RANDR)
}

/// Query the extension name and return `(major, first_event, first_error)`.
pub fn identity(
    client: &mut crate::session::Client,
    server: &mut Server,
    order: Order,
) -> Result<(u8, u8, u8), String> {
    crate::session::extension_identity(client, server, order, b"RANDR")
        .ok_or_else(|| format!("{order:?} RANDR was not advertised"))
}

pub fn request(order: Order, major: u8, minor: u8, units: u16, body: Raw) -> Vec<u8> {
    let body = body.done();
    Raw::new()
        .u8(major)
        .u8(minor)
        .u16(order, units)
        .raw(&body)
        .done()
}

/// A well-framed request for an excluded minor: four units of zero body.
pub fn excluded_request(order: Order, major: u8, minor: u8) -> Vec<u8> {
    Raw::new().u8(major).u8(minor).u16(order, 4).pad(12).done()
}

pub fn query_version(order: Order, major: u8, offered_major: u32, offered_minor: u32) -> Vec<u8> {
    request(
        order,
        major,
        QUERY_VERSION,
        3,
        Raw::new()
            .u32(order, offered_major)
            .u32(order, offered_minor),
    )
}

pub fn select_input(order: Order, major: u8, window: u32, enable: u16) -> Vec<u8> {
    request(
        order,
        major,
        SELECT_INPUT,
        3,
        Raw::new().u32(order, window).u16(order, enable).pad(2),
    )
}

pub fn get_screen_info(order: Order, major: u8, window: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_SCREEN_INFO,
        2,
        Raw::new().u32(order, window),
    )
}

pub fn get_screen_size_range(order: Order, major: u8, window: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_SCREEN_SIZE_RANGE,
        2,
        Raw::new().u32(order, window),
    )
}

pub fn get_screen_resources(order: Order, major: u8, window: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_SCREEN_RESOURCES,
        2,
        Raw::new().u32(order, window),
    )
}

pub fn get_screen_resources_current(order: Order, major: u8, window: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_SCREEN_RESOURCES_CURRENT,
        2,
        Raw::new().u32(order, window),
    )
}

pub fn get_output_info(order: Order, major: u8, output: u32, stamp: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_OUTPUT_INFO,
        3,
        Raw::new().u32(order, output).u32(order, stamp),
    )
}

pub fn list_output_properties(order: Order, major: u8, output: u32) -> Vec<u8> {
    request(
        order,
        major,
        LIST_OUTPUT_PROPERTIES,
        2,
        Raw::new().u32(order, output),
    )
}

pub fn query_output_property(order: Order, major: u8, output: u32, property: u32) -> Vec<u8> {
    request(
        order,
        major,
        QUERY_OUTPUT_PROPERTY,
        3,
        Raw::new().u32(order, output).u32(order, property),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn get_output_property(
    order: Order,
    major: u8,
    output: u32,
    property: u32,
    type_: u32,
    long_offset: u32,
    long_length: u32,
    delete: u8,
    pending: u8,
) -> Vec<u8> {
    request(
        order,
        major,
        GET_OUTPUT_PROPERTY,
        7,
        Raw::new()
            .u32(order, output)
            .u32(order, property)
            .u32(order, type_)
            .u32(order, long_offset)
            .u32(order, long_length)
            .u8(delete)
            .u8(pending)
            .pad(2),
    )
}

pub fn get_crtc_info(order: Order, major: u8, crtc: u32, stamp: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_CRTC_INFO,
        3,
        Raw::new().u32(order, crtc).u32(order, stamp),
    )
}

pub fn get_crtc_gamma_size(order: Order, major: u8, crtc: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_CRTC_GAMMA_SIZE,
        2,
        Raw::new().u32(order, crtc),
    )
}

pub fn get_crtc_gamma(order: Order, major: u8, crtc: u32) -> Vec<u8> {
    request(order, major, GET_CRTC_GAMMA, 2, Raw::new().u32(order, crtc))
}

pub fn get_crtc_transform(order: Order, major: u8, crtc: u32) -> Vec<u8> {
    // The request body is only the CRTC; it is two wire units (C-124).
    request(
        order,
        major,
        GET_CRTC_TRANSFORM,
        2,
        Raw::new().u32(order, crtc),
    )
}

pub fn get_panning(order: Order, major: u8, crtc: u32) -> Vec<u8> {
    request(order, major, GET_PANNING, 2, Raw::new().u32(order, crtc))
}

pub fn get_output_primary(order: Order, major: u8, window: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_OUTPUT_PRIMARY,
        2,
        Raw::new().u32(order, window),
    )
}

pub fn get_monitors(order: Order, major: u8, window: u32, get_active: u8) -> Vec<u8> {
    request(
        order,
        major,
        GET_MONITORS,
        3,
        Raw::new().u32(order, window).u8(get_active).pad(3),
    )
}

/// A cursor over one reply's independent byte offsets.
struct Reply<'a> {
    bytes: &'a [u8],
    order: Order,
    position: usize,
}

impl<'a> Reply<'a> {
    fn new(order: Order, bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            order,
            position: 8,
        }
    }

    fn at(order: Order, bytes: &'a [u8], position: usize) -> Self {
        Self {
            bytes,
            order,
            position,
        }
    }

    fn u8(&mut self) -> u8 {
        let value = self.bytes[self.position];
        self.position += 1;
        value
    }

    fn u16(&mut self) -> u16 {
        let pair = [self.bytes[self.position], self.bytes[self.position + 1]];
        self.position += 2;
        self.order.u16(&pair)
    }

    fn i16(&mut self) -> i16 {
        self.u16() as i16
    }

    fn u32(&mut self) -> u32 {
        let four = [
            self.bytes[self.position],
            self.bytes[self.position + 1],
            self.bytes[self.position + 2],
            self.bytes[self.position + 3],
        ];
        self.position += 4;
        self.order.u32(&four)
    }

    fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    fn skip(&mut self, count: usize) {
        self.position += count;
    }
}

pub fn reply_length(order: Order, reply: &[u8]) -> usize {
    32 + order.u32(&reply[4..8]) as usize * 4
}

#[derive(Debug)]
pub struct ScreenInfo {
    pub rotations: u8,
    pub root: u32,
    pub timestamp: u32,
    pub config_timestamp: u32,
    pub n_sizes: u16,
    pub size_id: u16,
    pub rotation: u16,
    pub rate: u16,
    pub n_info: u16,
    pub sizes: Vec<(u16, u16, u16, u16)>,
    pub rates: Vec<u16>,
}

pub fn screen_info(order: Order, reply: &[u8]) -> ScreenInfo {
    let rotations = reply[1];
    let mut head = Reply::new(order, reply);
    let root = head.u32();
    let timestamp = head.u32();
    let config_timestamp = head.u32();
    let n_sizes = head.u16();
    let size_id = head.u16();
    let rotation = head.u16();
    let rate = head.u16();
    let n_info = head.u16();
    head.skip(2);
    let mut sizes = Vec::new();
    for _ in 0..n_sizes {
        let width = head.u16();
        let height = head.u16();
        let mwidth = head.u16();
        let mheight = head.u16();
        sizes.push((width, height, mwidth, mheight));
    }
    let mut rates = Vec::new();
    for _ in 0..n_info.saturating_sub(n_sizes) {
        let count = head.u16();
        rates.push(count);
        head.skip(usize::from(count) * 2);
    }
    ScreenInfo {
        rotations,
        root,
        timestamp,
        config_timestamp,
        n_sizes,
        size_id,
        rotation,
        rate,
        n_info,
        sizes,
        rates,
    }
}

#[derive(Debug)]
pub struct ModeInfo {
    pub id: u32,
    pub width: u16,
    pub height: u16,
    pub dot_clock: u32,
    pub hsync_start: u16,
    pub hsync_end: u16,
    pub htotal: u16,
    pub hskew: u16,
    pub vsync_start: u16,
    pub vsync_end: u16,
    pub vtotal: u16,
    pub name_len: u16,
    pub mode_flags: u32,
}

#[derive(Debug)]
pub struct Resources {
    pub timestamp: u32,
    pub config_timestamp: u32,
    pub crtcs: Vec<u32>,
    pub outputs: Vec<u32>,
    pub modes: Vec<ModeInfo>,
    pub names: Vec<u8>,
}

pub fn resources(order: Order, reply: &[u8]) -> Resources {
    let mut head = Reply::new(order, reply);
    let timestamp = head.u32();
    let config_timestamp = head.u32();
    let num_crtcs = head.u16() as usize;
    let num_outputs = head.u16() as usize;
    let num_modes = head.u16() as usize;
    let names_len = head.u16() as usize;
    head.skip(8);
    let mut crtcs = Vec::with_capacity(num_crtcs);
    for _ in 0..num_crtcs {
        crtcs.push(head.u32());
    }
    let mut outputs = Vec::with_capacity(num_outputs);
    for _ in 0..num_outputs {
        outputs.push(head.u32());
    }
    let mut modes = Vec::with_capacity(num_modes);
    for _ in 0..num_modes {
        modes.push(ModeInfo {
            id: head.u32(),
            width: head.u16(),
            height: head.u16(),
            dot_clock: head.u32(),
            hsync_start: head.u16(),
            hsync_end: head.u16(),
            htotal: head.u16(),
            hskew: head.u16(),
            vsync_start: head.u16(),
            vsync_end: head.u16(),
            vtotal: head.u16(),
            name_len: head.u16(),
            mode_flags: head.u32(),
        });
    }
    let mut names = Vec::with_capacity(names_len);
    for _ in 0..names_len {
        names.push(head.u8());
    }
    Resources {
        timestamp,
        config_timestamp,
        crtcs,
        outputs,
        modes,
        names,
    }
}

#[derive(Debug)]
pub struct OutputInfo {
    pub status: u8,
    pub timestamp: u32,
    pub crtc: u32,
    pub mm_width: u32,
    pub mm_height: u32,
    pub connection: u8,
    pub subpixel_order: u8,
    pub num_preferred: u16,
    pub crtcs: Vec<u32>,
    pub modes: Vec<u32>,
    pub clones: Vec<u32>,
    pub name: Vec<u8>,
}

pub fn output_info(order: Order, reply: &[u8]) -> OutputInfo {
    let status = reply[1];
    let mut head = Reply::new(order, reply);
    let timestamp = head.u32();
    let crtc = head.u32();
    let mm_width = head.u32();
    let mm_height = head.u32();
    let connection = head.u8();
    let subpixel_order = head.u8();
    let num_crtcs = head.u16() as usize;
    let num_modes = head.u16() as usize;
    let num_preferred = head.u16();
    let num_clones = head.u16() as usize;
    let name_len = head.u16() as usize;
    let mut crtcs = Vec::with_capacity(num_crtcs);
    for _ in 0..num_crtcs {
        crtcs.push(head.u32());
    }
    let mut modes = Vec::with_capacity(num_modes);
    for _ in 0..num_modes {
        modes.push(head.u32());
    }
    let mut clones = Vec::with_capacity(num_clones);
    for _ in 0..num_clones {
        clones.push(head.u32());
    }
    let mut name = Vec::with_capacity(name_len);
    for _ in 0..name_len {
        name.push(head.u8());
    }
    OutputInfo {
        status,
        timestamp,
        crtc,
        mm_width,
        mm_height,
        connection,
        subpixel_order,
        num_preferred,
        crtcs,
        modes,
        clones,
        name,
    }
}

#[derive(Debug)]
pub struct CrtcInfo {
    pub status: u8,
    pub timestamp: u32,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub mode: u32,
    pub rotation: u16,
    pub rotations: u16,
    pub outputs: Vec<u32>,
    pub possible: Vec<u32>,
}

pub fn crtc_info(order: Order, reply: &[u8]) -> CrtcInfo {
    let status = reply[1];
    let mut head = Reply::new(order, reply);
    let timestamp = head.u32();
    let x = head.i16();
    let y = head.i16();
    let width = head.u16();
    let height = head.u16();
    let mode = head.u32();
    let rotation = head.u16();
    let rotations = head.u16();
    let num_outputs = head.u16() as usize;
    let num_possible = head.u16() as usize;
    let mut outputs = Vec::with_capacity(num_outputs);
    for _ in 0..num_outputs {
        outputs.push(head.u32());
    }
    let mut possible = Vec::with_capacity(num_possible);
    for _ in 0..num_possible {
        possible.push(head.u32());
    }
    CrtcInfo {
        status,
        timestamp,
        x,
        y,
        width,
        height,
        mode,
        rotation,
        rotations,
        outputs,
        possible,
    }
}

#[derive(Debug)]
pub struct OutputProperty {
    pub format: u8,
    pub type_: u32,
    pub bytes_after: u32,
    pub num_items: u32,
    pub data: Vec<u8>,
}

pub fn output_property(order: Order, reply: &[u8]) -> OutputProperty {
    let format = reply[1];
    let mut head = Reply::new(order, reply);
    let type_ = head.u32();
    let bytes_after = head.u32();
    let num_items = head.u32();
    head.skip(12);
    let data = reply[head.position..].to_vec();
    OutputProperty {
        format,
        type_,
        bytes_after,
        num_items,
        data,
    }
}

#[derive(Debug)]
pub struct Transform {
    pub pending: [i32; 9],
    pub has_transforms: u8,
    pub current: [i32; 9],
    pub pending_len: u16,
    pub pending_nparams: u16,
    pub current_len: u16,
    pub current_nparams: u16,
}

pub fn transform(order: Order, reply: &[u8]) -> Transform {
    let mut head = Reply::new(order, reply);
    let mut pending = [0i32; 9];
    for value in &mut pending {
        *value = head.i32();
    }
    let has_transforms = head.u8();
    head.skip(3);
    let mut current = [0i32; 9];
    for value in &mut current {
        *value = head.i32();
    }
    head.skip(4);
    let pending_len = head.u16();
    let pending_nparams = head.u16();
    let current_len = head.u16();
    let current_nparams = head.u16();
    Transform {
        pending,
        has_transforms,
        current,
        pending_len,
        pending_nparams,
        current_len,
        current_nparams,
    }
}

#[derive(Debug)]
pub struct Panning {
    pub status: u8,
    pub timestamp: u32,
    pub fields: [u16; 8],
    pub borders: [i16; 4],
}

pub fn panning(order: Order, reply: &[u8]) -> Panning {
    let status = reply[1];
    let mut head = Reply::new(order, reply);
    let timestamp = head.u32();
    let mut fields = [0u16; 8];
    for value in &mut fields {
        *value = head.u16();
    }
    let mut borders = [0i16; 4];
    for value in &mut borders {
        *value = head.i16();
    }
    Panning {
        status,
        timestamp,
        fields,
        borders,
    }
}

#[derive(Debug)]
pub struct Monitor {
    pub name: u32,
    pub primary: u8,
    pub automatic: u8,
    pub outputs: Vec<u32>,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub mm_width: u32,
    pub mm_height: u32,
}

#[derive(Debug)]
pub struct Monitors {
    pub timestamp: u32,
    pub n_monitors: u32,
    pub n_outputs: u32,
    pub monitors: Vec<Monitor>,
}

pub fn monitors(order: Order, reply: &[u8]) -> Monitors {
    let mut head = Reply::new(order, reply);
    let timestamp = head.u32();
    let n_monitors = head.u32();
    let n_outputs = head.u32();
    head.skip(12);
    let mut monitors = Vec::new();
    for _ in 0..n_monitors {
        let name = head.u32();
        let primary = head.u8();
        let automatic = head.u8();
        let count = head.u16() as usize;
        let x = head.i16();
        let y = head.i16();
        let width = head.u16();
        let height = head.u16();
        let mm_width = head.u32();
        let mm_height = head.u32();
        let mut outputs = Vec::with_capacity(count);
        for _ in 0..count {
            outputs.push(head.u32());
        }
        monitors.push(Monitor {
            name,
            primary,
            automatic,
            outputs,
            x,
            y,
            width,
            height,
            mm_width,
            mm_height,
        });
    }
    Monitors {
        timestamp,
        n_monitors,
        n_outputs,
        monitors,
    }
}

/// Read the `num_atoms` list of `ListOutputProperties`.
pub fn output_property_atoms(order: Order, reply: &[u8]) -> Vec<u32> {
    let count = order.u16(&reply[8..10]) as usize;
    let mut head = Reply::at(order, reply, 32);
    let mut atoms = Vec::with_capacity(count);
    for _ in 0..count {
        atoms.push(head.u32());
    }
    atoms
}

/// Send one `QueryOutputProperty` and return its error envelope.
pub fn expect_error(
    client: &mut crate::session::Client,
    server: &mut Server,
    request: &[u8],
) -> ErrorPacket {
    crate::session::expect_error(client, server, request)
}
