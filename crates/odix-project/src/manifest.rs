//! The manifest, `<name>.odixproj`: a project's settings as JSON.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use odix_core::format::JsonMeta;
use odix_core::normalize::char_list;
use odix_core::view::{Limits, Views};
use odix_core::{CaseFold, ContentType, NormProfile, Renderer};
use odix_tools::convert::parse_stylesheet;
use odix_tools::export::stylesheet_text;
use odix_tools::resources::safe_member_name;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::error::{Error, Result};
use crate::file::{read_json, Document, Stored};
use crate::library::{self, LibraryFile};
use crate::path;

pub const FORMAT: &str = "odix-project";
pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "odixproj";

/// Needed by a project that uses a library.
const LIBRARY: &str = "library";

/// The features of `requires` this version knows.
const FEATURES: &[&str] = &[LIBRARY];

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
    /// For entries in JSON, which need it: the names of the rules and what the fields mean.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<JsonSettings>,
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

/// META `json`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct JsonSettings {
    #[serde(flatten)]
    pub meta: JsonMeta,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl From<JsonMeta> for JsonSettings {
    fn from(meta: JsonMeta) -> JsonSettings {
        JsonSettings { meta, unknown: Map::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Resource {
    pub kind: ResourceKind,
    /// Relative to the manifest, with forward slashes. Only a library's file may be outside the
    /// project's folder, and then on another drive too; see [`crate::path`].
    pub path: String,
    /// For a library, its `library_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    /// For a library, the files and folders (`fonts/`) to take. Without it all are taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<String>>,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResourceKind {
    Folder,
    Zip,
    Library,
}

impl Resource {
    pub fn new(kind: ResourceKind, path: &str) -> Resource {
        Resource { kind, path: path.into(), id: None, only: None, unknown: Map::new() }
    }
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

    /// META `json`, for entries in JSON.
    pub fn json_meta(&self) -> Option<&JsonMeta> {
        self.json.as_ref().map(|j| &j.meta).filter(|_| self.content == ContentType::Json)
    }

    /// Makes HTML of the entries as a reader does, within the limits of a build. `views` are only
    /// used for JSON, where they may be wrong.
    pub fn renderer(&self, views: &Views) -> Result<Renderer> {
        Ok(Renderer::of(self.content, &self.compact_styles, self.json_meta(), Some(views), Limits::BUILD).map_err(anyhow::Error::from)?)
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
                json: None,
                casefold: CaseFold::Full,
                strip_marks: false,
                strip_chars: String::new(),
                custom: Map::new(),
                unknown: Map::new(),
            },
            resources: vec![Resource::new(ResourceKind::Folder, "resources")],
            profiles: BTreeMap::from([("draft".into(), profile(3, false)), ("release".into(), profile(19, true))]),
            default_profile: "draft".into(),
            unknown: Map::new(),
        }
    }

    /// The source that is this library.
    pub fn library(&self, id: Uuid) -> Option<&Resource> {
        self.resources.iter().find(|r| r.kind == ResourceKind::Library && r.id == Some(id))
    }

    /// Adds a library as the last source. `folder` is the project's, `file` the library's file.
    pub fn add_library(&mut self, folder: &Path, file: &Path) -> Result<()> {
        let file = path::absolute(file)?;
        let id = LibraryFile::open(&file)?.get().library_id;
        let mut r = Resource::new(ResourceKind::Library, &path::relative(&path::absolute(folder)?, &file)?);
        r.id = Some(id);
        self.resources.push(r);
        self.check()
    }

    /// Brings `requires` in line with what is used, so that a program that can't build the project
    /// correctly refuses it.
    pub(crate) fn settle(&mut self) {
        let used = self.resources.iter().any(|r| r.kind == ResourceKind::Library);
        if used != self.requires.iter().any(|f| f == LIBRARY) {
            self.requires.retain(|f| f != LIBRARY);
            self.requires.extend(used.then(|| LIBRARY.to_owned()));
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
        let (libraries, own): (Vec<_>, Vec<_>) = self.resources.iter().cloned().partition(|r| r.kind == ResourceKind::Library);
        check_inside(&own)?;
        let mut ids = HashSet::new();
        for r in &libraries {
            let Some(id) = r.id else { return invalid(format!("the library {:?} has no id", r.path)) };
            if !ids.insert(id) {
                return invalid(format!("the project uses the library {:?} already", r.path));
            }
            // A project from a stranger must not make this computer talk to theirs.
            if r.path.starts_with("//") {
                return invalid(format!("the library {:?} is on a network share, which only works with a drive letter, or when the project is there too", r.path));
            }
            if r.path.contains('\\') || !Path::new(&r.path).extension().is_some_and(|e| e.eq_ignore_ascii_case(library::EXTENSION)) {
                return invalid(format!("the library path {:?} must name an .{} file, with forward slashes", r.path, library::EXTENSION));
            }
            let bad = |s: &String| !safe_member_name(s.strip_suffix('/').unwrap_or(s));
            match &r.only {
                Some(v) if v.is_empty() => return invalid(format!("the project takes no file from the library {:?}", r.path)),
                Some(v) => {
                    if let Some(s) = v.iter().find(|s| bad(s)) {
                        return invalid(format!("{s:?} can't be a file or folder of the library {:?}", r.path));
                    }
                }
                None => {}
            }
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
        if self.dictionary.content == ContentType::Json {
            let Some(JsonSettings { meta: j, .. }) = &self.dictionary.json else { return invalid("json content needs the settings json".into()) };
            if !j.is_supported() {
                return invalid(format!("the rules {} and {} for JSON aren't known here", j.rules, j.views));
            }
            if let Err(e) = j.fields() {
                return invalid(format!("json: {e}"));
            }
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

/// Refuses media sources that aren't a folder or ZIP inside the folder of their manifest.
pub(crate) fn check_inside(resources: &[Resource]) -> Result<()> {
    for r in resources {
        if r.kind == ResourceKind::Library {
            return Err(Error::Invalid(format!("a library can't use another one ({:?})", r.path)));
        }
        if !r.path.split('/').all(is_file_name) {
            return Err(Error::Invalid(format!("resource path {:?} must be relative, inside the project's folder and written with forward slashes", r.path)));
        }
        if r.id.is_some() || r.only.is_some() {
            return Err(Error::Invalid(format!("resource {:?} has an id or a list of files, which only a library can have", r.path)));
        }
    }
    Ok(())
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
