//! Localized string key hash: seed 0xFFFFFFFF, `h = h * 33 + byte` (wrapping), case-sensitive.

use rts_proto::loc::string_hash;

#[test]
fn hash_vectors() {
    // Worked by hand: 0xFFFFFFFF * 33 wraps to 0xFFFFFFDF.
    assert_eq!(string_hash(""), 0xFFFF_FFFF);
    assert_eq!(string_hash("a"), 0xFFFF_FFDF_u32.wrapping_add(97)); // 0x40
    assert_eq!(string_hash("a"), 0x40);
    assert_eq!(string_hash("ab"), 0x40 * 33 + 98);
    assert_eq!(string_hash("A"), 0x20);
}

#[test]
fn hash_is_case_sensitive() {
    assert_ne!(string_hash("UnitName_X"), string_hash("unitname_x"));
}
