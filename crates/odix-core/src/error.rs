#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not an ODIX file")]
    NotOdix,
    #[error("corrupt ODIX file: {0}")]
    Corrupt(String),
    #[error("unsupported ODIX file: {0}")]
    Unsupported(String),
    /// The entry is there, but its views can't make HTML of it.
    #[error(transparent)]
    Entry(#[from] odix_view::Error),
    #[error("entry {0} is out of range")]
    NoEntry(u32),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn corrupt<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Corrupt(msg.into()))
}
