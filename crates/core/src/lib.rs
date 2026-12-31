//! Everything scil does, with no terminal UI: finding, fetching, grouping and installing agent skills.

pub mod config;
pub mod engine;
pub mod error;
pub mod index;
pub mod install;
pub mod library;
pub mod lock;
pub mod scope;
pub mod source;
pub mod store;
pub mod text;
pub mod update;

pub use engine::{Download, Engine, Event, Snapshot};
pub use error::{Error, Result};
