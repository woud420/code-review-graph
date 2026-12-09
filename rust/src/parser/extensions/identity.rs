use super::super::syntax::qualified;
use crate::model::ParsedFile;
use sha2::{Digest, Sha256};
pub(super) fn overload(
    file: &ParsedFile,
    class: &str,
    name: &str,
    kind: &str,
    lang: &str,
    params: Option<&str>,
    test_file: bool,
) -> String {
    let id = qualified(class, name);
    let parent = (!class.is_empty()).then_some(class);
    disambiguate(
        file,
        id,
        (
            kind,
            name,
            parent,
            lang,
            params,
            None::<&str>,
            None::<&str>,
            test_file || kind == "Test",
        ),
    )
}

pub(in crate::parser) fn disambiguate(
    file: &ParsedFile,
    id: String,
    signature: impl serde::Serialize,
) -> String {
    if !file.syntax.declarations.contains_key(&id) {
        return id;
    }
    let payload = serde_json::to_string(&signature).expect("serializable definition signature");
    let mut ascii = String::with_capacity(payload.len());
    for ch in payload.chars() {
        if ch < '\u{7f}' {
            ascii.push(ch);
        } else {
            use std::fmt::Write;
            for unit in ch.encode_utf16(&mut [0; 2]) {
                write!(ascii, "\\u{unit:04x}").expect("writing to string");
            }
        }
    }
    let suffix = hex::encode(&Sha256::digest(ascii)[..6]);
    let base = format!("{id}:S{suffix}");
    if !file.syntax.declarations.contains_key(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}:{n}"))
        .find(|v| !file.syntax.declarations.contains_key(v))
        .unwrap()
}
