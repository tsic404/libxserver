//! Unit tests for the enclosing module.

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
