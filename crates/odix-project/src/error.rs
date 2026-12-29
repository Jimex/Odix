use std::path::PathBuf;

use odix_tools::job::Cancelled;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
    #[error("project database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("{0} can't be used: {1}")]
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
    #[error("{0} is being built by another window or program")]
    Building(PathBuf),
    #[error("the project is open for reading only")]
    ReadOnly,
    #[error("{0} was changed by another program since it was read")]
    ChangedOnDisk(PathBuf),
    #[error("the project was changed after it was compared with the source: {0}")]
    Outdated(String),
    #[error("not enough free disk space for {0}: about {needed} MB are needed, {free} MB are free", needed = .1.div_ceil(1 << 20), free = .2 >> 20)]
    DiskSpace(PathBuf, u64, u64),
    #[error("the library {0} can't be used: {1}")]
    Library(PathBuf, String),
    #[error("{0}")]
    Invalid(String),
    #[error("no entry or redirect {0}")]
    NotFound(Uuid),
    #[error("the project database is damaged: {0}")]
    Corrupt(String),
    #[error("files of the project keep changing while it is being built: {}", .0.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))]
    KeepsChanging(Vec<PathBuf>),
    #[error("the build that was to be published is gone, because the project was built again: {0}")]
    BuildGone(PathBuf),
    #[error("the built file is not what the project says: {0}")]
    BuildCheck(String),
    /// From reading a source, packing media or building the dictionary.
    #[error("{0:#}")]
    Tools(anyhow::Error),
    #[error(transparent)]
    Cancelled(#[from] Cancelled),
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
            Error::Building(_) => "building",
            Error::ReadOnly => "read-only",
            Error::ChangedOnDisk(_) => "changed-on-disk",
            Error::Outdated(_) => "outdated",
            Error::DiskSpace(..) => "disk-space",
            Error::Library(..) => "library",
            Error::Invalid(_) => "invalid",
            Error::NotFound(_) => "not-found",
            Error::Corrupt(_) => "corrupt",
            Error::KeepsChanging(_) => "keeps-changing",
            Error::BuildGone(_) => "build-gone",
            Error::BuildCheck(_) => "build-check",
            Error::Tools(_) => "tools",
            Error::Cancelled(_) => "cancelled",
        }
    }
}

impl From<anyhow::Error> for Error {
    /// Keeps one of these errors, and a cancelled job, that went through `odix-tools`.
    fn from(e: anyhow::Error) -> Error {
        if e.is::<Cancelled>() {
            return Cancelled.into();
        }
        e.downcast::<Error>().unwrap_or_else(Error::Tools)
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
