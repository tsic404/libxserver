//! Depth-1 bitmap storage and solid fills (C-36, C-37, C-46).
//!
//! Rows use the setup bitmap bit order (LSBFirst) and 32-bit scanline padding,
//! so read-back is a direct copy of the stored bytes.  Drawing honours the GC
//! function and plane-mask bit 0 only; higher GC bits are ignored.

use crate::draw::{gx, Gc, Rect};
use crate::region::{Region, RegionRect};

pub const BITMAP_SCANLINE_UNIT: usize = 32;
pub const BITMAP_SCANLINE_PAD: usize = 32;

#[derive(Clone, Debug)]
pub struct Bitmap {
    pub width: u16,
    pub height: u16,
    pub stride: usize,
    pub bits: Vec<u8>,
}

impl Bitmap {
    pub fn stride_for(width: u16) -> usize {
        (width as usize).div_ceil(BITMAP_SCANLINE_PAD) * (BITMAP_SCANLINE_UNIT / 8)
    }

    /// Bytes this bitmap will occupy, without allocating them (C-25).
    pub fn storage_bytes(width: u16, height: u16) -> usize {
        Self::stride_for(width) * height as usize
    }

    pub fn new(width: u16, height: u16) -> Self {
        let stride = Self::stride_for(width);
        Self {
            width,
            height,
            stride,
            bits: vec![0; stride * height as usize],
        }
    }

    pub fn bytes(&self) -> usize {
        self.bits.len()
    }

    pub fn get(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return false;
        }
        let index = y as usize * self.stride + x as usize / 8;
        self.bits[index] & (1 << (x as usize % 8)) != 0
    }

    pub fn set(&mut self, x: i32, y: i32, value: bool) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let index = y as usize * self.stride + x as usize / 8;
        let mask = 1 << (x as usize % 8);
        if value {
            self.bits[index] |= mask;
        } else {
            self.bits[index] &= !mask;
        }
    }

    /// Set bits as window-interior rectangles, one run per row.
    pub fn region(&self) -> Region {
        let mut rects = Vec::new();
        for y in 0..self.height as i32 {
            let mut x = 0;
            while x < self.width as i32 {
                if !self.get(x, y) {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < self.width as i32 && self.get(x, y) {
                    x += 1;
                }
                rects.push(RegionRect::new(start, y, (x - start) as u32, 1));
            }
        }
        Region::from_rects(rects)
    }

    fn apply(&mut self, x: i32, y: i32, gc: &Gc) {
        if gc.plane_mask & 1 == 0 {
            return;
        }
        let source = (gc.foreground & 1) as u32;
        let destination = u32::from(self.get(x, y));
        let result = gx(gc.function, source, destination) & 1;
        self.set(x, y, result != 0);
    }

    /// Commit one supplied source bit under the GC function and plane-mask
    /// bit 0; no GC color mapping applies (C-202).
    pub fn write_bit(&mut self, gc: &Gc, x: i32, y: i32, source: u32) {
        if gc.plane_mask & 1 == 0 {
            return;
        }
        let destination = u32::from(self.get(x, y));
        let result = gx(gc.function, source & 1, destination) & 1;
        let value = (result & (gc.plane_mask & 1)) | (destination & !gc.plane_mask & 1);
        self.set(x, y, value != 0);
    }

    pub fn fill_rectangles<F>(&mut self, gc: &Gc, rectangles: &[Rect], covered: F)
    where
        F: Fn(i32, i32) -> bool,
    {
        for rectangle in rectangles {
            let x0 = rectangle.x.max(0) as i32;
            let y0 = rectangle.y.max(0) as i32;
            let x1 = (rectangle.x as i32 + rectangle.width as i32).min(self.width as i32);
            let y1 = (rectangle.y as i32 + rectangle.height as i32).min(self.height as i32);
            for y in y0..y1 {
                for x in x0..x1 {
                    if covered(x, y) {
                        continue;
                    }
                    self.apply(x, y, gc);
                }
            }
        }
    }

    pub fn fill_arcs<F>(&mut self, gc: &Gc, arcs: &[crate::draw::Arc], covered: F)
    where
        F: Fn(i32, i32) -> bool,
    {
        for arc in arcs {
            for (x, y) in crate::draw::arc_pixels(arc, self.width as u32, self.height as u32) {
                if covered(x, y) {
                    continue;
                }
                self.apply(x, y, gc);
            }
        }
    }

    /// Image-text background then glyph ink under the GC function and plane
    /// mask, clipped to the bitmap and the caller's coverage test (C-157).
    pub(crate) fn paint_text<F>(
        &mut self,
        gc: &Gc,
        background: Option<Rect>,
        glyphs: &[crate::font::TextGlyph<'_>],
        covered: &F,
    ) where
        F: Fn(i32, i32) -> bool,
    {
        if let Some(rect) = background {
            let background_gc = Gc {
                foreground: gc.background,
                ..*gc
            };
            let x0 = (rect.x as i32).max(0);
            let y0 = (rect.y as i32).max(0);
            let x1 = (rect.x as i32 + rect.width as i32).min(self.width as i32);
            let y1 = (rect.y as i32 + rect.height as i32).min(self.height as i32);
            for y in y0..y1 {
                for x in x0..x1 {
                    if !covered(x, y) {
                        self.apply(x, y, &background_gc);
                    }
                }
            }
        }
        for text in glyphs {
            for (row, bits) in text.glyph.rows.iter().enumerate() {
                for column in 0..32 {
                    if bits & (1 << column) == 0 {
                        continue;
                    }
                    let x = text.x + column;
                    let y = text.top + row as i32;
                    if !covered(x, y) {
                        self.apply(x, y, gc);
                    }
                }
            }
        }
    }
}
