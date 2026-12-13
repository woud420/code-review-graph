use serde_json::Value;

pub fn parse(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str(text) {
        return Some(v);
    }
    let (mut quoted, mut escaped, mut comma) = (false, false, None);
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(ch) = it.next() {
        if quoted {
            if ch == '"' && !escaped {
                quoted = false;
            }
            escaped = ch == '\\' && !escaped;
        } else {
            match (ch, it.peek()) {
                ('/', Some('/')) => {
                    it.by_ref().take_while(|c| *c != '\n').for_each(drop);
                    continue;
                }
                ('/', Some('*')) => {
                    it.next();
                    while let Some(c) = it.next() {
                        if c == '*' && it.next_if_eq(&'/').is_some() {
                            break;
                        }
                    }
                    continue;
                }
                ('}', _) | (']', _) => {
                    if let Some(pos) = comma.take() {
                        out.remove(pos);
                    }
                }
                (',', _) => comma = Some(out.len()),
                ('"', _) => {
                    quoted = true;
                    comma = None;
                }
                (c, _) if !c.is_whitespace() => comma = None,
                _ => {}
            }
        }
        out.push(ch);
    }
    serde_json::from_str(&out).ok()
}
