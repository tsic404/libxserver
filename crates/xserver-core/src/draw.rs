//! Software pixel storage and fills for the declared depth-24 subset (C-13).

#[derive(Clone, Copy, Debug)]
pub struct Gc {
    /// GX function 0-15; 3 is `copy`.
    pub function: u8,
    pub plane_mask: u32,
    pub foreground: u32,
    pub background: u32,
}

impl Default for Gc {
    fn default() -> Self {
        Self {
            function: 3,
            plane_mask: 0xFFFF_FFFF,
            foreground: 0,
            background: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

pub const PIXEL_MASK: u32 = 0x00FF_FFFF;

/// Fill each rectangle in request order, drawing overlap once per covering
/// rectangle. Coordinates are clipped to the drawable interior, and `covered`
/// excludes pixels hidden by stacked child windows (C-13).
pub fn fill_rectangles<F>(
    pixels: &mut [u32],
    drawable_width: u16,
    drawable_height: u16,
    gc: &Gc,
    rectangles: &[Rect],
    covered: F,
) where
    F: Fn(i32, i32) -> bool,
{
    let source = gc.foreground & gc.plane_mask;
    for rectangle in rectangles {
        let x0 = rectangle.x.max(0) as i32;
        let y0 = rectangle.y.max(0) as i32;
        let x1 = (rectangle.x as i32 + rectangle.width as i32).min(drawable_width as i32);
        let y1 = (rectangle.y as i32 + rectangle.height as i32).min(drawable_height as i32);
        for y in y0..y1 {
            let row = y as usize * drawable_width as usize;
            for x in x0..x1 {
                if covered(x, y) {
                    continue;
                }
                let index = row + x as usize;
                let destination = pixels[index];
                let result = gx(gc.function, source, destination);
                pixels[index] =
                    (result & gc.plane_mask) | (destination & !gc.plane_mask) & PIXEL_MASK;
            }
        }
    }
}

/// X11 GX function applied bitwise over a source and destination pixel.
pub fn gx(function: u8, source: u32, destination: u32) -> u32 {
    let value = match function & 0x0F {
        0 => 0,
        1 => source & destination,
        2 => source & !destination,
        3 => source,
        4 => !source & destination,
        5 => destination,
        6 => source ^ destination,
        7 => source | destination,
        8 => !(source | destination),
        9 => !(source ^ destination),
        10 => !destination,
        11 => source | !destination,
        12 => !source,
        13 => !source | destination,
        14 => !(source & destination),
        _ => !0,
    };
    value & PIXEL_MASK
}
