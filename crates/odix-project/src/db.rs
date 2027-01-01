//! The project database, `data/project.db`: entries, redirects and their history.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use odix_core::toc::{is_slug, MAX_DEPTH};
use odix_core::NormProfile;
use odix_tools::job::{check, Job, Meter, NoJob, Phase};
use odix_tools::merge::check_anchor;
use odix_tools::toc::{self, Node};
use rayon::prelude::*;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{At, Error, Result};
use crate::shared::{Changed, Cut as SharedCut};
use crate::text::BodyRules;

const SCHEMA: &str = include_str!("schema.sql");
/// The first words of what format 3 added at the end of the schema.
const MOVES: &str = "-- Markup that was moved";
const APPLICATION_ID: i64 = 0x4F445850;
/// The same for format 5.
const CONTENTS: &str = "-- Contents trees";
const USER_VERSION: u32 = 5;

/// Contents nodes with their uids, by the uid of the one above them.
type Below = HashMap<Option<[u8; 16]>, Vec<([u8; 16], Node)>>;

/// From format 1 to format 2.
const TO_2: &str = "
ALTER TABLE import ADD COLUMN follows INTEGER REFERENCES import (id);
ALTER TABLE import ADD COLUMN set_id  INTEGER REFERENCES change_set (id);
ALTER TABLE import ADD COLUMN header  TEXT;
ALTER TABLE import ADD COLUMN footer  TEXT;";

/// From format 3 to format 4.
const TO_4: &str = "ALTER TABLE redirect ADD COLUMN anchor TEXT;";

/// Added to `seq` while several rows move, so that no two are ever the same (see "Order").
const LIFT: i64 = 1 << 40;
/// Shorter texts are stored as they are.
const COMPRESS_FROM: usize = 256;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EntryStatus {
    #[default]
    None,
    Draft,
    NeedsReview,
    Done,
}

impl EntryStatus {
    fn from_db(n: i64) -> Result<EntryStatus> {
        [EntryStatus::None, EntryStatus::Draft, EntryStatus::NeedsReview, EntryStatus::Done].get(n as usize).copied().ok_or_else(|| Error::Corrupt(format!("unknown entry status {n}")))
    }
}

/// An entry that isn't deleted, without its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub uid: Uuid,
    pub headword: String,
    /// For lists only; stale while [`Database::is_stale`].
    pub norm_key: String,
    pub status: EntryStatus,
    pub body_hash: [u8; 8],
    /// When the entry itself was last changed, in Unix time, ms. Moving it doesn't count.
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Every entry of this headword, also ones added later.
    Headword(String),
    /// This entry alone, also when it is renamed.
    Entry(Uuid),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    pub uid: Uuid,
    pub key: String,
    pub norm_key: String,
    pub target: Target,
    /// The place in the entry: the `id` of an element there.
    pub anchor: Option<String>,
    pub updated_at: i64,
}

/// Where entries came from.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// Its number in the project.
    pub number: i64,
    /// The import whose source this one's is a newer version of.
    pub follows: Option<i64>,
    /// Its step in the history is undone, so its entries aren't there.
    pub undone: bool,
    /// It left out records of its source that aren't remembered.
    pub partial: bool,
    /// It brought changes to this project's own dictionary, not another state of a source.
    pub own: bool,
    /// The package its media are in, by its path in the manifest, as far as that was noted.
    pub package: Option<String>,
    /// `mdx`, `text`, `odix` or `patch`.
    pub kind: String,
    /// The names of the files the records were read from.
    pub files: Vec<String>,
    /// The program that imported them.
    pub tool: String,
    /// Unix time, ms.
    pub at: i64,
}

/// One change to a project. The caller makes the `uid` of what it adds, with [`Uuid::now_v7`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// Goes last among the entries of its headword.
    AddEntry { uid: Uuid, headword: String, text: String, status: EntryStatus },
    SetText { uid: Uuid, text: String },
    /// Goes last among the entries of the new headword.
    Rename { uid: Uuid, headword: String },
    SetStatus { uid: Uuid, status: EntryStatus },
    DeleteEntry { uid: Uuid },
    /// Gives all entries of a headword a new order; each must be named once.
    Reorder { headword: String, order: Vec<Uuid> },
    AddRedirect { uid: Uuid, key: String, target: Target },
    /// Leaves its anchor as it is.
    SetRedirect { uid: Uuid, key: String, target: Target },
    /// Leads a redirect to a place in its entry, the element with this `id`, or to its start.
    SetAnchor { uid: Uuid, anchor: Option<String> },
    DeleteRedirect { uid: Uuid },
    /// Adds a node below `parent`, or a tree when there is none: in front of its sibling `before`, or
    /// as the last.
    AddNode { uid: Uuid, parent: Option<Uuid>, before: Option<Uuid>, node: ContentsNode },
    SetNode { uid: Uuid, node: ContentsNode },
    /// With everything below it. A tree stays one, and a node stays in one.
    MoveNode { uid: Uuid, parent: Option<Uuid>, before: Option<Uuid> },
    /// With everything below it.
    DeleteNode { uid: Uuid },
}

/// What a node of a contents tree says. `docs/toc-input.md` has the meaning of the fields. A tree
/// itself has only a title and a slug.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentsNode {
    /// None: the headword of the entry.
    pub title: Option<String>,
    pub target: Option<NodeTarget>,
    pub anchor: Option<String>,
    pub slug: Option<String>,
    pub expanded: bool,
}

/// What a contents node opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeTarget {
    /// A word that nothing has yet, and which of its entries when not the first.
    Word(String, Option<u32>),
    Entry(Uuid),
}

/// A node or a tree as [`Database::contents`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentsRow {
    pub uid: Uuid,
    /// 0: a tree.
    pub depth: u16,
    pub node: ContentsNode,
    /// The headword of its entry, also of one that was deleted.
    pub headword: Option<String>,
    /// Its entry was deleted.
    pub deleted: bool,
}

/// An open project database.
pub struct Database {
    conn: Connection,
    writable: bool,
    /// The manifest's rules.
    keys: NormProfile,
    body: BodyRules,
}

impl Database {
    /// Makes a new, empty database.
    pub(crate) fn create(path: &Path, project_id: Uuid, keys: NormProfile, body: BodyRules) -> Result<Database> {
        Database::create_filled(path, project_id, keys, body, |_| Ok(()))
    }

