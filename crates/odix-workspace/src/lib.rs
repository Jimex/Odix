//! Solutions (`.odixsln`): lists of dictionary projects. `docs/project-format.md` is the contract.
//!
//! A Solution knows its projects; they don't know it. Nothing here changes or deletes a project's
//! files, except that building one adds to its `build/` folder, as building it alone does.

mod build_all;
pub mod path;
pub mod solution;
mod workspace;

pub use build_all::Outcome;
pub use odix_project::{Error, Result, Uuid};
pub use solution::Solution;
pub use workspace::{State, Workspace};
