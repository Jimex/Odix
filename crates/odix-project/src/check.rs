//! Looking for what an author has to repair: `odix-cli project check`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use odix_core::render::{expand_compact, styles_from_meta};
use odix_core::resource::resource_path;
use odix_core::format::JsonMeta;
use odix_core::view::engine::{entry_link, SCHEMA};
use odix_core::view::{json, Fields, Views};
use odix_core::{ContentType, Renderer, Templates};
use odix_tools::convert::{Link, Source};
use odix_tools::job::{Job, Meter, Phase};
use odix_tools::toc::Node;
use odix_tools::{anchors, links, templates};
use jsonschema::Validator;
use rayon::prelude::*;
use unicode_normalization::UnicodeNormalization;

use crate::build::{database, read_views, templates_of};
use crate::bulk::{entry_links, link_words};
use crate::error::{Error, Result};
use crate::manifest::{Dictionary, Manifest, ManifestFile, ResourceKind};
use crate::media;
use crate::source::ProjectSource;
use crate::toc;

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

/// An entry in JSON that a build refuses, or that doesn't fit the project's schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrongEntry {
    pub headword: String,
    pub problem: String,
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
    /// What is wrong with the views, for entries in JSON, and with `views/schema.json`.
    pub view_problems: Vec<String>,
    /// Entries that aren't JSON as the format wants it, or that the views can't show. A build
    /// refuses them.
    pub wrong_entries: Vec<WrongEntry>,
    /// Entries that don't fit `views/schema.json`, with the first thing that doesn't. They can be built.
    pub against_schema: Vec<WrongEntry>,
    /// Pointers of the manifest's `json` that name nothing in any entry, each with its list. Not a problem.
    pub unused_fields: Vec<String>,
    /// By path. Only HTML is searched for links; for JSON it is the HTML that the views make.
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
    /// Nodes of the contents trees whose word nothing has, or whose entry was deleted, by their path. A
    /// build makes them headings.
    pub contents_nowhere: Vec<String>,
    /// Links to contents nodes, `toc://slug`, whose slug no node has, by slug.
    pub contents_links: Vec<DeadLink>,
    /// Contents nodes whose anchor isn't in their entry, like `missing_anchors`.
    pub contents_anchors: Vec<String>,
    /// The keys or hashes were made by other rules than the manifest's. This doesn't change what
    /// is built, and opening the project for writing puts it right, so it isn't a problem.
    pub stale: bool,
}

impl Check {
    pub fn problems(&self) -> usize {
        self.nowhere.len() + self.circles.len() + self.without_key.0 + self.without_key.1 + self.control_characters.len() + self.view_problems.len() + self.wrong_entries.len() + self.against_schema.len() + self.missing_media.len() + self.missing_sources.len() + self.library_problems.len() + self.contents_nowhere.len() + self.contents_links.len()
    }
}

