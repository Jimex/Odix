//! Building a project: a snapshot of it, the pipeline of `odix-tools`, and publishing the result
//! as a numbered folder.

use std::collections::BTreeMap;
use std::fs::{File, Metadata};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use odix_core::view::engine::ENTRY;
use odix_core::view::Views;
use odix_core::{ContentType, Templates};
use odix_tools::convert::{convert_source_with, Options, Report, ResourcePlan};
use odix_tools::job::{self, Job};
use odix_tools::resources::{self, ResReport};
use odix_tools::{templates, user_data, views};

use crate::check::{self, Check, CheckOptions, MediaNames, Remarks};
use crate::db::Database;
use crate::error::{At, Error, Result};
use crate::layout;
use crate::manifest::{Manifest, ManifestFile, Profile, ResourceKind};
use crate::media;
use crate::packed::{self, Packed};
use crate::project::take_lock;
use crate::source::ProjectSource;
use crate::text::BodyRules;

/// How often a snapshot is tried when files change under it, and the wait in between.
const TRIES: usize = 3;
const WAIT: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, Default)]
pub struct BuildOptions {
    /// The build profile; the manifest's `default_profile` when not given.
    pub profile: Option<String>,
    /// Publish to this folder, which must not exist, instead of a new number in `build/`.
    pub out: Option<PathBuf>,
    /// Look for what the author has to repair, as [`crate::check::check`] does but in exactly what
    /// is built, and compare the built file with the project, whatever the profile says.
    pub check: bool,
    /// Leave the media out: the generation has no ZIP, and readers need one from an earlier build.
    pub no_media: bool,
    /// Leave out white space and comments that don't show ([`layout::minify`]). The entries then
    /// have other hashes than the project's. Only for HTML that isn't compact.
    pub minify: bool,
}

/// A dictionary and its resource ZIP that belong together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generation {
    /// The number in `build/<profile>/`; `None` for a folder of the author's choice.
    pub number: Option<u64>,
    pub odix: PathBuf,
    /// `None` when the dictionary has no media, or was built without them.
    pub zip: Option<PathBuf>,
}

pub struct Built {
    pub profile: String,
    pub generation: Generation,
    /// Its paths are those the files were made under; use the ones in `generation`.
    pub report: Report,
    /// The dictionary has media; [`BuildOptions::no_media`] left them out if there is no ZIP.
    pub has_media: bool,
    /// What [`BuildOptions::check`] found.
    pub checked: Option<(Check, Remarks)>,
    /// The media are those of an earlier build, which haven't changed since.
    pub media_reused: bool,
    /// What doesn't show was left out.
    pub minified: bool,
}

/// Builds the project with this manifest. It may be open for writing elsewhere: the build sees it
/// as it was at one moment. A failed or cancelled build leaves the earlier ones as they are.
///
/// `job` hears of the media first, since packing them belongs to the snapshot.
pub fn build(manifest: &Path, opts: &BuildOptions, job: &dyn Job) -> Result<Built> {
    let manifest = std::path::absolute(manifest).at(manifest)?;
    let folder = manifest.parent().unwrap_or(&manifest).to_owned();
    let first = ManifestFile::open(&manifest)?;
    let profile = opts.profile.clone().unwrap_or_else(|| first.get().default_profile.clone());
    first.get().profile(&profile)?;
    let _lock = take_lock(&folder, "build.lock", Error::Building)?;

    // Everything is made in a folder beside the place where it will be published.
    let place = match &opts.out {
        None => Place::numbered(&folder, &profile)?,
        Some(out) => Place::chosen(out)?,
    };
    let mut snap = Snapshot::take(&manifest, &folder, &profile, &place, opts, job)?;
    let (packed, has_media, minified) = (snap.packed.take(), snap.has_media, snap.source.minify);
    let media_reused = packed.as_ref().is_some_and(|p| p.reused);
    let (snap, checked) = snap.check(job)?;
    let (stem, report) = snap.build(&place.new, job)?;
    // From here on the job can't be cancelled.
    job::check(job)?;
    let (number, dir) = place.publish()?;
    let odix = dir.join(format!("{stem}.odix"));
    let zip = report.resources.as_ref().map(|_| dir.join(resources::res_zip_name(&stem)));
    if let (Some(p), Some(zip), Some(_)) = (packed, &zip, number) {
        packed::remember(&folder, &profile, zip, &p);
    }
    Ok(Built { profile, generation: Generation { number, odix, zip }, report, has_media, checked, media_reused, minified })
}

