//! Wording shared by the command line and the full-screen app.

/// Removes control characters, so text from a repository cannot send commands to the terminal.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

/// Whether a reference looks like a version tag, such as `v1.2.0`.
pub fn is_version(reference: &str) -> bool {
    reference.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit()) && reference.contains('.')
}

/// A short name for a version: its tag or branch, and the commit unless a version tag says enough.
pub fn version(reference: &str, commit: &str) -> String {
    let hash = commit.strip_prefix("sha256:").unwrap_or(commit);
    let short = hash.get(..7).unwrap_or(hash);
    match reference {
        // Folders have no versions.
        "" if commit.is_empty() => "local folder".to_owned(),
        "HEAD" => format!("default branch ({short})"),
        _ if is_version(reference) => reference.to_owned(),
        _ if commit.starts_with(reference) => short.to_owned(),
        _ if commit.is_empty() => reference.to_owned(),
        _ => format!("{reference} ({short})"),
    }
}
