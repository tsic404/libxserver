//! RENDER 0.11 subset: formats, pictures, software compositing, trapezoids
//! (C-60 - C-71).
//!
//! Pixel storage stays in the core drawables.  A picture is a per-owner view
//! of a drawable (or a solid color) carrying its own repeat, clip and poly
//! attributes.  Every draw snapshots its source and mask samples before it
//! mutates the destination, so a source that aliases the destination reads the
//! pixels from before the request (C-67).

use xserver_wire::generated::core::{
    ERROR_ALLOC, ERROR_DRAWABLE, ERROR_IDCHOICE, ERROR_IMPLEMENTATION, ERROR_MATCH, ERROR_REQUEST,
    ERROR_VALUE,
};
use xserver_wire::generated::extension::{
    decode_change_picture_request, decode_composite_request, decode_create_cursor_request,
    decode_create_picture_request, decode_create_solid_fill_request,
    decode_fill_rectangles_request, decode_free_picture_request,
    decode_render_query_version_request, decode_set_picture_clip_rectangles_request,
    decode_set_picture_filter_request, decode_set_picture_transform_request,
    decode_trapezoids_request, encode_render_query_version_reply, ChangePictureRequest,
    ChangePictureValueList, CompositeRequest, CreatePictureRequest, CreatePictureValueList,
    FillRectanglesRequest, RenderQueryVersionReply, SetPictureClipRectanglesRequest,
    TrapezoidsRequest, COLOR, CP_ALPHA_MAP, CP_ALPHA_XORIGIN, CP_ALPHA_YORIGIN, CP_CLIP_MASK,
    CP_CLIP_XORIGIN, CP_CLIP_YORIGIN, CP_COMPONENT_ALPHA, CP_DITHER, CP_GRAPHICS_EXPOSURE,
    CP_MASK_DEFINED, CP_POLY_EDGE, CP_POLY_MODE, CP_REPEAT, CP_SUBWINDOW_MODE, TRAPEZOID,
};
use xserver_wire::render_gradient::decode_create_linear_gradient_request;
use xserver_wire::ByteOrder;

use std::rc::Rc;

use crate::region::{Region, RegionRect};
use crate::server::{ClientId, CursorImage, CursorResource, Pixmap, Server};

/// Error-base offsets (C-70).
pub(crate) const PICT_FORMAT_OFFSET: u8 = 0;
const PICTURE_OFFSET: u8 = 1;
pub(crate) const PICT_OP_OFFSET: u8 = 2;

const OP_CLEAR: u8 = 0;
const OP_SRC: u8 = 1;
pub(crate) const OP_OVER: u8 = 3;
const OP_OUT_REVERSE: u8 = 8;
const OP_ADD: u8 = 12;
const OP_SATURATE: u8 = 13;

const REPEAT_NONE: u32 = 0;
const REPEAT_NORMAL: u32 = 1;
const REPEAT_PAD: u32 = 2;
const SUBWINDOW_CLIP_BY_CHILDREN: u32 = 0;
const POLY_MODE_PRECISE: u32 = 0;
const POLY_MODE_IMPRECISE: u32 = 1;
/// Raw 16.16 one and half used for exact sample-point and gradient arithmetic.
const FIXED_ONE: i64 = 1 << 16;
const FIXED_HALF: i64 = 1 << 15;
/// Raw 16.16 unit the bounded matrix requires for its scale and identity
/// entries (C-65).
const FIXED_UNIT: i32 = 1 << 16;

/// Attribute slots shared by `CreatePicture` and `ChangePicture`; the two
/// generated switch structs carry the same fields.
#[derive(Default)]
struct AttributeValues {
    repeat: Option<u32>,
    alphamap: Option<u32>,
    alphaxorigin: Option<i32>,
    alphayorigin: Option<i32>,
    clipxorigin: Option<i32>,
    clipyorigin: Option<i32>,
    clipmask: Option<u32>,
    graphicsexposure: Option<u32>,
    subwindowmode: Option<u32>,
    polyedge: Option<u32>,
    polymode: Option<u32>,
    dither: Option<u32>,
    componentalpha: Option<u32>,
}

impl From<&CreatePictureValueList> for AttributeValues {
    fn from(list: &CreatePictureValueList) -> Self {
        Self {
            repeat: list.repeat,
            alphamap: list.alphamap,
            alphaxorigin: list.alphaxorigin,
            alphayorigin: list.alphayorigin,
            clipxorigin: list.clipxorigin,
            clipyorigin: list.clipyorigin,
            clipmask: list.clipmask,
            graphicsexposure: list.graphicsexposure,
            subwindowmode: list.subwindowmode,
            polyedge: list.polyedge,
            polymode: list.polymode,
            dither: list.dither,
            componentalpha: list.componentalpha,
        }
    }
}

impl From<&ChangePictureValueList> for AttributeValues {
    fn from(list: &ChangePictureValueList) -> Self {
        Self {
            repeat: list.repeat,
            alphamap: list.alphamap,
            alphaxorigin: list.alphaxorigin,
            alphayorigin: list.alphayorigin,
            clipxorigin: list.clipxorigin,
            clipyorigin: list.clipyorigin,
            clipmask: list.clipmask,
            graphicsexposure: list.graphicsexposure,
            subwindowmode: list.subwindowmode,
            polyedge: list.polyedge,
            polymode: list.polymode,
            dither: list.dither,
            componentalpha: list.componentalpha,
        }
    }
}

/// Server-side picture records one connection may hold (C-25).
pub(crate) const PICTURE_LIMIT: usize = 4096;

// Pict format identifiers are instance-stable and distinct (C-63).
pub(crate) const FORMAT_A1_ID: u32 = 1;
pub(crate) const FORMAT_A8_ID: u32 = 2;
pub(crate) const FORMAT_XRGB24_ID: u32 = 3;
pub(crate) const FORMAT_ARGB32_ID: u32 = 4;

/// The four direct formats the subset advertises (C-63).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RenderFormat {
    A1,
    A8,
    Xrgb24,
    Argb32,
}

impl RenderFormat {
    pub(crate) fn from_id(id: u32) -> Option<Self> {
        match id {
            FORMAT_A1_ID => Some(Self::A1),
            FORMAT_A8_ID => Some(Self::A8),
            FORMAT_XRGB24_ID => Some(Self::Xrgb24),
            FORMAT_ARGB32_ID => Some(Self::Argb32),
            _ => None,
        }
    }

    pub(crate) fn depth(self) -> u8 {
        match self {
            Self::A1 => 1,
            Self::A8 => 8,
            Self::Xrgb24 => 24,
            Self::Argb32 => 32,
        }
    }
}

/// One premultiplied sample with 16-bit channels carried as numerators over
/// `SAMPLE_SCALE` (C-67, C-69). Keeping the fraction lets C-69's four-tap
/// weighted sum reach the destination code with one rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sample {
    pub(crate) red: u64,
    pub(crate) green: u64,
    pub(crate) blue: u64,
    pub(crate) alpha: u64,
}

/// One 16-bit channel code in the sample fixed-point scale.
const SAMPLE_SCALE: u64 = 1 << 32;

/// Scale a 16-bit channel code into the sample fixed-point domain.
pub(crate) fn scale_channel(value: u16) -> u64 {
    u64::from(value) * SAMPLE_SCALE
}

impl Sample {
    const TRANSPARENT: Self = Self {
        red: 0,
        green: 0,
        blue: 0,
        alpha: 0,
    };

    pub(crate) fn exact(red: u16, green: u16, blue: u16, alpha: u16) -> Self {
        Self {
            red: scale_channel(red),
            green: scale_channel(green),
            blue: scale_channel(blue),
            alpha: scale_channel(alpha),
        }
    }

    /// The exact 16-bit channel value of a sample without a fraction.
    fn code(value: u64) -> u128 {
        u128::from(value / SAMPLE_SCALE)
    }

    fn decode(format: RenderFormat, pixel: u32) -> Self {
        let channel = |value: u32| (value as u16).wrapping_mul(0x101);
        match format {
            RenderFormat::A1 => Self::exact(0, 0, 0, if pixel & 1 != 0 { 0xFFFF } else { 0 }),
            RenderFormat::A8 => Self::exact(0, 0, 0, channel(pixel & 0xFF)),
            RenderFormat::Xrgb24 => Self::exact(
                channel((pixel >> 16) & 0xFF),
                channel((pixel >> 8) & 0xFF),
                channel(pixel & 0xFF),
                0xFFFF,
            ),
            RenderFormat::Argb32 => Self::exact(
                channel((pixel >> 16) & 0xFF),
                channel((pixel >> 8) & 0xFF),
                channel(pixel & 0xFF),
                channel((pixel >> 24) & 0xFF),
            ),
        }
    }

    fn channel_code(value: u128, denominator: u128) -> u32 {
        // One rounding from the composed rational to the destination code.
        (((value * 255) + denominator / 2) / denominator).min(255) as u32
    }
}

/// Composed channels keep full precision until the destination code is
/// chosen: one rounding, ties up (C-67).
struct Wide {
    red: u128,
    green: u128,
    blue: u128,
    alpha: u128,
    /// One in the same scale as the channel numerators.
    denominator: u128,
}

/// `65535^3` widened by both samples' and the mask's `SAMPLE_SCALE`.
const WIDE_DENOMINATOR: u128 = 65535u128 * 65535 * 65535 * (1u128 << 64);

/// Bytes per pixel the live composite scratch holds (C-25): the source
/// sample, the mask alpha, the destination write and damage buffers, and one
/// pending write span per row of a single-column draw.
pub(crate) const COMPOSITE_SCRATCH_BYTES: u64 = std::mem::size_of::<Option<Sample>>() as u64
    + std::mem::size_of::<Option<u64>>() as u64
    + std::mem::size_of::<(usize, i32, i32, u32)>() as u64
    + std::mem::size_of::<(i32, i32)>() as u64
    + std::mem::size_of::<RegionRect>() as u64;

/// Extra coverage array a trapezoid or glyph draw holds while composing.
pub(crate) const COVERAGE_SCRATCH_BYTES: u64 = std::mem::size_of::<u16>() as u64;

/// Per-pixel scratch of the coverage-mask composite paths.
pub(crate) const COVERAGE_COMPOSITE_SCRATCH_BYTES: u64 =
    COMPOSITE_SCRATCH_BYTES + COVERAGE_SCRATCH_BYTES;

impl Wide {
    fn encode(&self, format: RenderFormat) -> u32 {
        let code = |value: u128| Sample::channel_code(value, self.denominator);
        match format {
            RenderFormat::A1 => u32::from(self.alpha >= self.denominator / 2),
            RenderFormat::A8 => code(self.alpha),
            RenderFormat::Xrgb24 => {
                (code(self.red) << 16) | (code(self.green) << 8) | code(self.blue)
            }
            RenderFormat::Argb32 => {
                (code(self.alpha) << 24)
                    | (code(self.red) << 16)
                    | (code(self.green) << 8)
                    | code(self.blue)
            }
        }
    }
}

