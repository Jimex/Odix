#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use odix_tools::job::Job;

use odix_project::{Edit, EntryStatus, Manifest, Mode, Project, Target, Uuid};

/// A folder under the system temp folder, deleted on drop.
pub struct Dir(PathBuf);

impl Dir {
    pub fn new() -> Dir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!("odix-project-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }

    pub fn project(&self) -> Project {
        Project::create(&self.0.join("p"), Manifest::new("example", "Example")).unwrap()
    }

    pub fn open(&self, mode: Mode) -> odix_project::Result<Project> {
        Project::open(&self.0.join("p/example.odixproj"), mode)
    }

    /// Direct access to the closed project's database.
    pub fn sqlite(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.0.join("p/data/project.db")).unwrap()
    }
}

impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn add(uid: Uuid, headword: &str, text: &str) -> Edit {
    Edit::AddEntry { uid, headword: headword.into(), text: text.into(), status: EntryStatus::None }
}

pub fn redirect(uid: Uuid, key: &str, target: Target) -> Edit {
    Edit::AddRedirect { uid, key: key.into(), target }
}

pub fn ids<const N: usize>() -> [Uuid; N] {
    std::array::from_fn(|_| Uuid::now_v7())
}

/// Everything in the given tables, by row.
pub fn dump(c: &rusqlite::Connection, tables: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for t in tables {
        let mut s = c.prepare(&format!("SELECT * FROM {t} ORDER BY 1, 2")).unwrap();
        let n = s.column_count();
        let rows = s.query_map([], |r| (0..n).map(|i| r.get::<_, rusqlite::types::Value>(i)).collect::<Result<Vec<_>, _>>()).unwrap();
        out.extend(rows.map(|r| format!("{t} {:?}", r.unwrap())));
    }
    out
}

/// Every file and folder under `dir`, by its path in it, without the locks and caches in `.work`.
pub fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            let name = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                if !name.ends_with(".work") {
                    out.insert(name, Vec::new());
                    dirs.push(p);
                }
            } else {
                out.insert(name, std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

/// Writes files, making the folders they need.
pub fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// A job that is cancelled at its check number `n`, counted from 0.
pub struct CancelAt(AtomicU64);

impl CancelAt {
    pub fn new(n: u64) -> CancelAt {
        CancelAt(AtomicU64::new(n))
    }
}

impl Job for CancelAt {
    fn is_cancelled(&self) -> bool {
        self.0.fetch_sub(1, Ordering::Relaxed) == 0
    }
}
