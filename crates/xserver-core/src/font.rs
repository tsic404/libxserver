//! Bounded core bitmap fonts (C-157).
//!
//! The shipped catalog is the only font namespace: aliases, canonical XLFD
//! names and wildcard XLFD patterns resolve against the same entries, and no
//! font path or runtime listing is added (C-8).  A resource keeps a static
//! catalog entry, so `CloseFont` retires the ID while live GC references keep
//! drawing from the same glyph data.

use crate::draw::{gx, Gc, PixelStore, Rect};
use crate::font_data::CATALOG;

/// X11 `CHARINFO` fields, shared by `QueryFont` and the glyph records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub(crate) left: i16,
    pub(crate) right: i16,
    pub(crate) width: i16,
    pub(crate) ascent: i16,
    pub(crate) descent: i16,
    pub(crate) attributes: u16,
}

/// One bitmap glyph: ink metrics plus one bitmask per bitmap row.  Bit `x` of
/// a row is the leftmost `x` pixel of the glyph ink.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogGlyph {
    pub(crate) code: u16,
    pub(crate) left: i16,
    pub(crate) right: i16,
    /// Pen advance (`CHARINFO.character_width`), independent of the ink width.
    pub(crate) advance: i16,
    pub(crate) ascent: i16,
    pub(crate) descent: i16,
    pub(crate) attributes: u16,
    pub(crate) rows: &'static [u32],
}

impl CatalogGlyph {
    pub(crate) fn height(&self) -> i32 {
        self.rows.len() as i32
    }

    pub(crate) fn bounds(&self) -> Bounds {
        Bounds {
            left: self.left,
            right: self.right,
            width: self.advance,
            ascent: self.ascent,
            descent: self.descent,
            attributes: self.attributes,
        }
    }
}

/// One shipped font: catalog identity, font-level metrics and its encoded
/// glyphs ordered by code.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogFont {
    pub(crate) name: &'static str,
    pub(crate) aliases: &'static [&'static str],
    pub(crate) ascent: i16,
    pub(crate) descent: i16,
    pub(crate) min_bounds: Bounds,
    pub(crate) max_bounds: Bounds,
    pub(crate) default_char: u16,
    pub(crate) first_char: u16,
    pub(crate) last_char: u16,
    pub(crate) all_chars_exist: bool,
    pub(crate) glyphs: &'static [CatalogGlyph],
}

impl CatalogFont {
    /// The glyph for `code`, or the default glyph a text request substitutes
    /// for an undefined character.
    pub(crate) fn glyph(&self, code: u16) -> Option<&'static CatalogGlyph> {
        self.glyphs
            .binary_search_by_key(&code, |glyph| glyph.code)
            .ok()
            .map(|index| &self.glyphs[index])
    }

    pub(crate) fn text_glyph(&self, code: u16) -> Option<&'static CatalogGlyph> {
        self.glyph(code).or_else(|| self.glyph(self.default_char))
    }
}

/// Resolve one `OpenFont` name: exact aliases or canonical names first, then
/// a wildcard pattern over every shipped name.
pub(crate) fn resolve(name: &[u8]) -> Option<&'static CatalogFont> {
    if name.is_empty() {
        return None;
    }
    for font in CATALOG {
        if font
            .aliases
            .iter()
            .any(|alias| name.eq_ignore_ascii_case(alias.as_bytes()))
            || name.eq_ignore_ascii_case(font.name.as_bytes())
        {
            return Some(font);
        }
    }
    if !name.iter().any(|byte| *byte == b'*' || *byte == b'?') {
        return None;
    }
    CATALOG.iter().find(|font| {
        pattern_matches(name, font.name.as_bytes())
            || font
                .aliases
                .iter()
                .any(|alias| pattern_matches(name, alias.as_bytes()))
    })
}

/// Names a `ListFonts` pattern selects, in catalog order and capped by
/// `max_names`.  `ListFontsWithInfo` keeps its terminator-only stream (C-8).
pub(crate) fn list_names(pattern: &[u8], max_names: usize) -> Vec<&'static str> {
    let mut names = Vec::new();
    for font in CATALOG {
        if names.len() == max_names {
            break;
        }
        if pattern_matches(pattern, font.name.as_bytes())
            || font
                .aliases
                .iter()
                .any(|alias| pattern_matches(pattern, alias.as_bytes()))
        {
            names.push(font.name);
        }
    }
    names
}

