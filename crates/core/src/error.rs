use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid source `{input}`: {reason}")]
    InvalidSource { input: String, reason: String },
    #[error("{repo} was not found. If it is private, set {token_env}")]
    RepoNotFound { repo: String, token_env: String },
    #[error("{repo} was not found. {fix}")]
    NoAccess { repo: String, fix: String },
    #[error("{repo}: {reason}")]
    Git { repo: String, reason: String },
    #[error("the signature of {repo} could not be verified, so nothing was installed: {reason}")]
    NotVerified { repo: String, reason: String },
    #[error("{repo} was published but not signed: {reason}")]
    NotSigned { repo: String, reason: String },
    #[error("{folder} was not published: {reason}")]
    CannotPublish { folder: String, reason: String },
    #[error("plugin {id}: {reason}")]
    Plugin { id: String, reason: String },
    #[error("{} is not a folder", .0.display())]
    NoSuchFolder(PathBuf),
    #[error("{} holds too many files to look through. Name a folder inside it", .0.display())]
    FolderTooLarge(PathBuf),
    #[error("{} is linked to {}, which has no SKILL.md any more", .link.display(), .folder.display())]
    BrokenLink { link: PathBuf, folder: PathBuf },
    #[error("{repo} has no branch, tag or commit `{reference}`")]
    RefNotFound { repo: String, reference: String },
    #[error("the rate limit of {service} is used up{}. Set {token_env} for a higher limit", reset_hint(.reset))]
    RateLimited { service: String, token_env: String, reset: Option<i64> },
    #[error("the server returned {status} for {url}")]
    Status { status: u16, url: String },
    #[error("the network request failed: {0}")]
    Network(#[from] reqwest::Error),
    #[error("unexpected response: {0}")]
    BadResponse(String),
    #[error("{0} is not in the cache, and scil is offline")]
    Offline(String),
    #[error("{path} did not match its git hash")]
    HashMismatch { path: String },
    #[error("cannot install `{name}`: {reason}")]
    CannotInstall { name: String, reason: String },
    #[error("{} was not created by scil, so it was left alone", .0.display())]
    NotOurs(PathBuf),
    #[error("{} has local changes, so it was left alone", .0.display())]
    LocallyModified(PathBuf),
    #[error("`{name}` is already installed from {existing}")]
    InstalledFromElsewhere { name: String, existing: String },
    #[error("{} is not the same as in {source_name}. --force replaces it", .path.display())]
    Differs { path: PathBuf, source_name: String },
    #[error("cannot compare `{name}`: {reason}")]
    CannotCompare { name: String, reason: String },
    #[error("cannot pin `{name}`: {reason}")]
    CannotPin { name: String, reason: String },
    #[error("`{0}` has no earlier version to go back to")]
    NoPrevious(String),
    #[error("{0} reads .agents/skills itself, so skills cannot be hidden from it. Remove them instead")]
    NeedsNoLink(String),
    #[error("`{0}` is not installed")]
    NotInstalled(String),
    #[error("{} is not a valid lock file: {reason}", .path.display())]
    BadLock { path: PathBuf, reason: String },
    #[error("{name} was left alone: {reason}")]
    Conflict { name: String, reason: String },
    #[error("the list of skills is not valid: {0}")]
    BadBundle(String),
    #[error("{0} has no skills.toml at its top level")]
    NoBundle(String),
    #[error("{} is not valid: {reason}", .path.display())]
    BadConfig { path: PathBuf, reason: String },
    #[error("unknown agent `{name}`. Supported: {supported}")]
    UnknownAgent { name: String, supported: String },
    #[error("{0} only supports project skills")]
    ProjectOnly(String),
    #[error("`{0}` does not match the lock file, so it was not installed")]
    LockMismatch(String),
    #[error("could not find a home directory")]
    NoHome,
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }

    /// The remote could not answer right now, so cached data is still the best available.
    pub(crate) fn is_transient(&self) -> bool {
        matches!(self, Self::RateLimited { .. } | Self::Network(_) | Self::Git { .. })
            || matches!(self, Self::Status { status, .. } if *status >= 500)
    }
}

fn reset_hint(reset: &Option<i64>) -> String {
    let now = jiff::Timestamp::now().as_second();
    match reset {
        Some(at) if *at > now => format!("; it resets in {} min", (at - now + 59) / 60),
        _ => String::new(),
    }
}