/// The newest build of a profile, if there is one.
pub fn current(folder: &Path, profile: &str) -> Result<Option<Generation>> {
    let dir = folder.join("build").join(profile);
    let Some(number) = numbers(&dir)?.pop() else { return Ok(None) };
    let dir = dir.join(number.to_string());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).at(&dir)?.map(|e| e.map(|e| e.path())).collect::<std::io::Result<_>>().at(&dir)?;
    files.sort();
    let ends = |s: &str| files.iter().find(|p| p.to_string_lossy().ends_with(s)).cloned();
    let Some(odix) = ends(".odix") else { return Ok(None) };
    Ok(Some(Generation { number: Some(number), odix, zip: ends(".res.zip") }))
}

/// The numbered folders in a profile's folder, ascending.
fn numbers(dir: &Path) -> Result<Vec<u64>> {
    let mut v: Vec<u64> = names(dir)?.iter().filter_map(|n| n.parse().ok().filter(|x: &u64| x.to_string() == *n)).collect();
    v.sort_unstable();
    Ok(v)
}

/// The names of the folders in a folder that may not exist.
fn names(dir: &Path) -> Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r.at(dir)?,
    };
    let mut v = Vec::new();
    for e in entries {
        let e = e.at(dir)?;
        if e.file_type().at(e.path())?.is_dir() {
            v.extend(e.file_name().into_string());
        }
    }
    Ok(v)
}

/// Where a build is made and published.
struct Place {
    /// The folder it is made in; deleted when this is dropped, unless it was published.
    new: PathBuf,
    /// The folder of the numbers, or the chosen folder itself.
    target: PathBuf,
    numbered: bool,
}

impl Place {
    fn numbered(folder: &Path, profile: &str) -> Result<Place> {
        let target = folder.join("build").join(profile);
        // What an interrupted build left behind. The build lock is held, so nobody uses it.
        for n in names(&target)?.iter().filter(|n| *n == ".new" || n.starts_with(".old-")) {
            let _ = std::fs::remove_dir_all(target.join(n));
        }
        let new = target.join(".new");
        std::fs::create_dir_all(&new).at(&new)?;
        Ok(Place { new, target, numbered: true })
    }

    fn chosen(out: &Path) -> Result<Place> {
        let target = std::path::absolute(out).at(out)?;
        if target.exists() {
            return Err(Error::Invalid(format!("{} already exists", target.display())));
        }
        let Some(name) = target.file_name() else { return Err(Error::Invalid(format!("{} can't be a new folder", out.display()))) };
        let new = target.with_file_name(format!(".{}.new-{}", name.to_string_lossy(), std::process::id()));
        std::fs::create_dir_all(&new).at(&new)?;
        Ok(Place { new, target, numbered: false })
    }

    /// Gives the finished folder its name, which happens completely or not at all.
    fn publish(self) -> Result<(Option<u64>, PathBuf)> {
        sync_dir(&self.new)?;
        if !self.numbered {
            rename_patiently(&self.new, &self.target)?;
            return Ok((None, self.target.clone()));
        }
        let old = numbers(&self.target)?;
        let number = old.last().map_or(1, |n| n + 1);
        let dir = self.target.join(number.to_string());
        rename_patiently(&self.new, &dir)?;
        let _ = sync_dir(&self.target);
        // One that a reader has open may stay; a later build tries again.
        for n in old {
            let away = self.target.join(format!(".old-{n}"));
            if std::fs::rename(self.target.join(n.to_string()), &away).is_ok() {
                let _ = std::fs::remove_dir_all(away);
            }
        }
        Ok((Some(number), dir))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.new);
        if self.numbered {
            // Only when empty: the folders a first build made before it failed.
            let _ = std::fs::remove_dir(&self.target);
            let _ = self.target.parent().map(std::fs::remove_dir);
        }
    }
}

