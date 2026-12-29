//! An open Solution, saved or not.

use std::path::{Path, PathBuf};

use odix_project::file::Stored;
use odix_project::library::{self, LibraryFile};
use odix_project::manifest::ManifestFile;
use odix_project::path::{absolute, relative, resolve};
use odix_project::{Document, Error, Library, Manifest, Result, Uuid};

use crate::solution::{Group, Item, Solution, DICTIONARY, LIBRARY};

/// Whether a project or library of a Solution can be used. One that can't stays in the list.
#[derive(Debug)]
pub enum State {
    Available(Box<Manifest>),
    /// A library that can be used.
    Library(Box<Library>),
    /// There is no file at its path.
    Missing,
    /// Another project or library is at its path; this is that one's id.
    Other(Uuid),
    /// A kind of project this version doesn't know.
    UnknownKind,
    /// Its file can't be read or used.
    Unusable(Error),
}

/// An open Solution. Changes are kept in memory until [`Workspace::save`].
#[derive(Clone, Debug)]
pub struct Workspace {
    solution: Solution,
    /// The file; `None` for one that was never saved. Its projects have absolute paths.
    file: Option<Stored<Solution>>,
}

impl Workspace {
    /// A new, unsaved Solution.
    pub fn new(name: &str) -> Workspace {
        Workspace { solution: Solution::new(name), file: None }
    }

    pub fn open(path: &Path) -> Result<Workspace> {
        let file = Stored::<Solution>::open(&absolute(path)?)?;
        Ok(Workspace { solution: file.get().clone(), file: Some(file) })
    }

    /// An unsaved Solution around one project, for opening a project alone.
    pub fn around(manifest: &Path) -> Result<Workspace> {
        let title = ManifestFile::open(&absolute(manifest)?)?.get().dictionary.title.clone();
        let mut w = Workspace::new(&title);
        w.add(manifest, None)?;
        Ok(w)
    }

    pub fn solution(&self) -> &Solution {
        &self.solution
    }

    /// The Solution's file, once it was saved.
    pub fn path(&self) -> Option<&Path> {
        self.file.as_ref().map(|f| f.path.as_path())
    }

    /// Whether there is something to save.
    pub fn is_changed(&self) -> bool {
        self.file.as_ref().is_none_or(|f| *f.get() != self.solution)
    }

    /// Whether the file still is what was last read or saved here. So is a Solution without one.
    pub fn is_current(&self) -> Result<bool> {
        self.file.as_ref().map_or(Ok(true), Stored::is_current)
    }

    /// Changes names, groups, order or settings; nothing changes when the result isn't valid.
    pub fn edit(&mut self, f: impl FnOnce(&mut Solution)) -> Result<()> {
        let mut s = self.solution.clone();
        f(&mut s);
        s.check()?;
        self.solution = s;
        Ok(())
    }

    /// Changes the list, and then puts the projects in the order a tree shows them: in each group
    /// first the groups in it, then its projects. So what is shown and what is built agree.
    fn edit_list(&mut self, f: impl FnOnce(&mut Solution)) -> Result<()> {
        self.edit(f)?;
        let Solution { groups, projects, .. } = &mut self.solution;
        let place = |group: &Option<String>| {
            let mut path = vec![usize::MAX];
            let mut up = group.as_ref();
            // `edit` has made sure that this ends.
            while let Some(i) = up.and_then(|id| groups.iter().position(|g| g.id == *id)) {
                path.insert(0, i);
                up = groups[i].parent.as_ref();
            }
            path
        };
        projects.sort_by_cached_key(|p| place(&p.group));
        Ok(())
    }

    /// Adds a project or a library at the end of its group and returns its id. Its files aren't
    /// touched.
    pub fn add(&mut self, manifest: &Path, group: Option<&str>) -> Result<Uuid> {
        let target = absolute(manifest)?;
        let kind = if is_library(&target) { LIBRARY } else { DICTIONARY };
        let id = id_of(kind, &target)?;
        let path = self.path_to(self.folder(), &target)?;
        let item = Item { id, kind: kind.into(), path, group: group.map(str::to_owned), build_all: kind == DICTIONARY, unknown: Default::default() };
        self.edit_list(|s| s.projects.push(item))?;
        Ok(id)
    }

    /// Takes a project or library off the list. Its files stay as they are.
    pub fn remove(&mut self, id: Uuid) -> Result<()> {
        self.solution.project(id).ok_or(Error::NotFound(id))?;
        self.edit(|s| s.projects.retain(|p| p.id != id))
    }

    /// Says where a project or library is now, after its folder was moved.
    pub fn locate(&mut self, id: Uuid, manifest: &Path) -> Result<()> {
        let kind = &self.solution.project(id).ok_or(Error::NotFound(id))?.kind;
        let target = absolute(manifest)?;
        let found = id_of(kind, &target)?;
        if found != id {
            let (what, field) = if kind == LIBRARY { ("library", "library_id") } else { ("project", "project_id") };
            return Err(Error::Invalid(format!("{} is another {what} (its {field} is {found}, not {id})", target.display())));
        }
        let path = self.path_to(self.folder(), &target)?;
        self.edit(|s| s.projects.iter_mut().filter(|p| p.id == id).for_each(|p| p.path.clone_from(&path)))
    }