/// X11 font-name matching: `*` spans any run of characters, `?` one
/// character, and ASCII case does not matter.
pub(crate) fn pattern_matches(pattern: &[u8], name: &[u8]) -> bool {
    let (mut pattern_at, mut name_at) = (0, 0);
    let mut star: Option<usize> = None;
    let mut star_name = 0;
    while name_at < name.len() {
        if pattern_at < pattern.len()
            && (pattern[pattern_at] == b'?'
                || pattern[pattern_at].eq_ignore_ascii_case(&name[name_at]))
        {
            pattern_at += 1;
            name_at += 1;
        } else if pattern_at < pattern.len() && pattern[pattern_at] == b'*' {
            star = Some(pattern_at);
            star_name = name_at;
            pattern_at += 1;
        } else if let Some(star_at) = star {
            pattern_at = star_at + 1;
            star_name += 1;
            name_at = star_name;
        } else {
            return false;
        }
    }
    while pattern_at < pattern.len() && pattern[pattern_at] == b'*' {
        pattern_at += 1;
    }
    pattern_at == pattern.len()
}

/// One glyph already positioned for a text request: `x` is the ink left and
/// `top` the ink top relative to the drawable.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextGlyph<'a> {
    pub(crate) x: i32,
    pub(crate) top: i32,
    pub(crate) glyph: &'a CatalogGlyph,
}

/// Paint the image-text background rectangle (when present) and then every
/// glyph ink pixel under the GC function, plane mask and effective clip.
pub(crate) fn paint_text<P, F>(
    pixels: &mut P,
    drawable_width: u16,
    drawable_height: u16,
    gc: &Gc,
    background: Option<Rect>,
    glyphs: &[TextGlyph<'_>],
    covered: &F,
    mask: u32,
) where
    P: PixelStore + ?Sized,
    F: Fn(i32, i32) -> bool,
{
    let plane = gc.plane_mask & mask;
    let paint = |pixels: &mut P, x: i32, y: i32, source: u32| {
        if x < 0 || y < 0 || x >= drawable_width as i32 || y >= drawable_height as i32 {
            return;
        }
        if covered(x, y) {
            return;
        }
        let index = y as usize * drawable_width as usize + x as usize;
        let destination = pixels.pixel(index) & mask;
        let result = gx(gc.function, source & plane, destination) & mask;
        pixels.set_pixel(index, (result & plane) | (destination & !plane & mask));
    };
    if let Some(rect) = background {
        for y in rect.y as i32..rect.y as i32 + rect.height as i32 {
            for x in rect.x as i32..rect.x as i32 + rect.width as i32 {
                paint(pixels, x, y, gc.background & mask);
            }
        }
    }
    for text in glyphs {
        for (row, bits) in text.glyph.rows.iter().enumerate() {
            for column in 0..32 {
                if bits & (1 << column) == 0 {
                    continue;
                }
                paint(
                    pixels,
                    text.x + column,
                    text.top + row as i32,
                    gc.foreground & mask,
                );
            }
        }
    }
}

/// `QueryFont` glyph bounds for one code: the catalog entry, or zero when the
/// code has no shipped glyph.
pub(crate) fn char_bounds(font: &CatalogFont, code: u16) -> Bounds {
    font.glyph(code)
        .map(|glyph| glyph.bounds())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{pattern_matches, resolve, CatalogFont};

    fn font(name: &str) -> Option<&'static CatalogFont> {
        resolve(name.as_bytes())
    }

    #[test]
    fn aliases_and_xlfd_patterns_resolve_against_the_catalog() {
        assert_eq!(
            font("fixed").map(|font| font.name),
            font("-MISC-FIXED-MEDIUM-R-SEMICONDENSED--13-120-75-75-C-60-ISO8859-1")
                .map(|font| font.name)
        );
        assert!(font("8x13").is_some());
        assert!(font("cursor").is_some());
        assert!(font("-*-*-*-B-*-*-*-120-*-*-*-*-ISO8859-1").is_none());
        assert!(font("-*-*-*-R-*-*-*-120-*-*-*-*-ISO8859-1").is_some());
        assert!(font("-*-*-*-R-*-*-*-120-*-*-*-*-ISO8859-*").is_some());
        assert!(font("no-such-font").is_none());
    }

    #[test]
    fn wildcard_matching_spans_font_name_fields() {
        assert!(pattern_matches(
            b"-misc-fixed-*",
            b"-misc-fixed-medium-r-normal--13-120-75-75-c-80-iso8859-1"
        ));
        assert!(pattern_matches(b"*", b""));
        assert!(pattern_matches(b"?", b"x"));
        assert!(!pattern_matches(b"?", b""));
        assert!(!pattern_matches(b"fixed", b"fixed2"));
    }
}