/// Windows refuses to rename a folder while a virus scanner still reads a new file in it.
pub(crate) fn rename_patiently(from: &Path, to: &Path) -> Result<()> {
    let mut tries = if cfg!(windows) { 25 } else { 1 };
    loop {
        tries -= 1;
        match std::fs::rename(from, to) {
            Err(e) if tries > 0 && e.kind() == std::io::ErrorKind::PermissionDenied => std::thread::sleep(WAIT),
            r => return r.at(to),
        }
    }
}

/// Flushes a folder's list of names, which Windows does by itself.
fn sync_dir(dir: &Path) -> Result<()> {
    if cfg!(unix) {
        File::open(dir).and_then(|f| f.sync_all()).at(dir)?;
    }
    Ok(())
}

/// A project as it was at one moment.
struct Snapshot {
    manifest: Manifest,
    profile: Profile,
    source: ProjectSource,
    modified: String,
    source_note: serde_json::Value,
    templates: Templates,
    views: Views,
    user_data: Option<Vec<u8>>,
    media: Option<ResReport>,
    /// Stylesheets with which it may show that the entries were minified.
    keeps_space: Vec<String>,
    /// The dictionary has media, whether or not they are packed for this build.
    has_media: bool,
    /// What `media` was made from; `None` without media, or when they are left out.
    packed: Option<Packed>,
    /// For a build that checks the project too: the names of its media, and whether its keys are stale.
    to_check: Option<(MediaNames, bool)>,
}

/// A file or folder the build reads, and what shows that it changed.
pub(crate) type Listing = BTreeMap<PathBuf, (u64, Option<SystemTime>)>;

impl Snapshot {
    fn take(path: &Path, folder: &Path, profile: &str, place: &Place, opts: &BuildOptions, job: &dyn Job) -> Result<Snapshot> {
        for n in 1.. {
            let file = ManifestFile::open(path)?;
            let before = list(folder, file.get())?;
            let taken = Snapshot::capture(folder, file.get(), profile, place, opts, &before, job);
            if matches!(taken, Err(Error::Cancelled(_))) {
                return taken;
            }
            // An error may come from a file that changed or went away while it was read.
            let mut changed = differences(&before, &list(folder, file.get())?);
            if !file.is_current()? {
                changed.push(path.to_owned());
            }
            if changed.is_empty() {
                return taken;
            }
            if n == TRIES {
                return Err(Error::KeepsChanging(changed));
            }
            drop(taken);
            std::thread::sleep(WAIT);
        }
        unreachable!()
    }

