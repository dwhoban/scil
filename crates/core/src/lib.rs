//! Everything scil does, with no terminal UI: finding, fetching, grouping and installing agent skills.

pub mod engine;
pub mod error;
pub mod index;
pub mod install;
pub mod lock;
pub mod scope;
pub mod source;
pub mod store;

pub use engine::{Download, Engine, Event, Snapshot};
pub use error::{Error, Result};
