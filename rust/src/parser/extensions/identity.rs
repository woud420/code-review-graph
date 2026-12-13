use super::super::syntax::{disambiguate, qualified};
use crate::model::ParsedFile;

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
