//! Contents trees of a project. They are rows of its database that name entries by their `uid`, so
//! they follow an entry that is renamed; a word that nothing has stays a word.

use std::path::Path;

use odix_core::{NormProfile, Odix};
use odix_tools::convert::{self, resolve_links};
use odix_tools::export::sidecar;
use odix_tools::job::Job;
use odix_tools::toc::{self, clean, renumber, Node, Records, Target, Toc, TocReport};

use crate::build::database;
use crate::db::Database;
use crate::error::{Error, Result};
use crate::import::Kind;
use crate::project::Project;
use crate::source::ProjectSource;

/// The contents trees that `convert` or `build` would give a dictionary made of this source.
pub(crate) fn of_source(file: &Path, kind: Kind) -> Result<Option<Toc>> {
    Ok(match kind {
        Kind::Mdx => toc::find(file),
        Kind::Text => match sidecar(file, "toc.json") {
            p if p.is_file() => Some(Toc { found: Some(p.display().to_string()), ..Toc::read(&p)? }),
            _ => None,
        },
        Kind::Odix => Toc::from_odix(&Odix::open(file).map_err(anyhow::Error::from)?)?,
        Kind::Patch => None,
    })
}

/// Trees from the database for a build: entries get the numbers that `record` gives for their rows. A
/// node whose entry was deleted keeps its title, or else the headword, and leads nowhere.
pub(crate) fn for_build(db: &Database, record: &dyn Fn(i64) -> Option<usize>) -> Result<Option<Toc>> {
    fn change(nodes: &mut [Node], db: &Database, record: &dyn Fn(i64) -> Option<usize>) -> Result<()> {
        for n in nodes {
            if let Some(Target::Record(Some(row))) = n.target {
                let now = record(row as i64);
                if now.is_none() && n.title.is_none() {
                    n.title = Some(clean(&db.place_of(row as i64)?.0));
                }
                n.target = Some(Target::Record(now));
            }
            change(&mut n.children, db, record)?;
        }
        Ok(())
    }
    let mut trees = db.toc()?;
    // An editor may have begun one that has nothing in it yet.
    trees.retain(|t| !t.children.is_empty());
    change(&mut trees, db, record)?;
    Ok((!trees.is_empty()).then(|| Toc { trees, ..Default::default() }))
}

/// Finds the entries of trees among a project's.
pub(crate) fn resolve(t: &Toc, src: &ProjectSource, links: &convert::Resolved, rules: &NormProfile, job: &dyn Job) -> Result<toc::Resolved> {
    use odix_tools::convert::Source;
    let input_index: Vec<usize> = (0..src.len()).map(|i| if i < src.entry_count() { i } else { usize::MAX }).collect();
    let records = Records { key: &|i| src.key(i), count: src.len(), redirects: links, anchors: &src.anchors, norm: rules, input_index: &input_index };
    Ok(toc::resolve(t, &records, job)?)
}

impl Project {
    /// The contents trees as a file would have them, with their entries by headword. `None` when there
    /// are none. A node whose entry was deleted is a heading, a tree without nodes is left out, and
    /// `incomplete` has both.
    pub fn toc(&self) -> Result<Option<Toc>> {
        fn change(nodes: &mut [Node], db: &Database, lost: &mut Vec<String>) -> Result<()> {
            for n in nodes {
                if let Some(Target::Record(Some(row))) = n.target {
                    let (headword, index) = db.place_of(row as i64)?;
                    n.target = match index {
                        Some(i) => Some(Target::Word(headword, (i > 0).then_some(i))),
                        None => {
                            let title = n.title.get_or_insert_with(|| clean(&headword));
                            lost.push(format!("{title}: its entry {headword:?} was deleted"));
                            n.anchor = None;
                            None
                        }
                    };
                }
                change(&mut n.children, db, lost)?;
            }
            Ok(())
        }
        self.db().at_one_moment(|db| {
            let mut t = Toc { trees: db.toc()?, ..Default::default() };
            for empty in t.trees.iter().filter(|t| t.children.is_empty()) {
                t.incomplete.push(format!("{}: a tree without nodes, which was left out", empty.title.as_deref().unwrap_or("(no title)")));
            }
            t.trees.retain(|t| !t.children.is_empty());
            change(&mut t.trees, db, &mut t.incomplete)?;
            Ok((!t.trees.is_empty()).then_some(t))
        })
    }

    /// Puts these contents trees in the place of those the project has, as one step that can be undone;
    /// without trees, it has none afterwards. Words that nothing has stay as they are and are found
    /// later, when something has them. Returns what was noticed, and whether anything changed. When it
    /// is cancelled, nothing has.
    pub fn set_toc(&mut self, toc: &Toc, job: &dyn Job) -> Result<(TocReport, bool)> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        // Nobody else can write, so a second connection sees the same.
        let src = ProjectSource::new(database(self.folder(), self.manifest())?, self.manifest(), false)?;
        let rules = self.manifest().dictionary.key_rules();
        let links = src.resolve(&rules, job)?;
        let mut r = resolve(toc, &src, &links, &rules, job)?;
        let rows = src.rows();
        drop(src);
        renumber(&mut r.located, &|record| rows[record] as usize);
        let label = if toc.trees.is_empty() { "Remove the contents trees" } else { "Import contents trees" };
        let changed = self.db_mut().set_toc(label, &r.located, job)?;
        Ok((r.report, changed))
    }
}

/// Finds the entries of trees among the records of an import, whose rows have these ids, and returns
/// them with the ids of rows.
pub(crate) fn of_import(t: &Toc, src: &dyn convert::Source, p: &convert::Prepared, rows: &[i64], rules: &NormProfile, job: &dyn Job) -> Result<(Vec<Node>, TocReport)> {
    let links = resolve_links(&|i| src.key(i), &p.links, &p.anchors, rules, job)?;
    let input_index: Vec<usize> = p.links.iter().enumerate().map(|(i, l)| if l.is_none() { i } else { usize::MAX }).collect();
    let mut r = toc::resolve(t, &Records { key: &|i| src.key(i), count: src.len(), redirects: &links, anchors: &p.anchors, norm: rules, input_index: &input_index }, job)?;
    renumber(&mut r.located, &|record| rows[record] as usize);
    Ok((r.located, r.report))
}
