//! Snapshots: copies of a project's entries, templates, views and settings, to go back to. Each is a
//! folder in `backups/` named after its time. Media are not in them.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use odix_tools::job::{Job, NoJob};
use odix_tools::templates::PARTS;

use crate::build::{rename_patiently, view_names};
use crate::db::Database;
use crate::error::{At, Error, Result};
use crate::file::{replace, Document};
use crate::manifest::{Manifest, ManifestFile};
use crate::project::{lock, Project};
use crate::text::BodyRules;

/// The manifest's name in a snapshot. Not `.odixproj`: a snapshot is no project.
const MANIFEST: &str = "manifest.json";
/// Ends the name of a snapshot that is only removed by hand.
const KEPT: &str = "-kept";
/// Of the others, this many of the newest stay,
const NEWEST: usize = 3;
/// and the last one of each of this many days.
const DAYS: usize = 5;
/// How often the files are read again when they change meanwhile.
const TRIES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub name: String,
    /// ISO 8601, UTC.
    pub at: String,
    /// Made or marked by hand: it stays until it is removed by hand.
    pub kept: bool,
    pub bytes: u64,
}

/// The project's snapshots, newest first.
pub fn list(folder: &Path) -> Result<Vec<Snapshot>> {
    let dir = folder.join("backups");
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        r => r.at(&dir)?,
    };
    for e in entries {
        let e = e.at(&dir)?;
        let Ok(name) = e.file_name().into_string() else { continue };
        let Some((at, kept)) = time_of(&name) else { continue };
        if e.path().join("project.db").is_file() {
            out.push(Snapshot { bytes: size(&e.path())?, name, at, kept });
        }
    }
    out.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(out)
}

/// `20261229T101500Z` or `20261229T101500Z-kept` → the time in ISO 8601, and whether it is kept.
fn time_of(name: &str) -> Option<(String, bool)> {
    let (t, kept) = name.strip_suffix(KEPT).map_or((name, false), |t| (t, true));
    let digits = |r: std::ops::Range<usize>| t.get(r).filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
    if t.len() != 16 || t.as_bytes()[8] != b'T' || !t.ends_with('Z') {
        return None;
    }
    let (d, h) = (digits(0..8)?, digits(9..15)?);
    Some((format!("{}-{}-{}T{}:{}:{}Z", &d[..4], &d[4..6], &d[6..], &h[..2], &h[2..4], &h[4..]), kept))
}

fn size(dir: &Path) -> Result<u64> {
    let mut n = 0;
    for e in std::fs::read_dir(dir).at(dir)? {
        let e = e.at(dir)?;
        let m = e.metadata().at(e.path())?;
        n += if m.is_dir() { size(&e.path())? } else { m.len() };
    }
    Ok(n)
}

/// The files of a project that go into a snapshot beside the database, by their path in it.
fn files(folder: &Path, manifest: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut out = vec![(PathBuf::from(MANIFEST), std::fs::read(manifest).at(manifest)?)];
    for p in PARTS {
        let name = Path::new("templates").join(format!("{p}.html"));
        let path = folder.join(&name);
        match std::fs::read(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            r => out.push((name, r.at(path)?)),
        }
    }
    for v in view_names(folder)? {
        let name = Path::new("views").join(v);
        let path = folder.join(&name);
        out.push((name, std::fs::read(&path).at(path)?));
    }
    Ok(out)
}

/// Makes a snapshot of a project as it is saved. It may be open, also for writing. When nothing
/// has changed since the newest one, no other is made: `None`, or with `keep` the newest one, which
/// is then kept. Afterwards old ones that aren't kept are removed.
pub fn take(manifest: &Path, keep: bool) -> Result<Option<Snapshot>> {
    take_sparing(manifest, keep, None)
}

fn take_sparing(manifest: &Path, keep: bool, spare: Option<&str>) -> Result<Option<Snapshot>> {
    let path = std::path::absolute(manifest).at(manifest)?;
    let folder = path.parent().unwrap_or(&path);
    let _one_at_a_time = turn(folder)?;
    let new = folder.join("backups").join(".new");
    let _ = std::fs::remove_dir_all(&new);
    let r = make(folder, &path, &new, keep, spare);
    if r.is_err() {
        // Perhaps the disk is full.
        let _ = std::fs::remove_dir_all(&new);
    }
    r
}

