//! Default-map TrueColor color allocation (C-187-C-189).
//!
//! Both requests answer for the fixed C-60 visual only.  They compute a
//! pixel and the allocated RGB values from either three numeric components or
//! the locked X.Org rgb 1.1.0 name table.  Nothing is assigned: no cell, XID,
//! map state or event changes.  The setup default map keeps its C-52 read
//! restriction, so a color returned here still reads `BadValue` there.

use std::cmp::Ordering;
use std::sync::LazyLock;

use xserver_wire::generated::core::{
    ERROR_COLORMAP, ERROR_IMPLEMENTATION, ERROR_LENGTH, ERROR_NAME,
};
use xserver_wire::{ByteOrder, Writer};

use crate::server::{ClientId, Server};
use crate::setup::ROOT_COLORMAP;

/// The locked X.Org rgb 1.1.0 name table, embedded so neither host files nor
/// locale can change the lookup (C-188).
const RGB_TXT: &str = include_str!("../../../vendor/rgb-1.1.0/rgb.txt");

/// Setup black and white, the only pixels the default map reads (C-52).
const DEFAULT_BLACK: u32 = 0;
const DEFAULT_WHITE: u32 = 0x00FF_FFFF;

struct ColorValues {
    pixel: u32,
    exact: (u16, u16, u16),
    visual: Option<(u16, u16, u16)>,
}

struct NamedColor {
    name: &'static str,
    channels: [u8; 3],
}

/// Fold one byte with ASCII case rules only (C-188).
fn fold(byte: u8) -> u8 {
    byte.to_ascii_lowercase()
}

/// Compare a query name with a table name, folding ASCII case and keeping
/// spaces significant.
fn folded_cmp(query: &[u8], candidate: &str) -> Ordering {
    let candidate = candidate.as_bytes();
    let mut index = 0;
    loop {
        match (query.get(index), candidate.get(index)) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left), Some(right)) => {
                let left = fold(*left);
                let right = fold(*right);
                if left != right {
                    return left.cmp(&right);
                }
            }
        }
        index += 1;
    }
}

fn parse_rgb_txt() -> Vec<NamedColor> {
    let mut rows = Vec::new();
    for line in RGB_TXT.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        // `R G B <whitespace> Name`; the name keeps its internal spaces.
        let mut rest = line;
        let mut channels = [0u8; 3];
        let mut parsed = true;
        for channel in &mut channels {
            rest = rest.trim_start();
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            match rest[..end].parse::<u8>() {
                Ok(value) => *channel = value,
                Err(_) => {
                    parsed = false;
                    break;
                }
            }
            rest = &rest[end..];
        }
        if !parsed {
            continue;
        }
        let name = rest.trim();
        if name.is_empty() {
            continue;
        }
        rows.push(NamedColor { name, channels });
    }
    rows.sort_unstable_by(|left, right| folded_cmp(left.name.as_bytes(), right.name));
    rows
}

static NAMED_COLORS: LazyLock<Vec<NamedColor>> = LazyLock::new(parse_rgb_txt);

fn find_named(name: &[u8]) -> Option<&'static NamedColor> {
    if name.is_empty() {
        return None;
    }
    let table = &*NAMED_COLORS;
    let mut low = 0usize;
    let mut high = table.len();
    while low < high {
        let middle = low + (high - low) / 2;
        match folded_cmp(name, table[middle].name) {
            Ordering::Less => high = middle,
            Ordering::Greater => low = middle + 1,
            Ordering::Equal => return Some(&table[middle]),
        }
    }
    None
}

/// The nearest C-60 eight-bit channel value for a `CARD16` component (C-187).
fn round_channel(component: u16) -> u8 {
    ((u32::from(component) + 128) / 257) as u8
}

fn packed_color(channels: [u8; 3]) -> (u32, u16, u16, u16) {
    let red = u16::from(channels[0]) * 257;
    let green = u16::from(channels[1]) * 257;
    let blue = u16::from(channels[2]) * 257;
    let pixel =
        (u32::from(channels[0]) << 16) | (u32::from(channels[1]) << 8) | u32::from(channels[2]);
    (pixel, red, green, blue)
}

