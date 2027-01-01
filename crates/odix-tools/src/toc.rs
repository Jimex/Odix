//! Contents trees as an author writes them: `<name>.toc.json`, which `odix-cli build` reads and
//! `odix-cli export` writes. `docs/toc-input.md` has the format.
//!
//! The file names entries by words. [`resolve`] finds them as a lookup in the finished dictionary
//! would, before there is one, and [`Resolved::check`] compares the two afterwards.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::de::{Deserialize, Deserializer, Error as _, IgnoredAny, MapAccess, Visitor};
use serde::Serialize;

use odix_build::job::{self, Job};
use odix_build::toc::Node as Built;
use odix_core::toc::{is_slug, Node as Stored, MAX_DEPTH};
use odix_core::{NormProfile, Odix};

use crate::anchors::{self, Anchors};
use crate::convert;

/// The contents trees of a dictionary that is going to be built.
#[derive(Clone, Debug, Default)]
pub struct Toc {
    /// Each tree is a node that stands for the tree itself: it has no target.
    pub trees: Vec<Node>,
    /// What was noticed when the file was read.
    pub unknown_fields: Vec<String>,
    pub incomplete: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    /// None: the headword of the entry.
    pub title: Option<String>,
    pub target: Option<Target>,
    pub anchor: Option<String>,
    pub slug: Option<String>,
    pub expanded: bool,
    pub children: Vec<Node>,
}

/// The entry a node opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The first one a lookup of this word finds, or with a number that one of the entries with its
    /// headword. Without an anchor in the node, the word may end in `#anchor`.
    Word(String, Option<u32>),
    /// The entry of this record of the source; None when a merge removed it.
    Record(Option<usize>),
}

/// What became of the trees. Each list names nodes by their titles from the root.
#[derive(Clone, Debug, Default, Serialize)]
pub struct TocReport {
    pub trees: usize,
    /// Without the trees themselves.
    pub nodes: usize,
    /// Nodes whose entry isn't there: headings now.
    pub not_found: Vec<String>,
    /// Nodes with an `index` that no entry has: they open the first one.
    pub wrong_index: Vec<String>,
    /// Nodes whose anchor isn't in their entry. Like those of redirects, a diagnostic of the check
    /// against the source: a script may still make the element.
    pub anchors_missing: Vec<String>,
    /// Nodes that lack what another field needs, and trees without a title or without nodes.
    pub incomplete: Vec<String>,
    pub unknown_fields: Vec<String>,
}

impl TocReport {
    /// Each kind of remark with what there is of it.
    pub fn remarks(&self) -> Vec<(&'static str, &[String])> {
        let all: [(&str, &[String]); 5] = [
            ("lead to nothing and became headings", &self.not_found),
            ("have an index that no entry has, and open the first entry", &self.wrong_index),
            ("have an anchor that isn't an id in the entry, so it opens at its start unless a script makes it", &self.anchors_missing),
            ("are incomplete", &self.incomplete),
            ("have a field that isn't known, which was left out", &self.unknown_fields),
        ];
        all.into_iter().filter(|x| !x.1.is_empty()).collect()
    }
}

// ----- the file -------------------------------------------------------------

/// An object of the file: all of it, a tree or a node. `null` is the same as no field.
#[derive(Default)]
struct Raw {
    title: Option<String>,
    entry: Option<String>,
    index: Option<u32>,
    anchor: Option<String>,
    slug: Option<String>,
    expanded: Option<bool>,
    children: Option<Vec<Raw>>,
    trees: Option<Vec<Raw>>,
    unknown: Vec<String>,
}

