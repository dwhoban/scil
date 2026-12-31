//! Wording shared by the command line and the full-screen app.

/// Removes control characters, so text from a repository cannot send commands to the terminal.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

/// A short name for a version: its tag or branch, and the commit unless a version tag says enough.
pub fn version(reference: &str, commit: &str) -> String {
    let short = commit.get(..7).unwrap_or(commit);
    let is_version =
        reference.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit()) && reference.contains('.');
    match reference {
        // Folders have no versions.
        "" => "local folder".to_owned(),
        "HEAD" => format!("default branch ({short})"),
        _ if is_version => reference.to_owned(),
        _ if commit.starts_with(reference) => short.to_owned(),
        _ => format!("{reference} ({short})"),
    }
}
