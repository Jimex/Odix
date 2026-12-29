//! The Solution file, `<name>.odixsln`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use odix_project::file::read_json;
use odix_project::{Document, Error, Result, Uuid};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const FORMAT: &str = "odix-solution";
pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "odixsln";

/// A `kind` of item: a dictionary project.
pub const DICTIONARY: &str = "dictionary";

/// A `kind` of item: a shared library, listed so that the author sees it. Projects find their
/// libraries by their own links.
pub const LIBRARY: &str = "library";

/// The features of `requires` this version knows.
const FEATURES: &[&str] = &[];

/// The fields are written in this order, then the ones this version doesn't know, by name.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Solution {
    format: String,
    format_version: u32,
    /// Features a program must know to use the Solution correctly.
    #[serde(default)]
    pub requires: Vec<String>,
    pub solution_id: Uuid,
    pub name: String,
    #[serde(default)]
    pub groups: Vec<Group>,
    /// In the order they are shown and built.
    #[serde(default)]
    pub projects: Vec<Item>,
    #[serde(default)]
    pub build_all: BuildAll,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// The group this one is in.
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

/// A project or library in a Solution.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    /// Its `project_id` or `library_id`.
    pub id: Uuid,
    pub kind: String,
    /// The manifest, from the Solution's folder; see [`crate::path`].
    pub path: String,
    #[serde(default)]
    pub group: Option<String>,
    /// Whether "Build All" builds it. For a library it means nothing and is `false`, because
    /// versions without libraries would try to build one.
    #[serde(default = "yes")]
    pub build_all: bool,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

fn yes() -> bool {
    true
}

/// The settings of "Build All".
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct BuildAll {
    /// The build profile. A project that has none of this name fails.
    pub profile: String,
    pub on_error: OnError,
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OnError {
    /// Build the other projects all the same.
    Continue,
    Stop,
}

impl Default for BuildAll {
    fn default() -> Self {
        BuildAll { profile: "release".into(), on_error: OnError::Continue, unknown: Map::new() }
    }
}

impl Solution {
    pub fn new(name: &str) -> Solution {
        Solution {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            requires: Vec::new(),
            solution_id: Uuid::now_v7(),
            name: name.into(),
            groups: Vec::new(),
            projects: Vec::new(),
            build_all: BuildAll::default(),
            unknown: Map::new(),
        }
    }

    pub fn project(&self, id: Uuid) -> Option<&Item> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// What "Build All" builds, in this order.
    pub fn to_build(&self) -> impl Iterator<Item = &Item> {
        self.projects.iter().filter(|p| p.build_all && p.kind != LIBRARY)
    }
}

impl Document for Solution {
    fn parse(text: &str, path: &Path) -> Result<Solution> {
        let v = read_json(text, path, FORMAT, FORMAT_VERSION, FEATURES)?;
        let s: Solution = serde_json::from_value(v).map_err(|e| Error::NotAProject(path.into(), e.to_string()))?;
        s.check()?;
        Ok(s)
    }

    fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).expect("a Solution is always JSON") + "\n"
    }

    fn check(&self) -> Result<()> {
        let invalid = |why: String| Err(Error::Invalid(why));
        let parents: HashMap<&str, Option<&str>> = self.groups.iter().map(|g| (g.id.as_str(), g.parent.as_deref())).collect();
        if parents.len() != self.groups.len() {
            return invalid("two groups of the Solution have the same id".into());
        }
        for g in &self.groups {
            let (mut up, mut steps) = (g.parent.as_deref(), 0);
            while let Some(p) = up {
                let Some(next) = parents.get(p) else { return invalid(format!("group {:?} is in a group that doesn't exist, {p:?}", g.name)) };
                (up, steps) = (*next, steps + 1);
                if steps > parents.len() {
                    return invalid(format!("group {:?} is inside itself", g.name));
                }
            }
        }
        let mut ids = HashSet::new();
        for p in &self.projects {
            if !ids.insert(p.id) {
                return invalid(format!("project {} ({}) is in the Solution twice", p.id, p.path));
            }
            if let Some(g) = p.group.as_deref().filter(|g| !parents.contains_key(g)) {
                return invalid(format!("project {} is in a group that doesn't exist, {g:?}", p.path));
            }
        }
        Ok(())
    }
}