/// Apply `Clear`, `Src`, `Over` or `Saturate` to a masked source sample
/// (C-67, C-169). The source and mask keep their `SAMPLE_SCALE` fractions,
/// so a four-tap sample is rounded once into the destination code.
fn compose(op: u8, source: Sample, mask: u64, destination: Sample) -> Wide {
    let mask = u128::from(mask);
    let scale_squared = 1u128 << 64;
    let squared = 65535u128 * 65535;
    let destination = [
        Sample::code(destination.red),
        Sample::code(destination.green),
        Sample::code(destination.blue),
        Sample::code(destination.alpha),
    ];
    let source = [
        u128::from(source.red),
        u128::from(source.green),
        u128::from(source.blue),
        u128::from(source.alpha),
    ];
    // A masked source channel over the `65535^3 * SAMPLE_SCALE^2` scale.
    let wide = |channel: u128| channel * mask * 65535;
    // `src.a * mask` is the masked source alpha `As` over that same scale.
    let source_alpha = source[3] * mask;
    let inverse = squared * scale_squared - source_alpha;
    let over = |channel: usize| wide(source[channel]) + destination[channel] * inverse;
    let destination_wide = || Wide {
        red: destination[0] * squared * scale_squared,
        green: destination[1] * squared * scale_squared,
        blue: destination[2] * squared * scale_squared,
        alpha: destination[3] * squared * scale_squared,
        denominator: WIDE_DENOMINATOR,
    };
    match op {
        OP_CLEAR => Wide {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 0,
            denominator: WIDE_DENOMINATOR,
        },
        OP_SRC => Wide {
            red: wide(source[0]),
            green: wide(source[1]),
            blue: wide(source[2]),
            alpha: wide(source[3]),
            denominator: WIDE_DENOMINATOR,
        },
        OP_SATURATE => {
            if source_alpha == 0 {
                return destination_wide();
            }
            let uncovered = 65535 - destination[3];
            // `min(1, (1 - Ad) / As)` reaches one once the uncovered part of
            // the destination fits inside the masked source.
            if uncovered * 65535 * scale_squared >= source_alpha {
                let destination_term = |channel: usize| {
                    destination[channel] * squared * scale_squared + wide(source[channel])
                };
                return Wide {
                    red: destination_term(0),
                    green: destination_term(1),
                    blue: destination_term(2),
                    alpha: destination_term(3),
                    denominator: WIDE_DENOMINATOR,
                };
            }
            // Scaling by `(1 - Ad) / As` cancels the mask, leaving `src.a` as
            // the source denominator; the destination term takes it too so
            // the final code is rounded once.
            let source_alpha_code = source[3];
            let source_term = |channel: usize| source[channel] * uncovered;
            let destination_term = |channel: usize| destination[channel] * source_alpha_code;
            Wide {
                red: destination_term(0) + source_term(0),
                green: destination_term(1) + source_term(1),
                blue: destination_term(2) + source_term(2),
                alpha: destination_term(3) + source_term(3),
                denominator: 65535 * source_alpha_code,
            }
        }
        OP_OUT_REVERSE => Wide {
            red: destination[0] * inverse,
            green: destination[1] * inverse,
            blue: destination[2] * inverse,
            alpha: destination[3] * inverse,
            denominator: WIDE_DENOMINATOR,
        },
        OP_ADD => {
            let sum = |channel: usize| {
                (destination[channel] * squared * scale_squared + wide(source[channel]))
                    .min(WIDE_DENOMINATOR)
            };
            Wide {
                red: sum(0),
                green: sum(1),
                blue: sum(2),
                alpha: sum(3),
                denominator: WIDE_DENOMINATOR,
            }
        }
        _ => Wide {
            red: over(0),
            green: over(1),
            blue: over(2),
            alpha: over(3),
            denominator: WIDE_DENOMINATOR,
        },
    }
}

/// Whether a `PictOp` value is defined by the locked enum.  Defined but
/// unsupported operators are `BadImplementation`; undefined ones are
/// `BadPictOp` (C-70).
pub(crate) fn operator_defined(op: u8) -> bool {
    op <= 13 || (16..=27).contains(&op) || (32..=43).contains(&op) || (48..=62).contains(&op)
}

/// The source a picture reads from (C-64, C-68).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PictureSource {
    Window(u32),
    LivePixmap(u32),
    RetiredPixmap(u64),
    Solid(Sample),
    /// The admitted two-stop linear gradient: source-only, no drawable.
    Gradient,
}

/// The bounded Picture transform: axis reflections and arbitrary translations
/// in 16.16 (C-65).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PictureTransform {
    /// `+1` or `-1`; the wire scale was checked to be exactly 16.16 one.
    scale_x: i32,
    scale_y: i32,
    /// Raw signed 16.16 translations.
    translate_x: i32,
    translate_y: i32,
}

impl Default for PictureTransform {
    fn default() -> Self {
        Self::identity()
    }
}

impl PictureTransform {
    pub(crate) const fn identity() -> Self {
        Self {
            scale_x: 1,
            scale_y: 1,
            translate_x: 0,
            translate_y: 0,
        }
    }

    fn is_identity(&self) -> bool {
        self.scale_x == 1 && self.scale_y == 1 && self.translate_x == 0 && self.translate_y == 0
    }

    /// Map an untransformed source pixel index through the matrix and floor the
    /// mapped coordinate to the selected pixel (C-67).
    fn map_source_index(&self, x: i32, y: i32) -> (i32, i32) {
        if self.is_identity() {
            return (x, y);
        }
        let center_x = i64::from(x) * FIXED_ONE + FIXED_HALF;
        let center_y = i64::from(y) * FIXED_ONE + FIXED_HALF;
        (
            floor_fixed(i64::from(self.scale_x) * center_x + i64::from(self.translate_x)),
            floor_fixed(i64::from(self.scale_y) * center_y + i64::from(self.translate_y)),
        )
    }
}

/// Floor a raw 16.16 value to an integer coordinate without wrapping.
fn floor_fixed(value: i64) -> i32 {
    let floor = value.div_euclid(FIXED_ONE);
    i32::try_from(floor).unwrap_or(if floor < 0 { i32::MIN } else { i32::MAX })
}

/// One linear-gradient stop: a signed 16.16 position and straight 16-bit
/// channels (C-64).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GradientStop {
    position: i32,
    red: u16,
    green: u16,
    blue: u16,
    alpha: u16,
}

/// The admitted two-stop linear gradient owned with its Picture (C-64).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gradient {
    /// Endpoints in 16.16 source coordinates.
    p1: (i32, i32),
    p2: (i32, i32),
    stops: [GradientStop; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PictureClip {
    pub(crate) rects: Vec<RegionRect>,
    pub(crate) origin_x: i16,
    pub(crate) origin_y: i16,
}

impl PictureClip {
    fn region(&self) -> Region {
        Region::from_rects(self.rects.iter().map(|rect| {
            RegionRect::new(
                rect.x + self.origin_x as i32,
                rect.y + self.origin_y as i32,
                rect.width,
                rect.height,
            )
        }))
    }
}

/// One owned picture record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Picture {
    pub(crate) owner: ClientId,
    pub(crate) format: RenderFormat,
    pub(crate) source: PictureSource,
    pub(crate) repeat_normal: bool,
    pub(crate) clip: Option<PictureClip>,
    pub(crate) poly_smooth: bool,
    pub(crate) transform: PictureTransform,
    /// Set only for `PictureSource::Gradient`.
    pub(crate) gradient: Option<Rc<Gradient>>,
    /// Selected sampler: `bilinear` selects C-69's four-tap rule on every
    /// admitted Picture, `false` keeps the nearest default (C-69, C-204).
    pub(crate) bilinear: bool,
    /// `Repeat=Pad` on a gradient Picture; drawable repeats stay in
    /// `repeat_normal` (C-65).
    pub(crate) repeat_pad: bool,
}

/// A retired pixmap whose pixels a picture still retains (C-64).
pub(crate) struct RetiredPixmap {
    pub(crate) pixmap: Pixmap,
}

impl Server {
    pub(crate) fn render_enabled(&self) -> bool {
        self.registry.find_name(b"RENDER").is_some()
    }

    fn render_error_base(&self) -> u8 {
        self.registry
            .find_name(b"RENDER")
            .and_then(|extension| extension.error_base)
            .unwrap_or(128)
    }

    pub(crate) fn render_error(
        &mut self,
        id: ClientId,
        sequence: u16,
        offset: u8,
        bad_value: u32,
        major: u8,
        minor: u16,
    ) {
        let code = self.render_error_base() + offset;
        self.send_error(id, code, sequence, bad_value, major, minor);
    }

    fn picture_count(&self, owner: ClientId) -> usize {
        self.pictures
            .values()
            .filter(|picture| picture.owner == owner)
            .count()
    }

    /// Drop the pictures a window owned, then release retained pixels (C-64).
    pub(crate) fn retire_window_pictures(&mut self, window: u32) {
        let owned: Vec<u32> = self
            .pictures
            .iter()
            .filter(|(_, picture)| picture.source == PictureSource::Window(window))
            .map(|(id, _)| *id)
            .collect();
        for id in owned {
            if let Some(picture) = self.pictures.remove(&id) {
                self.release_retained_pixmap(&picture);
            }
        }
    }

    /// Drop every picture an owner held and release retained pixels.
    pub(crate) fn release_client_pictures(&mut self, owner: ClientId) {
        let owned: Vec<u32> = self
            .pictures
            .iter()
            .filter(|(_, picture)| picture.owner == owner)
            .map(|(id, _)| *id)
            .collect();
        for id in owned {
            if let Some(picture) = self.pictures.remove(&id) {
                self.release_retained_pixmap(&picture);
            }
        }
    }

    /// Drop retained pixels once no picture names them any more (C-64).
    fn release_retained_pixmap(&mut self, picture: &Picture) {
        let PictureSource::RetiredPixmap(key) = picture.source else {
            return;
        };
        if self
            .pictures
            .values()
            .any(|other| other.source == PictureSource::RetiredPixmap(key))
        {
            return;
        }
        if let Some(retired) = self.retired_pixmaps.remove(&key) {
            self.retained_bytes_used = self
                .retained_bytes_used
                .saturating_sub(retired.pixmap.bytes);
            self.wake_base_fallbacks();
        }
    }

    /// Move a freed pixmap to the retained set when a picture still names it.
    pub(crate) fn retire_pixmap_if_referenced(&mut self, id: u32) -> bool {
        if !self
            .pictures
            .values()
            .any(|picture| picture.source == PictureSource::LivePixmap(id))
        {
            return false;
        }
        let Some(pixmap) = self.pixmaps.remove(&id) else {
            return false;
        };
        let key = self.next_retired_pixmap;
        self.next_retired_pixmap += 1;
        for picture in self.pictures.values_mut() {
            if picture.source == PictureSource::LivePixmap(id) {
                picture.source = PictureSource::RetiredPixmap(key);
            }
        }
        self.retired_pixmaps.insert(key, RetiredPixmap { pixmap });
        true
    }

    fn picture_pixmap(&self, source: PictureSource) -> Option<&Pixmap> {
        match source {
            PictureSource::LivePixmap(id) => self.pixmaps.get(&id),
            PictureSource::RetiredPixmap(key) => {
                self.retired_pixmaps.get(&key).map(|entry| &entry.pixmap)
            }
            _ => None,
        }
    }

    fn picture_pixmap_mut(&mut self, source: PictureSource) -> Option<&mut Pixmap> {
        match source {
            PictureSource::LivePixmap(id) => self.pixmaps.get_mut(&id),
            PictureSource::RetiredPixmap(key) => self
                .retired_pixmaps
                .get_mut(&key)
                .map(|entry| &mut entry.pixmap),
            _ => None,
        }
    }

    /// One sample from a drawable-backed or solid source picture. `None`
    /// suppresses the destination write when the source clip rejects a
    /// selected tap (C-66, C-67).
    pub(crate) fn sample_picture(&self, picture: &Picture, x: i32, y: i32) -> Option<Sample> {
        match picture.source {
            PictureSource::Solid(sample) => Some(sample),
            // Gradient sampling uses the continuous source grid in
            // `sample_gradient`; other roles are rejected before sampling.
            PictureSource::Gradient => None,
            source @ (PictureSource::Window(_)
            | PictureSource::LivePixmap(_)
            | PictureSource::RetiredPixmap(_)) => {
                if picture.bilinear {
                    self.sample_drawable_bilinear(source, picture, x, y)
                } else {
                    let (px, py) = picture.transform.map_source_index(x, y);
                    picture_allows_clip(picture, px, py)
                        .then(|| self.sample_drawable_tap(source, picture, px, py))
                }
            }
        }
    }

