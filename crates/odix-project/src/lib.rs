//! Dictionary projects, the editable form of a dictionary: a folder with a manifest
//! (`.odixproj`) and a database of entries. `docs/project-format.md` is the contract.
//!
//! This crate holds what an editor and `odix-cli` share. It knows nothing of Solutions, and the
//! apps' native libraries don't use it.

pub mod build;
pub mod bulk;
pub mod check;
mod db;
mod error;
pub mod file;
pub mod import;
pub mod layout;
pub mod library;
pub mod manifest;
pub mod media;
mod packed;
pub mod path;
mod project;
pub mod publish;
pub mod shared;
pub mod snapshot;
mod source;
pub mod styles;
pub mod text;
mod toc;
pub mod update;

pub use db::{ContentsNode, ContentsRow, Database, Edit, Entry, EntryStatus, Import, NodeTarget, Redirect, Target};
pub use error::{Error, Result};
pub use file::Document;
pub use library::Library;
pub use manifest::Manifest;
pub use project::{Mode, Project};
pub use uuid::Uuid;
