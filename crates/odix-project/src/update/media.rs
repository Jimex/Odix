//! The media that belong to a source: which of them the project needs, and packing those.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use odix_core::Odix;
use odix_tools::job::{Job, Meter, Phase};
use odix_tools::links::clean_path;
use odix_tools::merge::resource_zips;
use odix_tools::resources::{self, safe_member_name, sum, Sum, ZipPacker};
use unicode_normalization::UnicodeNormalization;

use super::Comparison;
use crate::error::{At, Result};
use crate::import::{first_of, Kind};
use crate::manifest::{Manifest, ResourceKind};
use crate::media::{parts, Part};
use crate::project::Project;

/// Where a source's media are. The first file of a name wins.
#[derive(Clone, Debug)]
enum Found {
    /// A file beside it.
    Loose(String, PathBuf),
    /// An MDD file or a ZIP.
    Pack(PathBuf),
}

/// What the media of a source would change. Two files are the same when their size and CRC-32 are.
#[derive(Clone, Debug, Default)]
pub struct Media {
    /// Files the project doesn't have.
    pub added: Vec<String>,
    /// Files the project has with other bytes, where the newer version's are used from now on.
    pub replaced: Vec<String>,
    /// Files the project has with other bytes and goes on using: those of another dictionary, and
    /// where the author put one of their own before the package of the earlier version.
    pub kept: Vec<String>,
    /// Those to pack.
    take: HashSet<String>,
    from: Vec<Found>,
    /// For a newer version, the packages of the earlier ones.
    packages: Vec<String>,
    /// About how many bytes the ZIP takes, at most.
    pub(super) size: u64,
}

fn sources(files: &[PathBuf]) -> Result<Vec<Found>> {
    let (first, kind) = first_of(files)?;
    let mut out = Vec::new();
    match kind {
        Kind::Patch => {}
        Kind::Odix => out.extend(resource_zips(first, &Odix::open(first).map_err(anyhow::Error::from)?).into_iter().map(Found::Pack)),
        Kind::Mdx | Kind::Text => {
            out.extend(resources::loose_files(first).into_iter().map(|p| Found::Loose(clean_path(&p.file_name().unwrap_or_default().to_string_lossy()).nfc().collect(), p)));
            out.extend(resources::mdx_resources(first).into_iter().map(Found::Pack));
        }
    }
    Ok(out)
}

pub(super) fn has_any(files: &[PathBuf]) -> Result<bool> {
    Ok(!sources(files)?.is_empty())
}

impl Found {
    fn names(&self) -> Result<Vec<String>> {
        match self {
            Found::Loose(name, _) => Ok(vec![name.clone()]),
            Found::Pack(p) => Ok(resources::member_names(p)?),
        }
    }

    fn sums(&self, want: &dyn Fn(&str) -> bool, meter: &mut Meter) -> Result<HashMap<String, Sum>> {
        Ok(match self {
            Found::Loose(name, p) if want(name) => HashMap::from([(name.clone(), sum(&std::fs::read(p).at(p)?))]),
            Found::Loose(..) => HashMap::new(),
            Found::Pack(p) => resources::sums(p, want, meter)?,
        })
    }

    fn size(&self, want: &dyn Fn(&str) -> bool) -> Result<u64> {
        Ok(match self {
            Found::Loose(name, p) => if want(name) { std::fs::metadata(p).at(p)?.len() } else { 0 },
            Found::Pack(p) => resources::packed_size(p, want)?,
        })
    }
}

/// Where a newer version's package goes: before those of the earlier ones, or last.
fn place(m: &Manifest, packages: &[String]) -> usize {
    m.resources.iter().position(|r| r.kind == ResourceKind::Zip && packages.contains(&r.path)).unwrap_or(m.resources.len())
}

/// The first of several parts that has each name.
fn first_with<'a>(names: impl Iterator<Item = (usize, &'a [String])>) -> HashMap<&'a str, usize> {
    let mut out = HashMap::new();
    for (i, names) in names {
        names.iter().for_each(|n| {
            out.entry(n.as_str()).or_insert(i);
        });
    }
    out
}