fn make(folder: &Path, path: &Path, new: &Path, keep: bool, spare: Option<&str>) -> Result<Option<Snapshot>> {
    let dir = folder.join("backups");
    let mut before = files(folder, path)?;
    let newest = list(folder)?.into_iter().next();
    for n in 1.. {
        let m = Manifest::parse(&String::from_utf8_lossy(&before[0].1), path)?;
        let db = open_db(&folder.join("data").join("project.db"), &m, true)?;
        if let Some(s) = &newest {
            if is_same(&dir.join(&s.name), &m, &before, db.revision()?) {
                return if keep { mark_kept(&dir, s.clone()).map(Some) } else { Ok(None) };
            }
        }
        for d in ["templates", "views"] {
            std::fs::create_dir_all(new.join(d)).at(new)?;
        }
        db.copy_to(&new.join("project.db"))?;
        for (name, data) in &before {
            replace(&new.join(name), data)?;
        }
        let after = files(folder, path)?;
        if after == before {
            break;
        }
        if n == TRIES {
            return Err(Error::KeepsChanging(vec![path.into()]));
        }
        std::fs::remove_dir_all(new).at(new)?;
        before = after;
    }

    // Two in one second: the later one gets the next free time.
    let mut at = std::time::SystemTime::now();
    let name = loop {
        let t: String = odix_tools::iso8601(at).chars().filter(|c| !matches!(c, '-' | ':')).collect();
        if !dir.join(&t).exists() && !dir.join(format!("{t}{KEPT}")).exists() {
            break if keep { t + KEPT } else { t };
        }
        at += std::time::Duration::from_secs(1);
    };
    let to = dir.join(&name);
    rename_patiently(new, &to)?;
    let (at, kept) = time_of(&name).expect("it was just made");
    let made = Snapshot { bytes: size(&to)?, name, at, kept };
    for old in surplus(&list(folder)?) {
        if Some(old) != spare && old != made.name {
            remove_folder(&dir, old)?;
        }
    }
    Ok(Some(made))
}

/// Waits for another snapshot of this project that is being made or removed.
fn turn(folder: &Path) -> Result<std::fs::File> {
    let work = folder.join(".work");
    std::fs::create_dir_all(&work).at(&work)?;
    let path = work.join("snapshot.lock");
    let f = std::fs::File::options().create(true).truncate(false).write(true).open(&path).at(&path)?;
    f.lock().at(&path)?;
    Ok(f)
}

fn open_db(file: &Path, m: &Manifest, writable: bool) -> Result<Database> {
    Database::open(file, m.project_id, m.dictionary.key_rules(), BodyRules::new(m.dictionary.content), writable)
}

/// Whether a snapshot holds exactly this. One that can't be read doesn't.
fn is_same(snapshot: &Path, m: &Manifest, now: &[(PathBuf, Vec<u8>)], revision: u64) -> bool {
    files(snapshot, &snapshot.join(MANIFEST)).is_ok_and(|f| f == now) && open_db(&snapshot.join("project.db"), m, false).and_then(|d| d.revision()).is_ok_and(|r| r == revision)
}

fn mark_kept(dir: &Path, s: Snapshot) -> Result<Snapshot> {
    if s.kept {
        return Ok(s);
    }
    let name = format!("{}{KEPT}", s.name);
    rename_patiently(&dir.join(&s.name), &dir.join(&name))?;
    Ok(Snapshot { name, kept: true, ..s })
}

/// The snapshots that may go. `all` is newest first.
fn surplus(all: &[Snapshot]) -> Vec<&str> {
    let mut days = HashSet::new();
    let passing = all.iter().filter(|s| !s.kept).enumerate();
    passing.filter(|(i, s)| !(days.len() < DAYS && days.insert(&s.at[..10])) && *i >= NEWEST).map(|(_, s)| s.name.as_str()).collect()
}

fn remove_folder(dir: &Path, name: &str) -> Result<()> {
    // Renamed first, so that a folder with a snapshot's name is always whole.
    let old = dir.join(".old");
    let _ = std::fs::remove_dir_all(&old);
    rename_patiently(&dir.join(name), &old)?;
    std::fs::remove_dir_all(&old).at(&old)
}

fn find(folder: &Path, name: &str) -> Result<Snapshot> {
    list(folder)?.into_iter().find(|s| s.name == name).ok_or_else(|| Error::Invalid(format!("there is no snapshot {name:?}")))
}

/// Keeps a snapshot until it is removed by hand.
pub fn keep(folder: &Path, name: &str) -> Result<Snapshot> {
    let _one_at_a_time = turn(folder)?;
    mark_kept(&folder.join("backups"), find(folder, name)?)
}

pub fn remove(folder: &Path, name: &str) -> Result<()> {
    let _one_at_a_time = turn(folder)?;
    find(folder, name)?;
    remove_folder(&folder.join("backups"), name)
}

