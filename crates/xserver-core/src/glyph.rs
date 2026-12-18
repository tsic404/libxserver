//! RENDER glyph sets and glyph composition (C-62, C-70, C-208–C-210).
//!
//! A glyph set is a per-owner container of A8 coverage keyed by client glyph
//! IDs; the images are allocated once and shared with the request that draws
//! them.  Composition validates the whole element stream, the glyph set and
//! every glyph before the first write, so a rejected request leaves pixels,
//! storage and damage untouched (C-210).

use std::collections::BTreeMap;
use std::rc::Rc;

use xserver_wire::generated::core::{
    ERROR_ALLOC, ERROR_DRAWABLE, ERROR_IDCHOICE, ERROR_IMPLEMENTATION, ERROR_MATCH, ERROR_REQUEST,
};
use xserver_wire::glyph::{
    decode_add_glyphs_request, decode_composite_glyphs_request, decode_create_glyph_set_request,
    decode_free_glyph_set_request, decode_free_glyphs_request, CompositeGlyphsRequest,
    GlyphCommand, GlyphInfo,
};
use xserver_wire::ByteOrder;

use crate::region::RegionRect;
use crate::render::{
    operator_defined, Picture, PictureSource, RenderFormat, Sample, OP_OVER, PICT_FORMAT_OFFSET,
    PICT_OP_OFFSET,
};
use crate::server::{owns_xid, ClientId, Server};

/// Error-base offsets for `GlyphSet` and `Glyph` (C-70).
const GLYPH_SET_OFFSET: u8 = 3;
const GLYPH_OFFSET: u8 = 4;

/// Glyph sets one connection may hold (C-25).
const GLYPH_SET_LIMIT: usize = 256;

/// Bytes charged for one glyph entry: its metrics plus padded pixels (C-25).
const GLYPH_ENTRY_BYTES: usize = 12;

/// One stored A8 glyph. `image` holds rows padded to four bytes; padding is
/// not coverage (C-208).
pub(crate) struct Glyph {
    pub(crate) info: GlyphInfo,
    pub(crate) image: Vec<u8>,
}

impl Glyph {
    fn charged_bytes(&self) -> usize {
        GLYPH_ENTRY_BYTES + self.image.len()
    }

    fn pixels(&self) -> u64 {
        u64::from(self.info.width) * u64::from(self.info.height)
    }

    fn row_bytes(&self) -> usize {
        (self.info.width as usize).div_ceil(4) * 4
    }
    /// Coverage of one sub-rectangle, addressed by its offset inside the
    /// glyph; row padding is skipped (C-208).
    fn coverage(&self, offset_x: usize, offset_y: usize, width: u16, height: u16) -> Vec<u16> {
        let row_bytes = self.row_bytes();
        let mut coverage = Vec::with_capacity(width as usize * height as usize);
        for v in 0..usize::from(height) {
            let start = (offset_y + v) * row_bytes + offset_x;
            for byte in &self.image[start..start + usize::from(width)] {
                coverage.push(u16::from(*byte) * 0x101);
            }
        }
        coverage
    }
}

/// Where one glyph is drawn and how far the pen moves afterwards, both in
/// wide coordinates (C-209).
fn place_glyph(pen: (i64, i64), info: &GlyphInfo) -> ((i64, i64), (i64, i64)) {
    let origin = (pen.0 - i64::from(info.x), pen.1 - i64::from(info.y));
    let advanced = (pen.0 + i64::from(info.x_off), pen.1 + i64::from(info.y_off));
    (origin, advanced)
}

/// One glyph rectangle clipped to the drawable, in wide coordinates so a long
/// signed pen cannot overflow before the write decision (C-209).
fn clip_rect(
    x: i64,
    y: i64,
    width: u16,
    height: u16,
    drawable_width: i32,
    drawable_height: i32,
) -> Option<(i64, i64, i64, i64)> {
    let right = x.checked_add(i64::from(width))?;
    let bottom = y.checked_add(i64::from(height))?;
    let left = x.max(0);
    let top = y.max(0);
    let right = right.min(i64::from(drawable_width));
    let bottom = bottom.min(i64::from(drawable_height));
    if right <= left || bottom <= top {
        return None;
    }
    Some((left, top, right, bottom))
}

