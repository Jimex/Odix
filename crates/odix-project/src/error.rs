use std::path::PathBuf;

use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("project database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("{0} is not a dictionary project: {1}")]
    NotAProject(PathBuf, String),
    #[error("{0} was made by a newer version (format {1}, this version knows {2})")]
    Newer(PathBuf, u32, u32),
    #[error("{0} needs a feature this version doesn't have: {1}")]
    Requires(PathBuf, String),
    #[error("{0} belongs to another project (its project_id is {1}, the manifest's is {2})")]
    OtherProject(PathBuf, String, Uuid),
    #[error("{0} already exists and is not empty")]
    Exists(PathBuf),
    #[error("{0} is open for writing in another window or program")]
    Locked(PathBuf),
    #[error("the project is open for reading only")]
    ReadOnly,
    #[error("{0} was changed by another program since it was read")]
    ChangedOnDisk(PathBuf),
    #[error("{0}")]
    Invalid(String),
    #[error("no entry or redirect {0}")]
    NotFound(Uuid),
    #[error("the project database is damaged: {0}")]
    Corrupt(String),
    #[error(transparent)]
    Cancelled(#[from] odix_tools::job::Cancelled),
}

impl Error {
    /// A name for this kind of error that stays the same, for programs that show their own text.
    pub fn code(&self) -> &'static str {
        match self {
            Error::Io(..) => "io",
            Error::Database(_) => "database",
            Error::NotAProject(..) => "not-a-project",
            Error::Newer(..) => "newer-version",
            Error::Requires(..) => "missing-feature",
            Error::OtherProject(..) => "other-project",
            Error::Exists(_) => "exists",
            Error::Locked(_) => "locked",
            Error::ReadOnly => "read-only",
            Error::ChangedOnDisk(_) => "changed-on-disk",
            Error::Invalid(_) => "invalid",
            Error::NotFound(_) => "not-found",
            Error::Corrupt(_) => "corrupt",
            Error::Cancelled(_) => "cancelled",
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Adds the path to an I/O error.
pub(crate) trait At<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> At<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|e| Error::Io(path.into(), e))
    }
}
