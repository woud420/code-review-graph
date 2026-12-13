use std::path::Path;

pub(super) fn values_line(path: &Path, text: &str) -> Option<usize> {
    if !path.parent()?.iter().any(|part| part == "templates") || !text.contains(".Values") {
        return None;
    }
    let bytes = text.as_bytes();
    let mut action = false;
    let mut candidate = None;
    let mut i = 0;
    while i < bytes.len() {
        match &bytes[i..] {
            [b'{', b'{', ..] => {
                action = true;
                candidate = None;
                i += 2;
            }
            _ if !action => i += 1,
            [b'}', b'}', ..] => {
                if let Some(offset) = candidate {
                    return Some(1 + bytes[..offset].iter().filter(|&&b| b == b'\n').count());
                }
                action = false;
                i += 2;
            }
            [b'/', b'*', ..] => {
                i += 2;
                i += bytes[i..].windows(2).position(|pair| pair == b"*/")? + 2;
            }
            [b'"' | b'\'' | b'`', ..] => i = after_quote(bytes, i)?,
            [b'.' | b'$', ..] if candidate.is_none() && is_values(bytes, i) => {
                candidate = Some(i);
                i += 7;
            }
            _ => i += 1,
        }
    }
    None
}

fn after_quote(bytes: &[u8], start: usize) -> Option<usize> {
    let delimiter = bytes[start];
    let mut i = start + 1;
    while let Some(&c) = bytes.get(i) {
        if c == delimiter {
            return Some(i + 1);
        }
        i += if c == b'\\' && delimiter != b'`' {
            2
        } else {
            1
        };
    }
    None
}

fn is_values(bytes: &[u8], index: usize) -> bool {
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let token = &bytes[index..];
    let token = token.strip_prefix(b"$").unwrap_or(token);
    token.starts_with(b".Values")
        && !token.get(7).is_some_and(word)
        && (index == 0 || !(word(&bytes[index - 1]) || matches!(bytes[index - 1], b'.' | b'$')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_only_detected_in_complete_actions() {
        let path = Path::new("templates/app.yml");
        for text in [
            ".Values.name",
            r#"{{ printf ".Values.name }}" }}"#,
            "{{/* .Values.name }} */}}",
            "{{ .ValuesExtended }}",
            "{{ $ctx.Values.name }}",
            "{{ .Values.name",
            "{{ .Values.name {{ .Other }}",
        ] {
            assert_eq!(values_line(path, text), None, "{text}");
        }
        assert_eq!(
            values_line(path, "{{ .Values.name\n{{- $.Values.count }}"),
            Some(2)
        );
        assert_eq!(
            values_line(path, "{{ printf \"}}\" .Values.key }}"),
            Some(1)
        );
    }
}
