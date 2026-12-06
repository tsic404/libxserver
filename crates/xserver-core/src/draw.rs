//! Software pixel storage and fills for the declared depth-24 subset (C-13).

#[derive(Clone, Copy, Debug)]
pub struct Gc {
    /// GX function 0-15; 3 is `copy`.
    pub function: u8,
    pub plane_mask: u32,
    pub foreground: u32,
    pub background: u32,
    /// Whether `CopyArea` emits `GraphicsExposure`/`NoExposure` (C-147).
    pub graphics_exposures: bool,
}

impl Default for Gc {
    fn default() -> Self {
        Self {
            function: 3,
            plane_mask: 0xFFFF_FFFF,
            foreground: 0,
            background: 0,
            graphics_exposures: true,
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

#[derive(Clone, Copy, Debug)]
pub struct Arc {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    /// Degrees times 64, counterclockwise from the positive x axis.
    pub angle1: i16,
    pub angle2: i16,
}

/// The 24-bit depth-24 pixel mask.
pub const PIXEL_MASK: u32 = 0x00FF_FFFF;

/// Per-pixel access shared by owned and SysV-backed pixmap storage.
pub trait PixelStore {
    fn pixel(&self, index: usize) -> u32;
    fn set_pixel(&mut self, index: usize, value: u32);
}

impl PixelStore for Vec<u32> {
    fn pixel(&self, index: usize) -> u32 {
        self[index]
    }

    fn set_pixel(&mut self, index: usize, value: u32) {
        self[index] = value;
    }
}

/// Low `depth` bits of a pixel value; depth 32 keeps all 32 bits.
pub fn depth_mask(depth: u8) -> u32 {
    if depth >= 32 {
        u32::MAX
    } else {
        (1u32 << depth) - 1
    }
}

/// Fill each rectangle in request order, drawing overlap once per covering
/// rectangle. Coordinates are clipped to the drawable interior, `covered`
/// excludes pixels hidden by stacked child windows, and `mask` keeps the
/// drawable's depth bits (C-13, C-46).
pub fn fill_rectangles<P, F>(
    pixels: &mut P,
    drawable_width: u16,
    drawable_height: u16,
    gc: &Gc,
    rectangles: &[Rect],
    covered: F,
    mask: u32,
) where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
{
    let plane = gc.plane_mask & mask;
    let source = gc.foreground & plane;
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
                let destination = pixels.pixel(index) & mask;
                let result = gx(gc.function, source, destination) & mask;
                pixels.set_pixel(index, (result & plane) | (destination & !plane & mask));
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
    value
}

/// Pixels covered by one `ArcPieSlice` arc (C-46).  Angles are in 1/64 degree
/// units; a sweep of one full turn or more keeps the whole ellipse.
pub fn arc_pixels(arc: &Arc, drawable_width: u32, drawable_height: u32) -> Vec<(i32, i32)> {
    let mut covered = Vec::new();
    if arc.width == 0 || arc.height == 0 {
        return covered;
    }
    let center_x = arc.x as f64 + arc.width as f64 / 2.0;
    let center_y = arc.y as f64 + arc.height as f64 / 2.0;
    let radius_x = arc.width as f64 / 2.0;
    let radius_y = arc.height as f64 / 2.0;
    let start = arc.angle1 as f64 / 64.0;
    // `angle2` is the signed extent from `angle1`, not an end angle, so a
    // 360° extent fills the whole ellipse whatever its start.
    let sweep = arc.angle2 as f64 / 64.0;
    let full = sweep.abs() >= 360.0;
    let x0 = (arc.x as i32).max(0);
    let y0 = (arc.y as i32).max(0);
    let x1 = (arc.x as i32 + arc.width as i32).min(drawable_width as i32);
    let y1 = (arc.y as i32 + arc.height as i32).min(drawable_height as i32);
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = (x as f64 + 0.5 - center_x) / radius_x;
            // Screen y grows downward; negate to keep X11's counterclockwise
            // angle convention.
            let dy = (center_y - (y as f64 + 0.5)) / radius_y;
            if dx * dx + dy * dy > 1.0 {
                continue;
            }
            if !full {
                let angle = dy.atan2(dx).to_degrees();
                let relative = (angle - start).rem_euclid(360.0);
                let inside = if sweep >= 0.0 {
                    relative <= sweep
                } else {
                    (360.0 - relative).rem_euclid(360.0) <= -sweep
                };
                if !inside {
                    continue;
                }
            }
            covered.push((x, y));
        }
    }
    covered
}

/// Depth-24 solid arc fill under the GC function, plane mask, and foreground
/// (C-13, C-46).
pub fn fill_arcs<P, F>(
    pixels: &mut P,
    drawable_width: u16,
    drawable_height: u16,
    gc: &Gc,
    arcs: &[Arc],
    covered: F,
) where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
{
    let plane = gc.plane_mask & PIXEL_MASK;
    let source = gc.foreground & plane;
    for arc in arcs {
        for (x, y) in arc_pixels(arc, drawable_width as u32, drawable_height as u32) {
            if covered(x, y) {
                continue;
            }
            let index = y as usize * drawable_width as usize + x as usize;
            let destination = pixels.pixel(index) & PIXEL_MASK;
            let result = gx(gc.function, source, destination) & PIXEL_MASK;
            pixels.set_pixel(
                index,
                (result & plane) | (destination & !plane & PIXEL_MASK),
            );
        }
    }
}
