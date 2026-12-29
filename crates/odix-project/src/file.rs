//! Project and Solution files: JSON that an author may also edit by hand.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{At, Error, Result};

/// A kind of file kept in a [`Stored`].
pub trait Document: Clone + PartialEq {
    /// Reads and checks a file's text. `path` is only named in errors.
    fn parse(text: &str, path: &Path) -> Result<Self>;
    /// The text it is saved as: always the same for the same content.
    fn to_text(&self) -> String;
    /// Refuses content that must not be saved.
    fn check(&self) -> Result<()>;
    /// Refuses changes that an open file can't take.
    fn check_change(&self, _old: &Self) -> Result<()> {
        Ok(())
    }
}

/// A document and the file it came from.
#[derive(Clone, Debug)]
pub struct Stored<T> {
    pub path: PathBuf,
    value: T,
    /// The file as it was last read or written.
    on_disk: Vec<u8>,
}

impl<T: Document> Stored<T> {
    pub fn open(path: &Path) -> Result<Stored<T>> {
        let on_disk = std::fs::read(path).at(path)?;
        let text = std::str::from_utf8(&on_disk).map_err(|_| Error::NotAProject(path.into(), "it is not UTF-8".into()))?;
        Ok(Stored { path: path.into(), value: T::parse(text, path)?, on_disk })
    }

    /// Writes a new file.
    pub fn create(path: &Path, value: T) -> Result<Stored<T>> {
        value.check()?;
        if path.exists() {
            return Err(Error::Exists(path.into()));
        }
        let on_disk = value.to_text().into_bytes();
        replace(path, &on_disk)?;
        Ok(Stored { path: path.into(), value, on_disk })
    }

    pub fn get(&self) -> &T {
        &self.value
    }

    /// Whether the file still is what was last read or written here.
    pub fn is_current(&self) -> Result<bool> {
        Ok(std::fs::read(&self.path).at(&self.path)? == self.on_disk)
    }

    /// Saves changes, unless another program changed the file in the meantime.
    pub fn save(&mut self, value: T) -> Result<()> {
        value.check()?;
        value.check_change(&self.value)?;
        if !self.is_current()? {
            return Err(Error::ChangedOnDisk(self.path.clone()));
        }
        if value != self.value {
            let new = value.to_text().into_bytes();
            replace(&self.path, &new)?;
            (self.value, self.on_disk) = (value, new);
        }
        Ok(())
    }
}

/// Reads a file's JSON after checking what every such file starts with: `format`,
/// `format_version` and `requires`. `features` are the ones the caller knows.
pub fn read_json(text: &str, path: &Path, format: &str, version: u32, features: &[&str]) -> Result<Value> {
    let not = |why: String| Error::NotAProject(path.into(), why);
    let v: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(|e| not(e.to_string()))?;
    if v["format"] != format {
        return Err(not(format!("\"format\" is not \"{format}\"")));
    }
    // Before anything else: a newer file may hold what this version can't read.
    let found = v["format_version"].as_u64().ok_or_else(|| not("\"format_version\" is not a number".into()))?;
    if found > version as u64 {
        return Err(Error::Newer(path.into(), found.min(u32::MAX as u64) as u32, version));
    }
    if let Some(f) = v["requires"].as_array().into_iter().flatten().find(|f| !f.as_str().is_some_and(|f| features.contains(&f))) {
        return Err(Error::Requires(path.into(), f.as_str().map_or_else(|| f.to_string(), str::to_owned)));
    }
    Ok(v)
}

/// Puts a file in place of the old one in one step, so that there is always a whole one.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        Error::Io(path.into(), e)
    })
}
