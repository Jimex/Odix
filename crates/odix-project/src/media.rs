//! Where a project's media are: its own folders and ZIPs, and those of the libraries it uses.

use std::path::{Path, PathBuf};

use odix_tools::job::{Job, Meter, Phase};
use odix_tools::resources::{self, ResReport, ZipPacker};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::error::{At, Error, Result};
use crate::library::LibraryFile;
use crate::manifest::{as_file_name, ManifestFile, Resource, ResourceKind};
use crate::path::resolve;

/// One folder or ZIP of media.
#[derive(Clone, Debug)]
pub struct Part {
    pub path: PathBuf,
    pub is_zip: bool,
    /// Its path in the manifest it comes from, the project's or a library's.
    pub name: String,
    /// Whether it is in a library.
    pub shared: bool,
    /// The files and folders the project takes; all when missing.
    pub(crate) only: Option<Vec<String>>,
}

impl Part {
    /// Whether the project takes the file with this path.
    pub fn takes(&self, path: &str) -> bool {
        self.only.as_ref().is_none_or(|v| v.iter().any(|o| covers(o, path)))
    }

    /// The paths of the files in it, also of those the project doesn't take. A folder that doesn't
    /// exist has none, because Git keeps no empty folders.
    pub fn all_names(&self) -> Result<Vec<String>> {
        if !self.is_zip && !self.path.exists() {
            return Ok(Vec::new());
        }
        Ok(resources::member_names(&self.path)?)
    }

    /// The paths of the files the project takes from it.
    pub fn names(&self) -> Result<Vec<String>> {
        let mut v = self.all_names()?;
        v.retain(|n| self.takes(n));
        Ok(v)
    }

    /// Whether it is missing and that needs repair. `resources` may be missing: it is there from
    /// the start, and Git keeps no empty folders.
    pub fn is_missing(&self) -> bool {
        !self.path.exists() && (self.is_zip || self.name != "resources")
    }
}

/// Whether an item of `only` is this file, or a folder it is in.
pub fn covers(item: &str, path: &str) -> bool {
    if item.ends_with('/') { path.starts_with(item) } else { path == item }
}

/// Opens the library a source of the project in `folder` names.
pub fn library(folder: &Path, r: &Resource) -> Result<LibraryFile> {
    let path = resolve(folder, &r.path);
    let no = |why: String| Err(Error::Library(path.clone(), why));
    match LibraryFile::open(&path) {
        Ok(l) if Some(l.get().library_id) == r.id => Ok(l),
        Ok(l) => no(format!("another library is there, {:?} (its library_id is {})", l.get().name, l.get().library_id)),
        Err(Error::Io(_, e)) if e.kind() == std::io::ErrorKind::NotFound => no("there is no such file".into()),
        Err(Error::NotAProject(_, why)) => no(why),
        Err(e) => no(e.to_string()),
    }
}

/// The folders and ZIPs a source of the project in `folder` stands for, in search order.
pub fn parts(folder: &Path, r: &Resource) -> Result<Vec<Part>> {
    let part = |folder: &Path, r: &Resource, shared, only| Part { path: folder.join(&r.path), is_zip: r.kind == ResourceKind::Zip, name: r.path.clone(), shared, only };
    if r.kind != ResourceKind::Library {
        return Ok(vec![part(folder, r, false, None)]);
    }
    let l = library(folder, r)?;
    let only: Option<Vec<String>> = r.only.as_ref().map(|v| v.iter().map(|s| s.nfc().collect()).collect());
    let home = l.path.parent().unwrap_or(folder);
    Ok(l.get().resources.iter().map(|r| part(home, r, true, only.clone())).collect())
}

/// Packs what the project takes into a resource ZIP. `None`, and no file, when that is nothing and
/// the project has no ZIP: `convert` packs an empty one too.
pub(crate) fn pack(parts: &[Part], out: &Path, uuid: &str, job: &dyn Job) -> Result<Option<ResReport>> {
    let r = pack_all(parts, out, uuid, job)?;
    if r.members > 0 || parts.iter().any(|p| p.is_zip && !p.shared) {
        return Ok(Some(r));
    }
    std::fs::remove_file(out).at(out)?;
    Ok(None)
}

/// Whether [`pack`] makes a ZIP of these.
pub(crate) fn any(parts: &[Part]) -> Result<bool> {
    for p in parts {
        if p.is_zip && !p.shared || !p.names()?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn pack_all(parts: &[Part], out: &Path, uuid: &str, job: &dyn Job) -> Result<ResReport> {
    let mut meter = Meter::new(job, Phase::Resources, None)?;
    let mut z = ZipPacker::create(out)?;
    for p in parts {
        // As in `all_names`: a folder may be missing, a ZIP may not.
        if p.is_zip || p.path.exists() {
            z.add_source_if(&p.path, &|n| p.takes(n), &mut meter)?;
        }
    }
    meter.finish();
    Ok(z.finish(Some(uuid))?)
}

/// The name of a new ZIP in `packages/`: `name.zip`, or `name 2.zip`, …
pub(crate) fn free_name(packages: &Path, name: &str) -> String {
    let nth = |n: usize| if n == 1 { format!("{name}.zip") } else { format!("{name} {n}.zip") };
    (1..).map(nth).find(|n| !packages.join(n).exists()).expect("some name is free")
}

/// Packs what a project takes from a library into a new ZIP in the project's `packages/`, and
/// returns the source to put in the library's place. A build is the same with either.
pub fn own_copy(manifest: &Path, library_id: Uuid, job: &dyn Job) -> Result<Resource> {
    let file = ManifestFile::open(manifest)?;
    let (m, folder) = (file.get(), manifest.parent().unwrap_or(manifest));
    let link = m.library(library_id).ok_or_else(|| Error::Invalid(format!("the project doesn't use the library {library_id}")))?;
    let name = as_file_name(&library(folder, link)?.get().name);
    let parts = parts(folder, link)?;
    let mut any = false;
    for p in &parts {
        any = any || !p.names()?.is_empty();
    }
    if !any {
        return Err(Error::Invalid(format!("the project takes no file from the library {name:?}, so there is nothing to copy")));
    }
    let packages = folder.join("packages");
    std::fs::create_dir_all(&packages).at(&packages)?;
    let name = free_name(&packages, &name);
    pack_all(&parts, &packages.join(&name), &m.dictionary.uuid.to_string(), job).inspect_err(|_| {
        // Only goes when it is empty, as when it was made here.
        let _ = std::fs::remove_dir(&packages);
    })?;
    Ok(Resource::new(ResourceKind::Zip, &format!("packages/{name}")))
}
