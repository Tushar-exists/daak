//! `{{var}}` placeholders, filled per recipient at delivery time. Dotted paths reach into objects
//! (`{{user.first_name}}`). Missing values render empty. HTML bodies get escaped values.

use serde_json::Value;

pub fn render(tpl: &str, vars: &Value, html: bool) -> String {
    let mut out = String::with_capacity(tpl.len() + 64);
    let mut rest = tpl;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let value = lookup(vars, after[..end].trim());
        if html { escape_into(&mut out, &value) } else { out.push_str(&value) }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn lookup(vars: &Value, path: &str) -> String {
    let v = path.split('.').try_fold(vars, |v, key| v.get(key));
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn escape_into(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

/// Subjects are single-line: drop CR/LF a value might carry.
pub fn render_subject(tpl: &str, vars: &Value) -> String {
    render(tpl, vars, false).replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fills_escapes_and_tolerates_gaps() {
        let v = json!({ "name": "Asha <3", "n": 3, "user": { "city": "Pune" } });
        assert_eq!(render("Hi {{ name }}, {{n}} from {{user.city}}{{missing}}!", &v, false), "Hi Asha <3, 3 from Pune!");
        assert_eq!(render("<b>{{name}}</b>", &v, true), "<b>Asha &lt;3</b>");
        assert_eq!(render("open {{ never closed", &v, false), "open {{ never closed");
        assert_eq!(render_subject("Hey {{x}}", &json!({ "x": "a\r\nBcc: evil" })), "Hey a  Bcc: evil");
    }
}
