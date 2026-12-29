//! A project's folder: creating, opening and locking it.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use odix_tools::job::{Job, NoJob};
use odix_tools::templates::{self, PARTS};

use crate::build::read_templates;
use crate::db::Database;
use crate::error::{At, Error, Result};
use crate::file::{replace, Document};
use crate::manifest::{Manifest, ManifestFile, EXTENSION};
use crate::snapshot;
use crate::text::BodyRules;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Read,
    /// Only one program at a time can have a project open like this.
    Write,
}

/// An open project.
pub struct Project {
    folder: PathBuf,
    manifest: ManifestFile,
    // Before the lock: fields are dropped in this order, so the database is closed first.
    db: Database,
    lock: Option<File>,
}

impl Project {
    /// Makes a project without entries, open for writing. The folder must be empty or not exist yet.
    pub fn create(folder: &Path, manifest: Manifest) -> Result<Project> {
        manifest.check()?;
        in_new_folder(folder, |folder| {
            let lock = lock(folder)?;
            let data = folder.join("data");
            std::fs::create_dir_all(&data).at(&data)?;
            let db = Database::create(&data.join("project.db"), manifest.project_id, manifest.dictionary.key_rules(), BodyRules::new(manifest.dictionary.content))?;
            Project::finish(folder, manifest, db, lock)
        })
    }

    /// Writes the manifest, which makes the folder a project.
    pub(crate) fn finish(folder: &Path, manifest: Manifest, db: Database, lock: File) -> Result<Project> {
        let manifest = ManifestFile::create(&folder.join(format!("{}.{EXTENSION}", manifest.file_name)), manifest)?;
        Ok(Project { folder: folder.into(), manifest, db, lock: Some(lock) })
    }

    /// Opens a project by its manifest.
    pub fn open(manifest: &Path, mode: Mode) -> Result<Project> {
        Project::open_with(manifest, mode, &NoJob)
    }

    /// Opens a project. Opening for writing computes the keys and hashes again if the manifest's
    /// rules were changed outside; `job` can follow and cancel that.
    pub fn open_with(manifest: &Path, mode: Mode, job: &dyn Job) -> Result<Project> {
        let path = std::path::absolute(manifest).at(manifest)?;
        let folder = path.parent().unwrap_or(&path).to_owned();
        ManifestFile::open(&path)?;
        let lock = if mode == Mode::Write { Some(lock(&folder)?) } else { None };
        // Read again under the lock: another writer may have saved it just before.
        let manifest = ManifestFile::open(&path)?;
        let d = &manifest.get().dictionary;
        let (keys, body) = (d.key_rules(), BodyRules::new(d.content));
        let file = folder.join("data").join("project.db");
        if !file.is_file() {
            return Err(Error::NotAProject(path, "data/project.db is missing".into()));
        }
        let mut db = Database::open(&file, manifest.get().project_id, keys.clone(), body.clone(), mode == Mode::Write)?;
        if mode == Mode::Write {
            if db.is_older()? {
                // Older programs can use the copy, but not what is made of the project now.
                snapshot::take(&path, true)?;
                db.migrate()?;
            }
            db.set_rules(keys, body, job)?;
        }
        Ok(Project { folder, manifest, db, lock })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn manifest_path(&self) -> &Path {
        &self.manifest.path
    }

    pub fn manifest(&self) -> &Manifest {
        self.manifest.get()
    }

    /// Whether the manifest's file still is what this project was opened with or last saved.
    pub fn is_manifest_current(&self) -> Result<bool> {
        self.manifest.is_current()
    }

    /// Reads the manifest again after it was changed outside, and takes over its rules.
    pub fn reload_manifest(&mut self, job: &dyn Job) -> Result<()> {
        let new = ManifestFile::open(self.manifest_path())?;
        new.get().check_change(self.manifest())?;
        self.manifest = new;
        if !self.is_writable() {
            return Ok(());
        }
        let d = &self.manifest.get().dictionary;
        self.db.set_rules(d.key_rules(), BodyRules::new(d.content), job)
    }

    /// Saves a template part, unless its file no longer holds `old`, which is what
    /// [`crate::build::read_templates`] gave. An empty part has no file. Returns the part as it is
    /// read from now on: without line breaks at its end.
    pub fn save_template(&self, part: &str, old: &str, new: &str) -> Result<String> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        let name = PARTS.into_iter().find(|p| *p == part).ok_or_else(|| Error::Invalid(format!("there is no template {part:?}")))?;
        let dir = self.folder.join("templates");
        let path = dir.join(format!("{name}.html"));
        if templates::part(&read_templates(&self.folder)?, name) != old {
            return Err(Error::ChangedOnDisk(path));
        }
        let new = new.trim_end_matches(['\r', '\n']);
        if new.is_empty() {
            if path.exists() {
                std::fs::remove_file(&path).at(&path)?;
            }
        } else {
            std::fs::create_dir_all(&dir).at(&dir)?;
            // Reading drops one byte-order mark, so a part that starts with one gets a second.
            let bom = if new.starts_with('\u{feff}') { "\u{feff}" } else { "" };
            replace(&path, format!("{bom}{new}\n").as_bytes())?;
        }
        Ok(new.into())
    }

    pub fn is_writable(&self) -> bool {
        self.lock.is_some()
    }

    pub fn db(&self) -> &Database {
        &self.db
    }

    pub fn db_mut(&mut self) -> &mut Database {
        &mut self.db
    }

    /// Saves changed settings and, if they change the rules for keys or text, computes those
    /// again. When only that fails or is cancelled, the settings are saved all the same, and the
    /// next save or opening for writing finishes the work.
    pub fn save_manifest(&mut self, mut manifest: Manifest, job: &dyn Job) -> Result<()> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        manifest.settle();
        self.manifest.save(manifest)?;
        let d = &self.manifest.get().dictionary;
        self.db.set_rules(d.key_rules(), BodyRules::new(d.content), job)
    }
}

/// Fills a folder that is empty or doesn't exist yet. When that fails, it is left as it was.
pub(crate) fn in_new_folder<T>(folder: &Path, fill: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let folder = std::path::absolute(folder).at(folder)?;
    let existed = folder.exists();
    if existed && std::fs::read_dir(&folder).at(&folder)?.next().is_some() {
        return Err(Error::Exists(folder));
    }
    std::fs::create_dir_all(&folder).at(&folder)?;
    fill(&folder).inspect_err(|_| {
        // The folder was empty, so all that is in these was made here.
        for d in ["data", "templates", "resources", "packages", "user", ".work"] {
            let _ = std::fs::remove_dir_all(folder.join(d));
        }
        if !existed {
            let _ = std::fs::remove_dir(&folder);
        }
    })
}

/// The writer's lock. It ends with the process, so a crash leaves nothing to clean up.
pub(crate) fn lock(folder: &Path) -> Result<File> {
    take_lock(folder, "lock", Error::Locked)
}

/// Takes one of the locks in `.work/`, or fails with `held` at once.
pub(crate) fn take_lock(folder: &Path, name: &str, held: fn(PathBuf) -> Error) -> Result<File> {
    let work = folder.join(".work");
    std::fs::create_dir_all(&work).at(&work)?;
    let path = work.join(name);
    let f = File::options().create(true).truncate(false).write(true).open(&path).at(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => Err(held(folder.into())),
        Err(TryLockError::Error(e)) => Err(Error::Io(path, e)),
    }
}
