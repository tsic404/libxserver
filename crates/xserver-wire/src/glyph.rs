//! RENDER glyph request codecs (C-62, C-70, C-208–C-210).
//!
//! The flat generator emits requests with fixed records and primitive lists.
//! The glyph requests carry counted `GLYPHINFO` records, an image payload whose
//! padded rows must match the metrics exactly, and the variable glyph-element
//! stream, so their codecs live here, written from the locked `render.xml` and
//! the 0.11 protocol text.
//!
//! Every decoder validates the declared frame and every count before the
//! caller sees a value, so a malformed request is `BadLength` without partial
//! state (C-210).

use crate::{ByteOrder, Cursor, WireError, WireResult};

/// Bytes of one `GLYPH` key in `AddGlyphs`.
const GLYPH_ID_BYTES: usize = 4;
/// Bytes of one `GLYPHINFO` record.
const GLYPH_INFO_BYTES: usize = 12;
/// Bytes of one `xGlyphElt` prefix: length, two pad bytes and two deltas.
const GLYPH_ELT_BYTES: usize = 8;

/// One `GLYPHINFO`: unsigned dimensions, signed bearings and advances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphInfo {
    pub width: u16,
    pub height: u16,
    pub x: i16,
    pub y: i16,
    pub x_off: i16,
    pub y_off: i16,
}

impl GlyphInfo {
    /// Bytes one image occupies: every row padded to four bytes (C-208).
    pub fn padded_bytes(&self) -> usize {
        let row = (self.width as usize).div_ceil(4) * 4;
        row * self.height as usize
    }

    /// Bytes the entry is charged: metrics plus padded pixels (C-25).
    pub fn charged_bytes(&self) -> usize {
        GLYPH_INFO_BYTES + self.padded_bytes()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateGlyphSetRequest {
    pub gsid: u32,
    pub format: u32,
}

pub fn decode_create_glyph_set_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<CreateGlyphSetRequest> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(17, true)?;
    c.require_units(3)?;
    let gsid = c.read_u32()?;
    let format = c.read_u32()?;
    c.expect_end()?;
    Ok(CreateGlyphSetRequest { gsid, format })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreeGlyphSetRequest {
    pub glyphset: u32,
}

pub fn decode_free_glyph_set_request(
    order: ByteOrder,
    frame: &[u8],
) -> WireResult<FreeGlyphSetRequest> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(19, true)?;
    c.require_units(2)?;
    let glyphset = c.read_u32()?;
    c.expect_end()?;
    Ok(FreeGlyphSetRequest { glyphset })
}

/// `AddGlyphs`: parallel ID and metric arrays plus the padded image payload.
/// `data` borrows the request frame; callers that retain glyphs copy it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddGlyphsRequest<'a> {
    pub glyphset: u32,
    pub ids: Vec<u32>,
    pub info: Vec<GlyphInfo>,
    pub data: &'a [u8],
}

