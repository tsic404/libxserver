//! Independent RENDER glyph wire layout (C-62, C-208–C-210).
//!
//! Requests are assembled from fixed offsets and the 0.11 glyph-element
//! record; nothing here calls the libxserver codecs, so a codec defect cannot
//! hide behind the same encoder.

use crate::wirebytes::{Order, Raw};

/// The advertised Direct A8 format ID (C-63).
pub const FORMAT_A8: u32 = 2;
/// A known but non-glyph format.
pub const FORMAT_XRGB24: u32 = 3;

pub const OP_DST: u8 = 2;
pub const OP_OVER: u8 = 3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics {
    pub width: u16,
    pub height: u16,
    pub x: i16,
    pub y: i16,
    pub x_off: i16,
    pub y_off: i16,
}

impl Metrics {
    /// Rows padded to four bytes (C-208).
    pub fn padded_bytes(&self) -> usize {
        (self.width as usize).div_ceil(4) * 4 * self.height as usize
    }
}

pub fn create_glyph_set(order: Order, major: u8, gsid: u32, format: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(17)
        .u16(order, 3)
        .u32(order, gsid)
        .u32(order, format)
        .done()
}

pub fn free_glyph_set(order: Order, major: u8, glyphset: u32) -> Vec<u8> {
    Raw::new()
        .u8(major)
        .u8(19)
        .u16(order, 2)
        .u32(order, glyphset)
        .done()
}

/// One collected upload entry: ID, metrics and already padded image rows.
#[derive(Clone, Copy, Debug)]
pub struct Upload<'a> {
    pub id: u32,
    pub metrics: Metrics,
    pub image: &'a [u8],
}

pub fn add_glyphs(order: Order, major: u8, glyphset: u32, uploads: &[Upload<'_>]) -> Vec<u8> {
    let mut body = Raw::new()
        .u32(order, glyphset)
        .u32(order, uploads.len() as u32);
    for upload in uploads {
        body = body.u32(order, upload.id);
    }
    for upload in uploads {
        body = body
            .u16(order, upload.metrics.width)
            .u16(order, upload.metrics.height)
            .i16(order, upload.metrics.x)
            .i16(order, upload.metrics.y)
            .i16(order, upload.metrics.x_off)
            .i16(order, upload.metrics.y_off);
    }
    for upload in uploads {
        body = body.raw(upload.image);
    }
    frame(order, major, 20, &body.done())
}

pub fn free_glyphs(order: Order, major: u8, glyphset: u32, glyphs: &[u32]) -> Vec<u8> {
    let mut body = Raw::new().u32(order, glyphset);
    for glyph in glyphs {
        body = body.u32(order, *glyph);
    }
    frame(order, major, 22, &body.done())
}

#[derive(Clone, Debug)]
pub enum Element {
    /// A run of 8-bit glyph IDs with signed deltas.
    Glyphs8 { dx: i16, dy: i16, ids: Vec<u8> },
    /// A run of 16-bit glyph IDs with signed deltas.
    Glyphs16 { dx: i16, dy: i16, ids: Vec<u16> },
    /// A run of 32-bit glyph IDs with signed deltas.
    Glyphs32 { dx: i16, dy: i16, ids: Vec<u32> },
    /// A glyph-set switch; IDs are always big-endian (RENDER 0.11).
    Switch(u32),
}

impl Element {
    fn glyph_bytes(&self) -> usize {
        match self {
            Self::Glyphs8 { ids, .. } => ids.len(),
            Self::Glyphs16 { ids, .. } => ids.len() * 2,
            Self::Glyphs32 { ids, .. } => ids.len() * 4,
            Self::Switch(_) => 4,
        }
    }
}

/// `CompositeGlyphs8` (23), `CompositeGlyphs16` (24) or `CompositeGlyphs32`
/// (25) from the same element list; each minor selects its ID width.
#[allow(clippy::too_many_arguments)]
pub fn composite_glyphs(
    order: Order,
    major: u8,
    minor: u8,
    op: u8,
    src: u32,
    dst: u32,
    mask_format: u32,
    glyphset: u32,
    src_x: i16,
    src_y: i16,
    elements: &[Element],
) -> Vec<u8> {
    let mut body = Raw::new()
        .u8(op)
        .pad(3)
        .u32(order, src)
        .u32(order, dst)
        .u32(order, mask_format)
        .u32(order, glyphset)
        .i16(order, src_x)
        .i16(order, src_y);
    for element in elements {
        let glyph_bytes = element.glyph_bytes();
        match element {
            Element::Glyphs8 { dx, dy, ids } => {
                body = body
                    .u8(ids.len() as u8)
                    .pad(3)
                    .i16(order, *dx)
                    .i16(order, *dy);
                for id in ids {
                    body = body.u8(*id);
                }
            }
            Element::Glyphs16 { dx, dy, ids } => {
                body = body
                    .u8(ids.len() as u8)
                    .pad(3)
                    .i16(order, *dx)
                    .i16(order, *dy);
                for id in ids {
                    body = body.u16(order, *id);
                }
            }
            Element::Glyphs32 { dx, dy, ids } => {
                body = body
                    .u8(ids.len() as u8)
                    .pad(3)
                    .i16(order, *dx)
                    .i16(order, *dy);
                for id in ids {
                    body = body.u32(order, *id);
                }
            }
            Element::Switch(set) => {
                body = body.u8(0xff).pad(3).i16(order, 0).i16(order, 0);
                // Contained glyph sets are most-significant-byte first.
                body = body.u32(Order::Be, *set);
            }
        }
        let pad = (4 - (glyph_bytes % 4)) % 4;
        body = body.pad(pad);
    }
    frame(order, major, minor, &body.done())
}

/// Wrap a request body so framing tests can truncate or extend it.
pub fn frame(order: Order, major: u8, minor: u8, body: &[u8]) -> Vec<u8> {
    // The length field counts the four-byte header too.
    let units = 1 + body.len() / 4;
    Raw::new()
        .u8(major)
        .u8(minor)
        .u16(order, units as u16)
        .raw(body)
        .done()
}

/// Drop complete four-byte units from the end of a well-formed request and
/// re-declare the shortened length, so the frame stays deliverable while its
/// declared records no longer fit.
pub fn drop_units(order: Order, request: &[u8], units: usize) -> Vec<u8> {
    let keep = request.len() - units * 4;
    let mut shortened = request[..keep].to_vec();
    let declared = (keep / 4) as u16;
    shortened[2..4].copy_from_slice(&order.put_u16(declared));
    shortened
}

/// Pack one A8 glyph image: each row contributes `width` coverage bytes and
/// the row pad byte is nonzero to prove padding is ignored.
#[allow(clippy::too_many_arguments)]
pub fn padded_image(width: u16, height: u16, coverage: &[u8], pad_byte: u8) -> Vec<u8> {
    let row = (width as usize).div_ceil(4) * 4;
    let mut image = vec![pad_byte; row * height as usize];
    for v in 0..height as usize {
        for u in 0..width as usize {
            image[v * row + u] = coverage[v * width as usize + u];
        }
    }
    image
}