impl<'de> Deserialize<'de> for Raw {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Raw, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Raw;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object with a tree or a node")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Raw, A::Error> {
                let mut r = Raw::default();
                let mut seen: HashSet<String> = HashSet::new();
                while let Some(k) = m.next_key::<String>()? {
                    if seen.contains(&k) {
                        return Err(A::Error::custom(format!("the field `{k}` is there twice")));
                    }
                    match k.as_str() {
                        "title" => r.title = m.next_value()?,
                        "entry" => r.entry = m.next_value()?,
                        "index" => r.index = m.next_value()?,
                        "anchor" => r.anchor = m.next_value()?,
                        "slug" => r.slug = m.next_value()?,
                        "expanded" => r.expanded = m.next_value()?,
                        "children" => r.children = m.next_value()?,
                        "trees" => r.trees = m.next_value()?,
                        // The apps' files have it, and no program uses it.
                        "seq" => drop(m.next_value::<IgnoredAny>()?),
                        _ => {
                            m.next_value::<IgnoredAny>()?;
                            r.unknown.push(k.clone());
                        }
                    }
                    seen.insert(k);
                }
                Ok(r)
            }
        }
        d.deserialize_map(V)
    }
}

/// A title as it is stored: on one line, without spaces around it or in a row.
fn clean(s: &str) -> String {
    let space = |c: char| c == ' ' || c.is_control();
    s.split(space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn text(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn join(path: &str, name: &str) -> String {
    match (path, if name.is_empty() { "(no title)" } else { name }) {
        ("", n) => n.to_owned(),
        (p, n) => format!("{p} › {n}"),
    }
}

impl Toc {
    /// Reads a file with one tree, or with a list of them in `trees`.
    pub fn read(path: &Path) -> Result<Toc> {
        Toc::parse(&crate::source_text::read_text(path)?).with_context(|| format!("{} is not a file of contents trees", path.display()))
    }

    pub fn parse(json: &str) -> Result<Toc> {
        let mut all: Raw = serde_json::from_str(json)?;
        let mut out = Toc::default();
        let trees = match all.trees.take() {
            Some(t) if all.children.is_none() => {
                let given = [("title", all.title.is_some()), ("entry", all.entry.is_some()), ("slug", all.slug.is_some())];
                all.unknown.extend(given.iter().filter(|g| g.1).map(|g| g.0.to_owned()));
                out.unknown_fields.extend(all.unknown.iter().map(|u| format!("beside `trees`: {u}")));
                t
            }
            Some(_) => bail!("`trees` and `children` can't be in one object"),
            None => vec![all],
        };
        let several = trees.len() > 1;
        let mut slugs = HashSet::new();
        for raw in trees {
            let t = out.node(raw, "", 0, &mut slugs)?;
            let name = t.title.as_deref().unwrap_or_default();
            if t.children.is_empty() {
                out.incomplete.push(format!("{}: a tree without nodes, which was left out", join("", name)));
                continue;
            }
            if several && name.is_empty() {
                out.incomplete.push(format!("tree {}: no title, though there are others", out.trees.len() + 1));
            }
            out.trees.push(t);
        }
        Ok(out)
    }

    fn node(&mut self, r: Raw, path: &str, depth: u16, slugs: &mut HashSet<String>) -> Result<Node> {
        let title = text(r.title).map(|t| clean(&t)).filter(|t| !t.is_empty());
        let (entry, anchor, slug) = (text(r.entry), text(r.anchor), text(r.slug));
        // A tree needs no name here unless it has one.
        let here = match title.as_deref().or(entry.as_deref()) {
            None if depth == 0 => String::new(),
            name => join(path, name.unwrap_or_default()),
        };
        let at = |what: &str| if here.is_empty() { what.to_owned() } else { format!("{here}: {what}") };
        if depth > MAX_DEPTH {
            bail!("{}", at(&format!("more than {MAX_DEPTH} levels")));
        }
        if let Some(s) = &slug {
            if !is_slug(s) {
                bail!("{}", at(&format!("{s:?} can't be a slug; only ASCII letters, digits, - and _ can be in one")));
            }
            if !slugs.insert(s.clone()) {
                bail!("{}", at(&format!("the slug {s:?} is used twice")));
            }
        }
        let mut unknown = r.unknown;
        if r.trees.is_some() {
            unknown.push("trees".into());
        }
        let mut n = Node { title, slug, ..Default::default() };
        if depth == 0 {
            let given = [("entry", entry.is_some()), ("index", r.index.is_some()), ("anchor", anchor.is_some()), ("expanded", r.expanded.is_some())];
            unknown.extend(given.iter().filter(|g| g.1).map(|g| g.0.to_owned()));
        } else {
            n.expanded = r.expanded.unwrap_or(false);
            match entry {
                Some(e) => (n.target, n.anchor) = (Some(Target::Word(e, r.index)), anchor),
                None => {
                    if r.index.is_some() || anchor.is_some() {
                        self.incomplete.push(at("an index or anchor without an entry"));
                    }
                    if n.title.is_none() {
                        self.incomplete.push(at("neither a title nor an entry"));
                    }
                }
            }
        }
        self.unknown_fields.extend(unknown.iter().map(|u| at(u)));
        for c in r.children.unwrap_or_default() {
            let c = self.node(c, &here, depth + 1, slugs)?;
            n.children.push(c);
        }
        Ok(n)
    }

    /// The trees of a dictionary, with their entries by headword. None when it has none.
    pub fn from_odix(odix: &Odix) -> Result<Option<Toc>> {
        let mut same: HashMap<u32, u32> = HashMap::new();
        Toc::from_file(odix, &mut |id| {
            let headword = odix.headword(id)?;
            // Entries with one headword are next to each other, in the order lookups show them.
            let index = match same.get(&id) {
                Some(&n) => n,
                None => {
                    let mut first = id;
                    while first > 0 && odix.headword(first - 1)? == headword {
                        first -= 1;
                    }
                    same.insert(id, id - first);
                    id - first
                }
            };
            Ok(Target::Word(headword, (index > 0).then_some(index)))
        })
    }

    /// The trees of a dictionary, with entries as records: `record` gives that of an entry id.
    pub fn by_record(odix: &Odix, record: &dyn Fn(u32) -> Option<usize>) -> Result<Option<Toc>> {
        Toc::from_file(odix, &mut |id| Ok(Target::Record(record(id))))
    }

    fn from_file(odix: &Odix, target: &mut dyn FnMut(u32) -> Result<Target>) -> Result<Option<Toc>> {
        fn node(t: &odix_core::Toc, n: Stored, target: &mut dyn FnMut(u32) -> Result<Target>) -> Result<Node> {
            Ok(Node {
                title: (!n.title.is_empty()).then(|| n.title.to_owned()),
                target: n.entry.map(&mut *target).transpose()?,
                anchor: n.anchor.map(str::to_owned),
                slug: n.slug.map(str::to_owned),
                expanded: n.expanded,
                children: t.children(n.number).map(|c| node(t, c?, target)).collect::<Result<_>>()?,
            })
        }
        let Some(t) = odix.toc()? else { return Ok(None) };
        t.check(odix.entry_count())?;
        let trees = t.trees().map(|x| node(&t, t.node(x?.root)?, target)).collect::<Result<_>>()?;
        Ok(Some(Toc { trees, ..Default::default() }))
    }

    /// The file for these trees. Entries must be given as words.
    pub fn to_json(&self) -> Result<String> {
        #[derive(Serialize)]
        struct Out<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            entry: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            index: Option<u32>,
            #[serde(skip_serializing_if = "Option::is_none")]
            anchor: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            slug: Option<&'a str>,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            expanded: bool,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            children: Vec<Out<'a>>,
        }
        fn out(n: &Node) -> Result<Out<'_>> {
            let (entry, index) = match &n.target {
                None => (None, None),
                Some(Target::Word(w, i)) => (Some(w.as_str()), *i),
                Some(Target::Record(_)) => bail!("a contents tree with record numbers can't be written"),
            };
            let children = n.children.iter().map(out).collect::<Result<_>>()?;
            Ok(Out { title: n.title.as_deref(), entry, index, anchor: n.anchor.as_deref(), slug: n.slug.as_deref(), expanded: n.expanded, children })
        }
        #[derive(Serialize)]
        struct All<'a> {
            trees: Vec<Out<'a>>,
        }
        let mut trees = self.trees.iter().map(out).collect::<Result<Vec<_>>>()?;
        let json = if trees.len() == 1 { serde_json::to_string_pretty(&trees.remove(0))? } else { serde_json::to_string_pretty(&All { trees })? };
        Ok(json + "\n")
    }
}