    /// C-69's four-tap sampler for a drawable-backed source or mask: the
    /// transform is applied once to the source pixel center, then every tap
    /// must survive the source clip or the destination pixel is not written.
    fn sample_drawable_bilinear(
        &self,
        source: PictureSource,
        picture: &Picture,
        x: i32,
        y: i32,
    ) -> Option<Sample> {
        let center_x = i64::from(x) * FIXED_ONE + FIXED_HALF;
        let center_y = i64::from(y) * FIXED_ONE + FIXED_HALF;
        let mapped_x = i64::from(picture.transform.scale_x) * center_x
            + i64::from(picture.transform.translate_x);
        let mapped_y = i64::from(picture.transform.scale_y) * center_y
            + i64::from(picture.transform.translate_y);
        let u = mapped_x - FIXED_HALF;
        let v = mapped_y - FIXED_HALF;
        let i = floor_fixed(u);
        let j = floor_fixed(v);
        let fx = u - i64::from(i) * FIXED_ONE;
        let fy = v - i64::from(j) * FIXED_ONE;
        let taps = [(i, j), (i + 1, j), (i, j + 1), (i + 1, j + 1)];
        // One region per sample instead of one per tap.
        let clip = picture.clip.as_ref().map(PictureClip::region);
        let allows = |x: i32, y: i32| clip.as_ref().is_none_or(|region| region.contains(x, y));
        if !taps.iter().all(|&(tap_x, tap_y)| allows(tap_x, tap_y)) {
            return None;
        }
        let weights = [
            (FIXED_ONE - fx) as u64 * (FIXED_ONE - fy) as u64,
            fx as u64 * (FIXED_ONE - fy) as u64,
            (FIXED_ONE - fx) as u64 * fy as u64,
            fx as u64 * fy as u64,
        ];
        let channel = |pick: fn(&Sample) -> u64| -> u64 {
            taps.iter()
                .zip(weights)
                .map(|(&(tap_x, tap_y), weight)| {
                    let tap = self.sample_drawable_tap(source, picture, tap_x, tap_y);
                    (pick(&tap) / SAMPLE_SCALE) * weight
                })
                .sum()
        };
        Some(Sample {
            red: channel(|sample| sample.red),
            green: channel(|sample| sample.green),
            blue: channel(|sample| sample.blue),
            alpha: channel(|sample| sample.alpha),
        })
    }

    /// One resolved drawable-backed source-pixel index after the Picture's
    /// repeat mode and the drawable's bounds (C-67).
    fn sample_drawable_tap(
        &self,
        source: PictureSource,
        picture: &Picture,
        sample_x: i32,
        sample_y: i32,
    ) -> Sample {
        match source {
            PictureSource::Window(window) => {
                let Some(record) = self.windows.get(&window) else {
                    return Sample::TRANSPARENT;
                };
                // A window treats `Normal` as `None` (C-65).
                if sample_x < 0
                    || sample_y < 0
                    || sample_x >= record.width as i32
                    || sample_y >= record.height as i32
                {
                    return Sample::TRANSPARENT;
                }
                self.window_pixel(window, sample_x, sample_y)
                    .map(|pixel| Sample::decode(RenderFormat::Xrgb24, pixel))
                    .unwrap_or(Sample::TRANSPARENT)
            }
            _ => {
                let Some(pixmap) = self.picture_pixmap(source) else {
                    return Sample::TRANSPARENT;
                };
                let (width, height) = (pixmap.width as i32, pixmap.height as i32);
                let (mut sample_x, mut sample_y) = (sample_x, sample_y);
                if picture.repeat_normal {
                    sample_x = sample_x.rem_euclid(width.max(1));
                    sample_y = sample_y.rem_euclid(height.max(1));
                } else if sample_x < 0 || sample_y < 0 || sample_x >= width || sample_y >= height {
                    return Sample::TRANSPARENT;
                }
                if let Some(bitmap) = pixmap.bitmap.as_ref() {
                    return Sample::decode(
                        RenderFormat::A1,
                        u32::from(bitmap.get(sample_x, sample_y)),
                    );
                }
                let index = sample_y as usize * pixmap.width as usize + sample_x as usize;
                Sample::decode(picture.format, pixmap.read_pixel(index))
            }
        }
    }

    /// Sample a gradient Picture at an untransformed source pixel index whose
    /// center is the C-69 sample point (C-69).
    fn sample_gradient(&self, picture: &Picture, x: i32, y: i32) -> Sample {
        let Some(gradient) = picture.gradient.as_ref() else {
            return Sample::TRANSPARENT;
        };
        let center_x = i64::from(x) * FIXED_ONE + FIXED_HALF;
        let center_y = i64::from(y) * FIXED_ONE + FIXED_HALF;
        let mapped_x = i64::from(picture.transform.scale_x) * center_x
            + i64::from(picture.transform.translate_x);
        let mapped_y = i64::from(picture.transform.scale_y) * center_y
            + i64::from(picture.transform.translate_y);
        gradient.sample(mapped_x, mapped_y, picture.bilinear, picture.repeat_pad)
    }