/// What a check looks for besides what it always does.
#[derive(Clone, Copy, Debug, Default)]
pub struct CheckOptions {
    /// Whether the anchors of redirects and contents nodes are in their entries. This takes a second
    /// look at every entry that one with an anchor leads to.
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
    let db = database(folder, m)?;
    let stale = db.is_stale()?;
    let media = MediaNames::read(folder, m)?;
    let templates = templates_of(folder, &db)?;
    run(m, &ProjectSource::new(db, m, false)?, &templates, &read_views(folder)?, media, stale, opts, job)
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
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(m: &Manifest, src: &ProjectSource, shared: &Templates, views: &Views, media: MediaNames, stale: bool, opts: &CheckOptions, job: &dyn Job) -> Result<Check> {
    let (d, rules) = (&m.dictionary, m.dictionary.key_rules());
    let mut out = Check { stale, missing_sources: media.missing_sources, library_problems: media.library_problems, ..Default::default() };
    let names = media.names;
    let links = src.all_links();
    let found = src.resolve(&rules, job)?;
    let mut contents = src.toc.as_ref().map(|t| toc::resolve(t, src, &found, &rules, job)).transpose()?;
    let name = |&i: &usize| {
        let place = src.anchors.get(&i).map_or(String::new(), |a| format!("#{a}"));
        match &links[i] {
            Some(Link::Record(r)) => format!("{} → {}{place}", src.key(i), src.key(*r)),
            Some(Link::Headword(h)) => format!("{} → {h}{place}", src.key(i)),
            None => src.key(i).to_owned(),
        }
    };
    out.nowhere = found.nowhere.iter().map(name).chain(src.to_deleted.iter().cloned()).collect();
    out.contents_nowhere = contents.as_mut().map(|c| std::mem::take(&mut c.report.not_found)).unwrap_or_default();
    out.circles = found.loops.iter().map(name).collect();
    out.entries = src.entry_count();
    out.redirects = links.len() - out.entries + src.to_deleted.len();
    out.without_key = src.without_key(&rules);
    out.control_characters = (0..src.len()).map(|i| src.key(i)).filter(|k| k.contains(char::is_control)).map(str::to_owned).collect();

    let mut missing: BTreeMap<String, MissingMedia> = BTreeMap::new();
    let mut dead: BTreeMap<String, DeadLink> = BTreeMap::new();
    let mut no_slug: BTreeMap<String, DeadLink> = BTreeMap::new();
    let mut slugs = HashSet::new();
    src.toc.iter().for_each(|t| add_slugs(&t.trees, &mut slugs));
    let html = matches!(d.content, ContentType::Html | ContentType::HtmlCompact | ContentType::Json);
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
            for u in links::urls(text).map(str::trim).filter(|u| html && u.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("toc://")) && !u.contains("{{")) {
                let slug = u[6..].trim_end_matches('/');
                if !slugs.contains(slug) {
                    no_slug.entry(slug.to_owned()).or_insert_with(|| DeadLink { word: slug.to_owned(), links: 0, first: first() }).links += 1;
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
        // The places that redirects and contents nodes lead to, by entry, with the anchor. The nodes
        // are numbered after all records.
        let nodes: Vec<(&str, usize, &str)> = contents.iter().filter(|_| opts.anchors).flat_map(|c| c.places()).collect();
        let mut places: HashMap<usize, Vec<(usize, &str)>> = HashMap::new();
        found.anchors.iter().filter(|a| opts.anchors && src.key(a.0) != src.key(a.1)).for_each(|&(r, e, via)| places.entry(e).or_default().push((r, &src.anchors[&via])));
        nodes.iter().enumerate().for_each(|(n, &(_, e, a))| places.entry(e).or_default().push((src.len() + n, a)));
        let mut lost: BTreeSet<usize> = places.values().flatten().map(|p| p.0).collect();
        let styles = styles_from_meta(&d.compact_styles);
        let mut meter = Meter::new(job, Phase::Read, Some(out.entries as u64))?;
        let mut look = |i: usize, text: &str| {
            if let Some(p) = places.get(&i) {
                let whole = format!("{}{text}{}", shared.entry_header, shared.entry_footer);
                let whole = if styles.is_empty() { whole } else { expand_compact(&whole, &styles) };
                let wanted: Vec<&str> = p.iter().map(|p| p.1).collect();
                for (_, (redirect, _)) in anchors::found_in(&whole, &wanted).into_iter().zip(p).filter(|f| f.0) {
                    lost.remove(redirect);
                }
            }
            search(text, &|| src.key(i).to_owned());
        };
        match d.json_meta() {
            None => src.for_each_text(&mut |i, text| {
                meter.add(1)?;
                look(i, &text);
                Ok(())
            })?,
            Some(j) => {
                let mut c = JsonCheck::new(d, j, views)?;
                let mut batch = Vec::with_capacity(BATCH);
                src.for_each_text(&mut |i, text| {
                    meter.add(1)?;
                    batch.push((i, text));
                    if batch.len() == BATCH {
                        c.look(src, std::mem::take(&mut batch), &mut look);
                    }
                    Ok(())
                })?;
                c.look(src, batch, &mut look);
                c.finish(&mut out);
            }
        }
        meter.finish();
        let of_nodes = lost.split_off(&src.len());
        out.missing_anchors = lost.iter().map(name).collect();
        out.contents_anchors = of_nodes.iter().map(|i| nodes[i - src.len()]).map(|(path, e, a)| format!("{path} → {}#{a}", src.key(e))).collect();
    }
    out.contents_links = no_slug.into_values().collect();
    out.dead_links = dead.into_values().collect();
    out.missing_media = missing.into_values().collect();
    Ok(out)
}

fn add_slugs<'a>(nodes: &'a [Node], out: &mut HashSet<&'a str>) {
    for n in nodes {
        out.extend(n.slug.as_deref());
        add_slugs(&n.children, out);
    }
}

/// Entries in JSON looked at together, on all processors.
const BATCH: usize = 2048;