    /// Makes a new database holding what `fill` puts into it. When that fails, the file is of no use.
    pub(crate) fn create_filled(path: &Path, project_id: Uuid, keys: NormProfile, body: BodyRules, fill: impl FnOnce(&Bulk) -> Result<()>) -> Result<Database> {
        let mut conn = Connection::open(path)?;
        // Nobody needs an unfinished file, so nothing is written twice; it is flushed at the end.
        conn.pragma_update(None, "journal_mode", "OFF")?;
        conn.pragma_update(None, "synchronous", "OFF")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        tx.execute_batch(SCHEMA)?;
        // Making an index at the end is much faster than keeping it up to date.
        let indexes: Vec<(String, String)> = tx.prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'index' AND sql IS NOT NULL")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        for (name, _) in &indexes {
            tx.execute_batch(&format!("DROP INDEX {name}"))?;
        }
        fill(&Bulk { tx: &tx, keys: &keys, body: &body, now: now_ms() })?;
        for (_, sql) in &indexes {
            tx.execute_batch(sql)?;
        }
        for (k, v) in [("project_id", project_id.to_string()), ("revision", "0".into()), ("modified", String::new()), ("key_rules", json(&keys)), ("body_rules", json(&body))] {
            tx.execute("INSERT INTO info (key, value) VALUES (?1, ?2)", (k, v))?;
        }
        tx.commit()?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        std::fs::File::options().write(true).open(path).and_then(|f| f.sync_all()).at(path)?;
        Ok(Database { conn, writable: true, keys, body })
    }

    /// Opens a database after checking that it belongs to the project. Changes nothing.
    pub(crate) fn open(path: &Path, project_id: Uuid, keys: NormProfile, body: BodyRules, writable: bool) -> Result<Database> {
        // Readers too, or the last one would leave the WAL files behind; SQLite then keeps them from
        // changing anything.
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.pragma_update(None, "query_only", !writable)?;
        let pragma = |name| conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0));
        let not = |why: &str| Error::NotAProject(path.into(), why.into());
        let app = pragma("application_id").map_err(|e| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::NotADatabase) => not("it is not a database"),
            _ => e.into(),
        })?;
        if app != APPLICATION_ID {
            return Err(not("it is another program's database"));
        }
        match pragma("user_version")? {
            v if v > USER_VERSION as i64 => return Err(Error::Newer(path.into(), v as u32, USER_VERSION)),
            // An older one can be read as it is; `migrate` changes it.
            v if v < 1 => return Err(Error::Corrupt(format!("unknown format version {v}"))),
            _ => {}
        }
        conn.pragma_update(None, "foreign_keys", true)?;
        let db = Database { conn, writable, keys, body };
        let id = db.info("project_id")?;
        if id != project_id.to_string() {
            return Err(Error::OtherProject(path.into(), id, project_id));
        }
        Ok(db)
    }

    /// The database's format.
    fn version(&self) -> Result<u32> {
        Ok(self.conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    /// The column with the redirects' anchors, which an older database doesn't have.
    fn anchor_column(&self) -> Result<&'static str> {
        Ok(if self.version()? < 4 { "NULL" } else { "anchor" })
    }

    pub(crate) fn is_older(&self) -> Result<bool> {
        Ok(self.version()? < USER_VERSION)
    }

    /// Changes an older database to the present format. What it holds stays the same, and so does
    /// its revision.
    pub(crate) fn migrate(&mut self) -> Result<()> {
        let tx = write(&mut self.conn, self.writable)?;
        // Again, now that nobody else can write.
        let version = tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?;
        if version < USER_VERSION {
            if version < 2 {
                tx.execute_batch(TO_2)?;
            }
            // What formats 3 and 5 added is at the end of the schema.
            let new = if version < 3 { MOVES } else { CONTENTS };
            tx.execute_batch(&SCHEMA[SCHEMA.find(new).expect("the schema has it")..])?;
            if version < 4 {
                tx.execute_batch(TO_4)?;
            }
            tx.pragma_update(None, "user_version", USER_VERSION)?;
            tx.commit()?;
        }
        Ok(())
    }

    fn info(&self, key: &str) -> Result<String> {
        info(&self.conn, key)
    }

    /// Goes up by one with every change of the database.
    pub fn revision(&self) -> Result<u64> {
        let v = self.info("revision")?;
        v.parse().map_err(|_| Error::Corrupt(format!("revision is {v:?}")))
    }

    /// Time of the last change that reaches the built file, in ISO 8601; empty when there was none.
    pub fn modified(&self) -> Result<String> {
        self.info("modified")
    }

    /// Whether the stored keys or hashes were made by other rules than the manifest's. Opening
    /// for writing puts that right.
    pub fn is_stale(&self) -> Result<bool> {
        Ok(stored::<NormProfile>(&self.conn, "key_rules")?.as_ref() != Some(&self.keys) || stored::<BodyRules>(&self.conn, "body_rules")?.as_ref() != Some(&self.body))
    }

    /// Takes over the manifest's rules, computing keys and hashes again if they were made by others.
    pub(crate) fn set_rules(&mut self, keys: NormProfile, body: BodyRules, job: &dyn Job) -> Result<()> {
        let tx = write(&mut self.conn, self.writable)?;
        let mut changed = false;
        if stored::<NormProfile>(&tx, "key_rules")?.as_ref() != Some(&keys) {
            rekey(&tx, &keys, job)?;
            set_info(&tx, "key_rules", &json(&keys))?;
            changed = true;
        }
        if stored::<BodyRules>(&tx, "body_rules")?.as_ref() != Some(&body) {
            rehash(&tx, &body, job)?;
            set_info(&tx, "body_rules", &json(&body))?;
            changed = true;
        }
        if changed {
            next_revision(&tx)?;
            tx.commit()?;
        }
        (self.keys, self.body) = (keys, body);
        Ok(())
    }

    /// From now on all reads see the database as it is at this moment, whatever others write.
    pub(crate) fn freeze(&self) -> Result<()> {
        self.conn.execute_batch("BEGIN")?;
        // `BEGIN` alone doesn't fix the moment, the first read does.
        self.revision().map(|_| ())
    }

    /// Lets `f` read everything as it is at one moment.
    pub(crate) fn at_one_moment<T>(&self, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        let _tx = self.conn.unchecked_transaction()?;
        f(self)
    }

    /// Templates that a move changed and whose files may not be written yet: until they are, these
    /// count and not the files.
    pub(crate) fn templates_to_write(&self) -> Result<HashMap<String, String>> {
        let v: Option<String> = self.conn.query_row("SELECT value FROM info WHERE key = 'templates'", [], |r| r.get(0)).optional()?;
        Ok(history(v)?.unwrap_or_default())
    }

    /// The files are written.
    pub(crate) fn templates_written(&self) -> Result<()> {
        self.conn.execute("DELETE FROM info WHERE key = 'templates'", [])?;
        Ok(())
    }

    /// Copies the database to a new file, as it is at this moment, also while others write to it.
    pub(crate) fn copy_to(&self, file: &Path) -> Result<()> {
        self.conn.execute("VACUUM INTO ?1", [file.to_str().ok_or_else(|| Error::Invalid(format!("{} is not Unicode", file.display())))?])?;
        std::fs::File::options().write(true).open(file).and_then(|f| f.sync_all()).at(file)
    }

    /// Takes over everything another database of this project holds, its history too. This is one
    /// step: a crash or cancelling leaves all as it was. The revision still goes up.
    pub(crate) fn replace_with(&mut self, other: &Database, job: &dyn Job) -> Result<()> {
        if !self.writable {
            return Err(Error::ReadOnly);
        }
        let revision = self.revision()?.max(other.revision()?) + 1;
        let backup = Backup::new(&other.conn, &mut self.conn)?;
        let mut meter: Option<Meter> = None;
        let mut left = 0;
        loop {
            check(job)?;
            let step = backup.step(1024)?;
            let p = backup.progress();
            match &mut meter {
                Some(m) => m.add((left - p.remaining).max(0) as u64)?,
                None => meter = Some(Meter::new(job, Phase::Write, Some(p.pagecount.max(0) as u64))?),
            }
            left = p.remaining;
            match step {
                StepResult::Done => break,
                StepResult::More => {}
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        drop(backup);
        set_info(&self.conn, "revision", &revision.to_string())?;
        self.migrate()
    }

    /// Fails when SQLite finds damage. This reads the whole file.
    pub fn quick_check(&self) -> Result<()> {
        let r: String = self.conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if r == "ok" { Ok(()) } else { Err(Error::Corrupt(r)) }
    }

    /// META `source` as the import that made the project noted it, or the newest version of its
    /// source; `None` for a project that wasn't imported.
    pub(crate) fn source_note(&self) -> Result<Option<serde_json::Value>> {
        let imports = self.imports()?;
        let Some(id) = self.made_by()?.and_then(|made| newest_of(&imports, made)) else { return Ok(None) };
        let note: Option<String> = self.conn.query_row("SELECT source_note FROM import WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        note.map(|n| serde_json::from_str(&n).map_err(|e| Error::Corrupt(format!("source_note: {e}")))).transpose()
    }

    /// The import that made the project; `None` for one that was made without entries.
    pub(crate) fn made_by(&self) -> Result<Option<i64>> {
        let sql = if self.version()? < 2 { "SELECT min(id) FROM import" } else { "SELECT min(id) FROM import WHERE set_id IS NULL" };
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }

    /// The imports the entries came from, oldest first.
    pub fn imports(&self) -> Result<Vec<Import>> {
        let new = if self.version()? < 2 { "NULL, 0" } else { "follows, set_id IN (SELECT id FROM change_set WHERE undone = 1)" };
        let mut s = self.conn.prepare(&format!("SELECT id, kind, tool, at, ifnull(options ->> 'partial', 0), {new}, ifnull(options ->> 'own', 0), options ->> 'package' FROM import ORDER BY id"))?;
        let rows = s.query_map([], |r| Ok(Import { number: r.get(0)?, kind: r.get(1)?, tool: r.get(2)?, at: r.get(3)?, partial: r.get(4)?, follows: r.get(5)?, undone: r.get::<_, Option<bool>>(6)?.unwrap_or(false), own: r.get(7)?, package: r.get(8)?, files: Vec::new() }))?;
        let mut out = Vec::new();
        for row in rows {
            let mut i = row?;
            i.files = self.conn.prepare("SELECT name FROM import_file WHERE import_id = ?1 ORDER BY ord")?.query_map([i.number], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            out.push(i);
        }
        Ok(out)
    }

    /// What was cut from the entries of an import, as far as that was noted.
    pub(crate) fn import_cut(&self, id: i64) -> Result<Option<Cut>> {
        if self.version()? < 2 {
            return Ok(None);
        }
        let row = self.conn.query_row("SELECT header, footer, options ->> 'head_tags' FROM import WHERE id = ?1", [id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?)))?;
        let (Some(header), Some(footer)) = (row.0, row.1) else { return Ok(None) };
        Ok(Some(Cut { header, footer, head_tags: history(row.2)?.unwrap_or_default() }))
    }

    /// How the texts of an import were laid out: the name of the rules.
    pub(crate) fn import_layout(&self, id: i64) -> Result<Option<String>> {
        Ok(self.conn.query_row(&format!("SELECT options ->> '{}' FROM import WHERE id = ?1", crate::layout::OPTION), [id], |r| r.get(0))?)
    }

    /// Whether the anchors of an import's redirects were left out.
    pub(crate) fn import_ignored_anchors(&self, id: i64) -> Result<bool> {
        let sql = format!("SELECT ifnull(options ->> '{}', 1) = 0 FROM import WHERE id = ?1", crate::import::LINK_ANCHORS);
        Ok(self.conn.query_row(&sql, [id], |r| r.get(0))?)
    }

    /// The compact styles the source of an import had, if its entries came with their markers.
    pub(crate) fn import_styles(&self, id: i64) -> Result<Option<BTreeMap<String, [String; 2]>>> {
        let text: Option<String> = self.conn.query_row("SELECT options ->> 'compact_styles' FROM import WHERE id = ?1", [id], |r| r.get(0))?;
        text.map(|t| serde_json::from_str(&t).map_err(|e| Error::Corrupt(format!("compact_styles of import {id}: {e}")))).transpose()
    }

    /// Notes the styles the project has had until now with the imports made before that was done.
    pub(crate) fn note_styles(&mut self, styles: &BTreeMap<String, [String; 2]>) -> Result<()> {
        let tx = write(&mut self.conn, self.writable)?;
        tx.execute("UPDATE import SET options = json_set(options, '$.compact_styles', json(?1)) WHERE options ->> 'compact_styles' IS NULL", [json(styles)])?;
        Ok(tx.commit()?)
    }

    /// The newest import that isn't undone and read exactly these files.
    pub(crate) fn import_of(&self, files: &[ImportFile]) -> Result<Option<i64>> {
        for i in self.imports()?.iter().rev().filter(|i| !i.undone) {
            let known: Vec<[u8; 32]> = self.conn.prepare("SELECT sha256 FROM import_file WHERE import_id = ?1 ORDER BY ord")?.query_map([i.number], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            if known.iter().eq(files.iter().map(|f| &f.sha256)) {
                return Ok(Some(i.number));
            }
        }
        Ok(None)
    }

    /// The moves of markup that aren't undone, oldest first.
    pub(crate) fn moves(&self) -> Result<Vec<Move>> {
        if self.version()? < 3 {
            return Ok(Vec::new());
        }
        let mut s = self.conn.prepare("SELECT m.id, m.set_id, m.cut, m.body_rules FROM markup_move m JOIN change_set s ON s.id = m.set_id WHERE s.undone = 0 ORDER BY m.set_id")?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
        rows.map(|r| {
            let (id, set, cut, rules) = r?;
            let cut = history::<SharedCut>(Some(cut))?.unwrap_or_default();
            Ok(Move { id, set, cut, same_rules: serde_json::from_str::<BodyRules>(&rules).is_ok_and(|b| b == self.body) })
        }).collect()
    }

    /// How many of the moves were made before an import.
    pub(crate) fn moves_before(&self, import: i64, moves: &[Move]) -> Result<usize> {
        if moves.is_empty() {
            // The database may be of a format that doesn't know them.
            return Ok(0);
        }
        // The import that made the project isn't a step.
        let set: Option<i64> = self.conn.query_row("SELECT set_id FROM import WHERE id = ?1", [import], |r| r.get(0))?;
        Ok(moves.iter().filter(|m| Some(m.set) < set).count())
    }

    /// Every entry, deleted ones too, in the order they were made, with its newest origin among
    /// `imports`; every redirect; and the moves of markup. All of it as it is at one moment.
    pub(crate) fn compared(&self, imports: &[i64], job: &dyn Job) -> Result<(Vec<Compared>, Vec<ComparedRedirect>, Vec<Move>)> {
        let tx = self.conn.unchecked_transaction()?;
        // Hashes made by other rules say nothing about the present ones.
        let mut same_rules = HashSet::new();
        let moves = self.moves()?;
        // How many moves there were before each import: its hashes are of texts after those.
        let mut stages: HashMap<i64, usize> = HashMap::new();
        for &i in imports {
            stages.insert(i, self.moves_before(i, &moves)?);
            if serde_json::from_str::<BodyRules>(&tx.query_row("SELECT body_rules FROM import WHERE id = ?1", [i], |r| r.get::<_, String>(0))?).is_ok_and(|b| b == self.body) {
                same_rules.insert(i);
            }
        }
        let mut out: Vec<Compared> = Vec::new();
        let mut last = i64::MIN;
        // Which imports count is decided here: with a condition on them SQLite may read all origins
        // for each entry.
        let mut s = tx.prepare(
            "SELECT e.id, e.uid, e.headword, e.body_hash, e.deleted_at IS NOT NULL, o.import_id, o.record, o.headword, o.body_hash, e.seq
             FROM entry e LEFT JOIN entry_origin o ON o.entry_id = e.id ORDER BY e.id, o.import_id, o.record",
        )?;
        let mut rows = s.query([])?;
        // In the same order as the entries, so they are read side by side.
        let mut moved = if moves.is_empty() { None } else { Some(tx.prepare("SELECT entry_id, move_id, before, after FROM moved_entry ORDER BY entry_id")?) };
        let mut moved = moved.as_mut().map(|s| s.query([])).transpose()?;
        let mut next: Option<(i64, MovedText)> = None;
        let mut read_moved = || -> Result<Option<(i64, MovedText)>> {
            let Some(r) = moved.as_mut().map(|m| m.next()).transpose()?.flatten() else { return Ok(None) };
            let id: i64 = r.get(1)?;
            let number = moves.iter().position(|m| m.id == id).ok_or_else(|| Error::Corrupt(format!("an entry was changed by move {id}, which is undone or missing")))?;
            Ok(Some((r.get(0)?, MovedText { number, before: r.get(2)?, after: r.get(3)? })))
        };
        if !moves.is_empty() {
            next = read_moved()?;
        }
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let import = r.get::<_, Option<i64>>(5)?.filter(|i| imports.contains(i));
            let origin = match import {
                Some(import) if r.get::<_, i64>(6)? != DETACHED => {
                    let hash: [u8; 8] = r.get(8)?;
                    Some(Origin { import, stage: stages.get(&import).copied().unwrap_or(0), record: r.get(6)?, headword: r.get(7)?, hash: same_rules.contains(&import).then_some(hash) })
                }
                _ => None,
            };
            if id == last {
                if import.is_some() {
                    out.last_mut().expect("it has this row").origin = origin;
                }
                continue;
            }
            check(job)?;
            last = id;
            let mut moved = Vec::new();
            while let Some((_, m)) = next.take_if(|n| n.0 <= id) {
                moved.push(m);
                next = read_moved()?;
            }
            moved.sort_unstable_by_key(|m: &MovedText| m.number);
            let hash = r.get(3)?;
            out.push(Compared { uid: uid_at(r, 1)?, headword: r.get(2)?, hash, in_file: hash, seq: r.get(9)?, deleted: r.get(4)?, origin, moved });
        }
        let mut redirects = Vec::new();
        let mut s = tx.prepare(&format!("SELECT uid, key, target, target_uid, deleted_at IS NOT NULL, {} FROM redirect ORDER BY id", self.anchor_column()?))?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            check(job)?;
            let target = r.get::<_, Option<String>>(2)?.map_or_else(|| uid_at(r, 3).map(Target::Entry), |h| Ok(Target::Headword(h)))?;
            redirects.push(ComparedRedirect { uid: uid_at(r, 0)?, key: r.get(1)?, target, deleted: r.get(4)?, anchor: r.get(5)? });
        }
        Ok((out, redirects, moves))
    }

    pub(crate) fn rules(&self) -> &BodyRules {
        &self.body
    }

    /// Bytes of the database and what is still to be written into it.
    pub(crate) fn size(&self) -> Result<u64> {
        let pragma = |name| self.conn.pragma_query_value(None, name, |r| r.get::<_, i64>(0));
        Ok((pragma("page_count")? * pragma("page_size")?) as u64)
    }

    /// The rows behind [`Database::for_each_entry`]: their ids and headwords.
    pub(crate) fn headwords(&self) -> Result<Vec<(i64, String)>> {
        Ok(self.conn.prepare("SELECT id, headword FROM entry WHERE deleted_at IS NULL ORDER BY norm_key, headword, seq")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Each redirect's key, target and anchor. The target is a headword, or an entry by its row's id.
    #[allow(clippy::type_complexity)]
    pub(crate) fn redirect_rows(&self) -> Result<Vec<(String, std::result::Result<String, i64>, Option<String>)>> {
        let sql = format!("SELECT key, target, entry.id, {} FROM redirect LEFT JOIN entry ON entry.uid = target_uid WHERE redirect.deleted_at IS NULL ORDER BY redirect.id", self.anchor_column()?);
        Ok(self.conn.prepare(&sql)?.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.map_or_else(|| r.get(2).map(Err), |t| Ok(Ok(t)))?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Calls `f` with the built text of every entry, by its row's id, in the order of the file.
    pub(crate) fn for_each_built_text(&self, f: &mut dyn FnMut(i64, String) -> anyhow::Result<()>) -> anyhow::Result<()> {
        const BATCH: usize = 8 << 20;
        let rules = &self.body;
        let mut s = self.conn.prepare("SELECT entry_id, codec, data FROM entry_body ORDER BY entry_id").map_err(Error::from)?;
        let mut rows = s.query([]).map_err(Error::from)?;
        loop {
            let (mut batch, mut bytes) = (Vec::new(), 0);
            while bytes < BATCH {
                let Some(r) = rows.next().map_err(Error::from)? else { break };
                let row = (|| Ok((r.get(0)?, Text { codec: r.get(1)?, data: r.get(2)? })))().map_err(|e: rusqlite::Error| Error::from(e))?;
                bytes += row.1.data.len();
                batch.push(row);
            }
            if batch.is_empty() {
                return Ok(());
            }
            let texts: Vec<(i64, String)> = batch.into_par_iter().map(|(id, t)| Ok((id, built(rules, t)?))).collect::<Result<_>>()?;
            texts.into_iter().try_for_each(|(id, t)| f(id, t))?;
        }
    }

    /// The contents trees. Their entries are given by their rows' ids, those of deleted ones too.
    pub(crate) fn toc(&self) -> Result<Vec<Node>> {
        if self.version()? < 5 {
            return Ok(Vec::new());
        }
        let mut s = self.conn.prepare("SELECT n.uid, n.parent, n.title, n.target, n.target_index, e.id, n.anchor, n.slug, n.expanded FROM toc_node n LEFT JOIN entry e ON e.uid = n.target_uid ORDER BY n.parent, n.ord, n.id")?;
        let mut rows = s.query([])?;
        let (mut below, mut left) = (Below::new(), 0);
        while let Some(r) = rows.next()? {
            let word = r.get::<_, Option<String>>(3)?.map(|w| Ok::<_, rusqlite::Error>(toc::Target::Word(w, r.get(4)?))).transpose()?;
            let target = word.or(r.get::<_, Option<i64>>(5)?.map(|id| toc::Target::Record(Some(id as usize))));
            let n = Node { title: r.get(2)?, target, anchor: r.get(6)?, slug: r.get(7)?, expanded: r.get(8)?, children: Vec::new() };
            below.entry(r.get(1)?).or_default().push((r.get(0)?, n));
            left += 1;
        }
        fn nodes(of: Option<[u8; 16]>, depth: u16, below: &mut Below, left: &mut usize) -> Result<Vec<Node>> {
            let all = below.remove(&of).unwrap_or_default();
            if depth > MAX_DEPTH && !all.is_empty() {
                return Err(Error::Corrupt(format!("a contents tree has more than {MAX_DEPTH} levels")));
            }
            *left -= all.len();
            all.into_iter().map(|(uid, n)| Ok(Node { children: nodes(Some(uid), depth + 1, below, left)?, ..n })).collect()
        }
        let trees = nodes(None, 0, &mut below, &mut left)?;
        // Nodes that are below each other belong to no tree.
        if left > 0 { Err(Error::Corrupt(format!("{left} contents nodes are in no tree"))) } else { Ok(trees) }
    }

    /// Every contents tree with its nodes, each after the one above it.
    pub fn contents(&self) -> Result<Vec<ContentsRow>> {
        if self.version()? < 5 {
            return Ok(Vec::new());
        }
        let mut s = self.conn.prepare("SELECT n.uid, n.parent, n.title, n.target, n.target_index, n.target_uid, n.anchor, n.slug, n.expanded, e.headword, e.deleted_at IS NOT NULL FROM toc_node n LEFT JOIN entry e ON e.uid = n.target_uid ORDER BY n.parent, n.ord, n.id")?;
        let mut rows = s.query([])?;
        let (mut below, mut left): (HashMap<Option<[u8; 16]>, Vec<ContentsRow>>, usize) = (HashMap::new(), 0);
        while let Some(r) = rows.next()? {
            let word = r.get::<_, Option<String>>(3)?.map(|w| Ok::<_, rusqlite::Error>(NodeTarget::Word(w, r.get(4)?))).transpose()?;
            let target = word.or(r.get::<_, Option<[u8; 16]>>(5)?.map(|u| NodeTarget::Entry(Uuid::from_bytes(u))));
            let node = ContentsNode { title: r.get(2)?, target, anchor: r.get(6)?, slug: r.get(7)?, expanded: r.get(8)? };
            below.entry(r.get(1)?).or_default().push(ContentsRow { uid: uid_at(r, 0)?, depth: 0, node, headword: r.get(9)?, deleted: r.get(10)? });
            left += 1;
        }
        let mut out = Vec::with_capacity(left);
        // The rows that are still to come at each level, the next one last.
        let mut open = vec![below.remove(&None).unwrap_or_default()];
        open[0].reverse();
        while let Some(level) = open.last_mut() {
            let Some(mut row) = level.pop() else {
                open.pop();
                continue;
            };
            row.depth = open.len() as u16 - 1;
            if row.depth > MAX_DEPTH {
                return Err(Error::Corrupt(format!("a contents tree has more than {MAX_DEPTH} levels")));
            }
            if let Some(mut b) = below.remove(&Some(*row.uid.as_bytes())) {
                b.reverse();
                open.push(b);
            }
            out.push(row);
        }
        if out.len() < left { Err(Error::Corrupt(format!("{} contents nodes are in no tree", left - out.len()))) } else { Ok(out) }
    }

    pub fn contents_node(&self, uid: Uuid) -> Result<Option<ContentsNode>> {
        if self.version()? < 5 {
            return Ok(None);
        }
        Ok(TocRow::load(&self.conn, uid)?.map(TocRow::node))
    }

    /// The node of this slug, and what it says.
    pub fn node_of_slug(&self, slug: &str) -> Result<Option<(Uuid, ContentsNode)>> {
        if self.version()? < 5 {
            return Ok(None);
        }
        let uid = self.conn.prepare_cached("SELECT uid FROM toc_node WHERE slug = ?1")?.query_row([slug], |r| uid_at(r, 0)).optional()?;
        Ok(match uid {
            Some(u) => self.contents_node(u)?.map(|n| (u, n)),
            None => None,
        })
    }

    /// How many contents trees there are, and how many nodes in them.
    pub fn toc_counts(&self) -> Result<(usize, usize)> {
        if self.version()? < 5 {
            return Ok((0, 0));
        }
        Ok(self.conn.query_row("SELECT count(*) FILTER (WHERE parent IS NULL), count(parent) FROM toc_node", [], |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)))?)
    }

    /// Puts these contents trees in the place of those there are, as one step. Their entries are given
    /// by their rows' ids. Returns whether that changed anything.
    pub(crate) fn set_toc(&mut self, label: &str, trees: &[Node], job: &dyn Job) -> Result<bool> {
        if self.toc()? == trees {
            return Ok(false);
        }
        Ok(self.bulk(label, |c| {
            let new = TocRow::all(c.tx, trees)?;
            let old: Vec<Uuid> = c.tx.prepare("SELECT uid FROM toc_node ORDER BY id")?.query_map([], |r| uid_at(r, 0))?.collect::<rusqlite::Result<_>>()?;
            let mut m = Meter::new(job, Phase::Write, Some((old.len() + new.len()) as u64))?;
            for uid in old {
                m.add(1)?;
                let row = TocRow::load(c.tx, uid)?;
                c.remember(Kind::Contents, uid, row.as_ref().map(json))?;
            }
            c.tx.execute("DELETE FROM toc_node", [])?;
            for (uid, row) in new {
                m.add(1)?;
                c.remember(Kind::Contents, uid, None)?;
                row.store(c.tx, uid)?;
            }
            m.finish();
            c.built = true;
            Ok(())
        })?.1)
    }

    /// The headword of an entry, by its row's id, and which of the entries with this headword it is.
    /// `None` for the number of one that is deleted.
    pub(crate) fn place_of(&self, id: i64) -> Result<(String, Option<u32>)> {
        let mut s = self.conn.prepare_cached("SELECT headword, CASE WHEN deleted_at IS NULL THEN (SELECT count(*) FROM entry b WHERE b.headword = a.headword AND b.seq < a.seq AND b.deleted_at IS NULL) END FROM entry a WHERE id = ?1")?;
        Ok(s.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?)
    }

    /// How many entries are drafts, and how many need review.
    pub(crate) fn unfinished(&self) -> Result<(usize, usize)> {
        let count = |s: EntryStatus| self.conn.query_row("SELECT count(*) FROM entry WHERE deleted_at IS NULL AND status = ?1", [s as i64], |r| r.get::<_, i64>(0));
        Ok((count(EntryStatus::Draft)? as usize, count(EntryStatus::NeedsReview)? as usize))
    }

    /// How many entries and redirects there are, without deleted ones.
    pub fn counts(&self) -> Result<(u64, u64)> {
        let count = |t| self.conn.query_row(&format!("SELECT count(*) FROM {t} WHERE deleted_at IS NULL"), [], |r| r.get::<_, i64>(0));
        Ok((count("entry")? as u64, count("redirect")? as u64))
    }

    pub fn entry(&self, uid: Uuid) -> Result<Option<Entry>> {
        self.conn.prepare_cached(&format!("{ENTRY} AND uid = ?1"))?.query_row([uid.as_bytes()], read_entry).optional()?.transpose()
    }

    /// The entries of a headword, spelled exactly like this, in the author's order.
    pub fn entries_of(&self, headword: &str) -> Result<Vec<Entry>> {
        self.conn.prepare_cached(&format!("{ENTRY} AND headword = ?1 ORDER BY seq"))?.query_map([headword], read_entry)?.map(|e| e?).collect()
    }

    /// Calls `f` for every entry, in list order: by key, headword and the author's order.
    pub fn for_each_entry(&self, f: &mut dyn FnMut(Entry) -> Result<()>) -> Result<()> {
        let mut s = self.conn.prepare(&format!("{ENTRY} ORDER BY norm_key, headword, seq"))?;
        for e in s.query_map([], read_entry)? {
            f(e??)?;
        }
        Ok(())
    }

    /// An entry's text as the author typed it.
    pub fn text(&self, uid: Uuid) -> Result<Option<String>> {
        let t: Option<Text> = self.conn.prepare_cached("SELECT codec, data FROM entry_body JOIN entry ON entry.id = entry_id WHERE uid = ?1 AND deleted_at IS NULL")?.query_row([uid.as_bytes()], read_text).optional()?;
        t.map(|t| t.decode()).transpose()
    }

    pub fn redirect(&self, uid: Uuid) -> Result<Option<Redirect>> {
        self.conn.prepare_cached(&format!("{} AND uid = ?1", redirect_sql(self.anchor_column()?)))?.query_row([uid.as_bytes()], read_redirect).optional()?.transpose()
    }

    /// Calls `f` for every redirect, in the order they were made.
    pub fn for_each_redirect(&self, f: &mut dyn FnMut(Redirect) -> Result<()>) -> Result<()> {
        let mut s = self.conn.prepare(&format!("{} ORDER BY id", redirect_sql(self.anchor_column()?)))?;
        for r in s.query_map([], read_redirect)? {
            f(r??)?;
        }
        Ok(())
    }

    /// Makes all the changes or, if one fails, none. Together they are undone as one step, shown
    /// under `label`. Returns whether anything changed.
    pub fn apply(&mut self, label: &str, edits: &[Edit]) -> Result<bool> {
        Ok(self.step(label, |c| edits.iter().try_for_each(|e| c.edit(e)))?.1)
    }

    /// [`Database::apply`] for many edits, reporting to `job`. When it is cancelled, nothing has changed.
    pub fn apply_with(&mut self, label: &str, edits: &[Edit], job: &dyn Job) -> Result<bool> {
        self.with_large_cache(|db| {
            let r = db.step(label, |c| {
                let mut m = Meter::new(job, Phase::Write, Some(edits.len() as u64))?;
                for e in edits {
                    m.add(1)?;
                    c.edit(e)?;
                }
                m.finish();
                Ok(())
            })?;
            Ok(r.1)
        })
    }

    /// Makes what `f` does one step, or nothing at all when it fails. Says whether anything changed.
    fn step<T>(&mut self, label: &str, f: impl FnOnce(&mut Changes) -> Result<T>) -> Result<(T, bool)> {
        let tx = write(&mut self.conn, self.writable)?;
        let mut c = Changes::begin(&tx, label, &self.keys, &self.body)?;
        let r = f(&mut c)?;
        // Without a change this also takes back what beginning did.
        if c.seen.is_empty() {
            return Ok((r, false));
        }
        let built = c.built;
        finish(tx, built)?;
        Ok((r, true))
    }

    /// [`Database::step`] for changes to many entries.
    pub(crate) fn bulk<T>(&mut self, label: &str, f: impl FnOnce(&mut Changes) -> Result<T>) -> Result<(T, bool)> {
        self.with_large_cache(|db| db.step(label, f))
    }

    pub(crate) fn key_rules(&self) -> &NormProfile {
        &self.keys
    }

    /// The entries that have this key, and whether a redirect has it.
    pub(crate) fn holders(&self, key: &str) -> Result<(Vec<Uuid>, bool)> {
        holders(&self.conn, key)
    }

    pub(crate) fn all_keys(&self) -> Result<HashSet<String>> {
        all_keys(&self.conn)
    }

    /// Calls `f` with the typed text of every entry that `of` names, a part of them at a time, on
    /// several threads.
    pub(crate) fn scan_texts<T: Send>(&self, of: &(dyn Fn(Uuid) -> bool + Sync), f: &(dyn Fn(&TextRow, &str) -> Option<T> + Sync), job: &dyn Job) -> Result<Vec<T>> {
        let mut m = Meter::new(job, Phase::Read, Some(self.counts()?.0))?;
        let mut out = Vec::new();
        text_parts(&self.conn, &mut |part| {
            m.add(part.len() as u64)?;
            let found: Vec<Option<T>> = part.into_par_iter().filter(|r| of(r.uid)).map(|r| Ok(f(&r, &r.text.decode()?))).collect::<Result<_>>()?;
            out.extend(found.into_iter().flatten());
            Ok(())
        })?;
        m.finish();
        Ok(out)
    }

    /// About `n` typed texts from all over the project, each as `f` gives it.
    pub(crate) fn sample_texts(&self, n: u64, f: &(dyn Fn(&str) -> String + Sync), job: &dyn Job) -> Result<Vec<String>> {
        let ids: Vec<i64> = self.conn.prepare("SELECT id FROM entry WHERE deleted_at IS NULL ORDER BY id")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let step = (ids.len() as u64).div_ceil(n).max(1) as usize;
        let mut out = Vec::new();
        for part in ids.into_iter().step_by(step).collect::<Vec<_>>().chunks(100) {
            check(job)?;
            let texts = part.iter().map(|&id| Text::load(&self.conn, id)?.ok_or_else(|| Error::Corrupt(format!("row {id} has no text")))).collect::<Result<Vec<_>>>()?;
            out.extend(texts.into_par_iter().map(|t| Ok(f(&t.decode()?))).collect::<Result<Vec<_>>>()?);
        }
        Ok(out)
    }

    /// Takes markup out of the entries that have it, as one step, and notes the templates that get
    /// it: their files are written after this. Returns how many entries were changed.
    pub(crate) fn move_markup(&mut self, label: &str, cut: &SharedCut, templates: &Changed, job: &dyn Job) -> Result<usize> {
        Ok(self.bulk(label, |c| {
            c.tx.execute("INSERT INTO markup_move (set_id, cut, templates, body_rules) VALUES (?1, ?2, ?3, ?4)", params![c.set, json(cut), json(templates), json(c.body)])?;
            let id = c.tx.last_insert_rowid();
            let entries = c.change_all(&|t| cut.apply(t).map(|t| (t, 1)), &mut |tx, entry, before, after| put_moved(tx, id, entry, before, after), job)?.0;
            note_templates(c.tx, templates, true)?;
            Ok(entries)
        })?.0)
    }

    /// The templates the next undo or redo changes too, with their texts before and after it.
    pub(crate) fn step_templates(&self, redo: bool) -> Result<Changed> {
        let Some((set, _)) = next_set(&self.conn, redo)? else { return Ok(Changed::new()) };
        let mut t = move_of(&self.conn, set)?.map(|m| m.1).unwrap_or_default();
        if !redo {
            t.values_mut().for_each(|v| v.reverse());
        }
        Ok(t)
    }

    /// Makes an import and all changes `f` makes with it, as one step like [`Database::apply`], or
    /// nothing at all.
    pub(crate) fn import(&mut self, label: &str, about: &ImportInfo, f: impl FnOnce(&mut Importing) -> Result<()>) -> Result<i64> {
        self.with_large_cache(|db| {
            let tx = write(&mut db.conn, db.writable)?;
            let changes = Changes::begin(&tx, label, &db.keys, &db.body)?;
            let import = about.insert(&tx, Some(changes.set), &db.body, changes.now)?;
            let mut i = Importing { changes, import };
            f(&mut i)?;
            let built = i.changes.built;
            finish(tx, built)?;
            Ok(import)
        })
    }

    /// SQLite's usual 2 MB make a large step read and write the same pages again and again.
    fn with_large_cache<T>(&mut self, f: impl FnOnce(&mut Database) -> Result<T>) -> Result<T> {
        self.conn.pragma_update(None, "cache_size", -(64 << 10))?;
        let r = f(self);
        self.conn.pragma_update(None, "cache_size", -2000)?;
        r
    }

    /// The label of the step [`Database::undo`] would undo.
    pub fn undo_label(&self) -> Result<Option<String>> {
        Ok(next_set(&self.conn, false)?.map(|s| s.1))
    }

    /// The label of the step [`Database::redo`] would make again.
    pub fn redo_label(&self) -> Result<Option<String>> {
        Ok(next_set(&self.conn, true)?.map(|s| s.1))
    }

    /// The entries that [`Database::undo`], or with `redo` [`Database::redo`], would change, so that
    /// a list of entries can follow it. Some may not exist before or after.
    pub fn step_entries(&self, redo: bool) -> Result<Vec<Uuid>> {
        let Some((set, _)) = next_set(&self.conn, redo)? else { return Ok(Vec::new()) };
        let mut s = self.conn.prepare_cached("SELECT uid FROM change_item WHERE set_id = ?1 AND kind = 0 ORDER BY ord")?;
        let uids = s.query_map([set], |r| r.get::<_, [u8; 16]>(0))?.map(|u| Ok(Uuid::from_bytes(u?))).collect();
        uids
    }

    /// The same for nodes of the contents trees.
    pub fn step_contents(&self, redo: bool) -> Result<Vec<Uuid>> {
        let Some((set, _)) = next_set(&self.conn, redo)? else { return Ok(Vec::new()) };
        let mut s = self.conn.prepare_cached("SELECT uid FROM change_item WHERE set_id = ?1 AND kind = 2 ORDER BY ord")?;
        let uids = s.query_map([set], |r| uid_at(r, 0))?.collect::<rusqlite::Result<_>>()?;
        Ok(uids)
    }

    /// Undoes the newest step that isn't undone; false when there is none. One that moved markup
    /// into the templates is only undone by [`crate::Project::undo`], which knows their files.
    pub fn undo(&mut self) -> Result<bool> {
        self.undo_with(&NoJob)
    }

    /// [`Database::undo`], reporting to `job`. When it is cancelled, nothing has changed.
    pub fn undo_with(&mut self, job: &dyn Job) -> Result<bool> {
        self.swap(false, false, job)
    }

    /// Makes the step undone last again; false when there is none.
    pub fn redo(&mut self) -> Result<bool> {
        self.redo_with(&NoJob)
    }

    /// [`Database::redo`], reporting to `job`. When it is cancelled, nothing has changed.
    pub fn redo_with(&mut self, job: &dyn Job) -> Result<bool> {
        self.swap(true, false, job)
    }

    /// Undoes a step, or makes it again. With `moves` also one that has templates; what they are
    /// then is noted, as [`Database::move_markup`] does.
    pub(crate) fn swap(&mut self, undone: bool, moves: bool, job: &dyn Job) -> Result<bool> {
        self.with_large_cache(|db| {
            let tx = write(&mut db.conn, db.writable)?;
            let Some((set, _)) = next_set(&tx, undone)? else { return Ok(false) };
            let moved = move_of(&tx, set)?;
            if moved.is_some() && !moves {
                return Err(Error::Invalid("this step changed templates too, so the project has to undo it".into()));
            }
            // An entry may be gone and come back before the step is made again, with another hash if
            // the rules change; so its hashes are noted anew then.
            if let Some((id, templates)) = &moved {
                if undone {
                    tx.execute("UPDATE markup_move SET body_rules = ?2 WHERE id = ?1", params![id, json(&db.body)])?;
                } else {
                    tx.execute("DELETE FROM moved_entry WHERE move_id = ?1", [id])?;
                }
                note_templates(&tx, templates, undone)?;
            }
            let built = swap_set(&tx, set, moved.filter(|_| undone).map(|m| m.0), &db.keys, &db.body, job)?;
            tx.execute("UPDATE change_set SET undone = ?2 WHERE id = ?1", params![set, !undone])?;
            finish(tx, built)?;
            Ok(true)
        })
    }
}

/// Fills a new database, without history.
pub(crate) struct Bulk<'a> {
    tx: &'a Transaction<'a>,
    keys: &'a NormProfile,
    body: &'a BodyRules,
    now: i64,
}

/// An entry of an import.
pub(crate) struct NewEntry<'a> {
    pub headword: &'a str,
    pub seq: i64,
    /// Its number in the import.
    pub record: usize,
    pub text: String,
}

/// A file an import read its records from.
#[derive(PartialEq, Eq)]
pub(crate) struct ImportFile {
    pub name: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

/// What was cut from the entries of an import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cut {
    pub header: String,
    pub footer: String,
    /// The leading style and script tags, by the names `odix_tools::convert::head_tags` gives them.
    pub head_tags: Vec<String>,
}

/// What is noted about an import.
pub(crate) struct ImportInfo<'a> {
    pub kind: &'a str,
    pub options: serde_json::Map<String, serde_json::Value>,
    pub source_note: &'a serde_json::Value,
    pub files: &'a [ImportFile],
    pub follows: Option<i64>,
    pub cut: &'a Cut,
}

impl ImportInfo<'_> {
    fn insert(&self, tx: &Transaction, set: Option<i64>, body: &BodyRules, now: i64) -> Result<i64> {
        let tool = concat!("odix ", env!("CARGO_PKG_VERSION"));
        let mut options = self.options.clone();
        options.insert("head_tags".into(), self.cut.head_tags.clone().into());
        tx.execute(
            "INSERT INTO import (kind, options, source_note, body_rules, tool, at, follows, set_id, header, footer) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![self.kind, json(&options), self.source_note.to_string(), json(body), tool, now, self.follows, set, self.cut.header, self.cut.footer],
        )?;
        let id = tx.last_insert_rowid();
        for (i, f) in self.files.iter().enumerate() {
            tx.execute("INSERT INTO import_file (import_id, ord, name, size, sha256) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, i as i64, f.name, f.size as i64, f.sha256])?;
        }
        Ok(id)
    }
}

/// The `record` of an origin that says: from this import on, the entry is the author's own. The
/// source's text was added beside it.
const DETACHED: i64 = -1;

/// An entry as a comparison sees it.
pub(crate) struct Compared {
    pub uid: Uuid,
    pub headword: String,
    pub hash: [u8; 8],
    /// The hash of its text in the file it is compared with: the same, unless that was minified.
    pub in_file: [u8; 8],
    /// Its place among the entries of its headword.
    pub seq: i64,
    pub deleted: bool,
    pub origin: Option<Origin>,
    /// What moves of markup did to its text, oldest first.
    pub moved: Vec<MovedText>,
}

impl Compared {
    /// Whether its text is still what was imported, apart from markup that was moved since. `None`:
    /// that can't be told, because there are hashes made by other rules.
    pub fn is_untouched(&self, moves: &[Move]) -> Option<bool> {
        let o = self.origin.as_ref()?;
        let mut hash = o.hash?;
        if !moves[o.stage..].iter().all(|m| m.same_rules) {
            return None;
        }
        for m in self.moved.iter().filter(|m| m.number >= o.stage) {
            if m.before != hash {
                // Changed before that move.
                return Some(false);
            }
            hash = m.after;
        }
        Some(hash == self.hash)
    }

    /// When its text had this hash before a move, and only moves have changed it since: the number of
    /// that move.
    pub fn was(&self, hash: [u8; 8], moves: &[Move]) -> Option<usize> {
        let mut now = self.hash;
        for m in self.moved.iter().rev() {
            if m.after != now || !moves[m.number..].iter().all(|m| m.same_rules) {
                return None;
            }
            now = m.before;
            if now == hash {
                return Some(m.number);
            }
        }
        None
    }

    /// Between which moves its text had this hash, whatever has happened since: after how many of them
    /// at least and at most. A move that found nothing in the entry didn't change its hash.
    pub fn stages_of(&self, hash: [u8; 8], moves: &[Move]) -> Option<(usize, usize)> {
        let after = |n: usize| n.checked_sub(1).map_or(0, |n| self.moved[n].number + 1);
        if hash == self.hash {
            return Some((after(self.moved.len()), moves.len()));
        }
        let n = self.moved.iter().rposition(|m| m.before == hash && moves[m.number].same_rules)?;
        Some((after(n), self.moved[n].number))
    }
}

/// A move of markup into the templates.
pub(crate) struct Move {
    id: i64,
    /// Its undo step. Later steps have higher numbers.
    pub set: i64,
    pub cut: SharedCut,
    /// Its hashes were made by the present rules.
    same_rules: bool,
}

/// The hashes of a text before and after a move.
pub(crate) struct MovedText {
    /// The number of the move, counted from 0 among those that aren't undone.
    number: usize,
    before: [u8; 8],
    after: [u8; 8],
}

/// What an entry was when it was last imported.
pub(crate) struct Origin {
    pub import: i64,
    /// How many moves of markup there were before that import.
    pub stage: usize,
    pub record: i64,
    pub headword: String,
    /// `None` when it was made by other rules than the present ones.
    pub hash: Option<[u8; 8]>,
}

pub(crate) struct ComparedRedirect {
    pub uid: Uuid,
    pub key: String,
    pub target: Target,
    pub anchor: Option<String>,
    pub deleted: bool,
}

/// The newest version of import `n`'s source that isn't undone; `None` when `n` itself is undone or
/// isn't there.
pub(crate) fn newest_of(imports: &[Import], n: i64) -> Option<i64> {
    let live = |i: &&Import| !i.undone;
    let mut at = imports.iter().filter(live).find(|i| i.number == n)?.number;
    // Later imports have higher numbers.
    while let Some(next) = imports.iter().filter(live).filter(|i| i.number > at).find(|i| i.follows == Some(at)) {
        at = next.number;
    }
    Some(at)
}

/// Import `n` and those before it that it is a newer version of.
pub(crate) fn line_of(imports: &[Import], n: i64) -> Vec<i64> {
    let mut out = vec![n];
    while let Some(before) = imports.iter().find(|i| i.number == out[out.len() - 1]).and_then(|i| i.follows).filter(|f| *f < out[out.len() - 1]) {
        out.push(before);
    }
    out
}

/// A text made ready for storing, which is most of the work.
pub(crate) struct Ready {
    text: Text,
    pub hash: [u8; 8],
}

impl Ready {
    pub fn new(text: &str, rules: &BodyRules) -> Ready {
        Ready { text: Text::encode(text), hash: rules.hash(text) }
    }
}

/// An import into a database that already has entries.
pub(crate) struct Importing<'a> {
    changes: Changes<'a>,
    import: i64,
}