    fn snapshot_source(
        &self,
        picture: &Picture,
        origin_x: i32,
        origin_y: i32,
        width: u16,
        height: u16,
    ) -> Vec<Option<Sample>> {
        let mut samples = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                samples.push(self.sample_picture(picture, origin_x + x, origin_y + y));
            }
        }
        samples
    }

    fn snapshot_mask(
        &self,
        picture: Option<&Picture>,
        origin_x: i32,
        origin_y: i32,
        width: u16,
        height: u16,
    ) -> Vec<Option<u64>> {
        let count = width as usize * height as usize;
        let Some(picture) = picture else {
            return vec![Some(scale_channel(0xFFFF)); count];
        };
        let mut alphas = Vec::with_capacity(count);
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                alphas.push(
                    self.sample_picture(picture, origin_x + x, origin_y + y)
                        .map(|sample| sample.alpha),
                );
            }
        }
        alphas
    }

    /// Compose sampled pixels into a drawable picture and report damage.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn composite_into<F>(
        &mut self,
        destination: &Picture,
        destination_format: RenderFormat,
        destination_rect: (i32, i32, u16, u16),
        op: u8,
        samples: &[Option<Sample>],
        mask_alphas: &[Option<u64>],
        clip: &F,
    ) -> Vec<crate::host::Damage>
    where
        F: Fn(i32, i32) -> bool,
    {
        let (dst_x, dst_y, width, height) = destination_rect;
        let mut damage = Vec::new();
        let mut changed: Vec<(i32, i32)> = Vec::new();
        match destination.source {
            PictureSource::Window(window) => {
                if !self.window_viewable(window) {
                    return damage;
                }
                let Some(record) = self.windows.get(&window) else {
                    return damage;
                };
                let (window_width, window_height) = (record.width as i32, record.height as i32);
                for y in 0..height as i32 {
                    for x in 0..width as i32 {
                        let px = dst_x + x;
                        let py = dst_y + y;
                        if px < 0 || py < 0 || px >= window_width || py >= window_height {
                            continue;
                        }
                        if !clip(px, py) {
                            continue;
                        }
                        let index = py as usize * window_width as usize + px as usize;
                        let Some(current) = self
                            .windows
                            .get(&window)
                            .and_then(|record| record.pixels.get(index))
                            .copied()
                        else {
                            continue;
                        };
                        let slot = y as usize * width as usize + x as usize;
                        let (Some(sample), Some(alpha)) = (samples[slot], mask_alphas[slot]) else {
                            continue;
                        };
                        let result = compose(
                            op,
                            sample,
                            alpha,
                            Sample::decode(destination_format, current),
                        )
                        .encode(destination_format);
                        if let Some(record) = self.windows.get_mut(&window) {
                            record.pixels[index] = result;
                        }
                        // The comparison keeps the destination's depth
                        // bits, so a changed alpha channel on a depth-32 window
                        // still reports damage.
                        let changed_mask = crate::draw::depth_mask(destination_format.depth());
                        if result & changed_mask != current & changed_mask {
                            changed.push((px, py));
                        }
                    }
                }
                push_row_damage(&mut damage, &changed);
                self.host_draw_window(window, &damage);
            }
            source @ (PictureSource::LivePixmap(_) | PictureSource::RetiredPixmap(_)) => {
                let Some(pixmap) = self.picture_pixmap(source) else {
                    return damage;
                };
                let (pixmap_width, pixmap_height) = (pixmap.width as i32, pixmap.height as i32);
                let is_bitmap = pixmap.bitmap.is_some();
                // `(index, x, y, value)`; depth-1 destinations address bits.
                let mut updates: Vec<(usize, i32, i32, u32)> = Vec::new();
                for y in 0..height as i32 {
                    for x in 0..width as i32 {
                        let px = dst_x + x;
                        let py = dst_y + y;
                        if px < 0 || py < 0 || px >= pixmap_width || py >= pixmap_height {
                            continue;
                        }
                        if !clip(px, py) {
                            continue;
                        }
                        let index = py as usize * pixmap_width as usize + px as usize;
                        let current = self.picture_pixmap(source).and_then(|pixmap| {
                            if let Some(bitmap) = pixmap.bitmap.as_ref() {
                                Some(u32::from(bitmap.get(px, py)))
                            } else {
                                Some(pixmap.read_pixel(index))
                            }
                        });
                        let Some(current) = current else {
                            continue;
                        };
                        let slot = y as usize * width as usize + x as usize;
                        let (Some(sample), Some(alpha)) = (samples[slot], mask_alphas[slot]) else {
                            continue;
                        };
                        let result = compose(
                            op,
                            sample,
                            alpha,
                            Sample::decode(destination_format, current),
                        )
                        .encode(destination_format);
                        updates.push((index, px, py, result));
                        if result != current {
                            changed.push((px, py));
                        }
                    }
                }
                if let Some(pixmap) = self.picture_pixmap_mut(source) {
                    if is_bitmap {
                        if let Some(bitmap) = pixmap.bitmap.as_mut() {
                            for (_, x, y, value) in updates {
                                bitmap.set(x, y, value & 1 != 0);
                            }
                        }
                    } else {
                        for (index, _, _, value) in updates {
                            pixmap.write_pixel(index, value);
                        }
                    }
                }
                push_row_damage(&mut damage, &changed);
            }
            PictureSource::Solid(_) | PictureSource::Gradient => {}
        }
        damage
    }

    /// Report committed RENDER writes to the destination drawable's DAMAGE
    /// monitors in drawable-local coordinates (C-79, C-82).
    pub(crate) fn report_render_damage(
        &mut self,
        id: ClientId,
        sequence: u16,
        destination: &Picture,
        written: Vec<RegionRect>,
    ) {
        if written.is_empty() {
            return;
        }
        let drawable = match destination.source {
            PictureSource::Window(window) => {
                // A write to an invisible window composites nothing, so it
                // reports nothing either (C-71, C-79).
                if !self.window_viewable(window) {
                    return;
                }
                window
            }
            PictureSource::LivePixmap(pixmap) => pixmap,
            _ => return,
        };
        let region = Region::from_rects(written);
        self.damage_drawable(drawable, &region, Some((id, sequence)));
    }

    /// The drawable extent a write may reach, or `None` when the picture
    /// cannot receive one at all (C-67, C-71).
    fn destination_extent(&self, picture: &Picture) -> Option<(i32, i32)> {
        match picture.source {
            PictureSource::Window(window) => {
                if !self.window_viewable(window) {
                    return None;
                }
                self.windows
                    .get(&window)
                    .map(|record| (record.width as i32, record.height as i32))
            }
            source @ (PictureSource::LivePixmap(_) | PictureSource::RetiredPixmap(_)) => self
                .picture_pixmap(source)
                .map(|pixmap| (pixmap.width as i32, pixmap.height as i32)),
            PictureSource::Solid(_) | PictureSource::Gradient => None,
        }
    }

    /// Pixels a RENDER request commits: its rectangle inside the drawable and
    /// the destination clip, whether or not the composited values differ from
    /// the pixels already stored.  A repeated identical fill still writes
    /// (C-79), and `RawRectangles` reports each nonempty input region (C-80).
    pub(crate) fn render_write_spans<F>(
        &self,
        destination: &Picture,
        destination_rect: (i32, i32, u16, u16),
        clip: &F,
    ) -> Vec<RegionRect>
    where
        F: Fn(i32, i32) -> bool,
    {
        self.write_spans(
            destination,
            destination_rect,
            clip,
            |_px: i32, _py: i32, _slot: usize| true,
        )
    }

    /// Pixels a `Composite` commits: the destination bounds and clip plus a
    /// surviving source and mask sample.  A suppressed sample means no write
    /// and no damage; a write with unchanged values still reports damage
    /// (C-67, C-71, C-79).
    pub(crate) fn composite_write_spans<F>(
        &self,
        destination: &Picture,
        destination_rect: (i32, i32, u16, u16),
        clip: &F,
        samples: &[Option<Sample>],
        mask_alphas: &[Option<u64>],
    ) -> Vec<RegionRect>
    where
        F: Fn(i32, i32) -> bool,
    {
        self.write_spans(
            destination,
            destination_rect,
            clip,
            |_px: i32, _py: i32, slot: usize| {
                matches!(samples.get(slot), Some(Some(_)))
                    && matches!(mask_alphas.get(slot), Some(Some(_)))
            },
        )
    }

    fn write_spans<F, W>(
        &self,
        destination: &Picture,
        destination_rect: (i32, i32, u16, u16),
        clip: &F,
        writable: W,
    ) -> Vec<RegionRect>
    where
        F: Fn(i32, i32) -> bool,
        W: Fn(i32, i32, usize) -> bool,
    {
        let Some((width, height)) = self.destination_extent(destination) else {
            return Vec::new();
        };
        let (dst_x, dst_y, request_width, request_height) = destination_rect;
        let mut spans = Vec::new();
        for y in 0..request_height as i32 {
            let py = dst_y + y;
            if py < 0 || py >= height {
                continue;
            }
            let slot = y as usize * request_width as usize;
            let mut run: Option<i32> = None;
            for x in 0..request_width as i32 {
                let px = dst_x + x;
                let index = slot + x as usize;
                if px >= 0 && px < width && clip(px, py) && writable(px, py, index) {
                    if run.is_none() {
                        run = Some(px);
                    }
                } else if let Some(start) = run.take() {
                    spans.push(RegionRect::new(start, py, (px - start) as u32, 1));
                }
            }
            if let Some(start) = run {
                let end = (dst_x + request_width as i32).min(width);
                spans.push(RegionRect::new(start, py, (end - start) as u32, 1));
            }
        }
        spans
    }

    /// Dispatch one RENDER request (C-62).
    pub(crate) fn handle_render(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => self.render_query_version(id, order, sequence, opcode, frame),
            1 => self.render_query_formats(id, order, sequence, opcode, frame),
            4 => self.render_create_picture(id, order, sequence, opcode, frame),
            5 => self.render_change_picture(id, order, sequence, opcode, frame),
            6 => self.render_set_clip(id, order, sequence, opcode, frame),
            7 => self.render_free_picture(id, order, sequence, opcode, frame),
            8 => self.render_composite(id, order, sequence, opcode, frame),
            10 => self.render_trapezoids(id, order, sequence, opcode, frame),
            17 => {
                if !self.render_negotiated(id) {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.glyph_create_set(id, order, sequence, opcode, frame);
            }
            19 => {
                if !self.render_negotiated(id) {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.glyph_free_set(id, order, sequence, opcode, frame);
            }
            20 => {
                if !self.render_negotiated(id) {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.glyph_add(id, order, sequence, opcode, frame);
            }
            22 => {
                if !self.render_minor_ready(id, 3) {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.glyph_free(id, order, sequence, opcode, frame);
            }
            23 | 24 => {
                if !self.render_negotiated(id) {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.glyph_composite(id, order, sequence, opcode, minor, frame);
            }
            25 => self.glyph_composite(id, order, sequence, opcode, minor, frame),
            26 => self.render_fill_rectangles(id, order, sequence, opcode, frame),
            27 => {
                if !self.render_minor_ready(id, 5) {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.render_create_cursor(id, order, sequence, opcode, frame);
            }
            28 => {
                if !self.render_bounded_forms_admitted() {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.render_set_transform(id, order, sequence, opcode, frame);
            }
            30 => self.render_set_filter(id, order, sequence, opcode, frame),
            33 => self.render_create_solid_fill(id, order, sequence, opcode, frame),
            34 => {
                if !self.render_bounded_forms_admitted() {
                    self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
                    return;
                }
                self.render_create_linear_gradient(id, order, sequence, opcode, frame);
            }
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    /// Whether this instance may admit the bounded Picture transform and
    /// two-stop gradient that ADR-016 and ADR-017 add to the full `render`
    /// profile.  The `render_argb` profile reuses the baseline RENDER request
    /// set and must not adopt them (C-X04 RENDER boundary).
    fn render_bounded_forms_admitted(&self) -> bool {
        self.abi_major != 2
    }

    /// Whether this connection negotiated any supported RENDER 0.x version
    /// before the request (C-62, C-210).
    pub(crate) fn render_negotiated(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.render_version)
            .is_some()
    }

    /// Whether this connection negotiated at least `minor` of RENDER 0.x
    /// (C-62, AC-210).
    fn render_minor_ready(&self, id: ClientId, minor: u16) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.render_version)
            .map(|(major, negotiated)| major == 0 && negotiated >= minor)
            .unwrap_or(false)
    }

    /// RENDER `CreateCursor` (27): claim a core `CURSOR` ID from a
    /// caller-owned ARGB32 pixmap Picture and copy its pixels (C-205).
    pub(crate) fn render_create_cursor(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_create_cursor_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 27, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !crate::server::owns_xid(client, request.cid) || self.resource_used(request.cid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.cid, opcode, 27);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 27);
            return;
        }
        let Some(picture) = self.pictures.get(&request.source).cloned() else {
            self.render_error(id, sequence, PICTURE_OFFSET, request.source, opcode, 27);
            return;
        };
        if picture.owner != id {
            self.render_error(id, sequence, PICTURE_OFFSET, request.source, opcode, 27);
            return;
        }
        match picture.source {
            PictureSource::Solid(_) | PictureSource::Gradient => {
                self.send_error(id, ERROR_MATCH, sequence, request.source, opcode, 27);
                return;
            }
            PictureSource::Window(_) => {
                self.send_error(
                    id,
                    ERROR_IMPLEMENTATION,
                    sequence,
                    request.source,
                    opcode,
                    27,
                );
                return;
            }
            PictureSource::LivePixmap(_) | PictureSource::RetiredPixmap(_) => {}
        }
        if picture.format != RenderFormat::Argb32 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.source,
                opcode,
                27,
            );
            return;
        }
        let Some((width, height)) = self
            .picture_pixmap(picture.source)
            .map(|pixmap| (pixmap.width, pixmap.height))
        else {
            self.render_error(id, sequence, PICTURE_OFFSET, request.source, opcode, 27);
            return;
        };
        if request.x >= width || request.y >= height {
            self.send_error(id, ERROR_MATCH, sequence, request.source, opcode, 27);
            return;
        }
        let count = width as usize * height as usize;
        // The snapshot is retained until its last ID or binding goes; preflight
        // the cumulative pixel budget before copying or claiming the XID
        // (C-25, C-205).
        let cursor_bytes = count.saturating_mul(4);
        if self.retained_bytes_used.saturating_add(cursor_bytes) > self.host.limits.max_pixmap_bytes
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 27);
            return;
        }
        // The pixels are a snapshot: repainting or freeing the source Picture
        // afterwards leaves the cursor unchanged (C-205).
        let pixels: Vec<u32> = match self.picture_pixmap(picture.source) {
            Some(pixmap) => (0..count).map(|index| pixmap.read_pixel(index)).collect(),
            None => {
                self.render_error(id, sequence, PICTURE_OFFSET, request.source, opcode, 27);
                return;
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
                    source: Vec::new(),
                    mask: Vec::new(),
                    argb: Some(pixels),
                }),
                name: None,
            },
        );
        self.retained_bytes_used += cursor_bytes;
        self.consume_grant(id, request.cid);
    }

    /// RENDER `SetPictureFilter` (30): `nearest` or `bilinear` with zero
    /// parameters on a drawable-backed or the admitted gradient Picture
    /// (C-69, C-204). Framing is checked before the 0.6 version gate.
    fn render_set_filter(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_set_picture_filter_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 30, error);
                return;
            }
        };
        if !self.render_minor_ready(id, 6) {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, 30);
            return;
        }
        let Some(picture) = self.pictures.get(&request.picture) else {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 30);
            return;
        };
        if picture.owner != id {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 30);
            return;
        }
        let name_admitted = matches!(request.filter.as_slice(), b"nearest" | b"bilinear");
        // A solid has no filter state; naming it is `BadMatch` (C-204).
        let source_admitted = !matches!(picture.source, PictureSource::Solid(_));
        if !name_admitted || !source_admitted || !request.values.is_empty() {
            self.send_error(id, ERROR_MATCH, sequence, request.picture, opcode, 30);
            return;
        }
        let selected = request.filter == b"bilinear";
        if let Some(picture) = self.pictures.get_mut(&request.picture) {
            picture.bilinear = selected;
        }
    }

    /// RENDER `SetPictureTransform` (28): replace only the named Picture's
    /// transform with the bounded subset, in the ordered checks of C-70.
    fn render_set_transform(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_set_picture_transform_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 28, error);
                return;
            }
        };
        if !self.render_minor_ready(id, 6) {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, 28);
            return;
        }
        let Some(picture) = self.pictures.get(&request.picture) else {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 28);
            return;
        };
        if picture.owner != id {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 28);
            return;
        }
        if matches!(picture.source, PictureSource::Solid(_)) {
            self.send_error(id, ERROR_MATCH, sequence, request.picture, opcode, 28);
            return;
        }
        let transform = match transform_from_wire(&request.transform) {
            Ok(transform) => transform,
            Err(MatrixError::Singular) => {
                self.send_error(id, ERROR_VALUE, sequence, request.picture, opcode, 28);
                return;
            }
            Err(MatrixError::OutOfSubset) => {
                self.send_error(id, ERROR_REQUEST, sequence, request.picture, opcode, 28);
                return;
            }
        };
        if let Some(picture) = self.pictures.get_mut(&request.picture) {
            picture.transform = transform;
        }
    }

    /// RENDER `CreateLinearGradient` (34): claim a free XID for the admitted
    /// two-stop gradient source Picture, checking operands before creating it
    /// (C-64, C-70).
    fn render_create_linear_gradient(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_create_linear_gradient_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 34, error);
                return;
            }
        };
        if !self.render_minor_ready(id, 11) {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, 34);
            return;
        }
        let client = self.clients.get(&id).expect("client exists");
        if !crate::server::owns_xid(client, request.picture) || self.resource_used(request.picture)
        {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.picture, opcode, 34);
            return;
        }
        // A zero-length vector has no direction; reject it before the count
        // check so every free-XID operand error is `BadValue` (C-70).
        let dx = i128::from(request.p2.0) - i128::from(request.p1.0);
        let dy = i128::from(request.p2.1) - i128::from(request.p1.1);
        if dx == 0 && dy == 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.picture, opcode, 34);
            return;
        }
        for (index, stop) in request.stops.iter().enumerate() {
            let out_of_range = stop.position < 0 || stop.position > FIXED_UNIT;
            let not_increasing = index > 0 && stop.position <= request.stops[index - 1].position;
            if out_of_range || not_increasing {
                self.send_error(id, ERROR_VALUE, sequence, request.picture, opcode, 34);
                return;
            }
        }
        if request.stops.len() != 2 {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                sequence,
                request.picture,
                opcode,
                34,
            );
            return;
        }
        if self.picture_count(id) >= PICTURE_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 34);
            return;
        }
        let stops = [
            gradient_stop(&request.stops[0]),
            gradient_stop(&request.stops[1]),
        ];
        let gradient = Gradient {
            p1: request.p1,
            p2: request.p2,
            stops,
        };
        self.pictures.insert(
            request.picture,
            Picture {
                owner: id,
                format: RenderFormat::Argb32,
                source: PictureSource::Gradient,
                repeat_normal: false,
                clip: None,
                poly_smooth: false,
                transform: PictureTransform::identity(),
                gradient: Some(Rc::new(gradient)),
                bilinear: false,
                repeat_pad: false,
            },
        );
        self.consume_grant(id, request.picture);
    }

    fn render_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_render_query_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 0, error);
                return;
            }
        };
        // Cap at 0.11: a newer client gets the server version; an older minor
        // gets its own (C-62).
        let (major, minor) = if request.client_major_version == 0 {
            (0u32, request.client_minor_version.min(11))
        } else {
            (0u32, 11u32)
        };
        let reply = RenderQueryVersionReply {
            major_version: major,
            minor_version: u32::from(minor),
        };
        // Minors 27 and 30 read this connection's negotiated version
        // (C-62, AC-210).
        if let Some(client) = self.clients.get_mut(&id) {
            client.render_version = Some((major as u16, minor as u16));
        }
        match encode_render_query_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 0, error),
        }
    }

    fn render_query_formats(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        if frame.len() != 4 || frame[1] != 1 || order.u16([frame[2], frame[3]]) != 1 {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, 1);
            return;
        }
        self.queue(id, pict_formats_reply(order, sequence));
    }

    /// Validate and decode the shared attribute switch.  `None` means the
    /// request was already rejected.
    #[allow(clippy::too_many_arguments)]
    fn picture_attributes(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        minor: u16,
        mask: u32,
        values: &AttributeValues,
        drawable_is_pixmap: bool,
    ) -> Option<PictureAttributes> {
        if mask & !CP_MASK_DEFINED != 0 {
            self.send_error(id, ERROR_VALUE, sequence, mask, opcode, minor);
            return None;
        }
        let mut attributes = PictureAttributes::default();
        let bad = |server: &mut Self, code: u8, value: u32| {
            server.send_error(id, code, sequence, value, opcode, minor);
        };
        if mask & CP_REPEAT != 0 {
            match values.repeat {
                Some(REPEAT_NONE) | None => attributes.repeat_normal = false,
                Some(REPEAT_NORMAL) if drawable_is_pixmap => attributes.repeat_normal = true,
                // Window pictures accept `Normal` but sample it as `None`;
                // only pixmap sources tile (C-65, C-67).
                Some(REPEAT_NORMAL) => attributes.repeat_normal = false,
                Some(value) if value <= 3 => {
                    bad(self, ERROR_IMPLEMENTATION, value);
                    return None;
                }
                Some(value) => {
                    bad(self, ERROR_VALUE, value);
                    return None;
                }
            }
        }
        if mask & CP_ALPHA_MAP != 0 {
            match values.alphamap {
                Some(0) | None => {}
                Some(_) => {
                    bad(self, ERROR_IMPLEMENTATION, 0);
                    return None;
                }
            }
        }
        for (bit, value) in [
            (CP_ALPHA_XORIGIN, values.alphaxorigin),
            (CP_ALPHA_YORIGIN, values.alphayorigin),
        ] {
            if mask & bit != 0 {
                match value {
                    Some(0) | None => {}
                    Some(value) => {
                        bad(self, ERROR_IMPLEMENTATION, value as u32);
                        return None;
                    }
                }
            }
        }
        for (bit, value) in [
            (CP_CLIP_XORIGIN, values.clipxorigin),
            (CP_CLIP_YORIGIN, values.clipyorigin),
        ] {
            if mask & bit != 0 {
                if let Some(value) = value {
                    if i16::try_from(value).is_err() {
                        bad(self, ERROR_VALUE, value as u32);
                        return None;
                    }
                    if bit == CP_CLIP_XORIGIN {
                        attributes.clip_origin.0 = value as i16;
                    } else {
                        attributes.clip_origin.1 = value as i16;
                    }
                }
            }
        }
        if mask & CP_CLIP_MASK != 0 {
            match values.clipmask {
                Some(0) | None => {}
                Some(_) => {
                    bad(self, ERROR_IMPLEMENTATION, 0);
                    return None;
                }
            }
        }
        if mask & CP_GRAPHICS_EXPOSURE != 0 {
            if let Some(value) = values.graphicsexposure {
                if value > 1 {
                    bad(self, ERROR_VALUE, value);
                    return None;
                }
            }
        }
        if mask & CP_SUBWINDOW_MODE != 0 {
            match values.subwindowmode {
                Some(SUBWINDOW_CLIP_BY_CHILDREN) | None => {}
                Some(1) => {
                    bad(self, ERROR_IMPLEMENTATION, 1);
                    return None;
                }
                Some(value) => {
                    bad(self, ERROR_VALUE, value);
                    return None;
                }
            }
        }
        if mask & CP_POLY_EDGE != 0 {
            match values.polyedge {
                Some(0) | None => attributes.poly_smooth = false,
                Some(1) => attributes.poly_smooth = true,
                Some(value) => {
                    bad(self, ERROR_VALUE, value);
                    return None;
                }
            }
        }
        if mask & CP_POLY_MODE != 0 {
            match values.polymode {
                // `Imprecise` is accepted and uses the same C-69 coverage as
                // `Precise` (C-65).
                Some(POLY_MODE_PRECISE) | Some(POLY_MODE_IMPRECISE) | None => {}
                Some(value) => {
                    bad(self, ERROR_VALUE, value);
                    return None;
                }
            }
        }
        if mask & CP_DITHER != 0 {
            match values.dither {
                Some(0) | None => {}
                Some(_) => {
                    bad(self, ERROR_IMPLEMENTATION, 0);
                    return None;
                }
            }
        }
        if mask & CP_COMPONENT_ALPHA != 0 {
            match values.componentalpha {
                Some(0) | None => {}
                Some(1) => {
                    bad(self, ERROR_IMPLEMENTATION, 1);
                    return None;
                }
                Some(value) => {
                    bad(self, ERROR_VALUE, value);
                    return None;
                }
            }
        }
        Some(attributes)
    }

    fn render_create_picture(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        // The switch slot count depends on the mask, so classify an unknown
        // bit before the generated decoder reads the slots (C-65, C-70).
        if frame.len() >= 20 {
            let mask = order.u32([frame[16], frame[17], frame[18], frame[19]]);
            if mask & !CP_MASK_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, opcode, 4);
                return;
            }
        }
        let request = match decode_create_picture_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 4, error);
                return;
            }
        };
        self.create_picture(id, sequence, opcode, &request);
    }

    fn create_picture(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &CreatePictureRequest,
    ) {
        let Some(format) = RenderFormat::from_id(request.format) else {
            self.render_error(id, sequence, PICT_FORMAT_OFFSET, request.format, opcode, 4);
            return;
        };
        let client = self.clients.get(&id).expect("client exists");
        if !crate::server::owns_xid(client, request.pid) || self.resource_used(request.pid) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.pid, opcode, 4);
            return;
        }
        if self.picture_count(id) >= PICTURE_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 4);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 4);
            return;
        }
        let (source, drawable_is_pixmap, drawable_depth) =
            if let Some(window) = self.windows.get(&request.drawable) {
                if window.input_only {
                    self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, 4);
                    return;
                }
                // A depth-32 ARGB window takes ARGB32 pictures; the
                // depth-24 window keeps its existing XRGB24 picture.
                let window_format_ok = match window.depth {
                    32 => format == RenderFormat::Argb32,
                    _ => format == RenderFormat::Xrgb24,
                };
                if !window_format_ok {
                    self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, 4);
                    return;
                }
                (PictureSource::Window(request.drawable), false, window.depth)
            } else if let Some(pixmap) = self.pixmaps.get(&request.drawable) {
                (
                    PictureSource::LivePixmap(request.drawable),
                    true,
                    pixmap.depth,
                )
            } else {
                self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 4);
                return;
            };
        if format.depth() != drawable_depth {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, 4);
            return;
        }
        let Some(attributes) = self.picture_attributes(
            id,
            sequence,
            opcode,
            4,
            request.value_mask,
            &AttributeValues::from(&request.value_list),
            drawable_is_pixmap,
        ) else {
            return;
        };
        self.pictures.insert(
            request.pid,
            Picture {
                owner: id,
                format,
                source,
                repeat_normal: attributes.repeat_normal,
                clip: None,
                poly_smooth: attributes.poly_smooth,
                transform: PictureTransform::identity(),
                gradient: None,
                bilinear: false,
                repeat_pad: false,
            },
        );
        self.consume_grant(id, request.pid);
    }

    fn render_change_picture(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        if frame.len() >= 12 {
            let mask = order.u32([frame[8], frame[9], frame[10], frame[11]]);
            if mask & !CP_MASK_DEFINED != 0 {
                self.send_error(id, ERROR_VALUE, sequence, mask, opcode, 5);
                return;
            }
        }
        let request = match decode_change_picture_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 5, error);
                return;
            }
        };
        self.change_picture(id, sequence, opcode, &request);
    }

    fn change_picture(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &ChangePictureRequest,
    ) {
        let Some(picture) = self.pictures.get(&request.picture) else {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 5);
            return;
        };
        if picture.owner != id {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 5);
            return;
        }
        if picture.source == PictureSource::Gradient {
            self.change_gradient_picture(id, sequence, opcode, request);
            return;
        }
        if matches!(picture.source, PictureSource::Solid(_)) {
            // A solid has no attributes; naming it as a target is `BadMatch`
            // (C-68).
            self.send_error(id, ERROR_MATCH, sequence, request.picture, opcode, 5);
            return;
        }
        let drawable_is_pixmap = matches!(
            picture.source,
            PictureSource::LivePixmap(_) | PictureSource::RetiredPixmap(_)
        );
        let Some(attributes) = self.picture_attributes(
            id,
            sequence,
            opcode,
            5,
            request.value_mask,
            &AttributeValues::from(&request.value_list),
            drawable_is_pixmap,
        ) else {
            return;
        };
        let Some(picture) = self.pictures.get_mut(&request.picture) else {
            return;
        };
        if request.value_mask & CP_REPEAT != 0 {
            picture.repeat_normal = attributes.repeat_normal;
        }
        if request.value_mask & CP_POLY_EDGE != 0 {
            picture.poly_smooth = attributes.poly_smooth;
        }
        if request.value_mask & CP_CLIP_MASK != 0 {
            // `ClipMask=None` removes the clip (C-66).
            picture.clip = None;
        }
        if request.value_mask & (CP_CLIP_XORIGIN | CP_CLIP_YORIGIN) != 0 {
            if let Some(clip) = picture.clip.as_mut() {
                if request.value_mask & CP_CLIP_XORIGIN != 0 {
                    clip.origin_x = attributes.clip_origin.0;
                }
                if request.value_mask & CP_CLIP_YORIGIN != 0 {
                    clip.origin_y = attributes.clip_origin.1;
                }
            }
        }
    }

    /// `ChangePicture` on a gradient Picture dispatches by `valueMask`: only
    /// the exact `Repeat` bit with `None` or `Pad` commits (C-65).
    fn change_gradient_picture(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &ChangePictureRequest,
    ) {
        if request.value_mask == 0 {
            return;
        }
        let repeat_value = match request.value_list.repeat {
            Some(REPEAT_NONE) => Some(false),
            Some(REPEAT_PAD) => Some(true),
            _ => None,
        };
        match (request.value_mask == CP_REPEAT, repeat_value) {
            (true, Some(repeat_pad)) => {
                if let Some(picture) = self.pictures.get_mut(&request.picture) {
                    picture.repeat_pad = repeat_pad;
                }
            }
            _ => {
                self.send_error(id, ERROR_MATCH, sequence, request.picture, opcode, 5);
            }
        }
    }

    fn render_set_clip(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_set_picture_clip_rectangles_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 6, error);
                return;
            }
        };
        self.set_picture_clip(id, sequence, opcode, &request);
    }

    fn set_picture_clip(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &SetPictureClipRectanglesRequest,
    ) {
        let Some(picture) = self.pictures.get(&request.picture) else {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 6);
            return;
        };
        if picture.owner != id {
            self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 6);
            return;
        }
        if matches!(
            picture.source,
            PictureSource::Solid(_) | PictureSource::Gradient
        ) {
            self.send_error(id, ERROR_MATCH, sequence, request.picture, opcode, 6);
            return;
        }
        let clip = PictureClip {
            rects: request
                .rectangles
                .iter()
                .map(|rect| {
                    RegionRect::new(
                        rect.x as i32,
                        rect.y as i32,
                        rect.width as u32,
                        rect.height as u32,
                    )
                })
                .collect(),
            origin_x: request.clip_x_origin,
            origin_y: request.clip_y_origin,
        };
        if let Some(picture) = self.pictures.get_mut(&request.picture) {
            picture.clip = Some(clip);
        }
    }

    pub(crate) fn render_free_picture(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_free_picture_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 7, error);
                return;
            }
        };
        match self.pictures.get(&request.picture) {
            Some(picture) if picture.owner == id => {}
            _ => {
                self.render_error(id, sequence, PICTURE_OFFSET, request.picture, opcode, 7);
                return;
            }
        }
        if let Some(picture) = self.pictures.remove(&request.picture) {
            self.release_retained_pixmap(&picture);
        }
    }

    fn render_create_solid_fill(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_create_solid_fill_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 33, error);
                return;
            }
        };
        let client = self.clients.get(&id).expect("client exists");
        if !crate::server::owns_xid(client, request.picture) || self.resource_used(request.picture)
        {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.picture, opcode, 33);
            return;
        }
        if self.picture_count(id) >= PICTURE_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 33);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 33);
            return;
        }
        self.pictures.insert(
            request.picture,
            Picture {
                owner: id,
                format: RenderFormat::Argb32,
                source: PictureSource::Solid(color_sample(&request.color)),
                repeat_normal: false,
                clip: None,
                poly_smooth: false,
                transform: PictureTransform::identity(),
                gradient: None,
                bilinear: false,
                repeat_pad: false,
            },
        );
        self.consume_grant(id, request.picture);
    }

    fn render_composite(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_composite_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 8, error);
                return;
            }
        };
        // C-70 checks the complete 36-byte frame before prior negotiation.
        if !self.render_negotiated(id) {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, 8);
            return;
        }
        self.composite(id, sequence, opcode, &request);
    }

    fn composite(&mut self, id: ClientId, sequence: u16, opcode: u8, request: &CompositeRequest) {
        // An undefined operator is `PictOp` before any operand (C-70).
        if !operator_defined(request.op) {
            self.render_error(
                id,
                sequence,
                PICT_OP_OFFSET,
                u32::from(request.op),
                opcode,
                8,
            );
            return;
        }
        // A gradient in any role selects C-70's ordered operand, role and
        // operator checks; every other request keeps the earlier admission.
        if self.composite_names_gradient(request) {
            self.composite_gradient(id, sequence, opcode, request);
            return;
        }
        if matches!(request.op, OP_OUT_REVERSE | OP_ADD) {
            self.composite_drawable_operator(id, sequence, opcode, request);
            return;
        }
        let Some(op) = self.validate_operator(id, sequence, opcode, 8, request.op, true) else {
            return;
        };
        let Some(src) = self.owned_picture(id, sequence, opcode, 8, request.src) else {
            return;
        };
        let mask = if request.mask == 0 {
            None
        } else {
            match self.owned_picture(id, sequence, opcode, 8, request.mask) {
                Some(picture) => Some(picture),
                None => return,
            }
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, 8, request.dst) else {
            return;
        };
        if matches!(dst.source, PictureSource::Solid(_)) {
            self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, 8);
            return;
        }
        if mask
            .as_ref()
            .is_some_and(|picture| picture.source == PictureSource::Gradient)
        {
            self.send_error(id, ERROR_MATCH, sequence, request.mask, opcode, 8);
            return;
        }
        if dst.source == PictureSource::Gradient {
            self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, 8);
            return;
        }
        self.composite_draw(id, sequence, opcode, op, &src, mask.as_ref(), &dst, request);
    }

    fn drawable_backed(picture: &Picture) -> bool {
        matches!(
            picture.source,
            PictureSource::Window(_)
                | PictureSource::LivePixmap(_)
                | PictureSource::RetiredPixmap(_)
        )
    }

    /// C-70 step 5 for drawable-backed `OutReverse` and `Add`: resolve source,
    /// mask and destination in order, then require a drawable destination,
    /// source and explicit drawable A1/A8 mask (C-169).
    fn composite_drawable_operator(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &CompositeRequest,
    ) {
        let Some(src) = self.owned_picture(id, sequence, opcode, 8, request.src) else {
            return;
        };
        let mask = if request.mask == 0 {
            None
        } else {
            match self.owned_picture(id, sequence, opcode, 8, request.mask) {
                Some(picture) => Some(picture),
                None => return,
            }
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, 8, request.dst) else {
            return;
        };
        if !Self::drawable_backed(&dst) {
            self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, 8);
            return;
        }
        if !Self::drawable_backed(&src) {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.src, opcode, 8);
            return;
        }
        if let Some(mask) = mask.as_ref() {
            if !Self::drawable_backed(mask)
                || !matches!(mask.format, RenderFormat::A1 | RenderFormat::A8)
            {
                self.send_error(id, ERROR_IMPLEMENTATION, sequence, request.mask, opcode, 8);
                return;
            }
        }
        self.composite_draw(
            id,
            sequence,
            opcode,
            request.op,
            &src,
            mask.as_ref(),
            &dst,
            request,
        );
    }

    /// Whether the request names a gradient Picture in any role, which selects
    /// C-70's ordered gradient checks (ADR-019).
    fn composite_names_gradient(&self, request: &CompositeRequest) -> bool {
        let names_gradient = |picture: u32| {
            self.pictures
                .get(&picture)
                .is_some_and(|record| record.source == PictureSource::Gradient)
        };
        names_gradient(request.src)
            || (request.mask != 0 && names_gradient(request.mask))
            || names_gradient(request.dst)
    }

    /// C-70 orders a gradient `Composite` as: undefined operator, operand
    /// resolution in source, mask, destination order, role checks, then
    /// operator admission (C-64, ADR-019).
    fn composite_gradient(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &CompositeRequest,
    ) {
        let Some(src) = self.owned_picture(id, sequence, opcode, 8, request.src) else {
            return;
        };
        let mask = if request.mask == 0 {
            None
        } else {
            match self.owned_picture(id, sequence, opcode, 8, request.mask) {
                Some(picture) => Some(picture),
                None => return,
            }
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, 8, request.dst) else {
            return;
        };
        // A gradient is a source only, and its admitted form has no mask and a
        // drawable-backed destination (C-64).
        if matches!(
            dst.source,
            PictureSource::Solid(_) | PictureSource::Gradient
        ) {
            self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, 8);
            return;
        }
        if mask.is_some() {
            self.send_error(id, ERROR_MATCH, sequence, request.mask, opcode, 8);
            return;
        }
        // `Src` and `Over` are the admitted operators; `Clear` and `Saturate`
        // are `BadMatch` and the other defined operators stay
        // `BadImplementation` (C-70).
        let op = match request.op {
            OP_SRC | OP_OVER => request.op,
            OP_CLEAR | OP_SATURATE => {
                self.send_error(id, ERROR_MATCH, sequence, u32::from(request.op), opcode, 8);
                return;
            }
            _ => {
                self.send_error(
                    id,
                    ERROR_IMPLEMENTATION,
                    sequence,
                    u32::from(request.op),
                    opcode,
                    8,
                );
                return;
            }
        };
        self.composite_draw(id, sequence, opcode, op, &src, None, &dst, request);
    }

    /// Shared `Composite` write path: snapshot the source and mask, compose
    /// into the destination and report the committed spans (C-67, C-71).
    #[allow(clippy::too_many_arguments)]
    fn composite_draw(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        op: u8,
        src: &Picture,
        mask: Option<&Picture>,
        dst: &Picture,
        request: &CompositeRequest,
    ) {
        if request.width == 0 || request.height == 0 {
            return;
        }
        let pixels = u64::from(request.width) * u64::from(request.height);
        if !self.scratch_bytes_allowed(pixels.saturating_mul(COMPOSITE_SCRATCH_BYTES)) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 8);
            return;
        }
        let rect = (
            request.dst_x as i32,
            request.dst_y as i32,
            request.width,
            request.height,
        );
        let clip = self.destination_clip(dst);
        let samples = if src.source == PictureSource::Gradient {
            self.gradient_composite_samples(src, dst, &clip, request)
        } else {
            self.snapshot_source(
                src,
                request.src_x as i32,
                request.src_y as i32,
                request.width,
                request.height,
            )
        };
        let mask_alphas = self.snapshot_mask(
            mask,
            request.mask_x as i32,
            request.mask_y as i32,
            request.width,
            request.height,
        );
        let written = self.composite_write_spans(&dst, rect, &clip, &samples, &mask_alphas);
        let _ = self.composite_into(dst, dst.format, rect, op, &samples, &mask_alphas, &clip);
        self.report_render_damage(id, sequence, dst, written);
    }

    /// Gradient samples for an admitted `Composite`: only the destination
    /// pixels that survive the drawable bounds and the destination clip are
    /// sampled, and every other slot stays suppressed so the write path skips
    /// it (C-67, C-71).
    fn gradient_composite_samples<F>(
        &self,
        src: &Picture,
        dst: &Picture,
        clip: &F,
        request: &CompositeRequest,
    ) -> Vec<Option<Sample>>
    where
        F: Fn(i32, i32) -> bool,
    {
        let extent = self.destination_extent(dst);
        let mut samples = Vec::with_capacity(request.width as usize * request.height as usize);
        for y in 0..request.height as i32 {
            for x in 0..request.width as i32 {
                let px = i32::from(request.dst_x) + x;
                let py = i32::from(request.dst_y) + y;
                let retained = px >= 0
                    && py >= 0
                    && extent.is_some_and(|(width, height)| px < width && py < height)
                    && clip(px, py);
                // C-67 registers the sample point at the center of virtual
                // pixel `src-x + (ix - dst-x)`; the loop index is
                // `ix - dst-x`, so the request origins and the absolute
                // destination index survive clipping.
                samples.push(retained.then(|| {
                    self.sample_gradient(
                        src,
                        i32::from(request.src_x) + x,
                        i32::from(request.src_y) + y,
                    )
                }));
            }
        }
        samples
    }

    fn render_fill_rectangles(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_fill_rectangles_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 26, error);
                return;
            }
        };
        self.fill_rectangles(id, sequence, opcode, &request);
    }

    fn fill_rectangles(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        request: &FillRectanglesRequest,
    ) {
        let Some(op) = self.validate_operator(id, sequence, opcode, 26, request.op, false) else {
            return;
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, 26, request.dst) else {
            return;
        };
        if matches!(
            dst.source,
            PictureSource::Solid(_) | PictureSource::Gradient
        ) {
            self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, 26);
            return;
        }
        let mut total_area: u64 = 0;
        for rect in &request.rects {
            total_area = total_area.saturating_add(u64::from(rect.width) * u64::from(rect.height));
        }
        if !self.scratch_bytes_allowed(total_area.saturating_mul(COMPOSITE_SCRATCH_BYTES)) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 26);
            return;
        }
        let clip = self.destination_clip(&dst);
        let color = color_sample(&request.color);
        let mut written = Vec::new();
        for rect in &request.rects {
            if rect.width == 0 || rect.height == 0 {
                continue;
            }
            let count = rect.width as usize * rect.height as usize;
            let samples = vec![Some(color); count];
            let mask_alphas = vec![Some(scale_channel(0xFFFF)); count];
            written.extend(self.render_write_spans(
                &dst,
                (rect.x as i32, rect.y as i32, rect.width, rect.height),
                &clip,
            ));
            let _ = self.composite_into(
                &dst,
                dst.format,
                (rect.x as i32, rect.y as i32, rect.width, rect.height),
                op,
                &samples,
                &mask_alphas,
                &clip,
            );
        }
        self.report_render_damage(id, sequence, &dst, written);
    }

    fn render_trapezoids(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_trapezoids_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 10, error);
                return;
            }
        };
        self.trapezoids(id, sequence, opcode, &request);
    }

    fn trapezoids(&mut self, id: ClientId, sequence: u16, opcode: u8, request: &TrapezoidsRequest) {
        let Some(op) = self.validate_operator(id, sequence, opcode, 10, request.op, false) else {
            return;
        };
        let mask_format = if request.mask_format == 0 {
            None
        } else {
            match RenderFormat::from_id(request.mask_format) {
                Some(format @ (RenderFormat::A1 | RenderFormat::A8)) => Some(format),
                Some(_) => {
                    self.send_error(
                        id,
                        ERROR_IMPLEMENTATION,
                        sequence,
                        request.mask_format,
                        opcode,
                        10,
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
                        10,
                    );
                    return;
                }
            }
        };
        let Some(src) = self.owned_picture(id, sequence, opcode, 10, request.src) else {
            return;
        };
        let Some(dst) = self.owned_picture(id, sequence, opcode, 10, request.dst) else {
            return;
        };
        if matches!(
            dst.source,
            PictureSource::Solid(_) | PictureSource::Gradient
        ) {
            self.send_error(id, ERROR_MATCH, sequence, request.dst, opcode, 10);
            return;
        }
        // Validate every record before touching pixels (C-69, C-70).
        let mut traps = Vec::with_capacity(request.traps.len());
        for trap in &request.traps {
            match Trap::parse(trap) {
                Ok(Some(parsed)) => traps.push(parsed),
                Ok(None) => {}
                Err(()) => {
                    self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 10);
                    return;
                }
            }
        }
        if traps.is_empty() {
            return;
        }
        let Some(drawable_bounds) = self.drawable_bounds(&dst) else {
            return;
        };
        let origin_x = traps[0].left_at(traps[0].top).floor() as i32;
        let origin_y = traps[0].top.floor() as i32;
        let mut bounds: Option<Bounds> = None;
        for trap in &traps {
            match bounds.as_mut() {
                Some(current) => current.include(trap.bounds()),
                None => bounds = Some(trap.bounds()),
            }
        }
        let Some(bounds) = bounds else {
            return;
        };
        let Some(bounds) = bounds.intersect(drawable_bounds) else {
            return;
        };
        if !self.scratch_bytes_allowed(
            bounds
                .area()
                .saturating_mul(COVERAGE_COMPOSITE_SCRATCH_BYTES),
        ) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 10);
            return;
        }
        let width = (bounds.right - bounds.left) as u16;
        let height = (bounds.bottom - bounds.top) as u16;
        let clip = self.destination_clip(&dst);
        let written =
            self.render_write_spans(&dst, (bounds.left, bounds.top, width, height), &clip);
        // The request names the source coordinate of the first trap's floored
        // upper-left; every pixel maps there plus its offset from that origin.
        // The snapshot is indexed from the union bounds, which may start left
        // of (or above) the first trap (C-69).
        let source_x = request.src_x as i32 + (bounds.left - origin_x);
        let source_y = request.src_y as i32 + (bounds.top - origin_y);
        let samples: Vec<Option<Sample>> = if src.source == PictureSource::Gradient {
            let mut samples = Vec::with_capacity(width as usize * height as usize);
            for y in 0..height as i32 {
                for x in 0..width as i32 {
                    samples.push(Some(self.sample_gradient(&src, source_x + x, source_y + y)));
                }
            }
            samples
        } else {
            self.snapshot_source(&src, source_x, source_y, width, height)
        };
        match mask_format {
            Some(format) => {
                let mut coverage = vec![0u16; width as usize * height as usize];
                for trap in &traps {
                    trap.accumulate(format, &bounds, width, &mut coverage);
                }
                let mask_alphas: Vec<Option<u64>> = coverage
                    .iter()
                    .map(|value| Some(scale_channel(*value)))
                    .collect();
                let _ = self.composite_into(
                    &dst,
                    dst.format,
                    (bounds.left, bounds.top, width, height),
                    op,
                    &samples,
                    &mask_alphas,
                    &clip,
                );
            }
            None => {
                // Each trap composites once, in list order; PolyEdge selects
                // Sharp (center) or Smooth (17x15) coverage (C-69).
                let format = if src.poly_smooth {
                    RenderFormat::A8
                } else {
                    RenderFormat::A1
                };
                for trap in &traps {
                    let mut coverage = vec![0u16; width as usize * height as usize];
                    trap.accumulate(format, &bounds, width, &mut coverage);
                    let mask_alphas: Vec<Option<u64>> = coverage
                        .iter()
                        .map(|value| Some(scale_channel(*value)))
                        .collect();
                    let _ = self.composite_into(
                        &dst,
                        dst.format,
                        (bounds.left, bounds.top, width, height),
                        op,
                        &samples,
                        &mask_alphas,
                        &clip,
                    );
                }
            }
        }
        self.report_render_damage(id, sequence, &dst, written);
    }

    /// `Saturate` is admitted only where the design enables it (C-169, C-70).
    #[allow(clippy::too_many_arguments)]
    fn validate_operator(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        minor: u16,
        op: u8,
        is_saturate_admitted: bool,
    ) -> Option<u8> {
        if !operator_defined(op) {
            self.render_error(id, sequence, PICT_OP_OFFSET, u32::from(op), opcode, minor);
            return None;
        }
        match op {
            OP_CLEAR | OP_SRC | OP_OVER => Some(op),
            OP_SATURATE if is_saturate_admitted => Some(op),
            _ => {
                self.send_error(
                    id,
                    ERROR_IMPLEMENTATION,
                    sequence,
                    u32::from(op),
                    opcode,
                    minor,
                );
                None
            }
        }
    }

    pub(crate) fn owned_picture(
        &mut self,
        id: ClientId,
        sequence: u16,
        opcode: u8,
        minor: u16,
        picture: u32,
    ) -> Option<Picture> {
        match self.pictures.get(&picture) {
            Some(record) if record.owner == id => Some(record.clone()),
            _ => {
                self.render_error(id, sequence, PICTURE_OFFSET, picture, opcode, minor);
                None
            }
        }
    }

    /// Destination bounds, picture clip, stacking and SHAPE visibility
    /// (C-66, C-71).
    pub(crate) fn destination_clip(&self, picture: &Picture) -> impl Fn(i32, i32) -> bool {
        let picture_clip = picture.clip.as_ref().map(PictureClip::region);
        let window_clip = match picture.source {
            PictureSource::Window(window) => Some((
                self.effective_clip_region(window),
                self.child_clip_rects(window),
            )),
            _ => None,
        };
        move |x: i32, y: i32| {
            if let Some(region) = &picture_clip {
                if !region.contains(x, y) {
                    return false;
                }
            }
            if let Some((region, children)) = &window_clip {
                if !region.contains(x, y) {
                    return false;
                }
                if children.iter().any(|clip| clip.contains(x, y)) {
                    return false;
                }
            }
            true
        }
    }

    pub(crate) fn drawable_bounds(&self, picture: &Picture) -> Option<(i32, i32)> {
        match picture.source {
            PictureSource::Window(window) => self
                .windows
                .get(&window)
                .map(|record| (record.width as i32, record.height as i32)),
            source @ (PictureSource::LivePixmap(_) | PictureSource::RetiredPixmap(_)) => self
                .picture_pixmap(source)
                .map(|pixmap| (pixmap.width as i32, pixmap.height as i32)),
            PictureSource::Solid(_) | PictureSource::Gradient => None,
        }
    }

    pub(crate) fn scratch_bytes_allowed(&self, bytes: u64) -> bool {
        bytes <= self.host.limits.max_pixmap_bytes as u64
    }

    /// Drawing-work budget for glyph requests, charged per glyph pixel.
    pub(crate) fn raster_bytes_allowed(&self, pixels: u64) -> bool {
        pixels.saturating_mul(4) <= self.host.limits.max_pixmap_bytes as u64
    }
}