/// Temporary pixel storage one planned glyph holds: an 8-byte `Sample` and a
/// 2-byte coverage value, charged as whole four-byte units (C-25).
fn planned_pixel_units(pixels: u64) -> u64 {
    // 8 + 2 bytes per pixel is 2.5 units of four bytes; round up to 3.
    pixels.saturating_mul(3)
}

/// Whether the planned glyph scratch fits an instance byte bound (C-25).
fn planned_scratch_allowed(pixels: u64, limit_bytes: usize) -> bool {
    planned_pixel_units(pixels).saturating_mul(4) <= limit_bytes as u64
}

/// Destination rectangles a composition actually writes: nonzero coverage, a
/// non-transparent sample and the destination clip (C-79, C-209). A request
/// that qualifies no pixel reports no damage.
fn write_runs<F>(
    left: i32,
    top: i32,
    width: u16,
    height: u16,
    coverage: &[u16],
    samples: &[Option<Sample>],
    clip: &F,
) -> Vec<RegionRect>
where
    F: Fn(i32, i32) -> bool,
{
    let row = width as usize;
    let mut rects = Vec::new();
    for y in 0..height as usize {
        let mut run: Option<i32> = None;
        for x in 0..=row {
            let inside = x < row
                && coverage[y * row + x] != 0
                && samples[y * row + x].is_some_and(|sample| sample.alpha != 0)
                && clip(left + x as i32, top + y as i32);
            match (run, inside) {
                (None, true) => run = Some(x as i32),
                (Some(start), false) => {
                    rects.push(RegionRect::new(
                        left + start,
                        top + y as i32,
                        (x as i32 - start) as u32,
                        1,
                    ));
                    run = None;
                }
                _ => {}
            }
        }
    }
    rects
}

/// One owned glyph set (C-208).
pub(crate) struct GlyphSet {
    pub(crate) owner: ClientId,
    pub(crate) glyphs: BTreeMap<u32, Rc<Glyph>>,
    /// Bytes this set charges against the instance storage bound.
    pub(crate) bytes: usize,
}

/// Drop every set a connection owned and release its storage charge (C-208).
impl Server {
    pub(crate) fn release_client_glyph_sets(&mut self, owner: ClientId) {
        let owned: Vec<u32> = self
            .glyph_sets
            .iter()
            .filter(|(_, set)| set.owner == owner)
            .map(|(id, _)| *id)
            .collect();
        for id in owned {
            if let Some(set) = self.glyph_sets.remove(&id) {
                self.retained_bytes_used = self.retained_bytes_used.saturating_sub(set.bytes);
            }
        }
    }

    fn glyph_set_error(
        &mut self,
        id: ClientId,
        sequence: u16,
        glyphset: u32,
        opcode: u8,
        minor: u16,
    ) {
        self.render_error(id, sequence, GLYPH_SET_OFFSET, glyphset, opcode, minor);
    }