// ----- finding the entries ---------------------------------------------------

/// The records of a source, as [`crate::convert`] has them once its redirects are resolved.
pub struct Records<'a> {
    /// The key of a record.
    pub key: &'a (dyn Fn(usize) -> &'a str + Sync),
    pub count: usize,
    pub redirects: &'a convert::Resolved,
    pub anchors: &'a Anchors,
    pub norm: &'a NormProfile,
    /// The index of a record among the entries that are built; `usize::MAX` for a redirect.
    pub input_index: &'a [usize],
}

/// The entries and redirects of some keys, looked up as in the dictionary made of them.
struct Words<'a> {
    r: &'a Records<'a>,
    /// Normalized key → its records, in order.
    records: HashMap<String, Vec<usize>>,
    /// Headword → its entries, made when it is first needed.
    spelled: OnceCell<HashMap<&'a str, Vec<usize>>>,
}

impl<'a> Words<'a> {
    fn new(r: &'a Records<'a>, wanted: HashSet<String>) -> Words<'a> {
        let found: Vec<(String, usize)> = (0..r.count).into_par_iter().map(|i| (r.norm.normalize((r.key)(i)), i)).filter(|k| wanted.contains(&k.0)).collect();
        let mut records: HashMap<String, Vec<usize>> = HashMap::new();
        found.into_iter().for_each(|(k, i)| records.entry(k).or_default().push(i));
        Words { r, records, spelled: OnceCell::new() }
    }

    fn of(&self, word: &str) -> &[usize] {
        let key = self.r.norm.normalize(word);
        // The builder indexes nothing under an empty key.
        if key.is_empty() { &[] } else { self.records.get(&key).map_or(&[], |v| v) }
    }

    /// The redirects under this word's key that lead to an entry, as the file spells them.
    fn spellings(&self, word: &str, entry: usize) -> Vec<(&'a str, Option<&'a str>)> {
        let mut out: Vec<(&str, Option<&str>)> = Vec::new();
        for &i in self.of(word) {
            let (key, all) = ((self.r.key)(i), &self.r.redirects.targets);
            let leads = all.binary_search_by_key(&i, |t| t.0).is_ok_and(|n| all[n].1.contains(&entry));
            if leads && !key.contains('\0') {
                let via = self.r.redirects.anchor_of(i, entry).filter(|_| key != (self.r.key)(entry));
                out.push((key, via.map(|v| self.r.anchors[&v].as_str())));
            }
        }
        // Of several that are spelled alike, the first anchor counts.
        out.sort_by_key(|s| s.0);
        out.dedup_by(|b, a| a.0 == b.0 && { a.1 = a.1.or(b.1); true });
        out
    }

    /// The entry [`Odix::lookup`] puts first, by its record.
    fn first(&self, word: &str) -> Option<usize> {
        let (q, here) = (word.trim(), self.of(word));
        let mut best: Option<(u8, String, &str, usize)> = None;
        let mut consider = |group: u8, e: usize| {
            let headword = (self.r.key)(e);
            let rank = (group, self.r.norm.normalize(headword), headword, e);
            if best.as_ref().is_none_or(|b| rank < *b) {
                best = Some(rank);
            }
        };
        let group = |s: &str, same: u8| if s == q { same } else if s.to_lowercase() == q.to_lowercase() { 2 } else { 3 };
        let is_entry = |i: usize| self.r.input_index[i] != usize::MAX;
        here.iter().filter(|&&i| is_entry(i)).for_each(|&i| consider(group((self.r.key)(i), 0), i));
        for &i in here.iter().filter(|&&i| !is_entry(i)) {
            let all = &self.r.redirects.targets;
            let Ok(n) = all.binary_search_by_key(&i, |t| t.0) else { continue };
            // An entry that is there by its own headword isn't there by a redirect.
            all[n].1.iter().filter(|e| !here.contains(e)).for_each(|&e| consider(group((self.r.key)(i), 1), e));
        }
        best.map(|b| b.3)
    }

    /// The place [`Odix::anchor`] gives for this word and entry.
    fn anchor(&self, word: &str, entry: usize) -> Option<&'a str> {
        let (q, headword) = (word.trim(), (self.r.key)(entry));
        let all = self.spellings(word, entry);
        if headword == q || all.iter().all(|s| s.1.is_none()) {
            return None;
        }
        if let Some(s) = all.iter().find(|s| s.0 == q) {
            return s.1;
        }
        if self.r.norm.normalize(headword) == self.r.norm.normalize(word) {
            return None;
        }
        all.iter().find(|s| s.0.to_lowercase() == q.to_lowercase()).unwrap_or(&all[0]).1
    }

    /// The entries with the headword of this one.
    fn homographs(&self, entry: usize) -> &[usize] {
        let all = self.spelled.get_or_init(|| {
            let mut m: HashMap<&str, Vec<usize>> = HashMap::new();
            (0..self.r.count).filter(|&i| self.r.input_index[i] != usize::MAX).for_each(|i| m.entry((self.r.key)(i)).or_default().push(i));
            m
        });
        &all[(self.r.key)(entry)]
    }
}