/// Whether a Picture clip admits a selected source-pixel index (C-66).
fn picture_allows_clip(picture: &Picture, x: i32, y: i32) -> bool {
    picture
        .clip
        .as_ref()
        .is_none_or(|clip| clip.region().contains(x, y))
}

/// Why a supplied transform matrix was rejected (C-65, C-70).
enum MatrixError {
    Singular,
    OutOfSubset,
}

/// Classify a wire matrix: a zero determinant is `BadValue`, then any
/// nonsingular matrix outside `[[±1,0,tx],[0,±1,ty],[0,0,1]]` is
/// `BadRequest` (C-65, C-70).
fn transform_from_wire(
    matrix: &xserver_wire::generated::extension::TRANSFORM,
) -> Result<PictureTransform, MatrixError> {
    let m11 = i128::from(matrix.matrix11);
    let m12 = i128::from(matrix.matrix12);
    let m13 = i128::from(matrix.matrix13);
    let m21 = i128::from(matrix.matrix21);
    let m22 = i128::from(matrix.matrix22);
    let m23 = i128::from(matrix.matrix23);
    let m31 = i128::from(matrix.matrix31);
    let m32 = i128::from(matrix.matrix32);
    let m33 = i128::from(matrix.matrix33);
    let determinant = m11 * (m22 * m33 - m23 * m32) - m12 * (m21 * m33 - m23 * m31)
        + m13 * (m21 * m32 - m22 * m31);
    if determinant == 0 {
        return Err(MatrixError::Singular);
    }
    let scale = |value: i32| {
        if value == FIXED_UNIT {
            Some(1)
        } else if value == -FIXED_UNIT {
            Some(-1)
        } else {
            None
        }
    };
    let (Some(scale_x), Some(scale_y)) = (scale(matrix.matrix11), scale(matrix.matrix22)) else {
        return Err(MatrixError::OutOfSubset);
    };
    if matrix.matrix12 != 0
        || matrix.matrix21 != 0
        || matrix.matrix31 != 0
        || matrix.matrix32 != 0
        || matrix.matrix33 != FIXED_UNIT
    {
        return Err(MatrixError::OutOfSubset);
    }
    Ok(PictureTransform {
        scale_x,
        scale_y,
        translate_x: matrix.matrix13,
        translate_y: matrix.matrix23,
    })
}

