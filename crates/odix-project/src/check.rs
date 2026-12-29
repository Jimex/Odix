//! Looking for what an author has to repair: `odix-cli project check`.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use odix_core::resource::resource_path;
use odix_core::ContentType;
use odix_tools::convert::{resolve_links, Link, Source};
use odix_tools::job::{Job, Meter, Phase};
use odix_tools::{links, templates};
use unicode_normalization::UnicodeNormalization;

use crate::build::read_templates;
use crate::db::Database;
use crate::error::{Error, Result};
use crate::manifest::{ManifestFile, ResourceKind};
use crate::media;
use crate::source::ProjectSource;
use crate::text::BodyRules;

/// A media file that is linked but isn't in the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingMedia {
    /// The path it would have among the project's media.
    pub path: String,
    /// How many times it is linked.
    pub links: usize,
    /// Where the first link is: a headword, or a template's or style's name.
    pub first: String,
}

#[derive(Debug, Default)]
pub struct Check {
    pub entries: usize,
    pub redirects: usize,
    /// Redirects that lead to no entry, as `key → target`.
    pub nowhere: Vec<String>,
    /// Redirects that only lead to each other.
    pub circles: Vec<String>,
    /// How many entries and redirects have a key no lookup can find.
    pub without_key: (usize, usize),
    /// Headwords and redirect keys with a line break or another control character.
    pub control_characters: Vec<String>,
    /// By path. Only HTML is searched for links.
    pub missing_media: Vec<MissingMedia>,
    /// Media sources of the manifest that don't exist. `resources` may be missing, because Git
    /// doesn't keep an empty folder.
    pub missing_sources: Vec<String>,
    /// What is wrong with the libraries the project uses, a sentence each.
    pub library_problems: Vec<String>,
    /// The keys or hashes were made by other rules than the manifest's. This doesn't change what
    /// is built, and opening the project for writing puts it right, so it isn't a problem.
    pub stale: bool,
}

impl Check {
    pub fn problems(&self) -> usize {
        self.nowhere.len() + self.circles.len() + self.without_key.0 + self.without_key.1 + self.control_characters.len() + self.missing_media.len() + self.missing_sources.len() + self.library_problems.len()
    }
}

/// Checks the project with this manifest as it is saved. It may be open elsewhere.
pub fn check(manifest: &Path, job: &dyn Job) -> Result<Check> {
    use crate::error::At;
    let path = std::path::absolute(manifest).at(manifest)?;
    let folder = path.parent().unwrap_or(&path);
    let file = ManifestFile::open(&path)?;
    let m = file.get();
    let (d, rules) = (&m.dictionary, m.dictionary.key_rules());
    let db = Database::open(&folder.join("data").join("project.db"), m.project_id, rules.clone(), BodyRules::new(d.content), false)?;
    db.freeze()?;
    let mut out = Check { stale: db.is_stale()?, ..Default::default() };
    let src = ProjectSource::new(db, m)?;

    let links = src.all_links();
    let found = resolve_links(&|i| src.key(i), &links, &rules, job)?;
    let name = |&i: &usize| match &links[i] {
        Some(Link::Record(r)) => format!("{} → {}", src.key(i), src.key(*r)),
        Some(Link::Headword(h)) => format!("{} → {h}", src.key(i)),
        None => src.key(i).to_owned(),
    };
    out.nowhere = found.nowhere.iter().map(name).chain(src.to_deleted.iter().cloned()).collect();
    out.circles = found.loops.iter().map(name).collect();
    out.entries = src.entry_count();
    out.redirects = links.len() - out.entries + src.to_deleted.len();
    out.without_key = src.without_key(&rules);
    out.control_characters = (0..src.len()).map(|i| src.key(i)).filter(|k| k.contains(char::is_control)).map(str::to_owned).collect();

    let mut names = HashSet::new();
    for r in &m.resources {
        let parts = match media::parts(folder, r) {
            Err(e @ Error::Library(..)) => {
                out.library_problems.push(e.to_string());
                continue;
            }
            p => p?,
        };
        let mut taken = HashSet::new();
        for p in &parts {
            if !p.is_missing() {
                taken.extend(p.names()?);
            } else if r.kind == ResourceKind::Library {
                out.library_problems.push(format!("the library {} has no {}, one of its media sources", r.path, p.name));
            } else {
                out.missing_sources.push(p.name.clone());
            }
        }
        let nothing = r.only.iter().flatten().map(|o| o.nfc().collect::<String>()).filter(|o| !taken.iter().any(|n| media::covers(o, n)));
        out.library_problems.extend(nothing.map(|o| format!("the library {} has nothing at {o}", r.path)));
        names.extend(taken);
    }
    let mut missing: BTreeMap<String, MissingMedia> = BTreeMap::new();
    if matches!(d.content, ContentType::Html | ContentType::HtmlCompact) {
        let mut search = |html: &str, first: &dyn Fn() -> String| {
            for u in links::urls(html).filter(|u| u.trim().get(..6).is_some_and(|s| s.eq_ignore_ascii_case("res://"))) {
                // A path that leads out of the media is shown as it is written.
                let path = resource_path(u).unwrap_or_else(|| u.trim().to_owned());
                if !names.contains(&path) {
                    missing.entry(path.clone()).or_insert_with(|| MissingMedia { path, links: 0, first: first() }).links += 1;
                }
            }
        };
        let shared = read_templates(folder)?;
        for p in templates::PARTS {
            search(&links::rewrite(templates::part(&shared, p)), &|| format!("templates/{p}.html"));
        }
        for (n, style) in &d.compact_styles {
            for s in style {
                search(&links::rewrite(s), &|| format!("compact style {n}"));
            }
        }
        let mut meter = Meter::new(job, Phase::Read, Some(out.entries as u64))?;
        src.for_each_text(&mut |i, text| {
            meter.add(1)?;
            search(&text, &|| src.key(i).to_owned());
            Ok(())
        })?;
        meter.finish();
    }
    out.missing_media = missing.into_values().collect();
    Ok(out)
}
