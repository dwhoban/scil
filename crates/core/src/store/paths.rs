use std::path::PathBuf;

use etcetera::base_strategy::{BaseStrategy, Xdg};

use crate::{Error, Result};

/// XDG locations, used on every platform including macOS.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub cache: PathBuf,
    pub state: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let xdg = Xdg::new().map_err(|_| Error::NoHome)?;
        let cache = std::env::var_os("SCIL_CACHE_DIR").filter(|dir| !dir.is_empty());
        Ok(Self {
            home: xdg.home_dir().to_owned(),
            cache: cache.map_or_else(|| xdg.cache_dir().join("scil"), PathBuf::from),
            state: xdg.state_dir().ok_or(Error::NoHome)?.join("scil"),
        })
    }
}