fn gradient_stop(stop: &xserver_wire::render_gradient::LinearGradientStop) -> GradientStop {
    GradientStop {
        position: stop.position,
        red: stop.color.red,
        green: stop.color.green,
        blue: stop.color.blue,
        alpha: stop.color.alpha,
    }
}

/// Floor a raw 16.16 value to an integer coordinate.
fn floor_fixed_i64(value: i64) -> i64 {
    value.div_euclid(FIXED_ONE)
}

/// Round `numerator / denominator` to nearest, ties toward positive infinity.
/// `denominator` is always positive.
fn round_div(numerator: i128, denominator: i128) -> i128 {
    (numerator + denominator / 2).div_euclid(denominator)
}

impl Gradient {
    /// Sample the gradient at a mapped 16.16 point under the selected filter
    /// and repeat mode (C-69).
    fn sample(&self, x: i64, y: i64, bilinear: bool, pad: bool) -> Sample {
        if bilinear {
            self.sample_bilinear(x, y, pad)
        } else {
            self.sample_center(floor_fixed_i64(x), floor_fixed_i64(y), pad)
        }
    }

    /// Evaluate the gradient at the center of virtual pixel `(i, j)`.
    fn sample_center(&self, i: i64, j: i64, pad: bool) -> Sample {
        let qx = i * FIXED_ONE + FIXED_HALF;
        let qy = j * FIXED_ONE + FIXED_HALF;
        self.sample_point(qx, qy, pad)
    }

