//! Software pixel storage and fills for the declared depth-24 subset (C-13).

#[derive(Clone, Copy, Debug)]
pub struct Gc {
    /// GX function 0-15; 3 is `copy`.
    pub function: u8,
    pub plane_mask: u32,
    pub foreground: u32,
    pub background: u32,
    /// `FillStyle` committed by `CreateGC`/`ChangeGC`; 0 is solid, and a
    /// depth-24 drawable also admits 1 with one explicit 2x2 tile (C-147,
    /// C-192). Painting under `Tiled` is refused, so tile pixels never reach
    /// a draw.
    pub fill_style: u8,
    /// `SubwindowMode` read from the low byte of its slot: 0 clips children
    /// out, 1 includes their visible pixels (C-147, C-214).
    pub subwindow_mode: u8,
    /// Signed `GCClipOriginX/Y`; inert until a client clip is installed
    /// (C-147, C-201).
    pub clip_origin: (i16, i16),
    /// Admitted line width and cap style pair (C-193); `0`/`1` are the
    /// defaults of a GC created without those fields, so C-198's zero-width
    /// butt lines stay the thin-line form.
    pub line_width: u16,
    pub cap_style: u8,
    pub graphics_exposures: bool,
    /// Whether `CreateGC` bound a live tile.  Painting under `Tiled` with a
    /// bound tile is refused (C-194), so the tiles never reach a draw.
    pub has_tile: bool,
}

