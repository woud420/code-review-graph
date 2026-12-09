use sha2::{Digest, Sha256};

#[test]
fn full_grammar_inventory_matches_the_pinned_python_pack() {
    let rows = include_str!("../../../grammar-pack/registry.sha256");
    assert_eq!(rows.lines().count(), 173);
    for row in rows.lines() {
        let (name, expected) = row.split_once(' ').unwrap();
        let language = super::grammar::get(name).unwrap_or_else(|| panic!("missing {name}"));
        let mut hash = Sha256::new();
        for count in [
            language.abi_version(),
            language.parse_state_count(),
            language.node_kind_count(),
            language.field_count(),
        ] {
            hash.update(u32::try_from(count).unwrap().to_be_bytes());
        }
        for id in 0..language.node_kind_count() {
            let id = u16::try_from(id).unwrap();
            hash.update(language.node_kind_for_id(id).unwrap_or_default().as_bytes());
            hash.update([
                0,
                u8::from(language.node_kind_is_named(id)),
                u8::from(language.node_kind_is_visible(id)),
            ]);
        }
        for id in 1..=language.field_count() {
            hash.update(
                language
                    .field_name_for_id(u16::try_from(id).unwrap())
                    .unwrap_or_default()
                    .as_bytes(),
            );
            hash.update([0]);
        }
        assert_eq!(hex::encode(hash.finalize()), expected, "{name}");
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&language).unwrap();
        assert!(parser.parse("", None).is_some(), "{name}");
    }
}
