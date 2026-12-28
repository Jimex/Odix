//! The manifest, `<name>.odixproj`: a project's settings as JSON.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use odix_core::normalize::char_list;
use odix_core::{CaseFold, ContentType, NormProfile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{At, Error, Result};

pub const FORMAT: &str = "odix-project";
pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "odixproj";

/// The features of `requires` this version knows.
const FEATURES: &[&str] = &[];

/// The fields are written in this order, then the ones this version doesn't know, by name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    format: String,
    format_version: u32,
    /// Features a program must know to build the project correctly.
    #[serde(default)]
    pub requires: Vec<String>,
    pub project_id: Uuid,
    /// Name of the built files, without an extension.
    pub file_name: String,
    pub dictionary: Dictionary,
    /// Media sources; the first one that has a path wins.
    #[serde(default)]
    pub resources: Vec<Resource>,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub default_profile: String,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

/// What goes into the built file's header and `META`, under the same names.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Dictionary {
    pub uuid: Uuid,
    /// ISO 8601, UTC.
    pub created: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    pub content: ContentType,
    #[serde(default)]
    pub compact_styles: BTreeMap<String, [String; 2]>,
    pub casefold: CaseFold,
    #[serde(default)]
    pub strip_marks: bool,
    #[serde(default, with = "char_list")]
    pub strip_chars: String,
    #[serde(default)]
    pub custom: Map<String, Value>,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Resource {
    pub kind: ResourceKind,
    /// Relative to the manifest, with forward slashes.
    pub path: String,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResourceKind {
    Folder,
    Zip,
}

/// Settings for one kind of build.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Profile {
    /// zstd level.
    pub level: i32,
    pub fts: bool,
    pub verify: bool,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl Dictionary {
    /// The key rules, for `odix-core`.
    pub fn key_rules(&self) -> NormProfile {
        NormProfile::new(self.casefold, self.strip_marks, &self.strip_chars)
    }
}

impl Manifest {
    /// The manifest of a new project, with new ids and the profiles `draft` and `release`.
    pub fn new(file_name: &str, title: &str) -> Manifest {
        let profile = |level, full| Profile { level, fts: full, verify: full, unknown: Map::new() };
        Manifest {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            requires: Vec::new(),
            project_id: Uuid::now_v7(),
            file_name: file_name.into(),
            dictionary: Dictionary {
                uuid: Uuid::new_v4(),
                created: odix_tools::now_iso8601(),
                title: title.into(),
                description: String::new(),
                languages: Vec::new(),
                author: None,
                licence: None,
                content: ContentType::Html,
                compact_styles: BTreeMap::new(),
                casefold: CaseFold::Full,
                strip_marks: false,
                strip_chars: String::new(),
                custom: Map::new(),
                unknown: Map::new(),
            },
            resources: vec![Resource { kind: ResourceKind::Folder, path: "resources".into(), unknown: Map::new() }],
            profiles: BTreeMap::from([("draft".into(), profile(3, false)), ("release".into(), profile(19, true))]),
            default_profile: "draft".into(),
            unknown: Map::new(),
        }
    }

    /// Reads a manifest's text. `path` is only named in errors.
    pub fn parse(text: &str, path: &Path) -> Result<Manifest> {
        let not = |why: String| Error::NotAProject(path.into(), why);
        let v: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(|e| not(e.to_string()))?;
        if v["format"] != FORMAT {
            return Err(not(format!("\"format\" is not \"{FORMAT}\"")));
        }
        // Before anything else: a newer file may hold what this version can't read.
        let version = v["format_version"].as_u64().ok_or_else(|| not("\"format_version\" is not a number".into()))?;
        if version > FORMAT_VERSION as u64 {
            return Err(Error::Newer(path.into(), version.min(u32::MAX as u64) as u32, FORMAT_VERSION));
        }
        if let Some(f) = v["requires"].as_array().into_iter().flatten().find(|f| !f.as_str().is_some_and(|f| FEATURES.contains(&f))) {
            return Err(Error::Requires(path.into(), f.as_str().map_or_else(|| f.to_string(), str::to_owned)));
        }
        let m: Manifest = serde_json::from_value(v).map_err(|e| not(e.to_string()))?;
        m.check()?;
        Ok(m)
    }

    /// The text a manifest is saved as: always the same for the same settings.
    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("a manifest is always JSON") + "\n"
    }

    /// The settings of a build profile; an unknown name is an error, never replaced by another.
    pub fn profile(&self, name: &str) -> Result<&Profile> {
        self.profiles.get(name).ok_or_else(|| Error::Invalid(format!("no build profile {name:?} (there are: {})", self.profiles.keys().cloned().collect::<Vec<_>>().join(", "))))
    }

    /// Refuses names and paths that could lead outside the project's folder or that some system can't store.
    pub fn check(&self) -> Result<()> {
        if !is_file_name(&self.file_name) {
            return Err(Error::Invalid(format!("file_name {:?} can't be used as a file name on every system", self.file_name)));
        }
        match self.resources.iter().find(|r| !r.path.split('/').all(is_file_name)) {
            Some(r) => Err(Error::Invalid(format!("resource path {:?} must be relative, inside the project's folder and written with forward slashes", r.path))),
            None => Ok(()),
        }
    }
}

/// Whether `s` can name a file or folder on Windows, macOS and Linux. `.` and `..` can't.
fn is_file_name(s: &str) -> bool {
    let device = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit()));
    !s.is_empty() && !reserved && !s.ends_with(['.', ' ']) && !s.contains(|c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c))
}

/// A manifest and the file it came from.
#[derive(Debug)]
pub struct ManifestFile {
    pub path: PathBuf,
    manifest: Manifest,
    /// The file as it was last read or written.
    on_disk: Vec<u8>,
}

impl ManifestFile {
    pub fn open(path: &Path) -> Result<ManifestFile> {
        let on_disk = std::fs::read(path).at(path)?;
        let text = std::str::from_utf8(&on_disk).map_err(|_| Error::NotAProject(path.into(), "it is not UTF-8".into()))?;
        Ok(ManifestFile { path: path.into(), manifest: Manifest::parse(text, path)?, on_disk })
    }

    /// Writes a manifest to a new file.
    pub fn create(path: &Path, manifest: Manifest) -> Result<ManifestFile> {
        manifest.check()?;
        if path.exists() {
            return Err(Error::Exists(path.into()));
        }
        let on_disk = manifest.to_text().into_bytes();
        replace(path, &on_disk)?;
        Ok(ManifestFile { path: path.into(), manifest, on_disk })
    }

    pub fn get(&self) -> &Manifest {
        &self.manifest
    }

    /// Saves changed settings, unless another program changed the file in the meantime.
    pub fn save(&mut self, manifest: Manifest) -> Result<()> {
        manifest.check()?;
        // What a file without these ids would mean is for a feature that changes them on purpose.
        if manifest.project_id != self.manifest.project_id {
            return Err(Error::Invalid("the project_id of an open project can't be changed".into()));
        }
        if std::fs::read(&self.path).at(&self.path)? != self.on_disk {
            return Err(Error::ChangedOnDisk(self.path.clone()));
        }
        if manifest != self.manifest {
            let new = manifest.to_text().into_bytes();
            replace(&self.path, &new)?;
            (self.manifest, self.on_disk) = (manifest, new);
        }
        Ok(())
    }
}

/// Puts a file in place of the old one in one step, so that there is always a whole one.
fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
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
