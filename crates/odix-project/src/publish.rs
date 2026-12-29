//! Publishing: a finished build is copied to a new folder in one the author chose. The build is
//! made and checked before, by [`crate::build::build`] with `check`.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use odix_tools::job::{self, Job, Meter, Phase};

use crate::build::{rename_patiently, Generation};
use crate::error::{At, Error, Result};
use crate::manifest::{ManifestFile, ResourceKind};
use crate::media;
use crate::project::take_lock;
use crate::update::free_space;

/// How much is copied at once, and the unit of progress.
const PIECE: usize = 1 << 20;

/// Copies a numbered build of the project with this manifest to a new folder in `to`, such as
/// `example 2026-12-29` for the build `example.odix` and `day`. Nothing that is in `to` changes.
/// The new folder appears with all its files or not at all.
pub fn publish(manifest: &Path, built: &Generation, to: &Path, day: &str, job: &dyn Job) -> Result<Generation> {
    let manifest = std::path::absolute(manifest).at(manifest)?;
    let folder = manifest.parent().unwrap_or(&manifest);
    let file = ManifestFile::open(&manifest)?;
    if day.is_empty() || !day.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return Err(Error::Invalid(format!("{day:?} is not a date")));
    }
    let real = |p: &Path| std::fs::canonicalize(p).at(p);
    let at = real(to)?;
    if !at.is_dir() {
        return Err(Error::Invalid(format!("{} is not a folder", to.display())));
    }
    // What is in one of these could be taken for media, and be in the next build.
    if at.starts_with(real(folder)?) {
        return Err(Error::Invalid(format!("{} is in the project's own folder; choose one outside it", to.display())));
    }
    for r in file.get().resources.iter().filter(|r| r.kind == ResourceKind::Library) {
        let library = media::library(folder, r).ok().and_then(|l| real(l.path.parent()?).ok());
        if library.is_some_and(|l| at.starts_with(l)) {
            return Err(Error::Invalid(format!("{} is in the folder of a library the project uses; choose one outside it", to.display())));
        }
    }

    // No build removes the files while this holds the lock.
    let _lock = take_lock(folder, "build.lock", Error::Building)?;
    let sources: Vec<&PathBuf> = std::iter::once(&built.odix).chain(&built.zip).collect();
    let mut size = 0;
    for s in &sources {
        size += match std::fs::metadata(s) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Error::BuildGone(s.to_path_buf())),
            m => m.at(s.as_path())?.len(),
        };
    }
    let Some(stem) = built.odix.file_stem().map(|s| s.to_string_lossy().into_owned()) else { return Err(Error::BuildGone(built.odix.clone())) };

    // Only this project uses the name, so what is there was left when it was stopped.
    let new = Unfinished(to.join(format!(".odix-{}.new", file.get().project_id)));
    if new.0.exists() {
        std::fs::remove_dir_all(&new.0).at(&new.0)?;
    }
    let free = free_space(to)?;
    if free < size {
        return Err(Error::DiskSpace(to.into(), size, free));
    }
    std::fs::create_dir(&new.0).at(&new.0)?;
    let pieces = sources.iter().map(|s| std::fs::metadata(s).map_or(0, |m| m.len().div_ceil(PIECE as u64))).sum();
    let copy_of = |s: &Path| new.0.join(s.file_name().unwrap_or_default());
    let mut meter = Meter::new(job, Phase::Write, Some(pieces))?;
    for s in &sources {
        copy(s, &copy_of(s), &mut meter)?;
    }
    meter.finish();
    let mut meter = Meter::new(job, Phase::Verify, Some(pieces))?;
    for s in &sources {
        compare(s, &copy_of(s), &mut meter)?;
    }
    meter.finish();
    // From here on the job can't be cancelled.
    job::check(job)?;
    let mut target = to.join(format!("{stem} {day}"));
    let mut n = 1;
    while std::fs::symlink_metadata(&target).is_ok() {
        n += 1;
        target = to.join(format!("{stem} {day} ({n})"));
    }
    rename_patiently(&new.0, &target)?;
    let moved = |s: &PathBuf| target.join(s.file_name().unwrap_or_default());
    Ok(Generation { number: None, odix: moved(&built.odix), zip: built.zip.as_ref().map(moved) })
}

/// The folder a publication is made in, deleted when it wasn't finished.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads until `buf` is full or the file ends.
fn fill(f: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(m) => n += m,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn copy(from: &Path, to: &Path, meter: &mut Meter) -> Result<()> {
    let mut a = File::open(from).at(from)?;
    let mut b = File::create_new(to).at(to)?;
    let mut buf = vec![0; PIECE];
    loop {
        let n = fill(&mut a, &mut buf).at(from)?;
        if n == 0 {
            break;
        }
        b.write_all(&buf[..n]).at(to)?;
        meter.add(1)?;
    }
    b.sync_all().at(to)
}

fn compare(from: &Path, to: &Path, meter: &mut Meter) -> Result<()> {
    let (mut a, mut b) = (File::open(from).at(from)?, File::open(to).at(to)?);
    let (mut x, mut y) = (vec![0; PIECE], vec![0; PIECE]);
    loop {
        let (n, m) = (fill(&mut a, &mut x).at(from)?, fill(&mut b, &mut y).at(to)?);
        if x[..n] != y[..m] {
            return Err(Error::Io(to.into(), std::io::Error::other("the copy is not the same as the build; the disk may be faulty")));
        }
        if n == 0 {
            return Ok(());
        }
        meter.add(1)?;
    }
}
