use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

fn strip_tags_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap())
}

fn script_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<script[^>]*>.*?</script>").unwrap())
}

fn style_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<style[^>]*>.*?</style>").unwrap())
}

fn escape_ampersands(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while idx < input.len() {
        let rest = &input[idx..];
        if let Some(after) = rest.strip_prefix('&') {
            let is_entity = after.starts_with("amp;")
                || after.starts_with("lt;")
                || after.starts_with("gt;")
                || after.starts_with("quot;")
                || {
                    after.strip_prefix('#').is_some_and(|digits| {
                        let num_len = digits.bytes().take_while(|b| b.is_ascii_digit()).count();
                        num_len > 0 && digits.as_bytes().get(num_len) == Some(&b';')
                    })
                };
            if is_entity {
                out.push('&');
            } else {
                out.push_str("&amp;");
            }
            idx += 1;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

fn is_control_strip_char(ch: char) -> bool {
    let code = ch as u32;
    (code <= 0x08) || code == 0x0B || code == 0x0C || (0x0E..=0x1F).contains(&code) || code == 0x7F
}

fn strip_control_chars(input: &str) -> String {
    input.chars().filter(|&c| !is_control_strip_char(c)).collect()
}

/// Sanitizes plain text: escapes HTML metacharacters, strips control chars, trims, caps at 5000 chars.
pub fn sanitize_plain_text(input: &str) -> String {
    let escaped = input.replace('<', "&lt;").replace('>', "&gt;");
    let escaped = escape_ampersands(&escaped);
    let escaped = escaped.replace('"', "&quot;").replace('\'', "&#39;");
    strip_control_chars(&escaped)
        .trim()
        .chars()
        .take(5000)
        .collect()
}

/// Sanitizes user chat input: strips control chars (except \n/\t), strips HTML tags, caps at 2000 chars.
pub fn sanitize_chat_input(input: &str) -> String {
    let no_ctrl = strip_control_chars(input);
    let no_html = strip_tags_re().replace_all(&no_ctrl, "");
    no_html
        .chars()
        .take(2000)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Sanitizes assistant response text: strips <script>, <style>, and all HTML tags, caps at 8000 chars.
pub fn sanitize_chat_response(text: &str) -> String {
    let no_script = script_block_re().replace_all(text, "");
    let no_style = style_block_re().replace_all(&no_script, "");
    let no_html = strip_tags_re().replace_all(&no_style, "");
    no_html.chars().take(8000).collect()
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const SENSITIVE: &[&str] = &[
        "apikey",
        "aiapikey",
        "password",
        "token",
        "secret",
        "key",
        "auth",
    ];
    SENSITIVE.iter().any(|s| lower.contains(s))
}

fn redact_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
                    out.insert(k.clone(), Value::String("[REDACTED]".to_string()));
                } else {
                    out.insert(k.clone(), redact_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_value).collect()),
        other => other.clone(),
    }
}

/// Recursively redacts sensitive keys before writing to logs or audit trails (max 1000 chars).
pub fn mask_sensitive_data(data: &Value) -> String {
    let redacted = redact_value(data);
    let pretty = serde_json::to_string_pretty(&redacted).unwrap_or_else(|_| "{}".to_string());
    pretty.chars().take(1000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitizes_input_output_and_masks_secrets() {
        let dirty = "hola \x00<b>Frieren</b>\x1f!";
        assert_eq!(sanitize_chat_input(dirty), "hola Frieren!");

        let resp = "ok <script>alert(1)</script><style>.x{}</style><b>listo</b>";
        assert_eq!(sanitize_chat_response(resp), "ok listo");

        assert_eq!(sanitize_plain_text("A & \"B\" <C>"), "A &amp; &quot;B&quot; &lt;C&gt;");

        let masked = mask_sensitive_data(&json!({
            "title": "Frieren",
            "apiKey": "sk-secret",
            "nested": { "confirmToken": "abc123", "safe": 42 }
        }));
        assert!(!masked.contains("sk-secret"));
        assert!(!masked.contains("abc123"));
        assert!(masked.contains("[REDACTED]"));
        assert!(masked.contains("Frieren"));
    }
}