/// What a check does with entries in JSON: everything a build refuses, and the author's schema.
struct JsonCheck {
    fields: Fields,
    /// `None` when the views are wrong; then the entries are only read.
    renderer: Option<Renderer>,
    schema: Option<Validator>,
    view_problems: Vec<String>,
    used: Vec<bool>,
    wrong: Vec<WrongEntry>,
    against_schema: Vec<WrongEntry>,
}

/// What was found out about an entry.
struct Looked {
    html: std::result::Result<String, String>,
    against_schema: Option<String>,
    used: Vec<bool>,
    /// Links to the words it names, where its HTML doesn't have them.
    words: Vec<String>,
}

impl JsonCheck {
    fn new(d: &Dictionary, json: &JsonMeta, views: &Views) -> Result<JsonCheck> {
        let mut view_problems = Vec::new();
        let renderer = match d.renderer(views) {
            Ok(r) => Some(r),
            Err(e) => {
                view_problems.push(e.to_string());
                None
            }
        };
        let schema = match views.0.get(SCHEMA).map(|s| schema(s)) {
            Some(Err(e)) => {
                view_problems.push(format!("{SCHEMA}: {e}"));
                None
            }
            s => s.and_then(|s| s.ok()),
        };
        let fields = json.fields().map_err(anyhow::Error::from)?;
        Ok(JsonCheck { used: vec![false; fields.len()], fields, renderer, schema, view_problems, wrong: Vec::new(), against_schema: Vec::new() })
    }

    fn look(&mut self, src: &ProjectSource, batch: Vec<(usize, String)>, f: &mut dyn FnMut(usize, &str)) {
        let done: Vec<(usize, Looked)> = batch.into_par_iter().map(|(i, text)| (i, self.entry(src.key(i), &text))).collect();
        for (i, l) in done {
            let wrong = |problem| WrongEntry { headword: src.key(i).to_owned(), problem };
            self.against_schema.extend(l.against_schema.map(wrong));
            self.used.iter_mut().zip(l.used).for_each(|(a, b)| *a |= b);
            let mut html = match l.html {
                Ok(h) => h,
                Err(e) => {
                    self.wrong.push(wrong(e));
                    continue;
                }
            };
            // Words that the views make no link of are looked for like the links they stand for.
            l.words.iter().for_each(|w| html.push_str(&format!("<a href=\"{}\"></a>", w.replace('&', "&amp;"))));
            f(i, &html);
        }
    }

    fn entry(&self, headword: &str, text: &str) -> Looked {
        let mut used = vec![false; self.fields.len()];
        let html = match &self.renderer {
            Some(r) => r.checked_html(headword, text, &mut used).map_err(|e| e.to_string()),
            None => json::parse(text).and_then(|e| self.fields.check(&e, &mut used)).map(|_| String::new()).map_err(|e| e.to_string()),
        };
        let mut words = Vec::new();
        let mut against_schema = None;
        if let (Ok(_), Ok(entry)) = (&html, json::parse(text)) {
            self.fields.strings(&entry, &mut |s, u, _| words.extend(u.word.then(|| s.to_owned())));
            against_schema = self.schema.as_ref().and_then(|s| misfit(s, text));
        }
        if !words.is_empty() {
            let linked: HashSet<String> = entry_links(html.as_deref().unwrap_or("")).into_iter().collect();
            words.retain_mut(|w| {
                *w = entry_link(w);
                !linked.contains(&w["entry://".len()..])
            });
        }
        Looked { html, against_schema, used, words }
    }

    fn finish(self, out: &mut Check) {
        out.unused_fields = self.used.iter().enumerate().filter(|u| !u.1).map(|(i, _)| self.fields.name(i)).map(|(list, p)| format!("{list}: {p}")).collect();
        (out.view_problems, out.wrong_entries, out.against_schema) = (self.view_problems, self.wrong, self.against_schema);
    }
}

/// Reads a JSON Schema. It can't refer to other files or addresses: a project from a stranger must
/// not make this computer read or fetch them.
fn schema(text: &str) -> std::result::Result<Validator, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    jsonschema::validator_for(&v).map_err(|e| e.to_string())
}

/// The first thing in an entry that doesn't fit, and where it is.
fn misfit(s: &Validator, text: &str) -> Option<String> {
    // Only to look at it: the numbers of this copy may have lost digits.
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let e = s.iter_errors(&v).next()?;
    let (at, mut what) = (e.instance_path().to_string(), e.to_string());
    if what.chars().count() > 300 {
        what = what.chars().take(300).chain(['…']).collect();
    }
    Some(if at.is_empty() { what } else { format!("{at}: {what}") })
}
