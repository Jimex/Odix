//! Making a project from an MDX file or MDict source text.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use odix_core::format::JsonMeta;
use odix_core::view::engine::ENTRY;
use odix_core::view::{json, Views};
use odix_core::{CaseFold, ContentType};
use odix_core::render::Templates;
use odix_tools::convert::{page_head_keys, prepare, source_casefold, source_content, source_note, Link, MdxSource, Options, Report, Source};
use odix_tools::export::{sidecar, SourceMeta};
use odix_tools::job::{self, Job, Meter, Phase};
use odix_tools::merge::is_json_patch;
use odix_tools::odix_source::OdixSource;
use odix_tools::resources::{self, ResReport};
use odix_tools::source_text::TextSource;
use odix_tools::toc::TocReport;
use odix_tools::{templates, user_data, views};
use sha2::{Digest, Sha256};

use crate::build::read_templates;
use crate::db::{Cut, Database, ImportFile, ImportInfo, NewEntry};
use crate::error::{At, Error, Result};
use crate::layout;
use crate::manifest::{as_file_name, Manifest, Resource, ResourceKind};
use crate::media;
use crate::project::{in_new_folder, lock, Project};
use crate::text::BodyRules;
use crate::toc;

/// Texts read back and stored at a time.
const BATCH_BYTES: usize = 8 << 20;

#[derive(Clone, Copy, Debug)]
pub struct ImportOptions {
    /// Expand compact HTML instead of keeping its markers and style table.
    pub expand_compact: bool,
    /// Move what all entries share into the templates: styles and scripts at their start, and the
    /// same beginning and end. Source text that comes with templates keeps those either way.
    pub find_shared: bool,
    /// Lay the entries out in lines, as [`layout::format`] does. Newer versions of the source are
    /// laid out the same way when they are compared. Only for HTML that isn't compact.
    pub format: bool,
    /// Keep the anchors of redirects like `@@@LINK=word#anchor`. Without this they lead to the
    /// word's entries, and so do those of newer versions of the source.
    pub link_anchors: bool,
}

/// The name in an import's options under which it is noted that anchors were left out.
pub(crate) const LINK_ANCHORS: &str = "link_anchors";

impl Default for ImportOptions {
    fn default() -> ImportOptions {
        ImportOptions { expand_compact: false, find_shared: true, format: false, link_anchors: true }
    }
}

#[derive(Debug, Default)]
pub struct ImportReport {
    pub entries: usize,
    pub redirects: usize,
    /// Redirects to a place in an entry, and those whose anchor was left out.
    pub anchors: usize,
    pub anchors_ignored: usize,
    /// The template files written.
    pub templates: Vec<String>,
    /// The files of the views written, for entries in JSON.
    pub views: Vec<String>,
    /// What was packed into `packages/`; `None` when the source has no media.
    pub media: Option<ResReport>,
    pub user_items: usize,
    /// What became of the contents trees that came with the source.
    pub toc: Option<TocReport>,
    /// Settings, templates and user data found beside a source text.
    pub found: Vec<PathBuf>,
    /// Things worth telling the author that didn't stop the import.
    pub warnings: Vec<String>,
}