    fn capture(folder: &Path, m: &Manifest, profile: &str, place: &Place, opts: &BuildOptions, files: &Listing, job: &dyn Job) -> Result<Snapshot> {
        job::check(job)?;
        let d = &m.dictionary;
        let db = database(folder, m)?;
        let modified = db.modified()?;
        let to_check = if opts.check { Some((MediaNames::read(folder, m)?, db.is_stale()?)) } else { None };
        // `{}` for a project that wasn't imported: nothing is known of where it came from.
        let mut source_note = db.source_note()?.unwrap_or_else(|| serde_json::json!({}));
        let minify = opts.minify && layout::applies_to(d.content);
        if let (true, Some(note)) = (minify, source_note.as_object_mut()) {
            // So that the project knows its own entries in the file.
            note.insert(layout::MINIFIED.into(), layout::LAYOUT.into());
        }
        let user = folder.join("user");
        let user_data = if has_files(&user)? { Some(user_data::encode_dir(&user)?) } else { None };
        let mut parts = Vec::new();
        for r in &m.resources {
            parts.extend(media::parts(folder, r)?);
        }
        let templates = templates_of(folder, &db)?;
        let views = read_views(folder)?;
        let (media, packed) = if opts.no_media {
            (None, None)
        } else {
            packed::pack(folder, &parts, files, &place.new.join(resources::res_zip_name(&m.file_name)), &d.uuid.to_string(), place.numbered, job)?
        };
        let keeps_space = if minify && opts.check { layout::styles_that_keep_space(&parts, &templates)? } else { Vec::new() };
        let has_media = if opts.no_media { media::any(&parts)? } else { media.is_some() };
        Ok(Snapshot { profile: m.profile(profile)?.clone(), source: ProjectSource::new(db, m, minify)?, keeps_space, modified, source_note, templates, views, user_data, media, has_media, packed, to_check, manifest: m.clone() })
    }

    /// Looks for what has to be repaired, if that was asked for.
    fn check(mut self, job: &dyn Job) -> Result<(Snapshot, Option<(Check, Remarks)>)> {
        let Some((media, stale)) = self.to_check.take() else { return Ok((self, None)) };
        self.profile.verify = true;
        let d = &self.manifest.dictionary;
        let blank = |s: &Option<String>| s.as_ref().is_none_or(|s| s.trim().is_empty());
        let unset = [("author", blank(&d.author)), ("licence", blank(&d.licence)), ("languages", d.languages.is_empty())];
        let (draft, needs_review) = self.source.unfinished()?;
        let remarks = Remarks { unset: unset.into_iter().filter(|u| u.1).map(|u| u.0).collect(), draft, needs_review, no_full_text: !self.profile.fts, keeps_space: std::mem::take(&mut self.keeps_space), no_media: self.has_media && self.media.is_none() };
        let found = check::run(&self.manifest, &self.source, &self.templates, &self.views, media, stale, &CheckOptions::default(), job)?;
        Ok((self, Some((found, remarks))))
    }

    /// Makes the `.odix` file in `new`, beside the ZIP. Returns the files' name and the report.
    fn build(self, new: &Path, job: &dyn Job) -> Result<(String, Report)> {
        let (m, d) = (&self.manifest, &self.manifest.dictionary);
        if d.content == ContentType::Json && !self.views.0.contains_key(ENTRY) {
            return Err(Error::Invalid(format!("entries in JSON need views, and the project has no views/{ENTRY}")));
        }
        let mut o = Options {
            casefold: d.casefold,
            casefold_from_source: false,
            strip_marks: d.strip_marks,
            strip_chars: d.strip_chars.clone(),
            given_templates: Some(self.templates),
            json: d.json_meta().map(|j| (j.clone(), self.views)),
            verify: self.profile.verify,
            languages: d.languages.clone(),
            author: d.author.clone(),
            licence: d.licence.clone(),
            uuid: Some(*d.uuid.as_bytes()),
            created: Some(d.created.clone()),
            modified: Some(self.modified),
            source_note: Some(self.source_note),
            custom: d.custom.clone(),
            user_data: self.user_data,
            toc: self.source.toc.clone(),
            ..Default::default()
        };
        o.settings.level = self.profile.level;
        o.settings.fts = self.profile.fts;
        let plan = ResourcePlan::Keep(self.has_media.then(|| resources::res_zip_name(&m.file_name)).into_iter().collect());
        let mut report = convert_source_with(&self.source, &m.file_name, &plan, new, &o, job)?;
        report.resources = self.media;
        report.dangling_redirects.extend(self.source.to_deleted.iter().cloned());
        if let Some(v) = &report.verify {
            // No lookup can find a word without a key. `convert` keeps such entries too.
            let (entries, redirects) = self.source.without_key(&d.key_rules());
            if v.lookup_failures > entries || v.redirect_failures > redirects || v.body_mismatches + v.headword_mismatches + v.toc_failures > 0 {
                return Err(Error::BuildCheck(v.examples.join("; ")));
            }
        }
        Ok((m.file_name.clone(), report))
    }
}