impl Default for Gc {
    fn default() -> Self {
        Self {
            function: 3,
            plane_mask: 0xFFFF_FFFF,
            subwindow_mode: 0,
            clip_origin: (0, 0),
            foreground: 0,
            background: 0,
            fill_style: 0,
            line_width: 0,
            cap_style: 1,
            graphics_exposures: true,
            has_tile: false,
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

/// A rectangle whose origin is not limited to the protocol's signed 16-bit
/// wire fields, so `PolyRectangle` keeps wide coordinates until fill and
/// damage computation (C-195).
#[derive(Clone, Copy, Debug)]
pub struct WideRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl RectGeometry for WideRect {
    fn origin(&self) -> (i32, i32) {
        (self.x, self.y)
    }

    fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }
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

/// One rectangle in drawable-local coordinates. Core fills take wire `Rect`s;
/// an `IncludeInferiors` visit translates into a child's coordinates, which
/// may exceed `i16`, so it passes `WideRect` (C-214).
pub trait RectGeometry {
    fn origin(&self) -> (i32, i32);
    fn extent(&self) -> (u32, u32);
}

impl RectGeometry for Rect {
    fn origin(&self) -> (i32, i32) {
        (i32::from(self.x), i32::from(self.y))
    }

    fn extent(&self) -> (u32, u32) {
        (u32::from(self.width), u32::from(self.height))
    }
}

impl RectGeometry for crate::region::RegionRect {
    fn origin(&self) -> (i32, i32) {
        (self.x, self.y)
    }

    fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// Arc geometry for one fill, in drawable-local coordinates.
pub trait ArcGeometry {
    fn geometry(&self) -> (i32, i32, u16, u16, i16, i16);
}

impl ArcGeometry for Arc {
    fn geometry(&self) -> (i32, i32, u16, u16, i16, i16) {
        (
            i32::from(self.x),
            i32::from(self.y),
            self.width,
            self.height,
            self.angle1,
            self.angle2,
        )
    }
}

/// Wide arc for one translated `IncludeInferiors` fill (C-214).
#[derive(Clone, Copy, Debug)]
pub struct WideArc {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    pub angle1: i16,
    pub angle2: i16,
}

impl ArcGeometry for WideArc {
    fn geometry(&self) -> (i32, i32, u16, u16, i16, i16) {
        (
            self.x,
            self.y,
            self.width,
            self.height,
            self.angle1,
            self.angle2,
        )
    }
}

/// One polygon vertex; wide vertices keep a translated path exact (C-214).
pub trait PointGeometry {
    fn point(&self) -> (i32, i32);
}

impl PointGeometry for (i16, i16) {
    fn point(&self) -> (i32, i32) {
        (i32::from(self.0), i32::from(self.1))
    }
}

impl PointGeometry for (i32, i32) {
    fn point(&self) -> (i32, i32) {
        *self
    }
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
pub fn fill_rectangles<P, F, R>(
    pixels: &mut P,
    drawable_width: u32,
    drawable_height: u32,
    gc: &Gc,
    rectangles: &[R],
    covered: F,
    mask: u32,
) -> usize
where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
    R: RectGeometry,
{
    let plane = gc.plane_mask & mask;
    let source = gc.foreground & plane;
    let mut written = 0usize;
    for rectangle in rectangles {
        let (rx, ry) = rectangle.origin();
        let (rw, rh) = rectangle.extent();
        let x0 = rx.max(0);
        let y0 = ry.max(0);
        let x1 = (i64::from(rx) + i64::from(rw)).min(i64::from(drawable_width)) as i32;
        let y1 = (i64::from(ry) + i64::from(rh)).min(i64::from(drawable_height)) as i32;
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
                written += 1;
            }
        }
    }
    written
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
    arc_pixels_at(
        i32::from(arc.x),
        i32::from(arc.y),
        arc.width,
        arc.height,
        arc.angle1,
        arc.angle2,
        drawable_width,
        drawable_height,
    )
}

/// `arc_pixels` at a wide origin, so a translated inferior keeps the arc
/// geometry it had in the named drawable (C-214).
#[allow(clippy::too_many_arguments)]
pub fn arc_pixels_at(
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    angle1: i16,
    angle2: i16,
    drawable_width: u32,
    drawable_height: u32,
) -> Vec<(i32, i32)> {
    let bbox = (
        x,
        y,
        x.saturating_add(i32::from(width)),
        y.saturating_add(i32::from(height)),
    );
    arc_pixels_in(
        x,
        y,
        width,
        height,
        angle1,
        angle2,
        drawable_width,
        drawable_height,
        bbox,
    )
}

/// `arc_pixels_at` restricted to one window, so a caller that only needs the
/// pixels of its writable area never walks the whole bounding box (C-46).
#[allow(clippy::too_many_arguments)]
pub fn arc_pixels_at_within(
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    angle1: i16,
    angle2: i16,
    drawable_width: u32,
    drawable_height: u32,
    window: (i32, i32, i32, i32),
) -> Vec<(i32, i32)> {
    arc_pixels_in(
        x,
        y,
        width,
        height,
        angle1,
        angle2,
        drawable_width,
        drawable_height,
        window,
    )
}

#[allow(clippy::too_many_arguments)]
fn arc_pixels_in(
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    angle1: i16,
    angle2: i16,
    drawable_width: u32,
    drawable_height: u32,
    window: (i32, i32, i32, i32),
) -> Vec<(i32, i32)> {
    let mut covered = Vec::new();
    if width == 0 || height == 0 {
        return covered;
    }
    let center_x = x as f64 + width as f64 / 2.0;
    let center_y = y as f64 + height as f64 / 2.0;
    let radius_x = width as f64 / 2.0;
    let radius_y = height as f64 / 2.0;
    let start = angle1 as f64 / 64.0;
    // `angle2` is the signed extent from `angle1`, not an end angle, so a
    // 360° extent fills the whole ellipse whatever its start.
    let sweep = angle2 as f64 / 64.0;
    let full = sweep.abs() >= 360.0;
    // Every loop bound is the intersection of the arc's box, the drawable and
    // the caller's window, so the scan cost follows the writable area.
    let x0 = x.max(0).max(window.0);
    let y0 = y.max(0).max(window.1);
    let x1 = (i64::from(x) + i64::from(width))
        .min(i64::from(drawable_width))
        .min(i64::from(window.2)) as i32;
    let y1 = (i64::from(y) + i64::from(height))
        .min(i64::from(drawable_height))
        .min(i64::from(window.3)) as i32;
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
pub fn fill_arcs<P, F, A>(
    pixels: &mut P,
    drawable_width: u32,
    drawable_height: u32,
    gc: &Gc,
    arcs: &[A],
    covered: F,
) -> usize
where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
    A: ArcGeometry,
{
    let plane = gc.plane_mask & PIXEL_MASK;
    let source = gc.foreground & plane;
    let mut written = 0usize;
    for arc in arcs {
        let (x, y, width, height, angle1, angle2) = arc.geometry();
        for (px, py) in arc_pixels_at(
            x,
            y,
            width,
            height,
            angle1,
            angle2,
            drawable_width,
            drawable_height,
        ) {
            if covered(px, py) {
                continue;
            }
            let index = py as usize * drawable_width as usize + px as usize;
            let destination = pixels.pixel(index) & PIXEL_MASK;
            let result = gx(gc.function, source, destination) & PIXEL_MASK;
            pixels.set_pixel(
                index,
                (result & plane) | (destination & !plane & PIXEL_MASK),
            );
            written += 1;
        }
    }
    written
}

/// Tight bounding rectangle of a polygon path, or `None` when it has no
/// points. Coordinates stay drawable-local and may lie outside the drawable.
pub fn polygon_bounds(points: &[(i16, i16)]) -> Option<Rect> {
    let &(first_x, first_y) = points.first()?;
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (first_x, first_y, first_x, first_y);
    for &(x, y) in &points[1..] {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    Some(Rect {
        x: min_x,
        y: min_y,
        width: (max_x as i32 - min_x as i32) as u16,
        height: (max_y as i32 - min_y as i32) as u16,
    })
}

/// Depth-24 solid polygon fill under the GC function, plane mask, and
/// foreground (C-13, C-159).
///
/// Rows sample pixel centers and use the even-odd rule, so the shape hint the
/// client sends never changes the result. The half-open edge test keeps a
/// shared vertex and a horizontal edge from being crossed twice, which would
/// leave a hole or double coverage on the request's own boundary.
pub fn fill_polygon<P, F, T>(
    pixels: &mut P,
    drawable_width: u32,
    drawable_height: u32,
    gc: &Gc,
    points: &[T],
    covered: F,
    mask: u32,
) -> usize
where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
    T: PointGeometry,
{
    let Some(first) = points.first() else {
        return 0;
    };
    if points.len() < 3 {
        return 0;
    }
    let (first_x, first_y) = first.point();
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (first_x, first_y, first_x, first_y);
    for point in &points[1..] {
        let (x, y) = point.point();
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let plane = gc.plane_mask & mask;
    let source = gc.foreground & plane;
    let mut written = 0usize;
    let top = min_y.max(0);
    let bottom = (i64::from(max_y) + 1).min(i64::from(drawable_height)) as i32;
    let mut crossings: Vec<f64> = Vec::with_capacity(points.len());
    for y in top..bottom {
        let sample_y = y as f64 + 0.5;
        crossings.clear();
        for index in 0..points.len() {
            let (ax, ay) = points[index].point();
            let (bx, by) = points[(index + 1) % points.len()].point();
            let (ax, ay, bx, by) = (ax as f64, ay as f64, bx as f64, by as f64);
            if (ay <= sample_y && sample_y < by) || (by <= sample_y && sample_y < ay) {
                let t = (sample_y - ay) / (by - ay);
                crossings.push(ax + t * (bx - ax));
            }
        }
        crossings.sort_by(|left, right| left.total_cmp(right));
        for span in crossings.chunks_exact(2) {
            // The smallest x whose center is strictly right of the edge.
            let start = ((span[0] - 0.5).floor() as i32 + 1).max(0);
            // The first x whose center is no longer left of the opposite edge.
            let end = ((span[1] - 0.5).ceil() as i32).min(drawable_width as i32);
            for x in start..end {
                if covered(x, y) {
                    continue;
                }
                let index = y as usize * drawable_width as usize + x as usize;
                let destination = pixels.pixel(index) & mask;
                let result = gx(gc.function, source, destination) & mask;
                pixels.set_pixel(index, (result & plane) | (destination & !plane & mask));
                written += 1;
            }
        }
    }
    written
}

/// Visit every pixel of one X11 thin line, both endpoints included.
///
/// The integer error walk keeps a pixel count of `max(|dx|, |dy|) + 1` and
/// never writes a coordinate twice (C-198).
pub fn for_each_line_pixel(
    mut x: i32,
    mut y: i32,
    end_x: i32,
    end_y: i32,
    mut visit: impl FnMut(i32, i32),
) {
    let dx = (end_x - x).abs();
    let dy = (end_y - y).abs();
    let step_x = if x < end_x { 1 } else { -1 };
    let step_y = if y < end_y { 1 } else { -1 };
    let mut error = dx - dy;
    loop {
        visit(x, y);
        if x == end_x && y == end_y {
            return;
        }
        let doubled = error * 2;
        if doubled > -dy {
            error -= dy;
            x += step_x;
        }
        if doubled < dx {
            error += dx;
            y += step_y;
        }
    }
}

/// Stroke one thin line under the GC function, plane mask and clip.
///
/// `include_start` and `include_end` let a polyline suppress the pixel a
/// neighbouring segment already wrote at a join (C-198).
#[allow(clippy::too_many_arguments)]
pub fn draw_thin_line<P, F>(
    pixels: &mut P,
    drawable_width: u32,
    drawable_height: u32,
    gc: &Gc,
    covered: F,
    mask: u32,
    start: (i32, i32),
    end: (i32, i32),
    include_start: bool,
    include_end: bool,
) -> usize
where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
{
    let plane = gc.plane_mask & mask;
    let source = gc.foreground & plane;
    let mut written = 0usize;
    for_each_line_pixel(start.0, start.1, end.0, end.1, |x, y| {
        if !(include_start || (x, y) != start) || !(include_end || (x, y) != end) {
            return;
        }
        if x < 0 || y < 0 || x >= drawable_width as i32 || y >= drawable_height as i32 {
            return;
        }
        if covered(x, y) {
            return;
        }
        let index = y as usize * drawable_width as usize + x as usize;
        let destination = pixels.pixel(index) & mask;
        let result = gx(gc.function, source, destination) & mask;
        pixels.set_pixel(index, (result & plane) | (destination & !plane & mask));
        written += 1;
    });
    written
}