/// The trees for the builder, and what there is to check about them in the finished file.
#[derive(Debug)]
pub struct Resolved {
    pub trees: Vec<Built>,
    pub report: TocReport,
    found: Vec<Found>,
}

/// A node that opens an entry.
#[derive(Debug)]
struct Found {
    /// Its number in the file.
    node: u32,
    path: String,
    /// The index of the entry among those that are built.
    entry: usize,
    word: Option<Word>,
    anchor: Option<String>,
}

/// The word a node was given by, as far as lookups in the finished file must agree.
#[derive(Debug)]
struct Word {
    text: String,
    /// The entry is the first one a lookup finds.
    first: bool,
    /// The anchor is the one the word itself has.
    anchor: bool,
}

/// Finds the entries of all nodes.
pub fn resolve<'a>(toc: &Toc, r: &'a Records<'a>, job: &'a dyn Job) -> Result<Resolved> {
    fn keys(n: &Node, norm: &NormProfile, out: &mut HashSet<String>) {
        if let Some(Target::Word(w, _)) = &n.target {
            out.insert(norm.normalize(w));
            if n.anchor.is_none() {
                out.extend(anchors::ways(w).map(|x| norm.normalize(x.0)));
            }
        }
        n.children.iter().for_each(|c| keys(c, norm, out));
    }
    let mut wanted = HashSet::new();
    toc.trees.iter().for_each(|t| keys(t, r.norm, &mut wanted));
    job::check(job)?;
    let words = Words::new(r, wanted);
    let report = TocReport { trees: toc.trees.len(), incomplete: toc.incomplete.clone(), unknown_fields: toc.unknown_fields.clone(), ..Default::default() };
    let mut w = Walk { words, job, next: 0, report, found: Vec::new() };
    let trees = toc.trees.iter().map(|t| w.node(t, None)).collect::<Result<_>>()?;
    Ok(Resolved { trees, report: w.report, found: w.found })
}