impl Server {
    /// Reject any colormap other than the setup default before resolving a
    /// name (C-189).
    fn accepts_color_map(&mut self, id: ClientId, sequence: u16, cmap: u32, opcode: u8) -> bool {
        if cmap == ROOT_COLORMAP {
            return true;
        }
        if self.colormaps.contains_key(&cmap) {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, cmap, opcode, 0);
        } else {
            self.send_error(id, ERROR_COLORMAP, sequence, cmap, opcode, 0);
        }
        false
    }

    fn color_reply(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        values: ColorValues,
    ) {
        let mut writer = match Writer::reply(order, 0, sequence, 32) {
            Ok(writer) => writer,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 0, error);
                return;
            }
        };
        // `AllocColor` replies with RGB, pad and pixel; `AllocNamedColor`
        // replies with the pixel, then the exact and visual RGB triples.
        match values.visual {
            None => {
                let _ = writer.write_u16(values.exact.0);
                let _ = writer.write_u16(values.exact.1);
                let _ = writer.write_u16(values.exact.2);
                let _ = writer.pad(2);
                let _ = writer.write_u32(values.pixel);
            }
            Some(visual) => {
                let _ = writer.write_u32(values.pixel);
                let _ = writer.write_u16(values.exact.0);
                let _ = writer.write_u16(values.exact.1);
                let _ = writer.write_u16(values.exact.2);
                let _ = writer.write_u16(visual.0);
                let _ = writer.write_u16(visual.1);
                let _ = writer.write_u16(visual.2);
            }
        }
        self.queue(id, writer.finish());
    }

    pub(crate) fn alloc_color(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if frame.len() != 16 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                order.u16([frame[2], frame[3]]) as u32,
                84,
                0,
            );
            return;
        }
        let cmap = order.u32([frame[4], frame[5], frame[6], frame[7]]);
        if !self.accepts_color_map(id, sequence, cmap, 84) {
            return;
        }
        let components = [
            order.u16([frame[8], frame[9]]),
            order.u16([frame[10], frame[11]]),
            order.u16([frame[12], frame[13]]),
        ];
        let channels = [
            round_channel(components[0]),
            round_channel(components[1]),
            round_channel(components[2]),
        ];
        let (pixel, red, green, blue) = packed_color(channels);
        self.color_reply(
            id,
            order,
            sequence,
            84,
            ColorValues {
                pixel,
                exact: (red, green, blue),
                visual: None,
            },
        );
    }

    pub(crate) fn alloc_named_color(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if frame.len() < 12 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                order.u16([frame[2], frame[3]]) as u32,
                85,
                0,
            );
            return;
        }
        let cmap = order.u32([frame[4], frame[5], frame[6], frame[7]]);
        let name_len = order.u16([frame[8], frame[9]]) as usize;
        // A count that does not describe the padded frame is a shape error
        // (C-189), checked before the map and the name.
        if frame.len() != 12 + name_len.div_ceil(4) * 4 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                order.u16([frame[2], frame[3]]) as u32,
                85,
                0,
            );
            return;
        }
        if !self.accepts_color_map(id, sequence, cmap, 85) {
            return;
        }
        let name = &frame[12..12 + name_len];
        let Some(color) = find_named(name) else {
            self.send_error(id, ERROR_NAME, sequence, 0, 85, 0);
            return;
        };
        let (pixel, red, green, blue) = packed_color(color.channels);
        self.color_reply(
            id,
            order,
            sequence,
            85,
            ColorValues {
                pixel,
                exact: (red, green, blue),
                visual: Some((red, green, blue)),
            },
        );
    }
}

/// The setup default map reads only its advertised black and white (C-52).
pub(crate) fn default_map_rejects_pixel(pixel: u32) -> bool {
    pixel != DEFAULT_BLACK && pixel != DEFAULT_WHITE
}