    fn sample_point(&self, qx: i64, qy: i64, pad: bool) -> Sample {
        let dx = i128::from(self.p2.0) - i128::from(self.p1.0);
        let dy = i128::from(self.p2.1) - i128::from(self.p1.1);
        // Creation rejects a zero-length vector, so the denominator is positive.
        let denominator = dx * dx + dy * dy;
        // Scale the dimensional `t = num/den` into the stops' 16.16 units.
        let numerator = ((i128::from(qx) - i128::from(self.p1.0)) * dx
            + (i128::from(qy) - i128::from(self.p1.1)) * dy)
            * i128::from(FIXED_ONE);
        let first = i128::from(self.stops[0].position);
        let last = i128::from(self.stops[1].position);
        let t_num = if numerator - first * denominator < 0 {
            if !pad {
                return Sample::TRANSPARENT;
            }
            first * denominator
        } else if numerator - last * denominator > 0 {
            if !pad {
                return Sample::TRANSPARENT;
            }
            last * denominator
        } else {
            numerator
        };
        let span_num = t_num - first * denominator;
        let span_den = (last - first) * denominator;
        let interpolate = |c0: u16, c1: u16| -> u16 {
            let value = i128::from(c0) * (span_den - span_num) + i128::from(c1) * span_num;
            round_div(value, span_den).clamp(0, 0xFFFF) as u16
        };
        let s0 = self.stops[0];
        let s1 = self.stops[1];
        let alpha = interpolate(s0.alpha, s1.alpha);
        let premultiply = |channel: u16| -> u16 {
            round_div(i128::from(channel) * i128::from(alpha), 65535).clamp(0, 0xFFFF) as u16
        };
        Sample::exact(
            premultiply(interpolate(s0.red, s1.red)),
            premultiply(interpolate(s0.green, s1.green)),
            premultiply(interpolate(s0.blue, s1.blue)),
            alpha,
        )
    }

