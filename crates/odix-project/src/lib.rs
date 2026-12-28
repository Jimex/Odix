//! Dictionary projects, the editable form of a dictionary: a folder with a manifest
//! (`.odixproj`) and a database of entries. `docs/project-format.md` is the contract.
//!
//! This crate holds what an editor and `odix-cli` share. It knows nothing of Solutions, and the
//! apps' native libraries don't use it.

mod db;
mod error;
pub mod manifest;
mod project;
pub mod text;

pub use db::{Database, Edit, Entry, EntryStatus, Redirect, Target};
pub use error::{Error, Result};
pub use manifest::Manifest;
pub use project::{Mode, Project};
pub use uuid::Uuid;
