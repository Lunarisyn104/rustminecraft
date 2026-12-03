//! Minimal text-component flattening. Components arrive as NBT in
//! configuration/play (1.20.3+) and as JSON strings during login. We only need
//! a readable plain-text form for logs, disconnect reasons and chat.

use crate::nbt::Tag;

/// Flatten an NBT text component to plain text.
pub fn nbt_to_plain(tag: &Tag) -> String {
    let mut out = String::new();
    flatten(tag, &mut out);
    out
}

fn flatten(tag: &Tag, out: &mut String) {
    match tag {
        Tag::String(s) => out.push_str(s),
        Tag::List(items) => items.iter().for_each(|t| flatten(t, out)),
        Tag::Compound(_) => {
            if let Some(s) = tag.get("text").and_then(Tag::as_str) {
                out.push_str(s);
            } else if let Some(key) = tag.get("translate").and_then(Tag::as_str) {
                let fallback = tag.get("fallback").and_then(Tag::as_str);
                out.push_str(fallback.unwrap_or(key));
                if let Some(args) = tag.get("with").and_then(Tag::as_list) {
                    out.push('[');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        flatten(a, out);
                    }
                    out.push(']');
                }
            } else if let Some(s) = tag.get("keybind").and_then(Tag::as_str) {
                out.push_str(s);
            } else if let Some(Tag::Compound(_)) = tag.get("score") {
                // Score components need scoreboard state; leave empty.
            } else if let Some(s) = tag.get("selector").and_then(Tag::as_str) {
                out.push_str(s);
            } else if let Some(t) = tag.get("") {
                // Heterogeneous lists are wrapped as {"": value}.
                flatten(t, out);
            }
            if let Some(extra) = tag.get("extra").and_then(Tag::as_list) {
                extra.iter().for_each(|t| flatten(t, out));
            }
        }
        other => {
            if let Some(v) = other.as_i64() {
                out.push_str(&v.to_string());
            }
        }
    }
}

/// Best-effort flattening of a JSON text component without a JSON parser
/// dependency: collects every `"text"`/`"translate"` string value in order.
pub fn json_to_plain(json: &str) -> String {
    let t = json.trim();
    if t.starts_with('"') {
        return unescape(&t[1..t.len().saturating_sub(1)]);
    }
    if !t.starts_with('{') && !t.starts_with('[') {
        return t.to_owned();
    }
    let mut out = String::new();
    let bytes = t.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        for key in ["\"text\"", "\"translate\""] {
            if t[i..].starts_with(key) {
                let mut j = i + key.len();
                while j < bytes.len() && (bytes[j] == b':' || bytes[j].is_ascii_whitespace()) {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let start = j + 1;
                    let mut k = start;
                    while k < bytes.len() && bytes[k] != b'"' {
                        k += if bytes[k] == b'\\' { 2 } else { 1 };
                    }
                    out.push_str(&unescape(&t[start..k.min(t.len())]));
                    i = k;
                }
            }
        }
        i += 1;
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_plain() {
        assert_eq!(
            json_to_plain(r#"{"text":"Hello ","extra":[{"text":"world"}]}"#),
            "Hello world"
        );
        assert_eq!(json_to_plain(r#""plain""#), "plain");
        assert_eq!(
            json_to_plain(r#"{"translate":"multiplayer.disconnect.kicked"}"#),
            "multiplayer.disconnect.kicked"
        );
    }
}