    /// Puts a project into a group (or none), before another project in it or at its end.
    pub fn move_project(&mut self, id: Uuid, group: Option<&str>, before: Option<Uuid>) -> Result<()> {
        let mut projects = self.solution.projects.clone();
        let at = |v: &[Item], id| v.iter().position(|p| p.id == id).ok_or(Error::NotFound(id));
        if before == Some(id) {
            return Err(Error::Invalid("a project can't be put before itself".into()));
        }
        let mut item = projects.remove(at(&projects, id)?);
        item.group = group.map(str::to_owned);
        let to = before.map_or(Ok(projects.len()), |b| at(&projects, b))?;
        projects.insert(to, item);
        self.edit_list(|s| s.projects = projects)
    }

    /// Adds a group and returns its id.
    pub fn add_group(&mut self, name: &str, parent: Option<&str>) -> Result<String> {
        let id = Uuid::now_v7().to_string();
        let group = Group { id: id.clone(), name: name.into(), parent: parent.map(str::to_owned), unknown: Default::default() };
        self.edit(|s| s.groups.push(group))?;
        Ok(id)
    }

    /// Puts a group into another one (or none), before a group in it or after them all.
    pub fn move_group(&mut self, id: &str, parent: Option<&str>, before: Option<&str>) -> Result<()> {
        let mut groups = self.solution.groups.clone();
        let at = |v: &[Group], id: &str| v.iter().position(|g| g.id == id).ok_or_else(|| Error::Invalid(format!("no group {id:?}")));
        if before == Some(id) {
            return Err(Error::Invalid("a group can't be put before itself".into()));
        }
        let mut group = groups.remove(at(&groups, id)?);
        group.parent = parent.map(str::to_owned);
        let to = before.map_or(Ok(groups.len()), |b| at(&groups, b))?;
        groups.insert(to, group);
        self.edit_list(|s| s.groups = groups)
    }

    /// Removes a group. What was in it moves to the group around it.
    pub fn remove_group(&mut self, id: &str) -> Result<()> {
        let Some(g) = self.solution.groups.iter().find(|g| g.id == id) else { return Err(Error::Invalid(format!("no group {id:?}"))) };
        let up = g.parent.clone();
        self.edit_list(|s| {
            s.groups.retain(|g| g.id != id);
            let inside = s.groups.iter_mut().map(|g| &mut g.parent).chain(s.projects.iter_mut().map(|p| &mut p.group));
            inside.filter(|g| g.as_deref() == Some(id)).for_each(|g| g.clone_from(&up));
        })
    }

    /// Where the file of a project or library should be.
    pub fn manifest_path(&self, item: &Item) -> PathBuf {
        resolve(self.folder().unwrap_or(Path::new("")), &item.path)
    }

    /// Looks whether a project or library can be used.
    pub fn state(&self, item: &Item) -> State {
        let path = self.manifest_path(item);
        let found = match item.kind.as_str() {
            DICTIONARY => ManifestFile::open(&path).map(|f| (f.get().project_id, State::Available(Box::new(f.get().clone())))),
            LIBRARY => LibraryFile::open(&path).map(|f| (f.get().library_id, State::Library(Box::new(f.get().clone())))),
            _ => return State::UnknownKind,
        };
        match found {
            Ok((id, state)) if id == item.id => state,
            Ok((id, _)) => State::Other(id),
            Err(Error::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound => State::Missing,
            Err(e) => State::Unusable(e),
        }
    }

    /// Saves changes to the Solution's file, unless another program changed it in the meantime.
    pub fn save(&mut self) -> Result<()> {
        match &mut self.file {
            Some(f) => f.save(self.solution.clone()),
            None => Err(Error::Invalid("the Solution has no file yet".into())),
        }
    }

    /// Saves to a new file, from which the paths to the projects then start.
    pub fn save_as(&mut self, path: &Path) -> Result<()> {
        let path = absolute(path)?;
        let mut s = self.solution.clone();
        for p in &mut s.projects {
            p.path = self.path_to(path.parent(), &self.manifest_path(p))?;
        }
        self.file = Some(Stored::create(&path, s.clone())?);
        self.solution = s;
        Ok(())
    }

    fn folder(&self) -> Option<&Path> {
        self.path().and_then(Path::parent)
    }

    fn path_to(&self, folder: Option<&Path>, target: &Path) -> Result<String> {
        relative(folder.unwrap_or(Path::new("")), target)
    }
}

fn is_library(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(library::EXTENSION))
}

/// The id in the file of a project or library.
fn id_of(kind: &str, path: &Path) -> Result<Uuid> {
    Ok(if kind == LIBRARY { LibraryFile::open(path)?.get().library_id } else { ManifestFile::open(path)?.get().project_id })
}
