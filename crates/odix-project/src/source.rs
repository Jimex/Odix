//! A project's entries and redirects as a source for the pipeline in `odix-tools`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use odix_core::NormProfile;
use odix_tools::anchors::Anchors;
use odix_tools::convert::{resolve_links, Link, Record, Resolved, Source};
use odix_tools::export::SourceMeta;
use odix_tools::job::Job;
use odix_tools::toc::Toc;

use crate::db::Database;
use crate::error::{Error, Result};
use crate::layout::minify;
use crate::manifest::Manifest;
use crate::toc;

/// The entries in list order, then the redirects.
pub(crate) struct ProjectSource {
    /// Frozen, so that every pass reads the same.
    db: Mutex<Database>,
    header: BTreeMap<String, String>,
    file_name: String,
    /// By record.
    keys: Vec<String>,
    /// Entry row id → record, by id.
    records: Vec<(i64, usize)>,
    /// By redirect. They come after the entries.
    links: Vec<Link>,
    /// By record, for the redirects that have one.
    pub anchors: Anchors,
    /// Redirects to entries that were deleted, as `key → entry`. The pipeline can't be told of
    /// them: a headword would lead to other entries.
    pub to_deleted: Vec<String>,
    /// With entries by record.
    pub toc: Option<Toc>,
    /// The texts come without what doesn't show.
    pub minify: bool,
}

impl ProjectSource {
    pub fn new(db: Database, m: &Manifest, minify: bool) -> Result<ProjectSource> {
        let d = &m.dictionary;
        let header = SourceMeta {
            title: d.title.clone(),
            description: d.description.clone(),
            languages: Vec::new(),
            author: None,
            licence: None,
            content: d.content,
            compact_styles: d.compact_styles.clone(),
            json: d.json_meta().cloned(),
            casefold: d.casefold,
            strip_marks: d.strip_marks,
            strip_chars: d.strip_chars.clone(),
            fts: false,
            custom: Default::default(),
        }
        .to_header();
        let (ids, mut keys): (Vec<i64>, Vec<String>) = db.headwords()?.into_iter().unzip();
        let mut records: Vec<(i64, usize)> = ids.into_iter().enumerate().map(|(i, id)| (id, i)).collect();
        records.sort_unstable();
        let (mut links, mut anchors, mut to_deleted) = (Vec::new(), Anchors::new(), Vec::new());
        for (key, target, anchor) in db.redirect_rows()? {
            let link = match target {
                Ok(h) => Link::Headword(h),
                Err(id) => match records.binary_search_by_key(&id, |r| r.0) {
                    Ok(at) => Link::Record(records[at].1),
                    Err(_) => {
                        to_deleted.push(format!("{key} → a deleted entry"));
                        continue;
                    }
                },
            };
            anchors.extend(anchor.map(|a| (keys.len(), a)));
            keys.push(key);
            links.push(link);
        }
        let toc = toc::for_build(&db, &|row| records.binary_search_by_key(&row, |r| r.0).ok().map(|at| records[at].1))?;
        Ok(ProjectSource { toc, db: Mutex::new(db), header, file_name: m.file_name.clone(), keys, records, links, anchors, to_deleted, minify })
    }

    pub fn entry_count(&self) -> usize {
        self.records.len()
    }

    /// The ids of the entries' rows, by record.
    pub fn rows(&self) -> Vec<i64> {
        let mut out = vec![0; self.records.len()];
        self.records.iter().for_each(|&(id, record)| out[record] = id);
        out
    }

    /// Follows the redirects.
    pub fn resolve(&self, rules: &NormProfile, job: &dyn Job) -> Result<Resolved> {
        Ok(resolve_links(&|i| self.key(i), &self.all_links(), &self.anchors, rules, job)?)
    }

    /// By record, as [`odix_tools::convert::resolve_links`] takes them.
    pub fn all_links(&self) -> Vec<Option<Link>> {
        std::iter::repeat_with(|| None).take(self.records.len()).chain(self.links.iter().cloned().map(Some)).collect()
    }

    /// How many entries and redirects no lookup can find, because their key is empty.
    pub fn without_key(&self, rules: &NormProfile) -> (usize, usize) {
        let (e, r) = self.keys.split_at(self.records.len());
        let count = |v: &[String]| v.iter().filter(|k| rules.normalize(k).is_empty()).count();
        (count(e), count(r))
    }

    /// How many entries are drafts, and how many need review.
    pub fn unfinished(&self) -> Result<(usize, usize)> {
        self.db.lock().unwrap_or_else(|e| e.into_inner()).unfinished()
    }

    pub fn for_each_text(&self, f: &mut dyn FnMut(usize, String) -> anyhow::Result<()>) -> anyhow::Result<()> {
        let (mut next, mut seen) = (self.records.iter(), 0);
        self.db.lock().unwrap_or_else(|e| e.into_inner()).for_each_built_text(&mut |id, text| {
            // Both are sorted by id.
            let record = next.by_ref().find(|r| r.0 >= id).filter(|r| r.0 == id).ok_or_else(|| Error::Corrupt(format!("there is a text without an entry ({id})")))?;
            seen += 1;
            f(record.1, if self.minify { minify(&text) } else { text })
        })?;
        if seen != self.records.len() {
            return Err(Error::Corrupt(format!("{} entries have no text", self.records.len() - seen)).into());
        }
        Ok(())
    }
}

impl Source for ProjectSource {
    fn len(&self) -> usize {
        self.keys.len()
    }
    fn key(&self, i: usize) -> &str {
        &self.keys[i]
    }
    fn header(&self) -> &BTreeMap<String, String> {
        &self.header
    }
    fn for_each_record(&self, f: &mut dyn FnMut(usize, Record) -> anyhow::Result<()>) -> anyhow::Result<()> {
        self.for_each_text(&mut |i, t| f(i, Record::Finished(t)))?;
        self.links.iter().enumerate().try_for_each(|(i, l)| {
            let i = self.records.len() + i;
            let r = match (l, self.anchors.get(&i)) {
                (l, Some(a)) => Record::Anchored(l.clone(), a.clone()),
                (Link::Headword(h), None) => Record::Redirect(h.clone()),
                (Link::Record(n), None) => Record::Alias(*n),
            };
            f(i, r)
        })
    }
    fn file_name(&self) -> String {
        self.file_name.clone()
    }
}