struct Walk<'a> {
    words: Words<'a>,
    job: &'a dyn Job,
    /// The number of the next node: the builder numbers them in the same order.
    next: u32,
    report: TocReport,
    found: Vec<Found>,
}

impl Walk<'_> {
    /// `path` is that of the node above; None for a tree.
    fn node(&mut self, n: &Node, path: Option<&str>) -> Result<Built> {
        job::check(self.job)?;
        let number = self.next;
        self.next += 1;
        let mut out = Built { slug: n.slug.clone(), expanded: n.expanded, ..Default::default() };
        let word = match &n.target {
            Some(Target::Word(w, _)) => w.as_str(),
            _ => "",
        };
        let mut here = match path {
            None => n.title.clone().unwrap_or_default(),
            Some(p) => join(p, n.title.as_deref().unwrap_or(word)),
        };
        let r = self.words.r;
        let mut title = n.title.clone();
        if let Some((record, by, anchor)) = self.target(n, &here) {
            if title.is_none() {
                let t = clean((r.key)(record));
                here = join(path.unwrap_or_default(), &t);
                title = Some(t);
            }
            out.entry = Some(r.input_index[record]);
            out.anchor = anchor;
            self.found.push(Found { node: number, path: here.clone(), entry: r.input_index[record], word: by, anchor: out.anchor.clone() });
        } else if n.target.is_some() {
            self.report.not_found.push(if word.is_empty() { here.clone() } else { format!("{here} → {word:?}") });
        }
        out.title = title.unwrap_or_else(|| clean(word));
        if path.is_some() {
            self.report.nodes += 1;
        }
        out.children = n.children.iter().map(|c| self.node(c, Some(&here))).collect::<Result<_>>()?;
        Ok(out)
    }

    /// The record a node opens, the word that led there, and the place in it.
    fn target(&mut self, n: &Node, path: &str) -> Option<(usize, Option<Word>, Option<String>)> {
        let words = &self.words;
        let (whole, index) = match n.target.as_ref()? {
            Target::Record(i) => return Some(((*i)?, None, n.anchor.clone())),
            Target::Word(w, index) => (w.as_str(), *index),
        };
        // As in a redirect, `#` starts an anchor only where nothing has the whole text as its key.
        let (word, first, split) = match words.first(whole) {
            Some(e) => (whole, e, None),
            None if n.anchor.is_some() => return None,
            None => anchors::ways(whole).find_map(|(w, a)| words.first(w).map(|e| (w, e, Some(a))))?,
        };
        let entry = match index {
            None => first,
            Some(i) => {
                let all = words.homographs(first);
                all.get(i as usize).copied().unwrap_or_else(|| {
                    self.report.wrong_index.push(format!("{path}: {word:?} has {} entries, and no index {i}", all.len()));
                    all[0]
                })
            }
        };
        let given = n.anchor.as_deref().or(split);
        let by = Word { text: word.to_owned(), first: index.is_none(), anchor: given.is_none() };
        Some((entry, Some(by), given.or_else(|| words.anchor(word, entry)).map(str::to_owned)))
    }
}