    /// Four-tap bilinear filtering of the generated gradient pixels (C-69).
    fn sample_bilinear(&self, x: i64, y: i64, pad: bool) -> Sample {
        let u = x - FIXED_HALF;
        let v = y - FIXED_HALF;
        let i = floor_fixed_i64(u);
        let j = floor_fixed_i64(v);
        let fx = u - i * FIXED_ONE;
        let fy = v - j * FIXED_ONE;
        let taps = [
            (
                self.sample_center(i, j, pad),
                (FIXED_ONE - fx) * (FIXED_ONE - fy),
            ),
            (self.sample_center(i + 1, j, pad), fx * (FIXED_ONE - fy)),
            (self.sample_center(i, j + 1, pad), (FIXED_ONE - fx) * fy),
            (self.sample_center(i + 1, j + 1, pad), fx * fy),
        ];
        let weight_den = i128::from(FIXED_ONE * FIXED_ONE);
        let channel = |pick: fn(&Sample) -> u64| -> u16 {
            let sum: i128 = taps
                .iter()
                .map(|(sample, weight)| {
                    i128::from((pick(sample) / SAMPLE_SCALE) as u16) * i128::from(*weight)
                })
                .sum();
            round_div(sum, weight_den).clamp(0, 0xFFFF) as u16
        };
        Sample::exact(
            channel(|sample| sample.red),
            channel(|sample| sample.green),
            channel(|sample| sample.blue),
            channel(|sample| sample.alpha),
        )
    }
}

struct PictureAttributes {
    repeat_normal: bool,
    clip_origin: (i16, i16),
    poly_smooth: bool,
}

impl Default for PictureAttributes {
    fn default() -> Self {
        Self {
            repeat_normal: false,
            clip_origin: (0, 0),
            poly_smooth: false,
        }
    }
}

fn color_sample(color: &COLOR) -> Sample {
    Sample::exact(color.red, color.green, color.blue, color.alpha)
}

fn push_row_damage(damage: &mut Vec<crate::host::Damage>, changed: &[(i32, i32)]) {
    if changed.is_empty() {
        return;
    }
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    for (x, y) in changed {
        min_x = min_x.min(*x);
        max_x = max_x.max(*x);
        min_y = min_y.min(*y);
        max_y = max_y.max(*y);
    }
    damage.push(crate::host::Damage {
        x: min_x,
        y: min_y,
        width: (max_x - min_x + 1) as u32,
        height: (max_y - min_y + 1) as u32,
    });
}

/// Trapezoid geometry in pixel coordinates (16.16 fixed point reduced to
/// floats).  Endpoints may be reversed; `top`/`bottom` are absolute (C-69).
struct Trap {
    top: f64,
    bottom: f64,
    left_x1: f64,
    left_y1: f64,
    left_x2: f64,
    left_y2: f64,
    right_x1: f64,
    right_y1: f64,
    right_x2: f64,
    right_y2: f64,
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Bounds {
    fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    fn include(&mut self, other: Self) {
        self.left = self.left.min(other.left);
        self.top = self.top.min(other.top);
        self.right = self.right.max(other.right);
        self.bottom = self.bottom.max(other.bottom);
    }

    fn intersect(self, other: (i32, i32)) -> Option<Self> {
        let left = self.left.max(0);
        let top = self.top.max(0);
        let right = self.right.min(other.0);
        let bottom = self.bottom.min(other.1);
        (right > left && bottom > top).then(|| Self::new(left, top, right, bottom))
    }

    fn area(self) -> u64 {
        (self.right - self.left).max(0) as u64 * (self.bottom - self.top).max(0) as u64
    }
}

impl Trap {
    /// Decode one record; `Ok(None)` is an empty trap that does not draw.
    fn parse(trap: &TRAPEZOID) -> Result<Option<Self>, ()> {
        let coordinate = |value: i32| value as f64 / 65536.0;
        let top = coordinate(trap.top);
        let bottom = coordinate(trap.bottom);
        if top >= bottom {
            return Ok(None);
        }
        let point = |x: i32, y: i32| (coordinate(x), coordinate(y));
        let (left_x1, left_y1) = point(trap.left.p1.x, trap.left.p1.y);
        let (left_x2, left_y2) = point(trap.left.p2.x, trap.left.p2.y);
        let (right_x1, right_y1) = point(trap.right.p1.x, trap.right.p1.y);
        let (right_x2, right_y2) = point(trap.right.p2.x, trap.right.p2.y);
        if left_y1 == left_y2 || right_y1 == right_y2 {
            return Err(());
        }
        let parsed = Self {
            top,
            bottom,
            left_x1,
            left_y1,
            left_x2,
            left_y2,
            right_x1,
            right_y1,
            right_x2,
            right_y2,
        };
        if parsed.left_at(top) > parsed.right_at(top)
            || parsed.left_at(bottom) > parsed.right_at(bottom)
        {
            return Err(());
        }
        if parsed.left_at(top) == parsed.right_at(top)
            && parsed.left_at(bottom) == parsed.right_at(bottom)
        {
            return Ok(None);
        }
        Ok(Some(parsed))
    }

    fn left_at(&self, y: f64) -> f64 {
        interpolate(self.left_x1, self.left_y1, self.left_x2, self.left_y2, y)
    }

    fn right_at(&self, y: f64) -> f64 {
        interpolate(
            self.right_x1,
            self.right_y1,
            self.right_x2,
            self.right_y2,
            y,
        )
    }

    fn bounds(&self) -> Bounds {
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        for y in [self.top, self.bottom] {
            left = left.min(self.left_at(y));
            right = right.max(self.right_at(y));
        }
        Bounds::new(
            left.floor() as i32,
            self.top.floor() as i32,
            right.ceil() as i32,
            self.bottom.ceil() as i32,
        )
    }

    /// Add this trap's coverage to the mask grid.  A1 samples the pixel
    /// centre; A8 counts hits on the centred 17x15 Precise grid (C-69).
    fn accumulate(&self, format: RenderFormat, bounds: &Bounds, width: u16, coverage: &mut [u16]) {
        let (grid_x, grid_y) = match format {
            RenderFormat::A1 => (1u32, 1u32),
            _ => (17u32, 15u32),
        };
        let total = u64::from(grid_x) * u64::from(grid_y);
        for py in bounds.top..bounds.bottom {
            for px in bounds.left..bounds.right {
                let mut hits = 0u64;
                for sample_y in 0..grid_y {
                    let y = py as f64 + (sample_y as f64 + 0.5) / grid_y as f64;
                    if y < self.top || y >= self.bottom {
                        continue;
                    }
                    let left = self.left_at(y);
                    let right = self.right_at(y);
                    for sample_x in 0..grid_x {
                        let x = px as f64 + (sample_x as f64 + 0.5) / grid_x as f64;
                        if x >= left && x < right {
                            hits += 1;
                        }
                    }
                }
                if hits == 0 {
                    continue;
                }
                let value = ((hits * 0xFFFF + total / 2) / total) as u16;
                let index =
                    (py - bounds.top) as usize * width as usize + (px - bounds.left) as usize;
                coverage[index] = coverage[index].saturating_add(value);
            }
        }
    }
}

fn interpolate(x1: f64, y1: f64, x2: f64, y2: f64, y: f64) -> f64 {
    if y1 == y2 {
        return x1;
    }
    x1 + (x2 - x1) * (y - y1) / (y2 - y1)
}

/// `QueryPictFormats` reply built directly: the flat generator cannot express
/// the counted `PICTSCREEN`/`PICTDEPTH` nesting (C-63).
fn pict_formats_reply(order: ByteOrder, sequence: u16) -> Vec<u8> {
    let mut formats = Vec::new();
    let mut push_format = |id: u32,
                           depth: u8,
                           red: (u16, u16),
                           green: (u16, u16),
                           blue: (u16, u16),
                           alpha: (u16, u16)| {
        formats.extend_from_slice(&order.put_u32(id));
        formats.push(1); // PictType Direct
        formats.push(depth);
        formats.extend_from_slice(&[0, 0]);
        for (shift, mask) in [red, green, blue, alpha] {
            formats.extend_from_slice(&order.put_u16(shift));
            formats.extend_from_slice(&order.put_u16(mask));
        }
        formats.extend_from_slice(&order.put_u32(0)); // colormap None
    };
    push_format(FORMAT_A1_ID, 1, (0, 0), (0, 0), (0, 0), (0, 0x1));
    push_format(FORMAT_A8_ID, 8, (0, 0), (0, 0), (0, 0), (0, 0xFF));
    push_format(
        FORMAT_XRGB24_ID,
        24,
        (16, 0xFF),
        (8, 0xFF),
        (0, 0xFF),
        (0, 0),
    );
    push_format(
        FORMAT_ARGB32_ID,
        32,
        (16, 0xFF),
        (8, 0xFF),
        (0, 0xFF),
        (24, 0xFF),
    );

    let mut screens = Vec::new();
    screens.extend_from_slice(&order.put_u32(4)); // num_depths
    screens.extend_from_slice(&order.put_u32(FORMAT_ARGB32_ID)); // fallback
    let mut push_depth = |depth: u8, visuals: &[(u32, u32)]| {
        screens.push(depth);
        screens.push(0);
        screens.extend_from_slice(&order.put_u16(visuals.len() as u16));
        screens.extend_from_slice(&[0; 4]);
        for (visual, format) in visuals {
            screens.extend_from_slice(&order.put_u32(*visual));
            screens.extend_from_slice(&order.put_u32(*format));
        }
    };
    push_depth(1, &[]);
    push_depth(8, &[]);
    push_depth(24, &[(crate::setup::ROOT_VISUAL, FORMAT_XRGB24_ID)]);
    push_depth(32, &[]);

    let total = 32 + formats.len() + screens.len() + 4;
    let units = ((total - 32) / 4) as u32;
    let mut reply = Vec::with_capacity(total);
    reply.push(1);
    reply.push(0);
    reply.extend_from_slice(&order.put_u16(sequence));
    reply.extend_from_slice(&order.put_u32(units));
    reply.extend_from_slice(&order.put_u32(4)); // num_formats
    reply.extend_from_slice(&order.put_u32(1)); // num_screens
    reply.extend_from_slice(&order.put_u32(4)); // num_depths
    reply.extend_from_slice(&order.put_u32(1)); // num_visuals
    reply.extend_from_slice(&order.put_u32(1)); // num_subpixel
    reply.extend_from_slice(&[0; 4]);
    reply.extend_from_slice(&formats);
    reply.extend_from_slice(&screens);
    reply.extend_from_slice(&order.put_u32(0)); // SubPixel Unknown
    reply
}

#[cfg(test)]
mod tests;