impl Comparison {
    /// Compares the media that belong to the source, so that [`Project::update`] imports what the
    /// project needs of them, in a new ZIP in `packages/`. It does nothing when there are none.
    pub fn compare_media(&mut self, p: &Project, job: &dyn Job) -> Result<()> {
        if !self.has_media {
            return Ok(());
        }
        let m = p.manifest();
        let mut out = Media { from: sources(&self.files)?, ..Default::default() };
        let newer = self.follows.is_some();
        if let Some(f) = self.follows {
            let (imports, made_by) = (p.db().imports()?, p.db().made_by()?);
            for n in super::line_of(&imports, f) {
                let noted = imports.iter().find(|i| i.number == n).and_then(|i| i.package.clone());
                // The first import didn't always note it.
                out.packages.extend(noted.or_else(|| (Some(n) == made_by).then(|| format!("packages/{}", resources::res_zip_name(&m.file_name)))));
            }
        }
        let place = if newer { place(m, &out.packages) } else { m.resources.len() };

        let mut here: Vec<(usize, Part)> = Vec::new();
        for (i, r) in m.resources.iter().enumerate() {
            here.extend(parts(p.folder(), r)?.into_iter().map(|part| (i, part)));
        }
        let have: Vec<Vec<String>> = here.iter().map(|(_, part)| part.names()).collect::<Result<_>>()?;
        let used = first_with(have.iter().enumerate().map(|(i, v)| (i, &v[..])));
        let below = first_with(have.iter().enumerate().filter(|(i, _)| here[*i].0 >= place).map(|(i, v)| (i, &v[..])));
        let theirs: Vec<Vec<String>> = out.from.iter().map(Found::names).collect::<Result<_>>()?;
        let mut theirs: Vec<(&str, usize)> = first_with(theirs.iter().enumerate().map(|(i, v)| (i, &v[..]))).into_iter().filter(|(n, _)| safe_member_name(n)).collect();
        theirs.sort_unstable();

        // Only what both have is read, and each file or ZIP once.
        let mut meter = Meter::new(job, Phase::Resources, None)?;
        let (mut wanted_theirs, mut wanted_here) = (vec![HashSet::new(); out.from.len()], vec![HashSet::new(); here.len()]);
        for &(name, from) in &theirs {
            for at in [used.get(name), below.get(name)].into_iter().flatten() {
                wanted_theirs[from].insert(name);
                wanted_here[*at].insert(name);
            }
        }
        let mut sums_theirs = Vec::new();
        for (f, want) in out.from.iter().zip(&wanted_theirs) {
            sums_theirs.push(if want.is_empty() { HashMap::new() } else { f.sums(&|n| want.contains(n), &mut meter)? });
        }
        let mut sums_here = Vec::new();
        for ((_, part), want) in here.iter().zip(&wanted_here) {
            sums_here.push(if want.is_empty() { HashMap::new() } else { resources::sums(&part.path, &|n| want.contains(n), &mut meter)? });
        }
        meter.finish();

        for (name, from) in theirs {
            let same = |at: Option<&usize>| at.is_some_and(|i| sums_here[*i].get(name).is_some_and(|s| sums_theirs[from].get(name) == Some(s)));
            let (used, below) = (used.get(name), below.get(name));
            if same(used) {
                continue;
            }
            match used {
                None => out.added.push(name.into()),
                // Where the first one is below the new package, that one is used.
                Some(_) if newer && used == below => out.replaced.push(name.into()),
                Some(_) => out.kept.push(name.into()),
            }
            if used.is_none() || (newer && !same(below)) {
                out.take.insert(name.into());
            }
        }
        for f in &out.from {
            out.size += f.size(&|n| out.take.contains(n))?;
        }
        self.media = Some(out);
        Ok(())
    }
}

impl Media {
    /// Whether there is something to pack.
    pub(super) fn has_new(&self) -> bool {
        !self.take.is_empty()
    }

    /// How many files are packed.
    pub(super) fn count(&self) -> usize {
        self.take.len()
    }

    /// Where in the manifest's list the new package goes.
    pub(super) fn place(&self, m: &Manifest) -> usize {
        place(m, &self.packages)
    }

    /// Makes the ZIP and returns how many files are in it.
    pub(super) fn pack(&self, out: &Path, uuid: &str, job: &dyn Job) -> Result<usize> {
        let mut meter = Meter::new(job, Phase::Resources, Some(self.take.len() as u64))?;
        let mut z = ZipPacker::create(out)?;
        for f in &self.from {
            match f {
                Found::Loose(name, p) => if self.take.contains(name) {
                    meter.add(1)?;
                    z.add(name, &std::fs::read(p).at(p)?)?;
                },
                Found::Pack(p) => z.add_source_if(p, &|n| self.take.contains(n), &mut meter)?,
            }
        }
        meter.finish();
        Ok(z.finish(Some(uuid))?.members as usize)
    }
}