impl Importing<'_> {
    /// The entry's row, if it still is what the comparison saw.
    fn row(&self, e: &Compared) -> Result<EntryRow> {
        EntryRow::load(self.changes.tx, e.uid)?
            .filter(|r| r.headword == e.headword && r.deleted_at.is_some() == e.deleted && (e.deleted || r.body_hash == e.hash))
            .ok_or_else(|| Error::Outdated(format!("the entry {:?} was changed", e.headword)))
    }

    fn put_origin(&self, entry: i64, record: i64, headword: &str, hash: &[u8; 8]) -> Result<()> {
        self.changes.tx.prepare_cached("INSERT INTO entry_origin (entry_id, import_id, record, headword, body_hash) VALUES (?1, ?2, ?3, ?4, ?5)")?.execute(params![entry, self.import, record, headword, hash])?;
        Ok(())
    }

    /// Notes that an entry's text in the source now has this hash.
    pub fn origin(&self, e: &Compared, record: usize, headword: &str, hash: &[u8; 8]) -> Result<()> {
        self.put_origin(self.row(e)?.id, record as i64, headword, hash)
    }

    /// From now on the entry isn't compared with this source any more.
    pub fn detach(&self, e: &Compared) -> Result<()> {
        self.put_origin(self.row(e)?.id, DETACHED, &e.headword, &e.hash)
    }

    /// Adds a record as the last entry of `headword`. `source_headword` is the one it has in the source.
    pub fn add(&mut self, headword: &str, t: Ready, status: EntryStatus, record: usize, source_headword: &str) -> Result<()> {
        let (hash, c) = (t.hash, &mut self.changes);
        let id = c.add(Uuid::now_v7(), headword, t, status)?;
        self.put_origin(id, record as i64, source_headword, &hash)
    }

    /// Remembers a record that wasn't added, as an entry that was deleted.
    pub fn leave_out(&mut self, headword: &str, hash: &[u8; 8], record: usize) -> Result<()> {
        let (uid, c) = (Uuid::now_v7(), &mut self.changes);
        c.remember(Kind::Entry, uid, None)?;
        let row = EntryRow { id: c.next_id("entry")?, headword: headword.into(), seq: 0, status: 0, body_hash: *hash, updated_at: c.now, deleted_at: Some(c.now), origins: Vec::new() };
        row.store(c.tx, uid, c.keys)?;
        self.put_origin(row.id, record as i64, headword, hash)
    }

    /// Gives an entry the text of the source. A deleted one comes back, as the last of its headword.
    pub fn take(&mut self, e: &Compared, t: Ready, review: bool) -> Result<()> {
        let mut row = self.row(e)?;
        let c = &mut self.changes;
        c.remember_entry(e.uid, &row)?;
        if row.deleted_at.take().is_some() {
            row.seq = c.last_seq(&row.headword)?;
        } else {
            let old = Text::load(c.tx, row.id)?.ok_or_else(|| Error::Corrupt(format!("entry {} has no text", e.uid)))?;
            c.remember_text(e.uid, &old)?;
        }
        if review {
            row.status = EntryStatus::NeedsReview as i64;
        }
        (row.body_hash, row.updated_at) = (t.hash, c.now);
        row.store(c.tx, e.uid, c.keys)?;
        t.text.store(c.tx, row.id)?;
        c.built = true;
        Ok(())
    }

    pub fn delete(&mut self, e: &Compared) -> Result<()> {
        self.row(e)?;
        self.changes.edit(&Edit::DeleteEntry { uid: e.uid })
    }

    /// Adds a redirect, or with `left_out` only remembers it as one that was deleted.
    pub fn add_redirect(&mut self, key: &str, target: &str, anchor: Option<&str>, left_out: bool) -> Result<()> {
        let (uid, c) = (Uuid::now_v7(), &mut self.changes);
        c.remember(Kind::Redirect, uid, None)?;
        let row = RedirectRow { id: c.next_id("redirect")?, key: key.into(), target: Some(target.into()), target_uid: None, updated_at: c.now, deleted_at: left_out.then_some(c.now), anchor: anchor.map(str::to_owned) };
        row.store(c.tx, uid, c.keys)?;
        c.built |= !left_out;
        Ok(())
    }

    /// The redirect's row, if it still is what the comparison saw.
    fn redirect_row(&self, r: &ComparedRedirect) -> Result<RedirectRow> {
        let old = RedirectRow::load(self.changes.tx, r.uid)?.filter(|o| {
            let same_target = match &r.target {
                Target::Headword(h) => o.target.as_ref() == Some(h),
                Target::Entry(u) => o.target_uid == Some(u.simple()),
            };
            o.deleted_at.is_none() && o.key == r.key && o.anchor == r.anchor && same_target
        });
        old.ok_or_else(|| Error::Outdated(format!("the redirect {:?} was changed", r.key)))
    }

    pub fn delete_redirect(&mut self, r: &ComparedRedirect) -> Result<()> {
        self.redirect_row(r)?;
        self.changes.edit(&Edit::DeleteRedirect { uid: r.uid })
    }

    /// Leads a redirect to the source's target and the place there. `keep_entry`: it already leads
    /// there, though perhaps to one entry of several, and only the place is another.
    pub fn take_redirect(&mut self, r: &ComparedRedirect, target: &str, anchor: Option<&str>, keep_entry: bool) -> Result<()> {
        let mut row = self.redirect_row(r)?;
        let c = &mut self.changes;
        c.remember(Kind::Redirect, r.uid, Some(json(&row)))?;
        if !keep_entry {
            row.set_target(&Target::Headword(target.into()));
        }
        row.anchor = anchor.map(str::to_owned);
        row.updated_at = c.now;
        row.store(c.tx, r.uid, c.keys)?;
        c.built = true;
        Ok(())
    }
}

