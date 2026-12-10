//! Unit tests for the enclosing module.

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
