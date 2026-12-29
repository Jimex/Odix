//! Shared libraries: a folder of media with a manifest, `<name>.odixlib`, that several projects use.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{At, Error, Result};
use crate::file::{read_json, Document, Stored};
use crate::manifest::{as_file_name, check_inside, Resource, ResourceKind};
use crate::project::in_new_folder;

pub const FORMAT: &str = "odix-library";
pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "odixlib";

/// The features of `requires` this version knows.
const FEATURES: &[&str] = &[];

pub type LibraryFile = Stored<Library>;

/// The fields are written in this order, then the ones this version doesn't know, by name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Library {
    format: String,
    format_version: u32,
    /// Features a program must know to use the library correctly.
    #[serde(default)]
    pub requires: Vec<String>,
    pub library_id: Uuid,
    pub name: String,
    /// Media sources in the library's folder; the first one that has a path wins.
    #[serde(default)]
    pub resources: Vec<Resource>,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl Library {
    pub fn new(name: &str) -> Library {
        Library {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            requires: Vec::new(),
            library_id: Uuid::now_v7(),
            name: name.into(),
            resources: vec![Resource::new(ResourceKind::Folder, "resources")],
            unknown: Map::new(),
        }
    }
}

/// Makes an empty library in a new or empty folder. Its file has the folder's name.
pub fn create(folder: &Path, name: &str) -> Result<LibraryFile> {
    in_new_folder(folder, |f| {
        let dir = f.join("resources");
        std::fs::create_dir(&dir).at(&dir)?;
        let stem = as_file_name(&f.file_name().unwrap_or_default().to_string_lossy());
        Stored::create(&f.join(format!("{stem}.{EXTENSION}")), Library::new(name))
    })
}

impl Document for Library {
    fn parse(text: &str, path: &Path) -> Result<Library> {
        let v = read_json(text, path, FORMAT, FORMAT_VERSION, FEATURES)?;
        let l: Library = serde_json::from_value(v).map_err(|e| Error::NotAProject(path.into(), e.to_string()))?;
        l.check()?;
        Ok(l)
    }

    fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("a library is always JSON") + "\n"
    }

    fn check(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(Error::Invalid("a library needs a name".into()));
        }
        check_inside(&self.resources)
    }
}
