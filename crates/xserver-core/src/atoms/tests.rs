//! Unit tests for the enclosing module.

use super::*;

#[test]
fn predefined_names__keep_their_x11_ids() {
    let atoms = Atoms::new();
    assert_eq!(atoms.id(b"PRIMARY"), Some(1));
    assert_eq!(atoms.id(b"STRING"), Some(31));
    assert_eq!(atoms.id(b"WM_CLASS"), Some(67));
    assert_eq!(atoms.id(b"WM_TRANSIENT_FOR"), Some(68));
    assert!(atoms.is_defined(68));
    assert!(!atoms.is_defined(69));
}

#[test]
fn interned_names__share_one_id_until_the_instance_ends() {
    let mut atoms = Atoms::new();
    let first = atoms.intern(b"WM_DELETE_WINDOW", false).unwrap();
    assert_eq!(first, 69);
    assert_eq!(atoms.intern(b"WM_DELETE_WINDOW", true), Ok(first));
    assert_eq!(atoms.intern(b"WM_DELETE_WINDOW", false), Ok(first));
    assert!(atoms.is_defined(first));
}

#[test]
fn atomic_intern__leaves_the_table_unchanged_on_exhaustion() {
    let mut atoms = Atoms::new();
    atoms.next = u32::MAX;
    let next_before = atoms.next;
    assert!(atoms.intern_many_atomic(&[b"first", b"second"]).is_err());
    assert_eq!(atoms.id(b"first"), None);
    assert_eq!(atoms.next, next_before);
}