/// Imports one MDX file, or one or more source texts read in order, into a new project in
/// `folder`, which must be empty or not exist yet. The project is returned open for writing. A
/// failed or cancelled import leaves no project behind.
///
/// Media are taken from beside the first file as `convert` does. So is a `<name>.user` folder and,
/// for source text, what `export` writes: `<name>.meta.json`, `<name>.templates`, `<name>.views` and
/// `<name>.toc.json`. An MDX file's contents trees are those `convert` takes.
pub fn import(files: &[PathBuf], folder: &Path, opts: &ImportOptions, job: &dyn Job) -> Result<(Project, ImportReport)> {
    if let Some(f) = files.iter().find(|f| matches!(kind_of(f), Kind::Odix | Kind::Patch)) {
        return Err(Error::Invalid(format!("a new project can't be made from {}; `odix-cli export` writes an .odix file as source text, which can be imported", f.display())));
    }
    let Opened { src, kind, files: origins, settings, given, mut found, warnings, json, .. } = open_source(files, job)?;
    let first = &files[0];
    let stem = stem(first);
    let mut rep = ImportReport { warnings, ..Default::default() };
    let contents = toc::of_source(first, kind_of(first))?;
    if let Some((t, why)) = contents.as_ref().and_then(|t| Some((t, t.unreadable.as_ref()?))) {
        rep.warnings.push(format!("the contents trees were left out, because {} can't be read: {why}", t.found.as_deref().unwrap_or("their file")));
    }
    let was_given = given.is_some();
    let given = given.or_else(|| (!opts.find_shared).then(Templates::default));
    let mut o = Options { expand_compact: opts.expand_compact, given_templates: given, link_anchors: opts.link_anchors, casefold_from_source: true, ..Default::default() };
    o.json = json.clone();
    if let Some(s) = &settings {
        (o.casefold_from_source, o.casefold, o.strip_marks, o.strip_chars) = (false, s.casefold, s.strip_marks, s.strip_chars.clone());
    }
    let user = Some(first.with_extension("user")).filter(|p| p.is_dir()).inspect(|p| found.push(p.clone()));
    rep.found = found;

    let project = in_new_folder(folder, |folder| {
        let lock = lock(folder)?;
        let src = &*src;
        let mut read = Report::default();
        let mut prepared = prepare(src, &o, &folder.join(".work").join("import.tmp"), &mut read, job)?;
        (rep.anchors, rep.anchors_ignored) = (prepared.anchors.len(), read.anchors_ignored);

        let mut m = Manifest::new(&as_file_name(&stem), &stem);
        let d = &mut m.dictionary;
        let header = |k: &str| src.header().get(k).filter(|v| !v.trim().is_empty()).cloned();
        d.title = header("Title").unwrap_or(stem);
        d.description = src.header().get("Description").cloned().unwrap_or_default();
        d.content = prepared.content;
        d.compact_styles = std::mem::take(&mut prepared.styles);
        d.json = json.as_ref().map(|j| j.0.clone().into());
        d.casefold = source_casefold(src.header());
        if let Some(s) = settings {
            (d.languages, d.author, d.licence, d.custom) = (s.languages, s.author, s.licence, s.custom);
            (d.casefold, d.strip_marks, d.strip_chars) = (s.casefold, s.strip_marks, s.strip_chars);
            if let Some(r) = m.profiles.get_mut("release") {
                r.fts = s.fts;
            }
        }
        let body = BodyRules::new(m.dictionary.content);
        let format = opts.format && layout::applies_to(m.dictionary.content);
        let is_json = m.dictionary.content == ContentType::Json;
        if opts.format && !format && !is_json {
            rep.warnings.push("the entries aren't laid out, because they aren't plain HTML; compact HTML can be when its styles are written out in every entry".into());
        }
        let packed = resources::mdx_resources(first);
        let package = (!packed.is_empty() || resources::has_loose_files(first)).then(|| format!("packages/{}", resources::res_zip_name(&m.file_name)));

        let data = folder.join("data");
        std::fs::create_dir_all(&data).at(&data)?;
        let db = Database::create_filled(&data.join("project.db"), m.project_id, m.dictionary.key_rules(), body.clone(), |bulk| {
            rep.redirects = prepared.links.iter().flatten().count();
            let cut = if was_given { Cut::default() } else { cut_of(&prepared.templates) };
            let mut options: serde_json::Map<_, _> = [("expand_compact".to_owned(), opts.expand_compact.into())].into_iter().collect();
            if !opts.find_shared && !was_given {
                options.insert("find_shared".into(), false.into());
            }
            if !opts.link_anchors {
                options.insert(LINK_ANCHORS.into(), false.into());
            }
            if format {
                options.insert(layout::OPTION.into(), layout::LAYOUT.into());
            }
            if m.dictionary.content == ContentType::HtmlCompact {
                options.insert("compact_styles".into(), serde_json::json!(m.dictionary.compact_styles));
            }
            options.extend(package.iter().map(|p| ("package".to_owned(), p.clone().into())));
            let id = bulk.import(&ImportInfo { kind, options, source_note: &source_note(src, rep.redirects), files: &origins, follows: None, cut: &cut })?;
            let mut meter = Meter::new(job, Phase::Write, Some(src.len() as u64))?;
            let mut last: HashMap<&str, i64> = HashMap::new();
            let (mut batch, mut bytes) = (Vec::new(), 0);
            // By record, when they are needed.
            let mut rows = vec![0; if contents.is_some() { src.len() } else { 0 }];
            let mut store = |batch: &[NewEntry]| -> Result<()> {
                let ids = bulk.entries(id, batch)?;
                if !rows.is_empty() {
                    batch.iter().zip(ids).for_each(|(e, id)| rows[e.record] = id);
                }
                Ok(())
            };
            for (i, link) in prepared.links.iter().enumerate() {
                meter.add(1)?;
                match link {
                    Some(Link::Headword(target)) => bulk.redirect(src.key(i), target, prepared.anchors.get(&i).map(String::as_str))?,
                    // Only a source made in memory has these.
                    Some(Link::Record(_)) => return Err(Error::Invalid(format!("{:?} is an alias, which can't be imported", src.key(i)))),
                    None => {
                        let mut text = Vec::new();
                        prepared.read_body(i, &mut text)?;
                        let text = String::from_utf8(text).map_err(|_| Error::Invalid(format!("the text of {:?} is not UTF-8", src.key(i))))?;
                        if body.built_text(&text) != text {
                            rep.warnings.push(format!("{:?}: the shared page markup ends inside a link, which will be written differently than `convert` does", src.key(i)));
                        }
                        let text = if format {
                            layout::format(&text)
                        } else if is_json {
                            laid_out(text)
                        } else {
                            text
                        };
                        let seq = last.entry(src.key(i)).and_modify(|n| *n += 1).or_insert(0);
                        bytes += text.len();
                        batch.push(NewEntry { headword: src.key(i), seq: *seq, record: i, text });
                        rep.entries += 1;
                    }
                }
                if bytes >= BATCH_BYTES || batch.len() >= 10_000 {
                    store(&batch)?;
                    batch.clear();
                    bytes = 0;
                }
            }
            store(&batch)?;
            meter.finish();
            if let Some(t) = &contents {
                let (trees, report) = toc::of_import(t, src, &prepared, &rows, &m.dictionary.key_rules(), job)?;
                bulk.toc(&trees)?;
                rep.toc = Some(report);
            }
            Ok(())
        })?;

        if !prepared.templates.is_empty() {
            rep.templates = templates::write_dir(&folder.join("templates"), &prepared.templates)?;
        }
        drop(prepared);
        if let Some((_, v)) = json {
            if v.0.is_empty() {
                rep.warnings.push(format!("the source comes without views, which make HTML of entries in JSON; the project can't be built before it has views/{ENTRY}"));
            } else {
                rep.views = views::write_dir(&folder.join("views"), &v)?;
            }
        }
        if let Some(u) = &user {
            for (name, data) in user_data::read_dir(u)? {
                job::check(job)?;
                let p = folder.join("user").join(name);
                let parent = p.parent().unwrap_or(folder);
                std::fs::create_dir_all(parent).at(parent)?;
                std::fs::write(&p, data).at(&p)?;
                rep.user_items += 1;
            }
        }
        let loose = folder.join("resources");
        std::fs::create_dir_all(&loose).at(&loose)?;
        if let Some(path) = package {
            let packages = folder.join("packages");
            std::fs::create_dir_all(&packages).at(&packages)?;
            rep.media = Some(resources::write_zip(first, &packed, &folder.join(&path), &m.dictionary.uuid.to_string(), job)?);
            m.resources.push(Resource::new(ResourceKind::Zip, &path));
        }
        if format {
            let mut parts = Vec::new();
            for r in &m.resources {
                parts.extend(media::parts(folder, r)?);
            }
            let styles = layout::styles_that_keep_space(&parts, &read_templates(folder)?)?;
            if !styles.is_empty() {
                rep.warnings.push(format!("white space shows as it is written with the style sheet {}, so the new line breaks may show; compare some entries in the preview", styles.join(", ")));
            }
        }
        job::check(job)?;
        Project::finish(folder, m, db, lock)
    })?;
    Ok((project, rep))
}

