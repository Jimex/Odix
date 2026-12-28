//! A project's folder: creating, opening and locking it.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

use odix_tools::job::{Job, NoJob};

use crate::db::Database;
use crate::error::{At, Error, Result};
use crate::manifest::{Manifest, ManifestFile, EXTENSION};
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
        let folder = std::path::absolute(folder).at(folder)?;
        let existed = folder.exists();
        if existed && std::fs::read_dir(&folder).at(&folder)?.next().is_some() {
            return Err(Error::Exists(folder));
        }
        std::fs::create_dir_all(&folder).at(&folder)?;
        Project::fill(&folder, manifest).inspect_err(|_| {
            // The folder was empty, so all that is in it was made here.
            for d in ["data", ".work"] {
                let _ = std::fs::remove_dir_all(folder.join(d));
            }
            if !existed {
                let _ = std::fs::remove_dir(&folder);
            }
        })
    }

    fn fill(folder: &Path, manifest: Manifest) -> Result<Project> {
        let lock = Some(lock(folder)?);
        let data = folder.join("data");
        std::fs::create_dir_all(&data).at(&data)?;
        let db = Database::create(&data.join("project.db"), manifest.project_id, manifest.dictionary.key_rules(), BodyRules::new(manifest.dictionary.content))?;
        // Last: it makes the folder a project.
        let manifest = ManifestFile::create(&folder.join(format!("{}.{EXTENSION}", manifest.file_name)), manifest)?;
        Ok(Project { folder: folder.into(), manifest, db, lock })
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
    pub fn save_manifest(&mut self, manifest: Manifest, job: &dyn Job) -> Result<()> {
        if !self.is_writable() {
            return Err(Error::ReadOnly);
        }
        self.manifest.save(manifest)?;
        let d = &self.manifest.get().dictionary;
        self.db.set_rules(d.key_rules(), BodyRules::new(d.content), job)
    }
}

/// The writer's lock. It ends with the process, so a crash leaves nothing to clean up.
fn lock(folder: &Path) -> Result<File> {
    let work = folder.join(".work");
    std::fs::create_dir_all(&work).at(&work)?;
    let path = work.join("lock");
    let f = File::options().create(true).truncate(false).write(true).open(&path).at(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(TryLockError::WouldBlock) => Err(Error::Locked(folder.into())),
        Err(TryLockError::Error(e)) => Err(Error::Io(path, e)),
    }
}
