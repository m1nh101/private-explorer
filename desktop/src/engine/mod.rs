//! The indexing engine: storage (SQLite), live sync, search (Tantivy), Shell thumbnails,
//! media properties and the resource monitor. The UI talks to it only through [`Core`].

pub mod config;
mod db;
mod events;
pub(crate) mod monitor;
mod props;
mod scanner;
mod search;
mod service;
mod sync;
mod text;
mod thumbs;
mod watcher;

pub use db::{Child, Entry};
pub use service::AuthError;
pub use events::EngineEvent;
pub use monitor::Snapshot;
pub(crate) use monitor::process_sample;
pub use service::{
    Core, EntryInfo, EntryWithAncestors, RootInfo, SearchHit, SearchOut, MIN_PASSWORD_LEN,
};
pub use text::natural_cmp;