impl Bulk<'_> {
    /// Records the import that makes the project and returns its id.
    pub fn import(&self, about: &ImportInfo) -> Result<i64> {
        about.insert(self.tx, None, self.body, self.now)
    }

    /// Adds entries of an import and returns their rows' ids.
    pub fn entries(&self, import: i64, entries: &[NewEntry]) -> Result<Vec<i64>> {
        let ready: Vec<(String, [u8; 8], Text)> = entries.par_iter().map(|e| (self.keys.normalize(e.headword), self.body.hash(&e.text), Text::encode(&e.text))).collect();
        let mut ids = Vec::with_capacity(entries.len());
        for (e, (norm_key, hash, text)) in entries.iter().zip(ready) {
            self.tx
                .prepare_cached("INSERT INTO entry (uid, headword, norm_key, seq, body_hash, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
                .execute(params![Uuid::now_v7().as_bytes(), e.headword, norm_key, e.seq, hash, self.now])?;
            let id = self.tx.last_insert_rowid();
            text.store(self.tx, id)?;
            self.tx.prepare_cached("INSERT INTO entry_origin (entry_id, import_id, record, headword, body_hash) VALUES (?1, ?2, ?3, ?4, ?5)")?.execute(params![id, import, e.record as i64, e.headword, hash])?;
            ids.push(id);
        }
        Ok(ids)
    }

    /// Adds contents trees. Their entries are given by their rows' ids.
    pub fn toc(&self, trees: &[Node]) -> Result<()> {
        TocRow::all(self.tx, trees)?.into_iter().try_for_each(|(uid, row)| row.store(self.tx, uid))
    }

    pub fn redirect(&self, key: &str, target: &str, anchor: Option<&str>) -> Result<()> {
        self.tx
            .prepare_cached("INSERT INTO redirect (uid, key, norm_key, target, updated_at, anchor) VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?
            .execute(params![Uuid::now_v7().as_bytes(), key, self.keys.normalize(key), target, self.now, anchor])?;
        Ok(())
    }
}

fn built(rules: &BodyRules, t: Text) -> Result<String> {
    let t = t.decode()?;
    Ok(match rules.built_text(&t) {
        std::borrow::Cow::Owned(b) => b,
        std::borrow::Cow::Borrowed(_) => t,
    })
}

const ENTRY: &str = "SELECT uid, headword, norm_key, status, body_hash, updated_at FROM entry WHERE deleted_at IS NULL";

fn redirect_sql(anchor: &str) -> String {
    format!("SELECT uid, key, norm_key, target, target_uid, updated_at, {anchor} FROM redirect WHERE deleted_at IS NULL")
}

fn read_entry(r: &Row) -> rusqlite::Result<Result<Entry>> {
    let status = EntryStatus::from_db(r.get(3)?);
    let (uid, headword, norm_key, body_hash, updated_at) = (uid_at(r, 0)?, r.get(1)?, r.get(2)?, r.get(4)?, r.get(5)?);
    Ok(status.map(|status| Entry { uid, headword, norm_key, status, body_hash, updated_at }))
}

fn read_redirect(r: &Row) -> rusqlite::Result<Result<Redirect>> {
    let (uid, target_uid) = (uid_at(r, 0)?, r.get::<_, Option<[u8; 16]>>(4)?);
    let target = match (r.get(3)?, target_uid) {
        (Some(h), None) => Target::Headword(h),
        (None, Some(u)) => Target::Entry(Uuid::from_bytes(u)),
        _ => return Ok(Err(Error::Corrupt(format!("redirect {uid} has no single target")))),
    };
    Ok(Ok(Redirect { uid, key: r.get(1)?, norm_key: r.get(2)?, target, anchor: r.get(6)?, updated_at: r.get(5)? }))
}

fn uid_at(r: &Row, i: usize) -> rusqlite::Result<Uuid> {
    r.get(i).map(Uuid::from_bytes)
}

/// A text as it is stored.
struct Text {
    codec: i64,
    data: Vec<u8>,
}

fn read_text(r: &Row) -> rusqlite::Result<Text> {
    Ok(Text { codec: r.get(0)?, data: r.get(1)? })
}

impl Text {
    fn encode(s: &str) -> Text {
        if s.len() >= COMPRESS_FROM {
            if let Ok(z) = zstd::bulk::compress(s.as_bytes(), 3) {
                if z.len() < s.len() {
                    return Text { codec: 1, data: z };
                }
            }
        }
        Text { codec: 0, data: s.as_bytes().to_vec() }
    }

    fn decode(&self) -> Result<String> {
        let bytes = match self.codec {
            0 => self.data.clone(),
            1 => zstd::decode_all(&self.data[..]).map_err(|e| Error::Corrupt(format!("an entry's text: {e}")))?,
            c => return Err(Error::Corrupt(format!("unknown text codec {c}"))),
        };
        String::from_utf8(bytes).map_err(|_| Error::Corrupt("an entry's text is not UTF-8".into()))
    }

    fn load(c: &Connection, entry: i64) -> Result<Option<Text>> {
        Ok(c.prepare_cached("SELECT codec, data FROM entry_body WHERE entry_id = ?1")?.query_row([entry], read_text).optional()?)
    }

    fn store(&self, c: &Connection, entry: i64) -> Result<()> {
        c.prepare_cached("INSERT OR REPLACE INTO entry_body (entry_id, codec, data) VALUES (?1, ?2, ?3)")?.execute(params![entry, self.codec, self.data])?;
        Ok(())
    }
}

/// A row of `entry` as the history keeps it. `norm_key` is left out: it is computed again, since
/// the key rules may have changed in the meantime.
#[derive(Serialize, Deserialize, Clone)]
struct EntryRow {
    id: i64,
    headword: String,
    seq: i64,
    status: i64,
    #[serde(with = "hash_hex")]
    body_hash: [u8; 8],
    updated_at: i64,
    deleted_at: Option<i64>,
    /// Only for a row that undoing removed, because its origins go with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    origins: Vec<OriginRow>,
}

/// A row of `entry_origin`, without the entry: import, record, headword and hash.
#[derive(Serialize, Deserialize, Clone)]
struct OriginRow(i64, i64, String, #[serde(with = "hash_hex")] [u8; 8]);

/// A row of `redirect`, likewise.
#[derive(Serialize, Deserialize, Clone)]
struct RedirectRow {
    id: i64,
    key: String,
    target: Option<String>,
    target_uid: Option<uuid::fmt::Simple>,
    updated_at: i64,
    deleted_at: Option<i64>,
    /// The history of an older database doesn't have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor: Option<String>,
}

mod hash_hex {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(h: &[u8; 8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{:016x}", u64::from_be_bytes(*h)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 8], D::Error> {
        u64::from_str_radix(&String::deserialize(d)?, 16).map(u64::to_be_bytes).map_err(D::Error::custom)
    }
}

impl EntryRow {
    fn load(c: &Connection, uid: Uuid) -> Result<Option<EntryRow>> {
        let row = |r: &Row| Ok(EntryRow { id: r.get(0)?, headword: r.get(1)?, seq: r.get(2)?, status: r.get(3)?, body_hash: r.get(4)?, updated_at: r.get(5)?, deleted_at: r.get(6)?, origins: Vec::new() });
        Ok(c.prepare_cached("SELECT id, headword, seq, status, body_hash, updated_at, deleted_at FROM entry WHERE uid = ?1")?.query_row([uid.as_bytes()], row).optional()?)
    }

    fn store(&self, c: &Connection, uid: Uuid, keys: &NormProfile) -> Result<()> {
        c.prepare_cached(
            "INSERT INTO entry (id, uid, headword, norm_key, seq, status, body_hash, updated_at, deleted_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (uid) DO UPDATE SET headword = ?3, norm_key = ?4, seq = ?5, status = ?6, body_hash = ?7, updated_at = ?8, deleted_at = ?9",
        )?
        .execute(params![self.id, uid.as_bytes(), self.headword, keys.normalize(&self.headword), self.seq, self.status, self.body_hash, self.updated_at, self.deleted_at])?;
        Ok(())
    }

    /// Before the row is removed.
    fn load_origins(&mut self, c: &Connection) -> Result<()> {
        let mut s = c.prepare_cached("SELECT import_id, record, headword, body_hash FROM entry_origin WHERE entry_id = ?1")?;
        self.origins = s.query_map([self.id], |r| Ok(OriginRow(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(())
    }

    /// After a removed row is back.
    fn store_origins(&self, c: &Connection) -> Result<()> {
        for o in &self.origins {
            c.prepare_cached("INSERT INTO entry_origin (entry_id, import_id, record, headword, body_hash) VALUES (?1, ?2, ?3, ?4, ?5)")?.execute(params![self.id, o.0, o.1, o.2, o.3])?;
        }
        Ok(())
    }
}

impl RedirectRow {
    fn load(c: &Connection, uid: Uuid) -> Result<Option<RedirectRow>> {
        let row = |r: &Row| Ok(RedirectRow { id: r.get(0)?, key: r.get(1)?, target: r.get(2)?, target_uid: r.get::<_, Option<[u8; 16]>>(3)?.map(|u| Uuid::from_bytes(u).simple()), updated_at: r.get(4)?, deleted_at: r.get(5)?, anchor: r.get(6)? });
        Ok(c.prepare_cached("SELECT id, key, target, target_uid, updated_at, deleted_at, anchor FROM redirect WHERE uid = ?1")?.query_row([uid.as_bytes()], row).optional()?)
    }

    fn store(&self, c: &Connection, uid: Uuid, keys: &NormProfile) -> Result<()> {
        let target_uid = self.target_uid.map(|u| *u.as_uuid().as_bytes());
        c.prepare_cached(
            "INSERT INTO redirect (id, uid, key, norm_key, target, target_uid, updated_at, deleted_at, anchor) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (uid) DO UPDATE SET key = ?3, norm_key = ?4, target = ?5, target_uid = ?6, updated_at = ?7, deleted_at = ?8, anchor = ?9",
        )?
        .execute(params![self.id, uid.as_bytes(), self.key, keys.normalize(&self.key), self.target, target_uid, self.updated_at, self.deleted_at, self.anchor])?;
        Ok(())
    }

    fn set_target(&mut self, t: &Target) {
        (self.target, self.target_uid) = match t {
            Target::Headword(h) => (Some(h.clone()), None),
            Target::Entry(u) => (None, Some(u.simple())),
        };
    }
}

/// Between the `ord` of two siblings when they are numbered anew, so that one can go between them
/// without changing others.
const APART: i64 = 1 << 32;
/// How far behind its neighbour a node goes that is put between two: many can follow it there.
const BEHIND: i64 = 1 << 16;

/// A row of `toc_node`, likewise, but without `id`, which nothing refers to.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct TocRow {
    parent: Option<uuid::fmt::Simple>,
    ord: i64,
    title: Option<String>,
    target: Option<String>,
    target_index: Option<u32>,
    target_uid: Option<uuid::fmt::Simple>,
    anchor: Option<String>,
    slug: Option<String>,
    expanded: bool,
}

impl TocRow {
    /// The rows of whole trees, whose entries are given by their rows' ids. Each has a new uid and
    /// comes after the one above it.
    fn all(c: &Connection, trees: &[Node]) -> Result<Vec<(Uuid, TocRow)>> {
        fn add(c: &Connection, nodes: &[Node], parent: Option<Uuid>, depth: u16, out: &mut Vec<(Uuid, TocRow)>) -> Result<()> {
            if depth > MAX_DEPTH && !nodes.is_empty() {
                return Err(Error::Invalid(format!("a contents tree can't have more than {MAX_DEPTH} levels")));
            }
            for (i, n) in nodes.iter().enumerate() {
                let (target, target_index, id) = match &n.target {
                    Some(toc::Target::Word(w, index)) => (Some(w.clone()), *index, None),
                    Some(toc::Target::Record(id)) => (None, None, *id),
                    None => (None, None, None),
                };
                let target_uid = id.map(|id| c.prepare_cached("SELECT uid FROM entry WHERE id = ?1")?.query_row([id as i64], |r| uid_at(r, 0))).transpose()?;
                let uid = Uuid::now_v7();
                out.push((uid, TocRow { parent: parent.map(Uuid::simple), ord: i as i64 * APART, title: n.title.clone(), target, target_index, target_uid: target_uid.map(Uuid::simple), anchor: n.anchor.clone(), slug: n.slug.clone(), expanded: n.expanded }));
                add(c, &n.children, Some(uid), depth + 1, out)?;
            }
            Ok(())
        }
        let mut out = Vec::new();
        add(c, trees, None, 0, &mut out)?;
        Ok(out)
    }

    fn load(c: &Connection, uid: Uuid) -> Result<Option<TocRow>> {
        let simple = |r: &Row, i| Ok::<_, rusqlite::Error>(r.get::<_, Option<[u8; 16]>>(i)?.map(|u| Uuid::from_bytes(u).simple()));
        let row = |r: &Row| Ok(TocRow { parent: simple(r, 0)?, ord: r.get(1)?, title: r.get(2)?, target: r.get(3)?, target_index: r.get(4)?, target_uid: simple(r, 5)?, anchor: r.get(6)?, slug: r.get(7)?, expanded: r.get(8)? });
        Ok(c.prepare_cached("SELECT parent, ord, title, target, target_index, target_uid, anchor, slug, expanded FROM toc_node WHERE uid = ?1")?.query_row([uid.as_bytes()], row).optional()?)
    }

    fn node(self) -> ContentsNode {
        let word = self.target.map(|w| NodeTarget::Word(w, self.target_index));
        ContentsNode { title: self.title, target: word.or(self.target_uid.map(|u| NodeTarget::Entry(*u.as_uuid()))), anchor: self.anchor, slug: self.slug, expanded: self.expanded }
    }

    fn with(self, n: ContentsNode) -> TocRow {
        let (target, target_index, target_uid) = match n.target {
            Some(NodeTarget::Word(w, i)) => (Some(w), i, None),
            Some(NodeTarget::Entry(u)) => (None, None, Some(u.simple())),
            None => (None, None, None),
        };
        TocRow { title: n.title, target, target_index, target_uid, anchor: n.anchor, slug: n.slug, expanded: n.expanded, ..self }
    }

    fn store(&self, c: &Connection, uid: Uuid) -> Result<()> {
        let bytes = |u: &Option<uuid::fmt::Simple>| u.map(|u| *u.as_uuid().as_bytes());
        c.prepare_cached(
            "INSERT INTO toc_node (uid, parent, ord, title, target, target_index, target_uid, anchor, slug, expanded) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (uid) DO UPDATE SET parent = ?2, ord = ?3, title = ?4, target = ?5, target_index = ?6, target_uid = ?7, anchor = ?8, slug = ?9, expanded = ?10",
        )?
        .execute(params![uid.as_bytes(), bytes(&self.parent), self.ord, self.title, self.target, self.target_index, bytes(&self.target_uid), self.anchor, self.slug, self.expanded])?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Entry = 0,
    Redirect = 1,
    /// A node of a contents tree.
    Contents = 2,
}

/// One change set being made.
pub(crate) struct Changes<'a> {
    tx: &'a Transaction<'a>,
    set: i64,
    keys: &'a NormProfile,
    body: &'a BodyRules,
    now: i64,
    /// The rows with an item in this set, and whether the item needs no earlier text any more.
    seen: HashMap<(Kind, Uuid), bool>,
    /// Something changed that reaches the built file.
    built: bool,
}

impl<'a> Changes<'a> {
    /// Starts a new step. A new change ends what could be redone.
    fn begin(tx: &'a Transaction<'a>, label: &str, keys: &'a NormProfile, body: &'a BodyRules) -> Result<Changes<'a>> {
        const UNDONE: &str = "SELECT id FROM import WHERE set_id IN (SELECT id FROM change_set WHERE undone = 1)";
        if tx.query_row(&format!("SELECT EXISTS ({UNDONE})"), [], |r| r.get(0))? {
            tx.execute(&format!("DELETE FROM entry_origin WHERE import_id IN ({UNDONE})"), [])?;
            tx.execute(&format!("DELETE FROM import WHERE id IN ({UNDONE})"), [])?;
        }
        // Moves go with their steps.
        tx.execute("DELETE FROM change_set WHERE undone = 1", [])?;
        let now = now_ms();
        tx.execute("INSERT INTO change_set (label, at) VALUES (?1, ?2)", params![label, now])?;
        Ok(Changes { set: tx.last_insert_rowid(), tx, keys, body, now, seen: HashMap::new(), built: false })
    }

    /// Every key an entry or redirect has now.
    pub fn all_keys(&self) -> Result<HashSet<String>> {
        all_keys(self.tx)
    }

    /// The entries that have this key, and whether a redirect has it.
    pub fn holders(&self, key: &str) -> Result<(Vec<Uuid>, bool)> {
        holders(self.tx, key)
    }

    /// A live entry's headword and hash.
    pub fn entry(&self, uid: Uuid) -> Result<Option<(String, [u8; 8])>> {
        Ok(EntryRow::load(self.tx, uid)?.filter(|r| r.deleted_at.is_none()).map(|r| (r.headword, r.body_hash)))
    }

    /// Every live redirect.
    pub fn redirects(&self) -> Result<Vec<Redirect>> {
        self.tx.prepare(&format!("{} ORDER BY id", redirect_sql("anchor")))?.query_map([], read_redirect)?.map(|r| r?).collect()
    }

    /// Gives every entry the text `f` makes of the one it has, if it makes one. `f` also says how
    /// often it changed something. Returns how many entries got one, and the sum of the others.
    pub fn change_all_texts(&mut self, f: &(dyn Fn(&str) -> Option<(String, usize)> + Sync), job: &dyn Job) -> Result<(usize, usize)> {
        self.change_all(f, &mut |_, _, _, _| Ok(()), job)
    }

    /// `done` gets every row that was changed, with the hashes before and after.
    fn change_all(&mut self, f: &(dyn Fn(&str) -> Option<(String, usize)> + Sync), done: Done, job: &dyn Job) -> Result<(usize, usize)> {
        let total: i64 = self.tx.query_row("SELECT count(*) FROM entry_body", [], |r| r.get(0))?;
        let (mut m, mut sum) = (Meter::new(job, Phase::Write, Some(total as u64))?, (0, 0));
        let tx = self.tx;
        text_parts(tx, &mut |part| {
            m.add(part.len() as u64)?;
            let (entries, times) = self.change_texts(part, f, done)?;
            sum = (sum.0 + entries, sum.1 + times);
            Ok(())
        })?;
        m.finish();
        Ok(sum)
    }

    /// [`Changes::change_all_texts`] for some entries, which must have the texts with these hashes.
    pub fn change_these_texts(&mut self, these: &[(Uuid, [u8; 8])], f: &(dyn Fn(&str) -> Option<(String, usize)> + Sync), job: &dyn Job) -> Result<(usize, usize)> {
        let (mut m, mut sum) = (Meter::new(job, Phase::Write, Some(these.len() as u64))?, (0, 0));
        for part in these.chunks(TEXTS) {
            m.add(part.len() as u64)?;
            let mut rows = Vec::with_capacity(part.len());
            for &(uid, hash) in part {
                let row = EntryRow::load(self.tx, uid)?.filter(|r| r.deleted_at.is_none() && r.body_hash == hash).ok_or_else(|| Error::Outdated("an entry was changed since it was searched".into()))?;
                let text = Text::load(self.tx, row.id)?.ok_or_else(|| Error::Corrupt(format!("entry {uid} has no text")))?;
                rows.push(TextRow { uid, row, text });
            }
            let (entries, times) = self.change_texts(rows, f, &mut |_, _, _, _| Ok(()))?;
            sum = (sum.0 + entries, sum.1 + times);
        }
        m.finish();
        Ok(sum)
    }

    fn change_texts(&mut self, rows: Vec<TextRow>, f: &(dyn Fn(&str) -> Option<(String, usize)> + Sync), done: Done) -> Result<(usize, usize)> {
        let body = self.body;
        let new: Vec<Option<(TextRow, Ready, usize)>> = rows.into_par_iter().map(|r| {
            let old = r.text.decode()?;
            Ok(f(&old).filter(|n| n.0 != old).map(|(new, times)| (r, Ready::new(&new, body), times)))
        }).collect::<Result<_>>()?;
        let mut sum = (0, 0);
        for (TextRow { uid, mut row, text }, new, times) in new.into_iter().flatten() {
            self.remember_entry(uid, &row)?;
            self.remember_text(uid, &text)?;
            done(self.tx, row.id, &row.body_hash, &new.hash)?;
            (row.body_hash, row.updated_at) = (new.hash, self.now);
            row.store(self.tx, uid, self.keys)?;
            new.text.store(self.tx, row.id)?;
            self.built = true;
            sum = (sum.0 + 1, sum.1 + times);
        }
        Ok(sum)
    }

    pub fn edit(&mut self, e: &Edit) -> Result<()> {
        match e {
            Edit::AddEntry { uid, headword, text, status } => {
                check_word("headword", headword)?;
                if self.seen.contains_key(&(Kind::Entry, *uid)) || EntryRow::load(self.tx, *uid)?.is_some() {
                    return Err(Error::Invalid(format!("there already is an entry {uid}")));
                }
                self.add(*uid, headword, Ready::new(text, self.body), *status)?;
            }
            Edit::SetText { uid, text } => {
                let mut row = self.live(*uid)?;
                let old = Text::load(self.tx, row.id)?.ok_or_else(|| Error::Corrupt(format!("entry {uid} has no text")))?;
                if old.decode()? == *text {
                    return Ok(());
                }
                self.remember_entry(*uid, &row)?;
                self.remember_text(*uid, &old)?;
                (row.body_hash, row.updated_at) = (self.body.hash(text), self.now);
                row.store(self.tx, *uid, self.keys)?;
                Text::encode(text).store(self.tx, row.id)?;
                self.built = true;
            }
            Edit::Rename { uid, headword } => {
                check_word("headword", headword)?;
                let mut row = self.live(*uid)?;
                if row.headword == *headword {
                    return Ok(());
                }
                self.remember_entry(*uid, &row)?;
                (row.headword, row.seq, row.updated_at) = (headword.clone(), self.last_seq(headword)?, self.now);
                row.store(self.tx, *uid, self.keys)?;
                self.built = true;
            }
            Edit::SetStatus { uid, status } => {
                let mut row = self.live(*uid)?;
                if row.status == *status as i64 {
                    return Ok(());
                }
                self.remember_entry(*uid, &row)?;
                (row.status, row.updated_at) = (*status as i64, self.now);
                row.store(self.tx, *uid, self.keys)?;
            }
            Edit::DeleteEntry { uid } => {
                let mut row = self.live(*uid)?;
                self.remember_entry(*uid, &row)?;
                // From here on only the history has the text.
                if let Some(t) = Text::load(self.tx, row.id)? {
                    self.remember_text(*uid, &t)?;
                }
                self.tx.execute("DELETE FROM entry_body WHERE entry_id = ?1", [row.id])?;
                (row.updated_at, row.deleted_at) = (self.now, Some(self.now));
                row.store(self.tx, *uid, self.keys)?;
                self.built = true;
            }
            Edit::Reorder { headword, order } => self.reorder(headword, order)?,
            Edit::AddRedirect { uid, key, target } => {
                check_word("redirect key", key)?;
                if self.seen.contains_key(&(Kind::Redirect, *uid)) || RedirectRow::load(self.tx, *uid)?.is_some() {
                    return Err(Error::Invalid(format!("there already is a redirect {uid}")));
                }
                self.check_target(target)?;
                self.remember(Kind::Redirect, *uid, None)?;
                let mut row = RedirectRow { id: self.next_id("redirect")?, key: key.clone(), target: None, target_uid: None, updated_at: self.now, deleted_at: None, anchor: None };
                row.set_target(target);
                row.store(self.tx, *uid, self.keys)?;
                self.built = true;
            }
            Edit::SetRedirect { uid, key, target } => {
                let old = self.live_redirect(*uid)?;
                let mut row = old.clone();
                row.key = key.clone();
                row.set_target(target);
                let same_target = row.target == old.target && row.target_uid == old.target_uid;
                if same_target && row.key == old.key {
                    return Ok(());
                }
                // One that leads nowhere may keep doing so while its key is corrected.
                if !same_target {
                    self.check_target(target)?;
                }
                check_word("redirect key", key)?;
                self.remember(Kind::Redirect, *uid, Some(json(&old)))?;
                row.updated_at = self.now;
                row.store(self.tx, *uid, self.keys)?;
                self.built = true;
            }
            Edit::SetAnchor { uid, anchor } => {
                let old = self.live_redirect(*uid)?;
                if old.anchor == *anchor {
                    return Ok(());
                }
                if let Some(a) = anchor {
                    check_anchor(a).map_err(|e| Error::Invalid(e.to_string()))?;
                }
                self.remember(Kind::Redirect, *uid, Some(json(&old)))?;
                let row = RedirectRow { anchor: anchor.clone(), updated_at: self.now, ..old };
                row.store(self.tx, *uid, self.keys)?;
                self.built = true;
            }
            Edit::DeleteRedirect { uid } => {
                let mut row = self.live_redirect(*uid)?;
                self.remember(Kind::Redirect, *uid, Some(json(&row)))?;
                (row.updated_at, row.deleted_at) = (self.now, Some(self.now));
                row.store(self.tx, *uid, self.keys)?;
                self.built = true;
            }
            Edit::AddNode { uid, parent, before, node } => {
                if self.seen.contains_key(&(Kind::Contents, *uid)) || TocRow::load(self.tx, *uid)?.is_some() {
                    return Err(Error::Invalid(format!("there already is a contents node {uid}")));
                }
                let node = self.checked_node(*uid, node, parent.is_none(), None)?;
                self.check_depth(*uid, *parent)?;
                let (_, ord, _) = self.place(*uid, *parent, *before)?;
                self.remember(Kind::Contents, *uid, None)?;
                let empty = TocRow { parent: parent.map(Uuid::simple), ord, title: None, target: None, target_index: None, target_uid: None, anchor: None, slug: None, expanded: false };
                empty.with(node).store(self.tx, *uid)?;
                self.built = true;
            }
            Edit::SetNode { uid, node } => {
                let old = self.node(*uid)?;
                let was = old.clone().node();
                if was == *node {
                    return Ok(());
                }
                let node = self.checked_node(*uid, node, old.parent.is_none(), Some(&was))?;
                let row = old.clone().with(node);
                if row == old {
                    return Ok(());
                }
                self.remember(Kind::Contents, *uid, Some(json(&old)))?;
                row.store(self.tx, *uid)?;
                self.built = true;
            }
            Edit::MoveNode { uid, parent, before } => {
                let old = self.node(*uid)?;
                if old.parent.is_none() != parent.is_none() {
                    return Err(Error::Invalid("a contents tree can't become a node, and a node no tree".into()));
                }
                self.check_depth(*uid, *parent)?;
                if *before == Some(*uid) {
                    return Ok(());
                }
                let parent = parent.map(Uuid::simple);
                let (after, ord, next) = self.place(*uid, parent.map(|p| *p.as_uuid()), *before)?;
                // It is there already.
                if old.parent == parent && after.is_none_or(|a| a < old.ord) && next.is_none_or(|n| old.ord < n) {
                    return Ok(());
                }
                self.remember(Kind::Contents, *uid, Some(json(&old)))?;
                TocRow { parent, ord, ..old }.store(self.tx, *uid)?;
                self.built = true;
            }
            Edit::DeleteNode { uid } => {
                self.node(*uid)?;
                for (uid, _) in self.nodes_from(*uid)?.into_iter().rev() {
                    let row = self.node(uid)?;
                    self.remember(Kind::Contents, uid, Some(json(&row)))?;
                    self.tx.prepare_cached("DELETE FROM toc_node WHERE uid = ?1")?.execute([uid.as_bytes()])?;
                }
                self.built = true;
            }
        }
        Ok(())
    }

    fn node(&self, uid: Uuid) -> Result<TocRow> {
        TocRow::load(self.tx, uid)?.ok_or(Error::NotFound(uid))
    }

    /// A node with all below it, by depth, and how far below it each is.
    fn nodes_from(&self, uid: Uuid) -> Result<Vec<(Uuid, u16)>> {
        // The limit ends a circle, which only a damaged database has.
        let sql = format!("WITH RECURSIVE b (uid, depth) AS (VALUES (?1, 0) UNION ALL SELECT n.uid, b.depth + 1 FROM b JOIN toc_node n ON n.parent = b.uid WHERE b.depth <= {MAX_DEPTH}) SELECT uid, depth FROM b ORDER BY depth");
        let all = self.tx.prepare_cached(&sql)?.query_map([uid.as_bytes()], |r| Ok((uid_at(r, 0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(all)
    }

    /// Whether a node, with all below it, may be below `parent`.
    fn check_depth(&self, uid: Uuid, parent: Option<Uuid>) -> Result<()> {
        let (mut depth, mut up) = (0, parent);
        while let Some(u) = up {
            if u == uid {
                return Err(Error::Invalid("a contents node can't be below itself".into()));
            }
            depth += 1;
            if depth > MAX_DEPTH {
                break;
            }
            up = self.node(u)?.parent.map(|p| *p.as_uuid());
        }
        let below = self.nodes_from(uid)?.last().map_or(0, |n| n.1);
        if depth + below > MAX_DEPTH {
            return Err(Error::Invalid(format!("a contents tree can't have more than {MAX_DEPTH} levels")));
        }
        Ok(())
    }

    /// The node as it is stored, if it can be. `was`: what it was before.
    fn checked_node(&self, uid: Uuid, n: &ContentsNode, is_tree: bool, was: Option<&ContentsNode>) -> Result<ContentsNode> {
        // As in a file, a tree itself is always open.
        let n = ContentsNode { title: n.title.as_deref().map(toc::clean).filter(|t| !t.is_empty()), expanded: n.expanded && !is_tree, ..n.clone() };
        let no = |why: &str| Err(Error::Invalid(why.into()));
        if is_tree && (n.target.is_some() || n.anchor.is_some()) {
            return no("a contents tree itself can't open an entry");
        }
        if !is_tree && n.title.is_none() && n.target.is_none() {
            return no("a contents node needs a title or an entry");
        }
        match &n.target {
            Some(NodeTarget::Word(w, _)) => check_word("word of the contents node", w)?,
            // One that was deleted may stay.
            Some(NodeTarget::Entry(u)) if was.is_none_or(|w| w.target != n.target) => drop(self.live(*u)?),
            Some(_) => {}
            None if n.anchor.is_some() => return no("an anchor needs an entry"),
            None => {}
        }
        if let Some(a) = &n.anchor {
            check_anchor(a).map_err(|e| Error::Invalid(e.to_string()))?;
        }
        if let Some(s) = n.slug.as_deref().filter(|s| was.is_none_or(|w| w.slug.as_deref() != Some(s))) {
            if !is_slug(s) {
                return no(&format!("{s:?} can't be a slug: only ASCII letters, digits, - and _ can be in one"));
            }
            if self.tx.prepare_cached("SELECT EXISTS (SELECT 1 FROM toc_node WHERE slug = ?1 AND uid <> ?2)")?.query_row(params![s, uid.as_bytes()], |r| r.get(0))? {
                return no(&format!("another contents node has the slug {s:?}"));
            }
        }
        Ok(n)
    }

    /// The `ord` with which a node comes before its new sibling `before`, or last, between those of
    /// its neighbours.
    fn place(&mut self, uid: Uuid, parent: Option<Uuid>, before: Option<Uuid>) -> Result<(Option<i64>, i64, Option<i64>)> {
        let parent = parent.map(|p| *p.as_bytes());
        loop {
            let next = match before {
                None => None,
                Some(b) => Some(self.node(b).ok().filter(|r| r.parent.map(|p| *p.as_uuid().as_bytes()) == parent).ok_or(Error::NotFound(b))?.ord),
            };
            let after: Option<i64> = self.tx.prepare_cached("SELECT max(ord) FROM toc_node WHERE parent IS ?1 AND uid <> ?2 AND ord < ?3")?.query_row(params![parent, uid.as_bytes(), next.unwrap_or(i64::MAX)], |r| r.get(0))?;
            let ord = match (after, next) {
                (None, None) => 0,
                (Some(a), None) => a + APART,
                (None, Some(n)) => n - APART,
                (Some(a), Some(n)) if n - a > 1 => a + ((n - a) / 2).min(BEHIND),
                _ => {
                    let all: Vec<Uuid> = self.tx.prepare_cached("SELECT uid FROM toc_node WHERE parent IS ?1 AND uid <> ?2 ORDER BY ord, id")?.query_map(params![parent, uid.as_bytes()], |r| uid_at(r, 0))?.collect::<rusqlite::Result<_>>()?;
                    for (i, u) in all.into_iter().enumerate() {
                        let old = self.node(u)?;
                        self.remember(Kind::Contents, u, Some(json(&old)))?;
                        TocRow { ord: i as i64 * APART, ..old }.store(self.tx, u)?;
                    }
                    continue;
                }
            };
            return Ok((after, ord, next));
        }
    }

    /// Adds an entry as the last of its headword and returns its row's id.
    fn add(&mut self, uid: Uuid, headword: &str, t: Ready, status: EntryStatus) -> Result<i64> {
        self.remember(Kind::Entry, uid, None)?;
        let row = EntryRow { id: self.next_id("entry")?, headword: headword.into(), seq: self.last_seq(headword)?, status: status as i64, body_hash: t.hash, updated_at: self.now, deleted_at: None, origins: Vec::new() };
        row.store(self.tx, uid, self.keys)?;
        t.text.store(self.tx, row.id)?;
        self.built = true;
        Ok(row.id)
    }

    fn reorder(&mut self, headword: &str, order: &[Uuid]) -> Result<()> {
        let mut now = Vec::new();
        for u in self.tx.prepare_cached("SELECT uid FROM entry WHERE headword = ?1 AND deleted_at IS NULL ORDER BY seq")?.query_map([headword], |r| uid_at(r, 0))? {
            now.push(u?);
        }
        if now == order {
            return Ok(());
        }
        let named: HashSet<&Uuid> = order.iter().collect();
        if order.len() != now.len() || named.len() != now.len() || !now.iter().all(|u| named.contains(u)) {
            return Err(Error::Invalid(format!("the new order of {headword:?} must name each of its {} entries once", now.len())));
        }
        let mut rows = Vec::with_capacity(order.len());
        for (i, &uid) in order.iter().enumerate() {
            let row = self.live(uid)?;
            if row.seq != i as i64 {
                self.remember_entry(uid, &row)?;
                rows.push((uid, EntryRow { seq: i as i64, ..row }));
            }
        }
        for (_, r) in &rows {
            lift(self.tx, r.id)?;
        }
        for (uid, r) in &rows {
            r.store(self.tx, *uid, self.keys)?;
        }
        self.built = true;
        Ok(())
    }

    fn live(&self, uid: Uuid) -> Result<EntryRow> {
        EntryRow::load(self.tx, uid)?.filter(|r| r.deleted_at.is_none()).ok_or(Error::NotFound(uid))
    }

    fn live_redirect(&self, uid: Uuid) -> Result<RedirectRow> {
        RedirectRow::load(self.tx, uid)?.filter(|r| r.deleted_at.is_none()).ok_or(Error::NotFound(uid))
    }

    /// A headword may be one that doesn't exist yet; an entry must exist.
    fn check_target(&self, t: &Target) -> Result<()> {
        match t {
            Target::Headword(h) => check_word("redirect target", h),
            Target::Entry(u) => self.live(*u).map(|_| ()),
        }
    }

    /// The place after the last live entry of a headword.
    fn last_seq(&self, headword: &str) -> Result<i64> {
        Ok(self.tx.prepare_cached("SELECT ifnull(max(seq) + 1, 0) FROM entry WHERE headword = ?1 AND deleted_at IS NULL")?.query_row([headword], |r| r.get(0))?)
    }

    fn next_id(&self, table: &str) -> Result<i64> {
        Ok(self.tx.prepare_cached(&format!("SELECT ifnull(max(id), 0) + 1 FROM {table}"))?.query_row([], |r| r.get(0))?)
    }

    /// Keeps the state a row had before this set, once.
    fn remember(&mut self, kind: Kind, uid: Uuid, row: Option<String>) -> Result<()> {
        if !self.seen.contains_key(&(kind, uid)) {
            let ord = self.seen.len() as i64;
            self.tx.prepare_cached("INSERT INTO change_item (set_id, ord, kind, uid, row) VALUES (?1, ?2, ?3, ?4, ?5)")?.execute(params![self.set, ord, kind as i64, uid.as_bytes(), row])?;
            // A row that didn't exist had no text either.
            self.seen.insert((kind, uid), row.is_none());
        }
        Ok(())
    }

    fn remember_entry(&mut self, uid: Uuid, row: &EntryRow) -> Result<()> {
        self.remember(Kind::Entry, uid, Some(json(row)))
    }

    /// Adds the text an entry had before this set to its item, once.
    fn remember_text(&mut self, uid: Uuid, t: &Text) -> Result<()> {
        if self.seen.insert((Kind::Entry, uid), true) == Some(false) {
            self.tx.prepare_cached("UPDATE change_item SET codec = ?3, body = ?4 WHERE set_id = ?1 AND kind = 0 AND uid = ?2")?.execute(params![self.set, uid.as_bytes(), t.codec, t.data])?;
        }
        Ok(())
    }
}

/// Called with a row's id and the hashes of its text before and after a change.
type Done<'a> = &'a mut dyn FnMut(&Transaction, i64, &[u8; 8], &[u8; 8]) -> Result<()>;

fn put_moved(tx: &Transaction, id: i64, entry: i64, before: &[u8; 8], after: &[u8; 8]) -> Result<()> {
    tx.prepare_cached("INSERT INTO moved_entry (entry_id, move_id, before, after) VALUES (?1, ?2, ?3, ?4)")?.execute(params![entry, id, before, after])?;
    Ok(())
}

/// The move of markup a change set made, if it did, and its templates.
fn move_of(c: &Connection, set: i64) -> Result<Option<(i64, Changed)>> {
    if c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))? < 3 {
        return Ok(None);
    }
    let row = c.prepare_cached("SELECT id, templates FROM markup_move WHERE set_id = ?1")?.query_row([set], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    row.map(|(id, t)| Ok((id, history(Some(t))?.unwrap_or_default()))).transpose()
}

/// Notes what the templates are from now on, `after` a move or before it.
fn note_templates(tx: &Transaction, t: &Changed, after: bool) -> Result<()> {
    if t.is_empty() {
        return Ok(());
    }
    let now: HashMap<&String, &String> = t.iter().map(|(name, v)| (name, &v[usize::from(after)])).collect();
    tx.execute("INSERT OR REPLACE INTO info (key, value) VALUES ('templates', ?1)", [json(&now)])?;
    Ok(())
}

/// An entry with its text, as it is stored.
pub(crate) struct TextRow {
    pub uid: Uuid,
    row: EntryRow,
    text: Text,
}

impl TextRow {
    /// Goes up in the order entries were made.
    pub fn id(&self) -> i64 {
        self.row.id
    }
    pub fn headword(&self) -> &str {
        &self.row.headword
    }
    pub fn seq(&self) -> i64 {
        self.row.seq
    }
    pub fn hash(&self) -> [u8; 8] {
        self.row.body_hash
    }
}

/// How many texts are worked on at once.
const TEXTS: usize = 1000;

/// Reads all texts in parts, so that `f` never changes rows a running query still reads.
fn text_parts(c: &Connection, f: &mut dyn FnMut(Vec<TextRow>) -> Result<()>) -> Result<()> {
    let mut s = c.prepare(
        "SELECT e.id, e.uid, e.headword, e.seq, e.status, e.body_hash, e.updated_at, b.codec, b.data
         FROM entry_body b JOIN entry e ON e.id = b.entry_id WHERE b.entry_id > ?1 AND e.deleted_at IS NULL ORDER BY b.entry_id LIMIT ?2",
    )?;
    let mut last = i64::MIN;
    loop {
        let part: Vec<TextRow> = s.query_map([last, TEXTS as i64], |r| {
            let row = EntryRow { id: r.get(0)?, headword: r.get(2)?, seq: r.get(3)?, status: r.get(4)?, body_hash: r.get(5)?, updated_at: r.get(6)?, deleted_at: None, origins: Vec::new() };
            Ok(TextRow { uid: uid_at(r, 1)?, row, text: Text { codec: r.get(7)?, data: r.get(8)? } })
        })?.collect::<rusqlite::Result<_>>()?;
        let Some(end) = part.last() else { return Ok(()) };
        last = end.row.id;
        f(part)?;
    }
}

fn all_keys(c: &Connection) -> Result<HashSet<String>> {
    Ok(c.prepare("SELECT norm_key FROM entry WHERE deleted_at IS NULL UNION ALL SELECT norm_key FROM redirect WHERE deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
}

fn holders(c: &Connection, key: &str) -> Result<(Vec<Uuid>, bool)> {
    let entries = c.prepare_cached("SELECT uid FROM entry WHERE norm_key = ?1 AND deleted_at IS NULL")?.query_map([key], |r| uid_at(r, 0))?.collect::<rusqlite::Result<_>>()?;
    let redirect = c.prepare_cached("SELECT EXISTS (SELECT 1 FROM redirect WHERE norm_key = ?1 AND deleted_at IS NULL)")?.query_row([key], |r| r.get(0))?;
    Ok((entries, redirect))
}

/// Swaps every item of a change set with its row. Returns whether that reaches the built file.
/// `moved`: a move of markup that is made again, for which the hashes are noted.
fn swap_set(tx: &Transaction, set: i64, moved: Option<i64>, keys: &NormProfile, body: &BodyRules, job: &dyn Job) -> Result<bool> {
    // An item may bring back an entry after the redirect that leads to it, or a contents node after
    // those below it.
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    let mut entries: Vec<(i64, Uuid, Option<EntryRow>, Option<EntryRow>)> = Vec::new();
    let mut redirects: Vec<(i64, Uuid, Option<RedirectRow>, Option<RedirectRow>)> = Vec::new();
    let mut contents: Vec<(i64, Uuid, Option<TocRow>, Option<TocRow>)> = Vec::new();
    {
        let mut s = tx.prepare("SELECT ord, kind, uid, row FROM change_item WHERE set_id = ?1 ORDER BY ord")?;
        let mut rows = s.query([set])?;
        while let Some(r) = rows.next()? {
            check(job)?;
            let (ord, uid, row): (i64, _, Option<String>) = (r.get(0)?, uid_at(r, 2)?, r.get(3)?);
            match r.get::<_, i64>(1)? {
                0 => entries.push((ord, uid, history(row)?, EntryRow::load(tx, uid)?)),
                1 => redirects.push((ord, uid, history(row)?, RedirectRow::load(tx, uid)?)),
                2 => contents.push((ord, uid, history(row)?, TocRow::load(tx, uid)?)),
                k => return Err(Error::Corrupt(format!("unknown kind of change {k}"))),
            }
        }
    }
    let mut m = Meter::new(job, Phase::Write, Some((entries.len() + redirects.len() + contents.len()) as u64))?;
    let mut built = !contents.is_empty() || redirects.iter().flat_map(|r| [&r.2, &r.3]).flatten().any(|r| r.deleted_at.is_none());
    for (ord, uid, other, now) in redirects {
        m.add(1)?;
        match &other {
            Some(o) => o.store(tx, uid, keys)?,
            None => drop(tx.execute("DELETE FROM redirect WHERE uid = ?1", [uid.as_bytes()])?),
        }
        tx.prepare_cached("UPDATE change_item SET row = ?3 WHERE set_id = ?1 AND ord = ?2")?.execute(params![set, ord, now.as_ref().map(json)])?;
    }
    for (ord, uid, other, now) in contents {
        m.add(1)?;
        match &other {
            Some(o) => o.store(tx, uid)?,
            None => drop(tx.prepare_cached("DELETE FROM toc_node WHERE uid = ?1")?.execute([uid.as_bytes()])?),
        }
        tx.prepare_cached("UPDATE change_item SET row = ?3 WHERE set_id = ?1 AND ord = ?2")?.execute(params![set, ord, now.as_ref().map(json)])?;
    }
    for row in entries.iter().filter_map(|e| e.3.as_ref()) {
        lift(tx, row.id)?;
    }
    for (ord, uid, other, mut now) in entries {
        m.add(1)?;
        let mut text: Option<Text> = tx.prepare_cached("SELECT codec, body FROM change_item WHERE set_id = ?1 AND ord = ?2 AND codec IS NOT NULL")?.query_row([set, ord], read_text).optional()?;
        let keep = other.as_ref().is_some_and(|o| o.deleted_at.is_none()) && text.is_none();
        // The text the row has now, if the swap takes it away.
        let old = match &now {
            Some(n) if !keep => Text::load(tx, n.id)?,
            _ => None,
        };
        let place = |r: &EntryRow| (r.headword.clone(), r.seq, r.deleted_at);
        let live = [&other, &now].into_iter().flatten().any(|r| r.deleted_at.is_none());
        built |= live && (!keep || other.as_ref().map(place) != now.as_ref().map(place));
        match other {
            Some(mut o) => {
                if let Some(t) = &text {
                    o.body_hash = body.hash(&t.decode()?);
                } else if keep {
                    // The hash of the text that stays, which newer rules may have changed.
                    o.body_hash = now.as_ref().filter(|n| n.deleted_at.is_none()).ok_or_else(|| Error::Corrupt(format!("the history has no text for entry {uid}")))?.body_hash;
                }
                o.store(tx, uid, keys)?;
                if now.is_none() {
                    o.store_origins(tx)?;
                }
                if let (Some(id), Some(n)) = (moved, &now) {
                    put_moved(tx, id, o.id, &n.body_hash, &o.body_hash)?;
                }
                match text.take() {
                    Some(t) => t.store(tx, o.id)?,
                    None if keep => {}
                    None => drop(tx.execute("DELETE FROM entry_body WHERE entry_id = ?1", [o.id])?),
                }
            }
            None => {
                if let Some(n) = &mut now {
                    n.load_origins(tx)?;
                }
                tx.prepare_cached("DELETE FROM entry WHERE uid = ?1")?.execute([uid.as_bytes()])?;
            }
        }
        let (codec, data) = old.map_or((None, None), |t| (Some(t.codec), Some(t.data)));
        tx.prepare_cached("UPDATE change_item SET row = ?3, codec = ?4, body = ?5 WHERE set_id = ?1 AND ord = ?2")?.execute(params![set, ord, now.as_ref().map(json), codec, data])?;
    }
    m.finish();
    Ok(built)
}

/// Computes every key again, deleted rows' too.
fn rekey(tx: &Transaction, keys: &NormProfile, job: &dyn Job) -> Result<()> {
    let total: i64 = tx.query_row("SELECT (SELECT count(*) FROM entry) + (SELECT count(*) FROM redirect)", [], |r| r.get(0))?;
    let mut m = Meter::new(job, Phase::Keys, Some(total as u64))?;
    for (table, column) in [("entry", "headword"), ("redirect", "key")] {
        let mut update = tx.prepare(&format!("UPDATE {table} SET norm_key = ?2 WHERE id = ?1 AND norm_key <> ?2"))?;
        by_id(tx, &format!("SELECT id, {column} FROM {table} WHERE id > ?1 ORDER BY id LIMIT 1000"), &mut |id, r| {
            update.execute(params![id, keys.normalize(&r.get::<_, String>(1)?)])?;
            Ok(m.add(1)?)
        })?;
    }
    m.finish();
    Ok(())
}

/// Computes the hash of every entry that has a text again.
fn rehash(tx: &Transaction, body: &BodyRules, job: &dyn Job) -> Result<()> {
    let total: i64 = tx.query_row("SELECT count(*) FROM entry_body", [], |r| r.get(0))?;
    let mut m = Meter::new(job, Phase::Read, Some(total as u64))?;
    let mut update = tx.prepare("UPDATE entry SET body_hash = ?2 WHERE id = ?1")?;
    by_id(tx, "SELECT entry_id, codec, data FROM entry_body WHERE entry_id > ?1 ORDER BY entry_id LIMIT 200", &mut |id, r| {
        let t = Text { codec: r.get(1)?, data: r.get(2)? };
        update.execute(params![id, body.hash(&t.decode()?)])?;
        Ok(m.add(1)?)
    })?;
    m.finish();
    Ok(())
}

/// Reads a table in parts by id, so that `f` never changes rows a running query still reads.
fn by_id(tx: &Transaction, sql: &str, f: &mut dyn FnMut(i64, &Row) -> Result<()>) -> Result<()> {
    let mut s = tx.prepare(sql)?;
    let mut last = i64::MIN;
    loop {
        let from = last;
        let mut rows = s.query([from])?;
        while let Some(r) = rows.next()? {
            last = r.get(0)?;
            f(last, r)?;
        }
        if last == from {
            return Ok(());
        }
    }
}

/// Moves a row out of the way of others that will get its place.
fn lift(tx: &Transaction, id: i64) -> Result<()> {
    tx.prepare_cached("UPDATE entry SET seq = seq + ?2 WHERE id = ?1 AND deleted_at IS NULL")?.execute([id, LIFT])?;
    Ok(())
}

/// The change set to undo (the newest that isn't undone) or to redo (the oldest that is).
fn next_set(c: &Connection, undone: bool) -> Result<Option<(i64, String)>> {
    let sql = if undone { "SELECT id, label FROM change_set WHERE undone = 1 ORDER BY id LIMIT 1" } else { "SELECT id, label FROM change_set WHERE undone = 0 ORDER BY id DESC LIMIT 1" };
    Ok(c.prepare_cached(sql)?.query_row([], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
}

fn write(conn: &mut Connection, writable: bool) -> Result<Transaction<'_>> {
    if !writable {
        return Err(Error::ReadOnly);
    }
    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

fn finish(tx: Transaction, built: bool) -> Result<()> {
    if built {
        set_info(&tx, "modified", &odix_tools::now_iso8601())?;
    }
    next_revision(&tx)?;
    Ok(tx.commit()?)
}

fn next_revision(tx: &Transaction) -> Result<()> {
    tx.execute("UPDATE info SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT) WHERE key = 'revision'", [])?;
    Ok(())
}

fn info(c: &Connection, key: &str) -> Result<String> {
    c.prepare_cached("SELECT value FROM info WHERE key = ?1")?.query_row([key], |r| r.get(0)).optional()?.ok_or_else(|| Error::Corrupt(format!("{key} is missing")))
}

fn set_info(c: &Connection, key: &str, value: &str) -> Result<()> {
    c.execute("UPDATE info SET value = ?2 WHERE key = ?1", [key, value])?;
    Ok(())
}

/// Rules kept in `info`; `None` when this version can't read them, which makes them others.
fn stored<T: for<'a> Deserialize<'a>>(c: &Connection, key: &str) -> Result<Option<T>> {
    Ok(serde_json::from_str(&info(c, key)?).ok())
}

fn history<T: for<'a> Deserialize<'a>>(row: Option<String>) -> Result<Option<T>> {
    row.map(|r| serde_json::from_str(&r).map_err(|e| Error::Corrupt(format!("history: {e}")))).transpose()
}

fn json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).expect("rows and rules are always JSON")
}

/// Refuses headwords and keys nobody could look up or write in source text.
fn check_word(what: &str, s: &str) -> Result<()> {
    if s.trim().is_empty() {
        return Err(Error::Invalid(format!("the {what} is empty")));
    }
    if s.contains(char::is_control) {
        return Err(Error::Invalid(format!("the {what} {s:?} contains a line break or another control character")));
    }
    Ok(())
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
