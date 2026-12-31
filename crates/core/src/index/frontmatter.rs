//! The YAML header of a SKILL.md file.

use serde_json::Value;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Frontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub internal: bool,
    /// The header was not valid YAML, so only simple `key: value` lines were read.
    pub malformed: bool,
}

pub fn parse(content: &[u8]) -> Frontmatter {
    let content = String::from_utf8_lossy(content);
    let Some(header) = header(&content) else {
        return Frontmatter::default();
    };
    match serde_saphyr::from_str::<Value>(&header) {
        Ok(Value::Object(map)) => Frontmatter {
            name: text(map.get("name")),
            description: text(map.get("description")),
            internal: map.get("metadata").and_then(|m| m.get("internal")).is_some_and(is_true),
            malformed: false,
        },
        _ => lenient(&header),
    }
}

/// The header, or what is wrong with it. For checking skills, so not as forgiving as [`parse`].
pub fn map(content: &str) -> Result<serde_json::Map<String, Value>, String> {
    let header =
        header(content).ok_or("there is no header; start the file with `---` lines around a name and description")?;
    match serde_saphyr::from_str::<Value>(&header) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("the header has no `name: value` lines".into()),
        Err(error) => Err(format!("the header is not valid YAML: {error}")),
    }
}

/// The document without its YAML header.
pub fn body(content: &str) -> &str {
    let content = content.trim_start_matches('\u{feff}');
    let mut lines = content.split_inclusive('\n');
    if lines.next().is_none_or(|line| line.trim_end() != "---") {
        return content;
    }
    let mut start = content.len() - lines.clone().map(str::len).sum::<usize>();
    for line in lines {
        start += line.len();
        if line.trim_end() == "---" {
            return &content[start..];
        }
    }
    content
}

fn header(content: &str) -> Option<String> {
    let mut lines = content.trim_start_matches('\u{feff}').lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut header = String::new();
    for line in lines {
        if line.trim_end() == "---" {
            return Some(header);
        }
        header.push_str(line);
        header.push('\n');
    }
    None
}

fn text(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Escape codes from a repository must never reach the terminal.
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    (!text.is_empty()).then_some(text)
}

fn is_true(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::String(value) => matches!(value.as_str(), "true" | "1"),
        _ => false,
    }
}

/// Agents accept headers that strict YAML does not, most often an unquoted `description: Use when: ...`.
fn lenient(header: &str) -> Frontmatter {
    let field = |key: &str| {
        let mut lines = header.lines().skip_while(|line| !line.starts_with(key));
        let mut value = lines.next()?.strip_prefix(key)?.trim().to_owned();
        for line in lines.take_while(|line| line.starts_with([' ', '\t'])) {
            value.push(' ');
            value.push_str(line.trim());
        }
        let value = value.trim_start_matches(['>', '|']).trim();
        text(Some(&Value::from(value.trim_matches(['"', '\'']))))
    };
    Frontmatter { name: field("name:"), description: field("description:"), internal: false, malformed: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_body() {
        for (content, expected) in [
            ("---\na: b\n---\n# Hi\n", "# Hi\n"),
            ("---\r\na: b\r\n---\r\n# Hi", "# Hi"),
            ("# Hi\n---\n", "# Hi\n---\n"),
            ("---\nnever closed", "---\nnever closed"),
            ("", ""),
        ] {
            assert_eq!(body(content), expected);
        }
    }

    #[test]
    fn reads_folded_text_and_metadata() {
        let parsed = parse(
            b"---\r\nname: x\r\ndescription: >\r\n  one\r\n  two\r\nmetadata:\r\n  internal: \"true\"\r\n---\r\nbody",
        );
        assert_eq!(parsed.name.as_deref(), Some("x"));
        assert_eq!(parsed.description.as_deref(), Some("one two"));
        assert!(parsed.internal && !parsed.malformed);
    }

    #[test]
    fn recovers_from_invalid_yaml() {
        let parsed = parse(b"---\nname: x\ndescription: Use when: a, b\n  and c\n---\n");
        assert!(parsed.malformed);
        assert_eq!(parsed.name.as_deref(), Some("x"));
        assert_eq!(parsed.description.as_deref(), Some("Use when: a, b and c"));
    }

    #[test]
    fn tolerates_missing_headers() {
        assert_eq!(parse(b"# Title"), Frontmatter::default());
        assert_eq!(parse(b"---\nname: x"), Frontmatter::default());
    }
}