/// A project's database for reading, as it is now.
pub(crate) fn database(folder: &Path, m: &Manifest) -> Result<Database> {
    let d = &m.dictionary;
    let db = Database::open(&folder.join("data").join("project.db"), m.project_id, d.key_rules(), BodyRules::new(d.content), false)?;
    db.freeze()?;
    Ok(db)
}

/// The templates of a project whose database this is, as [`crate::Project::templates`] gives them.
pub(crate) fn templates_of(folder: &Path, db: &Database) -> Result<Templates> {
    let mut t = read_templates(folder)?;
    for (name, text) in db.templates_to_write()? {
        *templates::part_mut(&mut t, &name) = text;
    }
    Ok(t)
}

/// The parts in a project's `templates/` as the author wrote them; a missing or empty folder has
/// none. A build also rewrites their links. While markup is being moved into them the database
/// knows better: for an open project there is [`crate::Project::templates`].
pub fn read_templates(folder: &Path) -> Result<Templates> {
    let dir = folder.join("templates");
    if templates::PARTS.iter().any(|p| dir.join(format!("{p}.html")).is_file()) {
        Ok(templates::read_dir(&dir)?)
    } else {
        Ok(Templates::default())
    }
}

/// The project's `views/`, which make HTML of entries in JSON. A missing or empty folder has none;
/// files that can't be views are left alone.
pub fn read_views(folder: &Path) -> Result<Views> {
    let mut v = Views::default();
    for name in view_names(folder)? {
        let text = views::read_file(&folder.join("views").join(&name))?;
        v.0.insert(name, text);
    }
    Ok(v)
}

/// The files of `views/`, by name.
pub(crate) fn view_names(folder: &Path) -> Result<Vec<String>> {
    let dir = folder.join("views");
    let entries = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r.at(&dir)?,
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e.at(&dir)?;
        if e.path().is_file() {
            out.extend(e.file_name().into_string().ok().filter(|n| views::is_view(n)));
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// Every file a build reads besides the manifest and the database, and the folders they are in.
fn list(folder: &Path, m: &Manifest) -> Result<Listing> {
    let mut out = Listing::new();
    for p in templates::PARTS {
        add(&folder.join("templates").join(format!("{p}.html")), &mut out)?;
    }
    add(&folder.join("views"), &mut out)?;
    add(&folder.join("user"), &mut out)?;
    for r in &m.resources {
        if r.kind == ResourceKind::Library {
            add(&media::library(folder, r)?.path, &mut out)?;
        }
        for p in media::parts(folder, r)? {
            add(&p.path, &mut out)?;
        }
    }
    Ok(out)
}

/// Lists a file, or everything under a folder. What doesn't exist is left out.
fn add(path: &Path, out: &mut Listing) -> Result<()> {
    let meta: Metadata = match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r.at(path)?,
    };
    if !meta.is_dir() {
        out.insert(path.into(), (meta.len(), meta.modified().ok()));
        return Ok(());
    }
    let entries = match std::fs::read_dir(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r.at(path)?,
    };
    for e in entries {
        add(&e.at(path)?.path(), out)?;
    }
    Ok(())
}

fn differences(a: &Listing, b: &Listing) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = a.iter().filter(|(p, x)| b.get(*p) != Some(x)).map(|(p, _)| p.clone()).collect();
    v.extend(b.keys().filter(|p| !a.contains_key(*p)).cloned());
    v
}

pub(crate) fn has_files(dir: &Path) -> Result<bool> {
    let mut l = Listing::new();
    add(dir, &mut l)?;
    Ok(!l.is_empty())
}