/// A source and what comes with it.
pub(crate) struct Opened {
    pub src: Box<dyn Source>,
    /// `mdx`, `text` or `odix`.
    pub kind: &'static str,
    pub files: Vec<ImportFile>,
    /// For source text: its settings, or the usual ones.
    settings: Option<SourceMeta>,
    /// Its entries come without this markup.
    pub given: Option<Templates>,
    pub found: Vec<PathBuf>,
    pub warnings: Vec<String>,
    /// Redirects of an `.odix` file that lead to only one of several entries, which here lead to
    /// the headword.
    pub single: usize,
    /// The rules by which an `.odix` file was minified.
    pub minified: Option<String>,
    /// For entries in JSON: what their fields mean, and their views, if any came with them.
    pub json: Option<(JsonMeta, Views)>,
}

impl Opened {
    /// What the entries are, and the compact styles.
    pub fn content(&self) -> (ContentType, BTreeMap<String, [String; 2]>) {
        if self.json.is_some() { (ContentType::Json, BTreeMap::new()) } else { source_content(self.src.header()) }
    }
}

/// An entry in JSON as the project keeps it: in lines that can be read and compared, which changes
/// nothing in the built file. What isn't JSON stays as it is.
pub(crate) fn laid_out(text: String) -> String {
    json::format(&text, 2).unwrap_or(text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Mdx,
    Text,
    Odix,
    /// JSON Lines with changes.
    Patch,
}

pub(crate) fn kind_of(file: &Path) -> Kind {
    let is = |ext| file.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
    match () {
        _ if is("mdx") => Kind::Mdx,
        _ if is("odix") => Kind::Odix,
        _ if is_json_patch(file) => Kind::Patch,
        _ => Kind::Text,
    }
}

/// The first of the files and what they are. Several can only be source texts, or patches.
pub(crate) fn first_of(files: &[PathBuf]) -> Result<(&PathBuf, Kind)> {
    let Some(first) = files.first() else { return Err(Error::Invalid("there is nothing to import".into())) };
    let kind = kind_of(first);
    if files.len() > 1 && (matches!(kind, Kind::Mdx | Kind::Odix) || files.iter().any(|f| kind_of(f) != kind)) {
        return Err(Error::Invalid("several files can be imported together only when all are source texts, or all are patches".into()));
    }
    Ok((first, kind))
}

/// Opens one MDX or `.odix` file, or source texts with what `export` writes beside the first.
pub(crate) fn open_source(files: &[PathBuf], job: &dyn Job) -> Result<Opened> {
    let (first, kind) = first_of(files)?;
    let hashes = files.iter().map(|f| hash_file(f, job)).collect::<Result<Vec<_>>>()?;
    if kind == Kind::Odix {
        let src = OdixSource::open(first)?;
        let json = src.odix.meta.json.clone().zip(src.odix.views().map_err(anyhow::Error::from)?);
        let mut warnings = Vec::new();
        if src.pages > 0 {
            warnings.push(format!("{} pages were left out; a project can't hold them", src.pages));
        }
        let single = src.single;
        let minified = src.odix.meta.source.as_ref().and_then(|s| Some(s.get(layout::MINIFIED)?.as_str()?.to_owned()));
        let given = Some(src.odix.templates().map_err(anyhow::Error::from)?.clone());
        return Ok(Opened { src: Box::new(src), kind: "odix", files: hashes, settings: None, given, found: Vec::new(), warnings, single, minified, json });
    }
    if kind == Kind::Mdx {
        return Ok(Opened { src: Box::new(MdxSource::open(first)?), kind: "mdx", files: hashes, settings: None, given: None, found: Vec::new(), warnings: Vec::new(), single: 0, minified: None, json: None });
    }
    let mut found = Vec::new();
    let mut take = |ext, exists: fn(&Path) -> bool| Some(sidecar(first, ext)).filter(|p| exists(p)).inspect(|p| found.push(p.clone()));
    let meta = take("meta.json", Path::is_file).map(|p| SourceMeta::read(&p)).transpose()?;
    // As for `odix-cli build`: only JSON has views, so without settings they say what the entries are.
    let views = if meta.as_ref().is_none_or(|m| m.content == ContentType::Json) { take("views", Path::is_dir) } else { None };
    let usual = || SourceMeta { title: stem(first), content: if views.is_some() { ContentType::Json } else { ContentType::Html }, ..plain_settings() };
    let meta = meta.unwrap_or_else(usual);
    let views = views.map(|d| views::read_dir(&d)).transpose()?.unwrap_or_default();
    let json = (meta.content == ContentType::Json).then(|| (meta.json.clone().unwrap_or_default(), views));
    let given = take("templates", Path::is_dir).map(|d| templates::read_dir(&d)).transpose()?;
    let src = TextSource::open(files, meta.to_header())?;
    let warnings = src.warnings.clone();
    Ok(Opened { src: Box::new(src), kind: "text", files: hashes, settings: Some(meta), given, found, warnings, single: 0, minified: None, json })
}

pub(crate) fn stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// What [`prepare`] left out of the entries when it found these templates in them.
pub(crate) fn cut_of(t: &Templates) -> Cut {
    Cut { header: t.entry_header.clone(), footer: t.entry_footer.clone(), head_tags: page_head_keys(&t.page_head) }
}

/// The settings of a source text that comes without any, as in `odix-cli build`.
fn plain_settings() -> SourceMeta {
    SourceMeta {
        title: String::new(),
        description: String::new(),
        languages: Vec::new(),
        author: None,
        licence: None,
        content: ContentType::Html,
        compact_styles: BTreeMap::new(),
        json: None,
        casefold: CaseFold::Full,
        strip_marks: false,
        strip_chars: String::new(),
        fts: true,
        custom: Default::default(),
    }
}

pub(crate) fn hash_file(path: &Path, job: &dyn Job) -> Result<ImportFile> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).at(path)?;
    let (mut h, mut size, mut buf) = (Sha256::new(), 0, vec![0; 1 << 20]);
    loop {
        job::check(job)?;
        let n = f.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok(ImportFile { name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(), size, sha256: h.finalize().into() })
}
