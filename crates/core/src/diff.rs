//! Compares two versions of a skill.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use similar::TextDiff;

type Files = BTreeMap<String, Vec<u8>>;

/// The changes from `old` to `new` as a unified diff, or nothing if they are the same.
pub fn unified(old: &Files, new: &Files) -> String {
    let mut out = String::new();
    for path in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let (before, after) = (old.get(path), new.get(path));
        if before == after {
            continue;
        }
        let name =
            |side: Option<_>, prefix| side.map_or("/dev/null".to_owned(), |_: &Vec<u8>| format!("{prefix}/{path}"));
        let (from, to) = (name(before, "a"), name(after, "b"));
        let text = |side: Option<&Vec<u8>>| match side {
            None => Some(String::new()),
            Some(bytes) if bytes.contains(&0) => None,
            Some(bytes) => String::from_utf8(bytes.clone()).ok(),
        };
        let _ = writeln!(out, "diff --git a/{path} b/{path}");
        match (text(before), text(after)) {
            (Some(before), Some(after)) => {
                let diff = TextDiff::from_lines(&before, &after);
                let _ = write!(out, "{}", diff.unified_diff().context_radius(3).header(&from, &to));
            }
            _ => {
                let _ = writeln!(out, "Binary files {from} and {to} differ");
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_changed_added_and_binary_files() {
        let files = |list: &[(&str, &[u8])]| list.iter().map(|(p, b)| ((*p).to_owned(), b.to_vec())).collect::<Files>();
        let old = files(&[("same", b"x"), ("text", b"a\nb\n"), ("logo", b"\0a")]);
        let new = files(&[("same", b"x"), ("text", b"a\nc\n"), ("logo", b"\0b"), ("more", b"hi\n")]);
        let diff = unified(&old, &new);
        assert!(diff.contains("--- a/text\n+++ b/text\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n"), "{diff}");
        assert!(diff.contains("--- /dev/null\n+++ b/more\n"), "{diff}");
        assert!(diff.contains("Binary files a/logo and b/logo differ") && !diff.contains("same"), "{diff}");
        assert_eq!(unified(&old, &old), "");
    }
}
