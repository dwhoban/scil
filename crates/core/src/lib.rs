//! Everything scil does, with no terminal UI: finding, fetching, grouping and installing agent skills.

pub mod adopt;
pub mod bundle;
pub mod catalogue;
pub mod config;
pub mod cosign;
pub mod diff;
pub mod doctor;
pub mod engine;
pub mod error;
pub mod index;
pub mod install;
pub mod library;
pub mod lint;
pub mod lock;
pub mod plugins;
pub mod publish;
pub mod scope;
pub mod source;
pub mod store;
pub mod text;
pub mod update;
pub mod versions;

pub use engine::{Download, Engine, Event, Snapshot};
pub use error::{Error, Result};