/// Puts the entries of a snapshot in place of a database that can't be used any more, and its
/// settings in place of a manifest that can't be read. What was there is moved to a folder in
/// `backups/`, which is returned. The project must be closed.
pub fn recover(manifest: &Path, name: &str) -> Result<PathBuf> {
    let path = std::path::absolute(manifest).at(manifest)?;
    let folder = path.parent().unwrap_or(&path);
    let _lock = lock(folder)?;
    let from = folder.join("backups").join(find(folder, name)?.name);
    let copy = from.join(MANIFEST);
    let (usable, m) = match ManifestFile::open(&path) {
        Ok(f) => (true, f.get().clone()),
        // A newer version's file isn't damaged.
        Err(e @ (Error::Newer(..) | Error::Requires(..))) => return Err(e),
        Err(_) => (false, ManifestFile::open(&copy)?.get().clone()),
    };
    // Only one that is whole is worth moving anything for.
    let db = open_db(&from.join("project.db"), &m, false)?;
    db.quick_check()?;
    drop(db);

    let time: String = odix_tools::now_iso8601().chars().filter(|c| !matches!(c, '-' | ':')).collect();
    let aside = (1..).map(|n| folder.join("backups").join(format!("damaged-{time}-{n}"))).find(|p| !p.exists()).expect("some number is free");
    std::fs::create_dir_all(&aside).at(&aside)?;
    let data = folder.join("data");
    std::fs::create_dir_all(&data).at(&data)?;
    // The new file is ready before the old one goes.
    let ready = data.join("project.db.new");
    std::fs::copy(from.join("project.db"), &ready).and_then(|_| std::fs::File::options().write(true).open(&ready)?.sync_all()).at(&ready)?;
    for f in ["project.db-wal", "project.db-shm", "project.db"] {
        if data.join(f).exists() {
            rename_patiently(&data.join(f), &aside.join(f))?;
        }
    }
    rename_patiently(&ready, &data.join("project.db"))?;
    if !usable {
        if path.exists() {
            rename_patiently(&path, &aside.join(path.file_name().unwrap_or_default()))?;
        }
        replace(&path, &std::fs::read(&copy).at(&copy)?)?;
    }
    Ok(aside)
}

impl Project {
    /// Goes back to a snapshot: entries, templates, views and settings. The present state becomes a
    /// snapshot first, so this can be taken back the same way.
    pub fn restore(&mut self, name: &str, job: &dyn Job) -> Result<()> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        let folder = self.folder().to_owned();
        let from = folder.join("backups").join(find(&folder, name)?.name);
        let text = from.join(MANIFEST);
        let m = Manifest::parse(&std::fs::read_to_string(&text).at(&text)?, &text)?;
        // Refused before anything is changed: another project's, a damaged one, or settings that
        // were changed outside.
        m.check_change(self.manifest())?;
        let db = open_db(&from.join("project.db"), &m, false)?;
        db.quick_check()?;
        if !self.is_manifest_current()? {
            return Err(Error::ChangedOnDisk(self.manifest_path().into()));
        }
        take_sparing(self.manifest_path(), false, Some(name))?;

        self.db_mut().replace_with(&db, job)?;
        // From here on it isn't cancelled: half of a snapshot is of no use.
        let old = files(&from, &text)?;
        let views = view_names(&folder)?.into_iter().chain(view_names(&from)?).collect::<BTreeSet<_>>();
        let parts = PARTS.into_iter().map(|p| Path::new("templates").join(format!("{p}.html"))).chain(views.into_iter().map(|v| Path::new("views").join(v)));
        for part in parts {
            let to = folder.join(&part);
            match old.iter().find(|f| f.0 == part) {
                Some((_, data)) => {
                    std::fs::create_dir_all(to.parent().unwrap_or(&folder)).at(&to)?;
                    replace(&to, data)?;
                }
                None if to.exists() => std::fs::remove_file(&to).at(&to)?,
                None => {}
            }
        }
        // The snapshot may be of the moment between the two halves of moving markup.
        self.finish_templates()?;
        self.save_manifest(m, &NoJob)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_and_one_a_day_stay() {
        let snapshot = |name: &str| {
            let (at, kept) = time_of(name).unwrap();
            Snapshot { name: name.into(), at, kept, bytes: 0 }
        };
        // Ten days with three each, one of them kept; newest first.
        let mut all = Vec::new();
        for day in (10..20).rev() {
            for hour in [18, 12, 6] {
                all.push(snapshot(&format!("202612{day}T{hour:02}0000Z{}", if (day, hour) == (12, 6) { KEPT } else { "" })));
            }
        }
        let gone = surplus(&all);
        let left: Vec<&str> = all.iter().map(|s| s.name.as_str()).filter(|n| !gone.contains(n)).collect();
        assert_eq!(left, ["20261219T180000Z", "20261219T120000Z", "20261219T060000Z", "20261218T180000Z", "20261217T180000Z", "20261216T180000Z", "20261215T180000Z", "20261212T060000Z-kept"]);
        assert_eq!(surplus(&all[..3]), Vec::<&str>::new());
        for bad in ["", "x", ".new", "20261219T180000", "20261219T1800é0Z", "damaged-20261219T180000Z-1", "20261219T180000Z-other"] {
            assert_eq!(time_of(bad), None, "{bad}");
        }
    }
}
