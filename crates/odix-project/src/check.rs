//! Looking for what an author has to repair: `odix-cli project check`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use odix_core::render::{expand_compact, styles_from_meta};
use odix_core::resource::resource_path;
use odix_core::{ContentType, Templates};
use odix_tools::convert::{resolve_links, Link, Source};
use odix_tools::job::{Job, Meter, Phase};
use odix_tools::{anchors, links, templates};
use unicode_normalization::UnicodeNormalization;

use crate::build::templates_of;
use crate::bulk::{entry_links, link_words};
use crate::db::Database;
use crate::error::{Error, Result};
use crate::manifest::{Manifest, ManifestFile, ResourceKind};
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

/// A word that is linked, but that no entry and no redirect has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeadLink {
    pub word: String,
    pub links: usize,
    /// Where the first link is, as for [`MissingMedia`].
    pub first: String,
}

/// What an author may want to know before publishing. Nothing of it is a problem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remarks {
    /// Those of `author`, `licence` and `languages` that the manifest leaves empty.
    pub unset: Vec<&'static str>,
    /// How many entries have these statuses.
    pub draft: usize,
    pub needs_review: usize,
    /// The profile makes no full-text index.
    pub no_full_text: bool,
    /// Stylesheets that keep white space as it is written, so that leaving some out may show.
    pub keeps_space: Vec<String>,
    /// The media were left out, though the dictionary has some.
    pub no_media: bool,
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
    /// Links to words that nothing has, by word. Links lead nowhere in many dictionaries, so they
    /// aren't counted as problems.
    pub dead_links: Vec<DeadLink>,
    /// Redirects whose anchor is in none of the entries they lead to, as `key → target#anchor`; they
    /// open the entry at its start. A script may still make the element, so they aren't counted as
    /// problems, and only [`CheckOptions::anchors`] has them looked for.
    pub missing_anchors: Vec<String>,
    /// The keys or hashes were made by other rules than the manifest's. This doesn't change what
    /// is built, and opening the project for writing puts it right, so it isn't a problem.
    pub stale: bool,
}

impl Check {
    pub fn problems(&self) -> usize {
        self.nowhere.len() + self.circles.len() + self.without_key.0 + self.without_key.1 + self.control_characters.len() + self.missing_media.len() + self.missing_sources.len() + self.library_problems.len()
    }
}

/// What a check looks for besides what it always does.
#[derive(Clone, Copy, Debug, Default)]
pub struct CheckOptions {
    /// Whether the anchors of redirects are in their entries. This takes a second look at every entry
    /// that a redirect with an anchor leads to.
    pub anchors: bool,
}

/// [`check_with`] without anything that has to be asked for.
pub fn check(manifest: &Path, job: &dyn Job) -> Result<Check> {
    check_with(manifest, &CheckOptions::default(), job)
}

/// Checks the project with this manifest as it is saved. It may be open elsewhere.
pub fn check_with(manifest: &Path, opts: &CheckOptions, job: &dyn Job) -> Result<Check> {
    use crate::error::At;
    let path = std::path::absolute(manifest).at(manifest)?;
    let folder = path.parent().unwrap_or(&path);
    let file = ManifestFile::open(&path)?;
    let m = file.get();
    let d = &m.dictionary;
    let db = Database::open(&folder.join("data").join("project.db"), m.project_id, d.key_rules(), BodyRules::new(d.content), false)?;
    db.freeze()?;
    let stale = db.is_stale()?;
    let media = MediaNames::read(folder, m)?;
    let templates = templates_of(folder, &db)?;
    run(m, &ProjectSource::new(db, m, false)?, &templates, media, stale, opts, job)
}

/// The names of a project's media, and what is wrong with where they come from.
#[derive(Default)]
pub(crate) struct MediaNames {
    names: HashSet<String>,
    missing_sources: Vec<String>,
    library_problems: Vec<String>,
}

impl MediaNames {
    pub fn read(folder: &Path, m: &Manifest) -> Result<MediaNames> {
        let mut out = MediaNames::default();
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
            out.names.extend(taken);
        }
        Ok(out)
    }
}