    /// RENDER `CreateGlyphSet` (17): claim a free XID for an empty A8 set.
    pub(crate) fn glyph_create_set(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_create_glyph_set_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 17, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !owns_xid(client, request.gsid) || self.resource_used(request.gsid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.gsid, opcode, 17);
            return;
        }
        match RenderFormat::from_id(request.format) {
            Some(RenderFormat::A8) => {}
            // A known non-A8 format is a well-formed excluded form.
            Some(_) => {
                self.send_error(
                    id,
                    ERROR_IMPLEMENTATION,
                    sequence,
                    request.format,
                    opcode,
                    17,
                );
                return;
            }
            None => {
                self.render_error(id, sequence, PICT_FORMAT_OFFSET, request.format, opcode, 17);
                return;
            }
        }
        if self.glyph_sets.len() >= GLYPH_SET_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 17);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 17);
            return;
        }
        self.glyph_sets.insert(
            request.gsid,
            GlyphSet {
                owner: id,
                glyphs: BTreeMap::new(),
                bytes: 0,
            },
        );
        self.consume_grant(id, request.gsid);
    }

    /// RENDER `FreeGlyphSet` (19): retire the owner's set and its glyphs.
    pub(crate) fn glyph_free_set(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_free_glyph_set_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 19, error);
                return;
            }
        };
        match self.glyph_sets.get(&request.glyphset) {
            Some(set) if set.owner == id => {}
            _ => {
                self.glyph_set_error(id, sequence, request.glyphset, opcode, 19);
                return;
            }
        }
        if let Some(set) = self.glyph_sets.remove(&request.glyphset) {
            self.retained_bytes_used = self.retained_bytes_used.saturating_sub(set.bytes);
        }
    }

    /// RENDER `AddGlyphs` (20): upload the parallel records and image payload.
    pub(crate) fn glyph_add(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_add_glyphs_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 20, error);
                return;
            }
        };
        match self.glyph_sets.get(&request.glyphset) {
            Some(set) if set.owner == id => {}
            _ => {
                self.glyph_set_error(id, sequence, request.glyphset, opcode, 20);
                return;
            }
        }
        // The last entry for an ID in one accepted upload wins (C-208).
        let mut items: BTreeMap<u32, (GlyphInfo, usize)> = BTreeMap::new();
        let mut offset = 0;
        for (index, glyph) in request.ids.iter().enumerate() {
            let info = request.info[index];
            items.insert(*glyph, (info, offset));
            offset += info.padded_bytes();
        }
        let Some(set) = self.glyph_sets.get(&request.glyphset) else {
            return;
        };
        let mut delta: i64 = 0;
        for (glyph, (info, _)) in &items {
            let replaced = set
                .glyphs
                .get(glyph)
                .map(|glyph| glyph.charged_bytes())
                .unwrap_or(0);
            delta += info.charged_bytes() as i64 - replaced as i64;
        }
        if delta > 0
            && self.retained_bytes_used.saturating_add(delta as usize)
                > self.host.limits.max_pixmap_bytes
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 20);
            return;
        }
        let Some(set) = self.glyph_sets.get_mut(&request.glyphset) else {
            return;
        };
        for (glyph, (info, offset)) in items {
            let image = request.data[offset..offset + info.padded_bytes()].to_vec();
            let entry = Rc::new(Glyph { info, image });
            set.bytes = set.bytes.saturating_add(entry.charged_bytes());
            if let Some(previous) = set.glyphs.insert(glyph, entry) {
                set.bytes = set.bytes.saturating_sub(previous.charged_bytes());
            }
        }
        self.retained_bytes_used = self
            .retained_bytes_used
            .saturating_add(delta.max(0) as usize)
            .saturating_sub((-delta).max(0) as usize);
    }

    /// RENDER `FreeGlyphs` (22): remove the listed IDs, all of which must
    /// exist (C-208, C-210).
    pub(crate) fn glyph_free(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_free_glyphs_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 22, error);
                return;
            }
        };
        let Some(set) = self.glyph_sets.get(&request.glyphset) else {
            self.glyph_set_error(id, sequence, request.glyphset, opcode, 22);
            return;
        };
        if set.owner != id {
            self.glyph_set_error(id, sequence, request.glyphset, opcode, 22);
            return;
        }
        // Validate the whole list before removing anything (C-210).
        if let Some(missing) = request
            .glyphs
            .iter()
            .find(|glyph| !set.glyphs.contains_key(glyph))
        {
            self.send_error(id, ERROR_MATCH, sequence, *missing, opcode, 22);
            return;
        }
        let Some(set) = self.glyph_sets.get_mut(&request.glyphset) else {
            return;
        };
        let mut freed = 0usize;
        for glyph in &request.glyphs {
            if let Some(previous) = set.glyphs.remove(glyph) {
                set.bytes = set.bytes.saturating_sub(previous.charged_bytes());
                freed += previous.charged_bytes();
            }
        }
        self.retained_bytes_used = self.retained_bytes_used.saturating_sub(freed);
    }

    /// RENDER `CompositeGlyphs8` (23), `CompositeGlyphs16` (24) and
    /// `CompositeGlyphs32` (25): draw the glyph-element stream with `Over`
    /// onto a live XRGB24 or ARGB32 picture (C-208–C-210).
    pub(crate) fn glyph_composite(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_composite_glyphs_request(order, frame, minor) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if minor == 25 {
            self.glyph_composite32(id, sequence, opcode, request);
            return;
        }
        if !operator_defined(request.op) {
            self.render_error(
                id,
                sequence,
                PICT_OP_OFFSET,
                u32::from(request.op),
                opcode,
                minor,
            );
            return;
        }
        if request.op != OP_OVER {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                u32::from(request.op),
                opcode,
                minor,
            );
            return;
        }
        let mask_format = if request.mask_format == 0 {
            None
        } else {
            match RenderFormat::from_id(request.mask_format) {
                Some(RenderFormat::A8) => Some(RenderFormat::A8),
                Some(_) => {
                    self.send_error(
                        id,
                        ERROR_IMPLEMENTATION,
                        sequence,
                        request.mask_format,
                        opcode,
                        minor,
                    );
                    return;
                }
                None => {
                    self.render_error(
                        id,
                        sequence,
                        PICT_FORMAT_OFFSET,
                        request.mask_format,
                        opcode,
                        minor,
                    );
                    return;
                }
            }
        };
        let Some(src) = self.owned_picture(id, sequence, opcode, minor, request.src) else {
            return;
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, minor, request.dst) else {
            return;
        };
        if src.source == PictureSource::Gradient {
            self.send_error(id, ERROR_MATCH, sequence, request.src, opcode, minor);
            return;
        }
        match dst.source {
            PictureSource::Solid(_) | PictureSource::Gradient => {
                self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, minor);
                return;
            }
            // A retired pixmap is no longer a drawable (C-209).
            PictureSource::RetiredPixmap(_) => {
                self.send_error(id, ERROR_DRAWABLE, sequence, request.dst, opcode, minor);
                return;
            }
            PictureSource::Window(_) | PictureSource::LivePixmap(_) => {}
        }
        if !matches!(dst.format, RenderFormat::Xrgb24 | RenderFormat::Argb32) {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.dst,
                opcode,
                minor,
            );
            return;
        }
        // A well-formed glyph-set switch is an excluded form whatever set it
        // names; only a truncated element stream stays `BadLength` (C-210).
        for command in &request.commands {
            if let GlyphCommand::SetSwitch(switched) = command {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, *switched, opcode, minor);
                return;
            }
        }
        let Some(set) = self.glyph_sets.get(&request.glyphset) else {
            self.glyph_set_error(id, sequence, request.glyphset, opcode, minor);
            return;
        };
        if set.owner != id {
            self.glyph_set_error(id, sequence, request.glyphset, opcode, minor);
            return;
        }
        // Validate every glyph and place it before the first write.
        let mut pen = (0i64, 0i64);
        let mut align: Option<(i16, i16)> = None;
        let mut placements: Vec<(Rc<Glyph>, i64, i64)> = Vec::new();
        let mut work: u64 = 0;
        for command in &request.commands {
            let GlyphCommand::Element { dx, dy, glyphs } = command else {
                continue;
            };
            pen.0 += i64::from(*dx);
            pen.1 += i64::from(*dy);
            if align.is_none() {
                align = Some((*dx, *dy));
            }
            for glyph in glyphs {
                let Some(entry) = set.glyphs.get(glyph) else {
                    self.render_error(id, sequence, GLYPH_OFFSET, *glyph, opcode, minor);
                    return;
                };
                let (origin, advanced) = place_glyph(pen, &entry.info);
                placements.push((Rc::clone(entry), origin.0, origin.1));
                work = work.saturating_add(entry.pixels());
                pen = advanced;
            }
        }
        let Some(align) = align else {
            return;
        };
        self.draw_glyph_placements(
            id,
            sequence,
            opcode,
            minor,
            &src,
            &dst,
            mask_format,
            align,
            &placements,
            work,
            request.src_x,
            request.src_y,
        );
    }

    /// RENDER `CompositeGlyphs32` (25): full-width glyph keys and the ordered
    /// rejection table in C-210.
    fn glyph_composite32(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: CompositeGlyphsRequest,
    ) {
        const MINOR: u16 = 25;
        if !self.render_negotiated(id) {
            self.send_error(
                id,
                ERROR_REQUEST,
                sequence,
                u32::from(opcode),
                opcode,
                MINOR,
            );
            return;
        }
        if !operator_defined(request.op) {
            self.render_error(
                id,
                sequence,
                PICT_OP_OFFSET,
                u32::from(request.op),
                opcode,
                MINOR,
            );
            return;
        }
        let Some(src) = self.owned_picture(id, sequence, opcode, MINOR, request.src) else {
            return;
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, MINOR, request.dst) else {
            return;
        };
        // An unknown explicit mask format is `PictFormat`; a known non-A8
        // format is an excluded form checked after the role rules (C-210).
        let mask_format = match request.mask_format {
            0 => None,
            format => match RenderFormat::from_id(format) {
                Some(RenderFormat::A8) => Some(RenderFormat::A8),
                Some(_) => None,
                None => {
                    self.render_error(id, sequence, PICT_FORMAT_OFFSET, format, opcode, MINOR);
                    return;
                }
            },
        };
        let has_set =
            matches!(self.glyph_sets.get(&request.glyphset), Some(set) if set.owner == id);
        if !has_set {
            self.glyph_set_error(id, sequence, request.glyphset, opcode, MINOR);
            return;
        }
        if src.source == PictureSource::Gradient {
            self.send_error(id, ERROR_MATCH, sequence, request.src, opcode, MINOR);
            return;
        }
        match dst.source {
            PictureSource::Solid(_) | PictureSource::Gradient => {
                self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, MINOR);
                return;
            }
            // Minor 25 reports a retired-pixmap Picture as an unsupported
            // destination form rather than a core drawable error (C-210).
            PictureSource::RetiredPixmap(_) => {
                self.send_error(
                    id,
                    ERROR_IMPLEMENTATION,
                    sequence,
                    request.dst,
                    opcode,
                    MINOR,
                );
                return;
            }
            PictureSource::Window(_) | PictureSource::LivePixmap(_) => {}
        }
        if !matches!(dst.format, RenderFormat::Xrgb24 | RenderFormat::Argb32) {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.dst,
                opcode,
                MINOR,
            );
            return;
        }
        if request.op != OP_OVER {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                u32::from(request.op),
                opcode,
                MINOR,
            );
            return;
        }
        if request.mask_format != 0 && mask_format.is_none() {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.mask_format,
                opcode,
                MINOR,
            );
            return;
        }
        for command in &request.commands {
            if let GlyphCommand::SetSwitch(switched) = command {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, *switched, opcode, MINOR);
                return;
            }
        }
        let Some(set) = self.glyph_sets.get(&request.glyphset) else {
            return;
        };
        let mut pen = (0i64, 0i64);
        let mut align: Option<(i16, i16)> = None;
        let mut placements: Vec<(Rc<Glyph>, i64, i64)> = Vec::new();
        let mut work: u64 = 0;
        for command in &request.commands {
            let GlyphCommand::Element { dx, dy, glyphs } = command else {
                continue;
            };
            pen.0 += i64::from(*dx);
            pen.1 += i64::from(*dy);
            if align.is_none() {
                align = Some((*dx, *dy));
            }
            for glyph in glyphs {
                let Some(entry) = set.glyphs.get(glyph) else {
                    self.render_error(id, sequence, GLYPH_OFFSET, *glyph, opcode, MINOR);
                    return;
                };
                let (origin, advanced) = place_glyph(pen, &entry.info);
                placements.push((Rc::clone(entry), origin.0, origin.1));
                work = work.saturating_add(entry.pixels());
                pen = advanced;
            }
        }
        let Some(align) = align else {
            return;
        };
        self.draw_glyph_placements(
            id,
            sequence,
            opcode,
            MINOR,
            &src,
            &dst,
            mask_format,
            align,
            &placements,
            work,
            request.src_x,
            request.src_y,
        );
    }

    /// Composite validated glyph placements; work and scratch are reserved
    /// before the first write (C-25, C-209, C-210).
    #[allow(clippy::too_many_arguments)]
    fn draw_glyph_placements(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        minor: u16,
        src: &Picture,
        dst: &Picture,
        mask_format: Option<RenderFormat>,
        align: (i16, i16),
        placements: &[(Rc<Glyph>, i64, i64)],
        work: u64,
        src_x: i16,
        src_y: i16,
    ) {
        let Some((drawable_width, drawable_height)) = self.drawable_bounds(dst) else {
            return;
        };
        match mask_format {
            None => {
                // The live samples and the coverage each planned glyph holds
                // are reserved before the first write (C-25, C-210).
                if !planned_scratch_allowed(work, self.host.limits.max_pixmap_bytes) {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                    return;
                }
                let clip = self.destination_clip(dst);
                // Sample every glyph before the first write so an aliased
                // source returns the pixels from before this request (C-67).
                type Planned = (
                    Rc<Glyph>,
                    (i32, i32, u16, u16),
                    (usize, usize),
                    Vec<Option<Sample>>,
                );
                let mut planned: Vec<Planned> = Vec::new();
                for (glyph, x, y) in placements {
                    let Some((left, top, right, bottom)) = clip_rect(
                        *x,
                        *y,
                        glyph.info.width,
                        glyph.info.height,
                        drawable_width,
                        drawable_height,
                    ) else {
                        continue;
                    };
                    let width = (right - left) as u16;
                    let height = (bottom - top) as u16;
                    let offset_x = (left - *x) as usize;
                    let offset_y = (top - *y) as usize;
                    if glyph
                        .coverage(offset_x, offset_y, width, height)
                        .iter()
                        .all(|value| *value == 0)
                    {
                        continue;
                    }
                    let samples = self.glyph_samples(
                        src,
                        align,
                        src_x,
                        src_y,
                        left as i32,
                        top as i32,
                        width,
                        height,
                    );
                    planned.push((
                        Rc::clone(glyph),
                        (left as i32, top as i32, width, height),
                        (offset_x, offset_y),
                        samples,
                    ));
                }
                let mut written = Vec::new();
                for (glyph, (left, top, width, height), (offset_x, offset_y), samples) in planned {
                    let coverage = glyph.coverage(offset_x, offset_y, width, height);
                    // Only pixels with coverage, a live source sample and the
                    // destination clip are written, and only those report
                    // damage (C-79, C-209).
                    let spans = write_runs(left, top, width, height, &coverage, &samples, &clip);
                    if spans.is_empty() {
                        continue;
                    }
                    let mask_alphas: Vec<Option<u16>> =
                        coverage.iter().map(|value| Some(*value)).collect();
                    let _ = self.composite_into(
                        dst,
                        dst.format,
                        (left, top, width, height),
                        OP_OVER,
                        &samples,
                        &mask_alphas,
                        &clip,
                    );
                    written.extend(spans);
                }
                self.report_render_damage(id, sequence, dst, written);
            }
            Some(RenderFormat::A8) => {
                // The per-glyph accumulation and the scratch mask are both
                // reserved before the first write (C-25, C-210).
                if !self.raster_bytes_allowed(work) {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                    return;
                }
                // The temporary mask covers the glyph extents clipped to the
                // drawable, as the reference server's scratch pixmap does.
                let mut bounds: Option<(i64, i64, i64, i64)> = None;
                for (glyph, x, y) in placements {
                    if glyph.info.width == 0 || glyph.info.height == 0 {
                        continue;
                    }
                    let Some((left, top, right, bottom)) = clip_rect(
                        *x,
                        *y,
                        glyph.info.width,
                        glyph.info.height,
                        drawable_width,
                        drawable_height,
                    ) else {
                        continue;
                    };
                    bounds = Some(match bounds {
                        Some((old_left, old_top, old_right, old_bottom)) => (
                            old_left.min(left),
                            old_top.min(top),
                            old_right.max(right),
                            old_bottom.max(bottom),
                        ),
                        None => (left, top, right, bottom),
                    });
                }
                let Some((left, top, right, bottom)) = bounds else {
                    return;
                };
                let width = (right - left) as u16;
                let height = (bottom - top) as u16;
                // Coverage and samples for the whole scratch area.
                if !self.raster_bytes_allowed(u64::from(width) * u64::from(height) * 3) {
                    self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                    return;
                }
                let mut coverage = vec![0u16; width as usize * height as usize];
                let mut covered_any = false;
                let clip = self.destination_clip(dst);
                for (glyph, x, y) in placements {
                    let Some((glyph_left, glyph_top, glyph_right, glyph_bottom)) = clip_rect(
                        *x,
                        *y,
                        glyph.info.width,
                        glyph.info.height,
                        drawable_width,
                        drawable_height,
                    ) else {
                        continue;
                    };
                    let row_bytes = glyph.row_bytes();
                    let mut covered = false;
                    for py in glyph_top..glyph_bottom {
                        for px in glyph_left..glyph_right {
                            let byte =
                                glyph.image[(py - *y) as usize * row_bytes + (px - *x) as usize];
                            if byte == 0 {
                                continue;
                            }
                            covered = true;
                            let index = ((py - top) * i64::from(width) + (px - left)) as usize;
                            coverage[index] =
                                coverage[index].saturating_add(u16::from(byte) * 0x101);
                        }
                    }
                    if covered {
                        covered_any = true;
                    }
                }
                if !covered_any {
                    return;
                }
                let samples = self.glyph_samples(
                    src,
                    align,
                    src_x,
                    src_y,
                    left as i32,
                    top as i32,
                    width,
                    height,
                );
                // The mask only writes where coverage, a live source sample
                // and the destination clip coincide (C-79, C-209).
                let written = write_runs(
                    left as i32,
                    top as i32,
                    width,
                    height,
                    &coverage,
                    &samples,
                    &clip,
                );
                if written.is_empty() {
                    return;
                }
                let mask_alphas: Vec<Option<u16>> =
                    coverage.iter().map(|value| Some(*value)).collect();
                let _ = self.composite_into(
                    dst,
                    dst.format,
                    (left as i32, top as i32, width, height),
                    OP_OVER,
                    &samples,
                    &mask_alphas,
                    &clip,
                );
                self.report_render_damage(id, sequence, dst, written);
            }
            Some(_) => {}
        }
    }

    /// Sample the source for a glyph rectangle, keeping the source aligned to
    /// the initial pen across later elements (C-209).
    #[allow(clippy::too_many_arguments)]
    fn glyph_samples(
        &self,
        src: &Picture,
        align: (i16, i16),
        src_x: i16,
        src_y: i16,
        x: i32,
        y: i32,
        width: u16,
        height: u16,
    ) -> Vec<Option<Sample>> {
        let start_x = i32::from(src_x) + x - i32::from(align.0);
        let start_y = i32::from(src_y) + y - i32::from(align.1);
        let mut samples = Vec::with_capacity(width as usize * height as usize);
        for v in 0..height as i32 {
            for u in 0..width as i32 {
                samples.push(self.sample_picture(src, start_x + u, start_y + v));
            }
        }
        samples
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An A8 glyph with `height` padded rows; `rows` holds the padded image.
    fn glyph(width: u16, height: u16, x: i16, y: i16, rows: &[u8]) -> Glyph {
        Glyph {
            info: GlyphInfo {
                width,
                height,
                x,
                y,
                x_off: 0,
                y_off: 0,
            },
            image: rows.to_vec(),
        }
    }

    #[test]
    fn row_padding__is_skipped_between_rows() {
        // 3x2 with the unused fourth column filled with a nonzero pad byte.
        let odd = glyph(
            3,
            2,
            0,
            0,
            &[0x10, 0x20, 0x30, 0xEE, 0x40, 0x50, 0x60, 0xEE],
        );
        assert_eq!(
            odd.coverage(0, 0, 3, 2),
            vec![0x1010, 0x2020, 0x3030, 0x4040, 0x5050, 0x6060]
        );
        assert_eq!(odd.coverage(1, 1, 2, 1), vec![0x5050, 0x6060]);
        assert_eq!(odd.row_bytes(), 4);
        assert_eq!(odd.charged_bytes(), GLYPH_ENTRY_BYTES + 8);
    }

    #[test]
    fn clipped_rects__keep_only_the_drawable_part() {
        assert_eq!(clip_rect(-3, -2, 4, 4, 10, 10), Some((0, 0, 1, 2)));
        assert_eq!(clip_rect(8, 8, 4, 4, 10, 10), Some((8, 8, 10, 10)));
        assert_eq!(clip_rect(20, 0, 4, 4, 10, 10), None);
        assert_eq!(clip_rect(-100, -100, 4, 4, 10, 10), None);
        assert_eq!(clip_rect(i64::MAX - 2, 0, 4, 4, 10, 10), None);
        assert_eq!(clip_rect(i64::MIN + 2, 0, 4, 4, 10, 10), None);
    }

    #[test]
    fn planned_scratch__charges_samples_and_coverage_together() {
        // A sample is 8 bytes and a coverage value 2 bytes per pixel, so the
        // preflight charges three four-byte units rather than the two the
        // samples alone need.
        assert_eq!(planned_pixel_units(1), 3);
        assert_eq!(planned_pixel_units(400), 1200);
        // A bound that fits the samples alone must not admit the request.
        assert!(!planned_scratch_allowed(1000, 8_000));
        assert!(!planned_scratch_allowed(1000, 11_999));
        assert!(planned_scratch_allowed(1000, 12_000));
    }

    #[test]
    fn write_runs__require_coverage_sample_and_clip_together() {
        let sample = Sample {
            red: 0xFFFF,
            green: 0,
            blue: 0,
            alpha: 0xFFFF,
        };
        let blank = Sample {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 0,
        };
        let coverage = vec![0xFFFF, 0, 0xFFFF, 0xFFFF];
        let samples = vec![Some(sample); 4];
        // The empty coverage pixel breaks the run; the second row is whole.
        let runs = write_runs(5, 7, 2, 2, &coverage, &samples, &|_, _| true);
        assert_eq!(runs.len(), 2);
        assert_eq!(
            (runs[0].x, runs[0].y, runs[0].width, runs[0].height),
            (5, 7, 1, 1)
        );
        assert_eq!((runs[1].x, runs[1].y, runs[1].width), (5, 8, 2));

        // A source clip that only lets the empty pixel through writes nothing.
        let clipped = vec![Some(blank), Some(sample), Some(blank), Some(blank)];
        assert!(write_runs(0, 0, 2, 2, &coverage, &clipped, &|_, _| true).is_empty());
        // The destination clip removes the only covered pixel as well.
        let single = vec![0xFFFF, 0, 0, 0];
        assert!(write_runs(5, 0, 2, 2, &single, &samples, &|x, _| x != 5).is_empty());
    }

    #[test]
    fn placement__subtracts_bearings_then_applies_signed_advances() {
        let info = GlyphInfo {
            width: 2,
            height: 1,
            x: -1,
            y: 2,
            x_off: -3,
            y_off: 4,
        };
        let (origin, advanced) = place_glyph((5, 6), &info);
        // A negative bearing draws right of the pen; a negative advance moves
        // the pen left and a positive one down.
        assert_eq!(origin, (6, 4));
        assert_eq!(advanced, (2, 10));

        let metrics_only = GlyphInfo {
            width: 0,
            height: 0,
            x: 0,
            y: 0,
            x_off: 7,
            y_off: -2,
        };
        assert_eq!(place_glyph((5, 6), &metrics_only), ((5, 6), (12, 4)));
    }
}