pub fn decode_add_glyphs_request<'a>(
    order: ByteOrder,
    frame: &'a [u8],
) -> WireResult<AddGlyphsRequest<'a>> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(20, true)?;
    c.require_frame_matches_header(c.declared_units()?)?;
    let glyphset = c.read_u32()?;
    let count = c.read_u32()? as usize;
    let records = count
        .checked_mul(GLYPH_ID_BYTES + GLYPH_INFO_BYTES)
        .ok_or_else(|| WireError::bad_length("AddGlyphs count overflow", count as u32))?;
    c.require_min_len(records)?;
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        ids.push(c.read_u32()?);
    }
    let mut info = Vec::with_capacity(count);
    for _ in 0..count {
        info.push(GlyphInfo {
            width: c.read_u16()?,
            height: c.read_u16()?,
            x: c.read_i16()?,
            y: c.read_i16()?,
            x_off: c.read_i16()?,
            y_off: c.read_i16()?,
        });
    }
    let data = c.remaining_bytes();
    let expected: usize = info.iter().map(GlyphInfo::padded_bytes).sum();
    if expected != data.len() {
        return Err(WireError::bad_length(
            "AddGlyphs image payload does not match its metrics",
            data.len() as u32,
        ));
    }
    Ok(AddGlyphsRequest {
        glyphset,
        ids,
        info,
        data,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FreeGlyphsRequest {
    pub glyphset: u32,
    pub glyphs: Vec<u32>,
}

pub fn decode_free_glyphs_request(order: ByteOrder, frame: &[u8]) -> WireResult<FreeGlyphsRequest> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(22, true)?;
    c.require_frame_matches_header(c.declared_units()?)?;
    let glyphset = c.read_u32()?;
    let mut glyphs = Vec::with_capacity(c.remaining() / GLYPH_ID_BYTES);
    while c.remaining() > 0 {
        glyphs.push(c.read_u32()?);
    }
    Ok(FreeGlyphsRequest { glyphset, glyphs })
}

/// One element of the glyph-element stream. `SetSwitch` names another glyph
/// set; the design keeps that form excluded (C-209, C-210).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlyphCommand {
    Element { dx: i16, dy: i16, glyphs: Vec<u32> },
    SetSwitch(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositeGlyphsRequest {
    pub op: u8,
    pub src: u32,
    pub dst: u32,
    pub mask_format: u32,
    pub glyphset: u32,
    pub src_x: i16,
    pub src_y: i16,
    pub commands: Vec<GlyphCommand>,
}

/// Decode `CompositeGlyphs8` (23), `CompositeGlyphs16` (24) or
/// `CompositeGlyphs32` (25): the glyph-element layout carries 8-, 16- or
/// 32-bit IDs in the connection's byte order (C-209).
pub fn decode_composite_glyphs_request(
    order: ByteOrder,
    frame: &[u8],
    minor: u16,
) -> WireResult<CompositeGlyphsRequest> {
    let glyph_bytes = match minor {
        24 => 2,
        25 => 4,
        _ => 1,
    };
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(minor as u8, true)?;
    c.require_frame_matches_header(c.declared_units()?)?;
    let op = c.read_u8()?;
    c.skip(3)?;
    let src = c.read_u32()?;
    let dst = c.read_u32()?;
    let mask_format = c.read_u32()?;
    let glyphset = c.read_u32()?;
    let src_x = c.read_i16()?;
    let src_y = c.read_i16()?;
    let mut commands = Vec::new();
    while c.remaining() > 0 {
        c.require_min_len(GLYPH_ELT_BYTES)?;
        let len = c.read_u8()?;
        c.skip(3)?;
        let dx = c.read_i16()?;
        let dy = c.read_i16()?;
        if len == 0xff {
            // Every contained GLYPHSET is transmitted most significant byte
            // first, independent of the connection order (RENDER 0.11).
            let mut set = [0u8; 4];
            c.read_exact(&mut set)?;
            commands.push(GlyphCommand::SetSwitch(u32::from_be_bytes(set)));
            continue;
        }
        let count = len as usize;
        c.require_min_len(count * glyph_bytes)?;
        let mut glyphs = Vec::with_capacity(count);
        for _ in 0..count {
            let glyph = match glyph_bytes {
                1 => u32::from(c.read_u8()?),
                2 => u32::from(c.read_u16()?),
                _ => c.read_u32()?,
            };
            glyphs.push(glyph);
        }
        let pad = (4 - (count * glyph_bytes % 4)) % 4;
        c.skip(pad)?;
        commands.push(GlyphCommand::Element { dx, dy, glyphs });
    }
    Ok(CompositeGlyphsRequest {
        op,
        src,
        dst,
        mask_format,
        glyphset,
        src_x,
        src_y,
        commands,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ByteOrder, WireErrorKind};

    const ORDERS: [ByteOrder; 2] = [ByteOrder::Little, ByteOrder::Big];
    /// The advertised Direct A8 format ID (C-63).
    const FORMAT_A8: u32 = 2;

    /// One request body written in the connection's byte order.
    struct Body {
        order: ByteOrder,
        bytes: Vec<u8>,
    }

    impl Body {
        fn new(order: ByteOrder) -> Self {
            Self {
                order,
                bytes: Vec::new(),
            }
        }

        fn u8(mut self, value: u8) -> Self {
            self.bytes.push(value);
            self
        }

        fn pad(mut self, count: usize) -> Self {
            self.bytes.extend(std::iter::repeat_n(0u8, count));
            self
        }

        fn u16(mut self, value: u16) -> Self {
            let bytes = match self.order {
                ByteOrder::Little => value.to_le_bytes(),
                ByteOrder::Big => value.to_be_bytes(),
            };
            self.bytes.extend_from_slice(&bytes);
            self
        }

        fn i16(self, value: i16) -> Self {
            self.u16(value as u16)
        }

        fn u32(mut self, value: u32) -> Self {
            let bytes = match self.order {
                ByteOrder::Little => value.to_le_bytes(),
                ByteOrder::Big => value.to_be_bytes(),
            };
            self.bytes.extend_from_slice(&bytes);
            self
        }

        fn raw(mut self, bytes: &[u8]) -> Self {
            self.bytes.extend_from_slice(bytes);
            self
        }

        fn done(self) -> Vec<u8> {
            self.bytes
        }
    }

    /// Wrap a body in an extension request header whose units match the frame.
    fn frame(order: ByteOrder, minor: u8, body: &[u8]) -> Vec<u8> {
        assert_eq!(body.len() % 4, 0, "test bodies are four-byte aligned");
        let units = (4 + body.len()) / 4;
        let mut bytes = vec![0x80u8, minor];
        let length = match order {
            ByteOrder::Little => (units as u16).to_le_bytes(),
            ByteOrder::Big => (units as u16).to_be_bytes(),
        };
        bytes.extend_from_slice(&length);
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn add_glyphs__reads_parallel_ids_metrics_and_padded_payload() {
        for order in ORDERS {
            let body = Body::new(order)
                .u32(0x40)
                .u32(2)
                .u32(7)
                .u32(9)
                .u16(2)
                .u16(2)
                .i16(-1)
                .i16(2)
                .i16(3)
                .i16(-4)
                .u16(1)
                .u16(1)
                .i16(0)
                .i16(0)
                .i16(0)
                .i16(0)
                .raw(&[1, 2, 0, 0, 3, 4, 0, 0])
                .raw(&[9, 0, 0, 0])
                .done();
            let bytes = frame(order, 20, &body);
            let request = decode_add_glyphs_request(order, &bytes).expect("AddGlyphs");
            assert_eq!(request.glyphset, 0x40);
            assert_eq!(request.ids, vec![7, 9]);
            assert_eq!(
                request.info[0],
                GlyphInfo {
                    width: 2,
                    height: 2,
                    x: -1,
                    y: 2,
                    x_off: 3,
                    y_off: -4,
                }
            );
            assert_eq!(request.info[1].padded_bytes(), 4);
            assert_eq!(request.data, &[1, 2, 0, 0, 3, 4, 0, 0, 9, 0, 0, 0]);
        }
    }

    #[test]
    fn add_glyphs__rejects_a_payload_that_misses_its_metrics() {
        for order in ORDERS {
            // 2x2 metrics need eight padded bytes; four are supplied.
            let body = Body::new(order)
                .u32(0x40)
                .u32(1)
                .u32(7)
                .u16(2)
                .u16(2)
                .i16(0)
                .i16(0)
                .i16(0)
                .i16(0)
                .raw(&[1, 2, 3, 4])
                .done();
            let error = decode_add_glyphs_request(order, &frame(order, 20, &body))
                .expect_err("short payload");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }

    #[test]
    fn add_glyphs__rejects_a_truncated_metric_record() {
        for order in ORDERS {
            // Two IDs but only one metric record.
            let body = Body::new(order)
                .u32(0x40)
                .u32(2)
                .u32(7)
                .u32(9)
                .u16(1)
                .u16(1)
                .i16(0)
                .i16(0)
                .i16(0)
                .i16(0)
                .done();
            let error = decode_add_glyphs_request(order, &frame(order, 20, &body))
                .expect_err("truncated metrics");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }

    #[test]
    fn free_glyphs__rejects_a_length_that_disagrees_with_the_frame() {
        for order in ORDERS {
            let body = Body::new(order).u32(0x40).u32(7).done();
            let mut bytes = frame(order, 22, &body);
            let declared = (bytes.len() / 4 + 1) as u16;
            let length = match order {
                ByteOrder::Little => declared.to_le_bytes(),
                ByteOrder::Big => declared.to_be_bytes(),
            };
            bytes[2..4].copy_from_slice(&length);
            let error = decode_free_glyphs_request(order, &bytes).expect_err("length mismatch");
            assert_eq!(error.kind, WireErrorKind::BadLength);

            let bytes = frame(order, 22, &body);
            let request = decode_free_glyphs_request(order, &bytes).expect("FreeGlyphs");
            assert_eq!(request.glyphset, 0x40);
            assert_eq!(request.glyphs, vec![7]);
        }
    }

    #[test]
    fn create_glyph_set__requires_exactly_three_units() {
        for order in ORDERS {
            let body = Body::new(order).u32(0x40).u32(FORMAT_A8).done();
            let request = decode_create_glyph_set_request(order, &frame(order, 17, &body))
                .expect("CreateGlyphSet");
            assert_eq!(request.gsid, 0x40);
            assert_eq!(request.format, FORMAT_A8);

            let short = Body::new(order).u32(0x40).done();
            assert_eq!(
                decode_create_glyph_set_request(order, &frame(order, 17, &short))
                    .expect_err("short body")
                    .kind,
                WireErrorKind::BadLength
            );
        }
    }

    /// The fixed composite header plus one element prefix.
    fn composite_body(order: ByteOrder, mask_format: u32) -> Body {
        Body::new(order)
            .u8(3)
            .pad(3)
            .u32(0x50)
            .u32(0x51)
            .u32(mask_format)
            .u32(0x40)
            .i16(1)
            .i16(2)
    }

    #[test]
    fn composite_glyphs8__steps_over_element_padding() {
        for order in ORDERS {
            let body = composite_body(order, 0)
                .u8(3)
                .pad(3)
                .i16(4)
                .i16(5)
                .raw(&[1, 2, 3, 0])
                .u8(1)
                .pad(3)
                .i16(-6)
                .i16(7)
                .raw(&[9, 0, 0, 0])
                .done();
            let request = decode_composite_glyphs_request(order, &frame(order, 23, &body), 23)
                .expect("CompositeGlyphs8");
            assert_eq!(request.src, 0x50);
            assert_eq!(request.dst, 0x51);
            assert_eq!(request.mask_format, 0);
            assert_eq!(request.glyphset, 0x40);
            assert_eq!((request.src_x, request.src_y), (1, 2));
            assert_eq!(
                request.commands,
                vec![
                    GlyphCommand::Element {
                        dx: 4,
                        dy: 5,
                        glyphs: vec![1, 2, 3],
                    },
                    GlyphCommand::Element {
                        dx: -6,
                        dy: 7,
                        glyphs: vec![9],
                    },
                ]
            );
        }
    }

    #[test]
    fn composite_glyphs16__decodes_ids_in_the_connection_order() {
        for order in ORDERS {
            let body = composite_body(order, 0)
                .u8(2)
                .pad(3)
                .i16(0)
                .i16(0)
                .u16(0x0102)
                .u16(0x00FF)
                .done();
            let request = decode_composite_glyphs_request(order, &frame(order, 24, &body), 24)
                .expect("CompositeGlyphs16");
            assert_eq!(
                request.commands,
                vec![GlyphCommand::Element {
                    dx: 0,
                    dy: 0,
                    glyphs: vec![0x0102, 0x00FF],
                }]
            );
        }
    }

    #[test]
    fn composite_glyphs__reads_the_switch_set_big_endian() {
        for order in ORDERS {
            // The contained GLYPHSET is most-significant-byte first whatever
            // the connection order (RENDER 0.11).
            let body = composite_body(order, 0)
                .u8(0xFF)
                .pad(3)
                .i16(0)
                .i16(0)
                .raw(&[0x00, 0x00, 0x01, 0x02])
                .done();
            let request = decode_composite_glyphs_request(order, &frame(order, 23, &body), 23)
                .expect("CompositeGlyphs8 switch");
            assert_eq!(request.commands, vec![GlyphCommand::SetSwitch(0x0000_0102)]);
        }
    }

    #[test]
    fn composite_glyphs__rejects_a_truncated_glyph_element() {
        for order in ORDERS {
            // Five 8-bit IDs are declared but only two bytes follow.
            let body = composite_body(order, 0)
                .u8(5)
                .pad(3)
                .i16(0)
                .i16(0)
                .raw(&[1, 2, 0, 0])
                .done();
            let error = decode_composite_glyphs_request(order, &frame(order, 23, &body), 23)
                .expect_err("truncated element");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }

    #[test]
    fn composite_glyphs__rejects_a_truncated_metrics_free_body() {
        for order in ORDERS {
            // The fixed header alone is one unit short of the required layout.
            let body = Body::new(order).u8(3).pad(3).u32(0x50).done();
            let error = decode_composite_glyphs_request(order, &frame(order, 23, &body), 23)
                .expect_err("short fixed header");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }

    #[test]
    fn composite_glyphs32__decodes_full_width_ids_and_zero_count() {
        for order in ORDERS {
            let body = composite_body(order, 0)
                .u8(2)
                .pad(3)
                .i16(1)
                .i16(0)
                .u32(0x0800_0001)
                .u32(0x0800_0002)
                .u8(5)
                .pad(3)
                .i16(1)
                .i16(0)
                .u32(0x0800_0003)
                .u32(0x0800_010a)
                .u32(0x0800_0004)
                .u32(0x0800_0005)
                .u32(0x0800_0006)
                .u8(0)
                .pad(3)
                .i16(2)
                .i16(0)
                .done();
            let bytes = frame(order, 25, &body);
            assert_eq!(bytes.len(), 80);
            let request =
                decode_composite_glyphs_request(order, &bytes, 25).expect("CompositeGlyphs32");
            assert_eq!(request.op, 3);
            assert_eq!(request.glyphset, 0x40);
            assert_eq!(
                request.commands,
                vec![
                    GlyphCommand::Element {
                        dx: 1,
                        dy: 0,
                        glyphs: vec![0x0800_0001, 0x0800_0002],
                    },
                    GlyphCommand::Element {
                        dx: 1,
                        dy: 0,
                        glyphs: vec![
                            0x0800_0003,
                            0x0800_010a,
                            0x0800_0004,
                            0x0800_0005,
                            0x0800_0006,
                        ],
                    },
                    GlyphCommand::Element {
                        dx: 2,
                        dy: 0,
                        glyphs: Vec::new(),
                    },
                ]
            );
        }
    }

    #[test]
    fn composite_glyphs32__rejects_truncated_lists_without_padding() {
        for order in ORDERS {
            // Two CARD32 IDs are declared but only one follows.
            let body = composite_body(order, 0)
                .u8(2)
                .pad(3)
                .i16(0)
                .i16(0)
                .u32(1)
                .done();
            let error = decode_composite_glyphs_request(order, &frame(order, 25, &body), 25)
                .expect_err("truncated 32-bit list");
            assert_eq!(error.kind, WireErrorKind::BadLength);

            // A complete 0xff prefix without its four-byte set ID.
            let body = composite_body(order, 0)
                .u8(0xff)
                .pad(3)
                .i16(0)
                .i16(0)
                .done();
            let error = decode_composite_glyphs_request(order, &frame(order, 25, &body), 25)
                .expect_err("short switch");
            assert_eq!(error.kind, WireErrorKind::BadLength);

            // A trailing four-byte unit cannot begin another element.
            let body = composite_body(order, 0).raw(&[1, 2, 3, 4]).done();
            let error = decode_composite_glyphs_request(order, &frame(order, 25, &body), 25)
                .expect_err("trailing data");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }

    #[test]
    fn composite_glyphs32__rejects_a_short_fixed_header() {
        for order in ORDERS {
            let body = Body::new(order)
                .u8(3)
                .pad(3)
                .u32(0x50)
                .u32(0x51)
                .u32(0)
                .u32(0x40)
                .done();
            let error = decode_composite_glyphs_request(order, &frame(order, 25, &body), 25)
                .expect_err("short 25 header");
            assert_eq!(error.kind, WireErrorKind::BadLength);
        }
    }

    #[test]
    fn composite_glyphs32__reads_the_switch_set_big_endian() {
        for order in ORDERS {
            let body = composite_body(order, 0)
                .u8(0xff)
                .pad(3)
                .i16(0)
                .i16(0)
                .raw(&[0x00, 0x00, 0x01, 0x02])
                .done();
            let request = decode_composite_glyphs_request(order, &frame(order, 25, &body), 25)
                .expect("CompositeGlyphs32 switch");
            assert_eq!(request.commands, vec![GlyphCommand::SetSwitch(0x0000_0102)]);
        }
    }
}
