#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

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
