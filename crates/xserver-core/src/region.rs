//! Canonical rectangle regions for SHAPE client and effective areas (C-39–C-45).
//!
//! A region is stored as disjoint, non-overlapping rectangles sorted by `y`
//! then `x`.  Construction splits every input rectangle at the y boundaries of
//! all inputs and merges adjacent bands, so equality is structural and every
//! operation has one representation.  Coordinates are window-interior
//! relative and may be negative.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl RegionRect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> i64 {
        self.x as i64 + self.width as i64
    }

    pub fn bottom(self) -> i64 {
        self.y as i64 + self.height as i64
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        (x as i64) >= self.x as i64
            && (x as i64) < self.right()
            && (y as i64) >= self.y as i64
            && (y as i64) < self.bottom()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Region {
    rects: Vec<RegionRect>,
}

impl Region {
    pub fn empty() -> Self {
        Self { rects: Vec::new() }
    }

    pub fn from_rect(rect: RegionRect) -> Self {
        Self::from_rects([rect])
    }

    /// Canonical form of any rectangle list, including overlaps.
    pub fn from_rects<I>(rects: I) -> Self
    where
        I: IntoIterator<Item = RegionRect>,
    {
        let input: Vec<RegionRect> = rects
            .into_iter()
            .filter(|rect| rect.width > 0 && rect.height > 0)
            .collect();
        if input.is_empty() {
            return Self::empty();
        }
        let mut edges: Vec<i64> = Vec::with_capacity(input.len() * 2);
        for rect in &input {
            edges.push(rect.y as i64);
            edges.push(rect.bottom());
        }
        edges.sort_unstable();
        edges.dedup();
        let mut bands: Vec<(i64, i64, Vec<(i32, i32)>)> = Vec::new();
        for pair in edges.windows(2) {
            let (top, bottom) = (pair[0], pair[1]);
            if bottom <= top {
                continue;
            }
            let mut spans: Vec<(i64, i64)> = Vec::new();
            for rect in &input {
                if (rect.y as i64) <= top && bottom <= rect.bottom() {
                    spans.push((rect.x as i64, rect.right()));
                }
            }
            if spans.is_empty() {
                continue;
            }
            spans.sort_unstable();
            let mut merged: Vec<(i64, i64)> = Vec::new();
            for (start, end) in spans {
                match merged.last_mut() {
                    Some(last) if start <= last.1 => last.1 = last.1.max(end),
                    _ => merged.push((start, end)),
                }
            }
            let spans: Vec<(i32, i32)> = merged
                .into_iter()
                .map(|(start, end)| (start as i32, end as i32))
                .collect();
            match bands.last_mut() {
                // Bands merge only when they touch; an empty band between two
                // spans must not bridge them.
                Some(last) if last.1 == top && last.2 == spans => last.1 = bottom,
                _ => bands.push((top, bottom, spans)),
            }
        }
        let mut output = Vec::new();
        for (top, bottom, spans) in bands {
            for (start, end) in spans {
                output.push(RegionRect::new(
                    start,
                    top as i32,
                    (end - start) as u32,
                    (bottom - top) as u32,
                ));
            }
        }
        Self { rects: output }
    }

    pub fn rects(&self) -> &[RegionRect] {
        &self.rects
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        // Bands are y-sorted, so the first rect starting after `y` ends the
        // search once the input is not a single large region.
        for rect in &self.rects {
            if rect.y > y {
                return false;
            }
            if rect.contains(x, y) {
                return true;
            }
        }
        false
    }

    pub fn extents(&self) -> Option<RegionRect> {
        let first = *self.rects.first()?;
        let mut left = first.x as i64;
        let mut top = first.y as i64;
        let mut right = first.right();
        let mut bottom = first.bottom();
        for rect in &self.rects[1..] {
            left = left.min(rect.x as i64);
            top = top.min(rect.y as i64);
            right = right.max(rect.right());
            bottom = bottom.max(rect.bottom());
        }
        Some(RegionRect::new(
            left as i32,
            top as i32,
            (right - left) as u32,
            (bottom - top) as u32,
        ))
    }

    pub fn translate(self, dx: i32, dy: i32) -> Self {
        if dx == 0 && dy == 0 {
            return self;
        }
        Self {
            rects: self
                .rects
                .into_iter()
                .map(|rect| RegionRect::new(rect.x + dx, rect.y + dy, rect.width, rect.height))
                .collect(),
        }
    }

    pub fn union(&self, other: &Region) -> Region {
        let mut rects = self.rects.clone();
        rects.extend_from_slice(&other.rects);
        Region::from_rects(rects)
    }

    pub fn intersect(&self, other: &Region) -> Region {
        let mut rects = Vec::new();
        for left in &self.rects {
            for right in &other.rects {
                let x0 = (left.x as i64).max(right.x as i64);
                let x1 = left.right().min(right.right());
                let y0 = (left.y as i64).max(right.y as i64);
                let y1 = left.bottom().min(right.bottom());
                if x1 > x0 && y1 > y0 {
                    rects.push(RegionRect::new(
                        x0 as i32,
                        y0 as i32,
                        (x1 - x0) as u32,
                        (y1 - y0) as u32,
                    ));
                }
            }
        }
        Region::from_rects(rects)
    }

    /// `self` minus `other`.
    pub fn subtract(&self, other: &Region) -> Region {
        let mut pieces: Vec<RegionRect> = self.rects.clone();
        for cut in &other.rects {
            let mut next = Vec::with_capacity(pieces.len() + 2);
            for piece in pieces {
                if cut.right() <= piece.x as i64
                    || cut.x as i64 >= piece.right()
                    || cut.bottom() <= piece.y as i64
                    || cut.y as i64 >= piece.bottom()
                {
                    next.push(piece);
                    continue;
                }
                let x0 = piece.x as i64;
                let x1 = piece.right();
                let y0 = piece.y as i64;
                let y1 = piece.bottom();
                if cut.y as i64 > y0 {
                    next.push(RegionRect::new(
                        piece.x,
                        piece.y,
                        piece.width,
                        (cut.y as i64 - y0) as u32,
                    ));
                }
                if cut.bottom() < y1 {
                    let top = cut.bottom() as i32;
                    next.push(RegionRect::new(
                        piece.x,
                        top,
                        piece.width,
                        (y1 - cut.bottom()) as u32,
                    ));
                }
                let middle_top = (cut.y as i64).max(y0);
                let middle_bottom = cut.bottom().min(y1);
                if middle_bottom > middle_top {
                    if cut.x as i64 > x0 {
                        next.push(RegionRect::new(
                            piece.x,
                            middle_top as i32,
                            (cut.x as i64 - x0) as u32,
                            (middle_bottom - middle_top) as u32,
                        ));
                    }
                    if cut.right() < x1 {
                        next.push(RegionRect::new(
                            cut.right() as i32,
                            middle_top as i32,
                            (x1 - cut.right()) as u32,
                            (middle_bottom - middle_top) as u32,
                        ));
                    }
                }
            }
            pieces = next;
        }
        Region::from_rects(pieces)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> RegionRect {
        RegionRect::new(x, y, width, height)
    }

    #[test]
    fn overlapping_rectangles__coalesce_into_one_band() {
        let region = Region::from_rects([rect(0, 0, 4, 4), rect(2, 0, 4, 4)]);
        assert_eq!(region.rects(), &[rect(0, 0, 6, 4)]);
    }

    #[test]
    fn disjoint_bands_with_equal_spans__stay_separate() {
        let region = Region::from_rects([rect(0, 0, 10, 4), rect(0, 6, 10, 4)]);
        assert_eq!(
            region.rects(),
            &[rect(0, 0, 10, 4), rect(0, 6, 10, 4)],
            "an empty band was bridged"
        );
        assert!(!region.contains(5, 4));
    }

    #[test]
    fn subtract__splits_the_remaining_rectangle() {
        let full = Region::from_rect(rect(0, 0, 6, 4));
        let hole = Region::from_rect(rect(2, 1, 2, 2));
        let result = full.subtract(&hole);
        assert!(!result.contains(2, 1));
        assert!(result.contains(0, 0));
        assert!(result.contains(5, 3));
        assert_eq!(result.extents(), Some(rect(0, 0, 6, 4)));
    }

    #[test]
    fn intersect_and_union__agree_with_point_membership() {
        let left = Region::from_rect(rect(0, 0, 4, 4));
        let right = Region::from_rect(rect(2, 0, 4, 4));
        let union = left.union(&right);
        let intersect = left.intersect(&right);
        for y in -1..5 {
            for x in -1..7 {
                assert_eq!(
                    union.contains(x, y),
                    left.contains(x, y) || right.contains(x, y)
                );
                assert_eq!(
                    intersect.contains(x, y),
                    left.contains(x, y) && right.contains(x, y)
                );
            }
        }
    }
}
