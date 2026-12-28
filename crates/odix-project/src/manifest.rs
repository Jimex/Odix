//! The manifest, `<name>.odixproj`: a project's settings as JSON.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use odix_core::normalize::char_list;
use odix_core::{CaseFold, ContentType, NormProfile};
use odix_tools::convert::parse_stylesheet;
use odix_tools::export::stylesheet_text;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{Error, Result};
use crate::file::{read_json, Document, Stored};

pub const FORMAT: &str = "odix-project";
pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "odixproj";

/// The features of `requires` this version knows.
const FEATURES: &[&str] = &[];

pub type ManifestFile = Stored<Manifest>;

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

    /// The settings of a build profile; an unknown name is an error, never replaced by another.
    pub fn profile(&self, name: &str) -> Result<&Profile> {
        self.profiles.get(name).ok_or_else(|| Error::Invalid(format!("no build profile {name:?} (there are: {})", self.profiles.keys().cloned().collect::<Vec<_>>().join(", "))))
    }
}

impl Document for Manifest {
    fn parse(text: &str, path: &Path) -> Result<Manifest> {
        let v = read_json(text, path, FORMAT, FORMAT_VERSION, FEATURES)?;
        let m: Manifest = serde_json::from_value(v).map_err(|e| Error::NotAProject(path.into(), e.to_string()))?;
        m.check()?;
        Ok(m)
    }

    fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("a manifest is always JSON") + "\n"
    }

    /// Refuses names and paths that could lead outside the project's folder or that some system
    /// can't store, and styles that can't be used.
    fn check(&self) -> Result<()> {
        let invalid = |why: String| Err(Error::Invalid(why));
        if !is_file_name(&self.file_name) {
            return invalid(format!("file_name {:?} can't be used as a file name on every system", self.file_name));
        }
        if let Some(r) = self.resources.iter().find(|r| !r.path.split('/').all(is_file_name)) {
            return invalid(format!("resource path {:?} must be relative, inside the project's folder and written with forward slashes", r.path));
        }
        // Each profile has a folder of that name for its builds.
        let mut names = HashSet::new();
        for p in self.profiles.keys() {
            if !is_file_name(p) || p.starts_with('.') || !names.insert(p.to_lowercase()) {
                return invalid(format!("build profile {p:?} can't have a folder of its own on every system"));
            }
        }
        let styles = &self.dictionary.compact_styles;
        if parse_stylesheet(&stylesheet_text(styles)) != *styles {
            return invalid("compact_styles must have numbers as names, and texts without line breaks".into());
        }
        if self.dictionary.content == ContentType::HtmlCompact && styles.is_empty() {
            return invalid("html-compact content needs compact_styles".into());
        }
        Ok(())
    }

    fn check_change(&self, old: &Manifest) -> Result<()> {
        // What a new id would mean for the database is for a feature that changes both.
        if self.project_id != old.project_id {
            return Err(Error::Invalid("the project_id of an open project can't be changed".into()));
        }
        Ok(())
    }
}

/// Whether `s` can name a file or folder on Windows, macOS and Linux. `.` and `..` can't.
pub(crate) fn is_file_name(s: &str) -> bool {
    let device = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit()));
    !s.is_empty() && !reserved && !s.ends_with(['.', ' ']) && !s.contains(|c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c))
}

/// `s` with what can't be in a file name replaced, for naming a project after its source.
pub(crate) fn as_file_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let t = t.trim_end_matches(['.', ' ']);
    if is_file_name(t) {
        t.into()
    } else {
        format!("_{t}")
    }
}
