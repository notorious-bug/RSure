//! Ported from Sure's `test/lib/uuid_format_test.rb`.

use kernel::uuid_format;

#[test]
fn valid_matches_canonical_uuid_values() {
    let uuid = uuid::Uuid::new_v4().to_string();

    assert!(uuid_format::valid(&uuid));
    assert!(uuid_format::valid(&uuid.to_uppercase()));
}

#[test]
fn valid_rejects_non_uuid_values() {
    let uuid = uuid::Uuid::new_v4();

    assert!(!uuid_format::valid(""));
    assert!(!uuid_format::valid("not-a-uuid"));
    assert!(!uuid_format::valid(&format!("{uuid}-extra")));
    assert!(!uuid_format::valid(&format!("{uuid}\n")));
    assert!(!uuid_format::valid(&uuid.simple().to_string()));
    assert!(!uuid_format::valid(&uuid.braced().to_string()));
}