/// Checks what was read from a project.
pub(crate) fn run(m: &Manifest, src: &ProjectSource, shared: &Templates, media: MediaNames, stale: bool, opts: &CheckOptions, job: &dyn Job) -> Result<Check> {
    let (d, rules) = (&m.dictionary, m.dictionary.key_rules());
    let mut out = Check { stale, missing_sources: media.missing_sources, library_problems: media.library_problems, ..Default::default() };
    let names = media.names;
    let links = src.all_links();
    let found = resolve_links(&|i| src.key(i), &links, &src.anchors, &rules, job)?;
    let name = |&i: &usize| {
        let place = src.anchors.get(&i).map_or(String::new(), |a| format!("#{a}"));
        match &links[i] {
            Some(Link::Record(r)) => format!("{} → {}{place}", src.key(i), src.key(*r)),
            Some(Link::Headword(h)) => format!("{} → {h}{place}", src.key(i)),
            None => src.key(i).to_owned(),
        }
    };
    out.nowhere = found.nowhere.iter().map(name).chain(src.to_deleted.iter().cloned()).collect();
    out.circles = found.loops.iter().map(name).collect();
    out.entries = src.entry_count();
    out.redirects = links.len() - out.entries + src.to_deleted.len();
    out.without_key = src.without_key(&rules);
    out.control_characters = (0..src.len()).map(|i| src.key(i)).filter(|k| k.contains(char::is_control)).map(str::to_owned).collect();

    let mut missing: BTreeMap<String, MissingMedia> = BTreeMap::new();
    let mut dead: BTreeMap<String, DeadLink> = BTreeMap::new();
    let html = matches!(d.content, ContentType::Html | ContentType::HtmlCompact);
    if html || d.content == ContentType::Markdown {
        let lost: HashSet<usize> = found.nowhere.iter().chain(&found.loops).copied().collect();
        let known: HashSet<String> = (0..src.len()).filter(|i| !lost.contains(i)).map(|i| rules.normalize(src.key(i))).collect();
        let mut search = |text: &str, first: &dyn Fn() -> String| {
            for u in links::urls(text).filter(|u| html && u.trim().get(..6).is_some_and(|s| s.eq_ignore_ascii_case("res://"))) {
                // A path that leads out of the media is shown as it is written.
                let path = resource_path(u).unwrap_or_else(|| u.trim().to_owned());
                if !names.contains(&path) {
                    missing.entry(path.clone()).or_insert_with(|| MissingMedia { path, links: 0, first: first() }).links += 1;
                }
            }
            for link in entry_links(text) {
                let words = link_words(&link);
                // `#…` stays on the page, and a template's placeholder is another word in each entry.
                if words.is_empty() || link.starts_with('#') || link.contains("{{") || words.iter().any(|w| known.contains(&rules.normalize(&w.0))) {
                    continue;
                }
                let end = link.split('#').next().unwrap_or("").trim_end_matches('/').len();
                let word = words.iter().find(|w| w.1 == end).unwrap_or(&words[0]).0.to_string();
                dead.entry(word.clone()).or_insert_with(|| DeadLink { word, links: 0, first: first() }).links += 1;
            }
        };
        for p in templates::PARTS {
            search(&links::rewrite(templates::part(shared, p)), &|| format!("templates/{p}.html"));
        }
        for (n, style) in &d.compact_styles {
            for s in style {
                search(&links::rewrite(s), &|| format!("compact style {n}"));
            }
        }
        // The places that redirects lead to, by entry: redirect and anchor.
        let mut places: HashMap<usize, Vec<(usize, &str)>> = HashMap::new();
        found.anchors.iter().filter(|a| opts.anchors && src.key(a.0) != src.key(a.1)).for_each(|&(r, e, via)| places.entry(e).or_default().push((r, &src.anchors[&via])));
        let mut lost: BTreeSet<usize> = places.values().flatten().map(|p| p.0).collect();
        let styles = styles_from_meta(&d.compact_styles);
        let mut meter = Meter::new(job, Phase::Read, Some(out.entries as u64))?;
        src.for_each_text(&mut |i, text| {
            meter.add(1)?;
            if let Some(p) = places.get(&i) {
                let whole = format!("{}{text}{}", shared.entry_header, shared.entry_footer);
                let whole = if styles.is_empty() { whole } else { expand_compact(&whole, &styles) };
                let wanted: Vec<&str> = p.iter().map(|p| p.1).collect();
                for (_, (redirect, _)) in anchors::found_in(&whole, &wanted).into_iter().zip(p).filter(|f| f.0) {
                    lost.remove(redirect);
                }
            }
            search(&text, &|| src.key(i).to_owned());
            Ok(())
        })?;
        meter.finish();
        out.missing_anchors = lost.iter().map(name).collect();
    }
    out.dead_links = dead.into_values().collect();
    out.missing_media = missing.into_values().collect();
    Ok(out)
}