impl Resolved {
    /// Compares the trees with the finished file, where each word must find the entry of its node,
    /// and looks for the anchors, which it reports. Returns what is wrong.
    pub fn check(&mut self, odix: &Odix, entry_id_of: &[u32], job: &dyn Job) -> Result<Vec<String>> {
        let mut wrong = Vec::new();
        let Some(t) = odix.toc()? else {
            return Ok(if self.report.trees == 0 { wrong } else { vec!["the contents trees are missing".into()] });
        };
        if let Err(e) = t.check(odix.entry_count()) {
            return Ok(vec![e.to_string()]);
        }
        let mut places: Vec<(u32, &str)> = Vec::new();
        let mut with_anchor: Vec<&Found> = Vec::new();
        for f in &self.found {
            job::check(job)?;
            let id = entry_id_of[f.entry];
            let n = t.node(f.node)?;
            if n.entry != Some(id) || n.anchor != f.anchor.as_deref() {
                wrong.push(format!("contents node {:?} leads elsewhere", f.path));
            }
            if let Some(w) = &f.word {
                if w.first && odix.lookup(&w.text)?.first().map(|h| h.entry_id) != Some(id) {
                    wrong.push(format!("contents node {:?}: a lookup of {:?} finds another entry first", f.path, w.text));
                }
                if w.anchor && odix.anchor(&w.text, id)? != f.anchor {
                    wrong.push(format!("contents node {:?}: {:?} leads to another place", f.path, w.text));
                }
            }
            if let Some(a) = &f.anchor {
                places.push((id, a));
                with_anchor.push(f);
            }
        }
        let there = anchors::present(odix, &places, job)?;
        for (n, f) in with_anchor.iter().enumerate().filter(|(n, _)| !there[*n]) {
            job::check(job)?;
            let (id, a) = places[n];
            let headword = odix.headword(id)?;
            let (mut first, mut end) = (id, id + 1);
            while first > 0 && odix.headword(first - 1)? == headword {
                first -= 1;
            }
            while end < odix.entry_count() && odix.headword(end)? == headword {
                end += 1;
            }
            // Perhaps another entry of the headword was meant.
            let others: Vec<(u32, &str)> = (first..end).filter(|&x| x != id).map(|x| (x, a)).collect();
            let hint = anchors::present(odix, &others, job)?.iter().position(|&p| p).map(|p| format!(" (the entry with \"index\": {} has it)", others[p].0 - first));
            self.report.anchors_missing.push(format!("{} → {headword:?} #{a}{}", f.path, hint.unwrap_or_default()));
        }
        Ok(wrong)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(json: &str) -> String {
        format!("{:#}", Toc::parse(json).unwrap_err())
    }

    #[test]
    fn a_file_of_the_apps_is_read() {
        // As the Windows app's converter writes it, with null where it has nothing.
        let t = Toc::parse(r#"{"entry":null,"seq":0,"title":null,"children":[{"entry":"a#b","seq":3,"title":" One\n two ","children":[]},{"entry":"","title":"Two","children":null}]}"#).unwrap();
        let word = |w: &str| Some(Target::Word(w.into(), None));
        let one = Node { title: Some("One two".into()), target: word("a#b"), ..Default::default() };
        let two = Node { title: Some("Two".into()), ..Default::default() };
        assert_eq!(t.trees, [Node { children: vec![one, two], ..Default::default() }]);
        assert!(t.unknown_fields.is_empty() && t.incomplete.is_empty());
    }

    #[test]
    fn what_is_written_is_read_back() {
        let one = r#"{"title":"T","slug":"t","children":[{"title":"G","slug":"g-1","expanded":true,"children":[{"entry":"bank","index":1,"anchor":"x"},{"title":"第一章　总则","entry":"C#"}]}]}"#;
        let t = Toc::parse(one).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&t.to_json().unwrap()).unwrap(), serde_json::from_str::<serde_json::Value>(one).unwrap());
        let two = Toc::parse(&format!(r#"{{"trees":[{one},{{"title":"U","children":[{{"entry":"a"}}]}}]}}"#)).unwrap();
        assert_eq!(Toc::parse(&two.to_json().unwrap()).unwrap().trees, two.trees);
        assert_eq!((two.trees.len(), &two.trees[0]), (2, &t.trees[0]));
    }

    #[test]
    fn mistakes_stop_or_are_reported() {
        assert!(err("{\"children\": [\n  {\"title\": 1}]}").contains("line 2"));
        assert!(err(r#"{"children":{}}"#).contains("expected a sequence"));
        assert!(err(r#"{"children":[{"entry":"a","index":-1}]}"#).contains("line 1"));
        assert!(err(r#"{"children":[],"trees":[]}"#).contains("one object"));
        assert!(err(r#"{"title":"a","title":"b"}"#).contains("twice"));
        assert!(err(r#"{"children":[{"title":"A","slug":"x y"}]}"#).contains("A: \"x y\" can't be a slug"));
        assert!(err(r#"{"children":[{"title":"A","slug":"x"},{"title":"B","slug":"x"}]}"#).contains("B: the slug \"x\" is used twice"));
        let deep = |n: usize| format!("{}{}", r#"{"title":"x","children":["#.repeat(n), "]}".repeat(n));
        assert!(Toc::parse(&deep(33)).is_ok() && err(&deep(34)).contains("32 levels"));
        assert!(err(&deep(500)).contains("recursion"));

        let t = Toc::parse(r#"{"trees":[{"children":[{"title":"A","colour":"red","children":[{"anchor":"x"}]}]},{"title":"Empty"},{"title":"C","entry":"a","children":[{"entry":"c"}]}],"note":1}"#).unwrap();
        assert_eq!(t.trees.len(), 2);
        assert_eq!(t.unknown_fields, ["beside `trees`: note", "A: colour", "C: entry"]);
        let want = ["A › (no title): an index or anchor without an entry", "A › (no title): neither a title nor an entry", "tree 1: no title, though there are others", "Empty: a tree without nodes, which was left out"];
        assert_eq!(t.incomplete, want);
    }
}
