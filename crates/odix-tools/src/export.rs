//! ODIX → MDict source text (see [`crate::source_text`]), and the dictionary settings
//! that go with it (`<name>.meta.json`), so `odix-cli build` can make the same dictionary again.

use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use odix_core::format::{ContentType, JsonMeta};
use odix_core::{CaseFold, Odix};

use crate::links;
use crate::source_text::END;
use crate::toc::Toc;

/// What `odix-cli build` needs besides the entries: written by `odix-cli export` as `<name>.meta.json`,
/// or taken from an existing ODIX file with `--like`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct SourceMeta {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    pub content: ContentType,
    /// MDict compact HTML style sheet: marker number → [opening, closing], links as in the source.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compact_styles: BTreeMap<String, [String; 2]>,
    /// For entries in JSON: META `json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<JsonMeta>,
    pub casefold: CaseFold,
    #[serde(default)]
    pub strip_marks: bool,
    /// Characters ignored in keys, as an array of one-character strings (a string is read too).
    #[serde(default, with = "odix_core::normalize::char_list")]
    pub strip_chars: String,
    /// Whether the dictionary has a full-text index.
    #[serde(default = "yes")]
    pub fts: bool,
    /// META `custom`: the author's own properties (any JSON object), kept as they are.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub custom: serde_json::Map<String, serde_json::Value>,
}

fn yes() -> bool {
    true
}

impl SourceMeta {
    /// The settings of an ODIX file, with links in the style sheet turned back into source links
    /// when `source_links` is set.
    pub fn from_odix(odix: &Odix, source_links: bool) -> SourceMeta {
        let m = &odix.meta;
        let fix = |s: &str| if source_links { links::unrewrite(s).into_owned() } else { s.to_owned() };
        SourceMeta {
            title: m.title.clone(),
            description: m.description.clone(),
            languages: m.languages.clone(),
            author: m.author.clone(),
            licence: m.licence.clone(),
            content: m.content,
            compact_styles: m.compact_styles.iter().map(|(k, [o, c])| (k.clone(), [fix(o), fix(c)])).collect(),
            json: m.json.clone(),
            casefold: m.normalization.casefold,
            strip_marks: m.normalization.strip_marks,
            strip_chars: m.normalization.strip_chars.clone(),
            fts: m.fts.is_some(),
            custom: m.custom.clone(),
        }
    }

    pub fn read(path: &Path) -> Result<SourceMeta> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&s).with_context(|| format!("{} is not a dictionary settings file", path.display()))
    }

    /// The MDict header attributes the converter reads: Title, Description, Format, Compact, StyleSheet.
    pub fn to_header(&self) -> BTreeMap<String, String> {
        let mut h = BTreeMap::new();
        h.insert("Title".into(), self.title.clone());
        if !self.description.is_empty() {
            h.insert("Description".into(), self.description.clone());
        }
        let format = match self.content {
            ContentType::Text => "Text",
            ContentType::Markdown => "Markdown",
            ContentType::Json => "Json",
            ContentType::Html | ContentType::HtmlCompact => "Html",
        };
        h.insert("Format".into(), format.into());
        if !self.compact_styles.is_empty() {
            h.insert("Compact".into(), "Yes".into());
            h.insert("StyleSheet".into(), stylesheet_text(&self.compact_styles));
        }
        h
    }
}

/// An MDict style sheet: for each style, its number, opening and closing string on three lines.
pub fn stylesheet_text(styles: &BTreeMap<String, [String; 2]>) -> String {
    let mut v: Vec<(u32, &[String; 2])> = styles.iter().filter_map(|(k, x)| k.parse().ok().map(|n| (n, x))).collect();
    v.sort_by_key(|x| x.0);
    v.iter().map(|(n, [o, c])| format!("{n}\n{o}\n{c}\n")).collect()
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    /// Turn `res://` links back into the relative and `sound://` links MDict uses.
    pub source_links: bool,
    /// Put the page head (style sheet and script links moved out of the entries) back at
    /// the start of every entry, as MDict sources have them.
    pub page_head: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions { source_links: true, page_head: true }
    }
}

#[derive(Debug, Default)]
pub struct ExportReport {
    pub entries: usize,
    pub pages: usize,
    pub redirects: usize,
    /// Redirects to a place in their entry, written as `@@@LINK=word#anchor`.
    pub anchors: usize,
    /// Those written without the anchor, because something has `word#anchor` as its key.
    pub anchors_lost: Vec<String>,
    /// Entries with a line that is only `</>`, which can't be written as source text.
    pub unsafe_bodies: Vec<String>,
    pub text_path: PathBuf,
    pub meta_path: PathBuf,
    pub stylesheet_path: Option<PathBuf>,
    /// For a dictionary built from given templates: the `<name>.templates` folder written, and its files.
    pub templates_dir: Option<(PathBuf, Vec<String>)>,
    /// For a dictionary with user data (USER): the `<name>.user` folder written, its item
    /// count and their total size.
    pub user_dir: Option<(PathBuf, usize, u64)>,
    /// For entries in JSON: the `<name>.views` folder written, and its files.
    pub views_dir: Option<(PathBuf, Vec<String>)>,
    /// For a dictionary with contents trees: the `<name>.toc.json` written, and how many trees.
    pub toc: Option<(PathBuf, usize)>,
    pub bytes: u64,
}

/// `<out>` (UTF-8, CRLF between lines) with every entry and every variant or redirect key
/// as an `@@@LINK=` entry, `<out stem>.meta.json`, and for compact HTML `<out stem>.stylesheet.txt`.
/// A dictionary built from given templates keeps them apart: its entries are written as stored
/// and the templates go to `<out stem>.templates/`, where `odix-cli build` finds them. The
/// author's own data (USER) goes to `<out stem>.user/`, one file for each item, and the contents
/// trees to `<out stem>.toc.json`.
pub fn export_text(odix: &Odix, out: &Path, opts: &ExportOptions) -> Result<ExportReport> {
    let mut rep = ExportReport { text_path: out.to_path_buf(), ..Default::default() };
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let is_html = matches!(odix.meta.content, ContentType::Html | ContentType::HtmlCompact);
    let links = opts.source_links && is_html;
    let given = crate::templates::is_given(odix);
    if given {
        let tm = odix.templates()?;
        let tm = if opts.source_links { crate::templates::map(tm, |x| links::unrewrite(x).into_owned()) } else { tm.clone() };
        let dir = sidecar(out, "templates");
        let files = crate::templates::write_dir(&dir, &tm)?;
        rep.templates_dir = Some((dir, files));
    }
    // Found templates go back into every entry, as MDict sources have them.
    let tm = if given { odix_core::render::Templates::default() } else { odix.templates()?.clone() };
    let head = if opts.page_head && is_html { tm.page_head.clone() } else { String::new() };
    let fix = |s: String| if links { links::unrewrite(&s).into_owned() } else { s };
    let head = fix(head);

    let tmp = PathBuf::from(format!("{}.tmp", out.display()));
    let file = std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let mut w = BufWriter::with_capacity(1 << 20, file);
    let n = odix.entry_count();
    let pages = odix.meta.page_count.min(n);
    let mut headwords = Vec::with_capacity(n as usize);
    for id in 0..n {
        let hw = odix.headword(id)?;
        let raw = String::from_utf8_lossy(&odix.entry_raw(id)?).into_owned();
        let mut body = String::with_capacity(head.len() + tm.entry_header.len() + raw.len() + tm.entry_footer.len());
        body.push_str(&head);
        body.push_str(&fix(format!("{}{raw}{}", tm.entry_header, tm.entry_footer)));
        if body.lines().any(|l| l.trim_end() == END) {
            rep.unsafe_bodies.push(hw.clone());
            body = body.lines().map(|l| if l.trim_end() == END { "&lt;/&gt;" } else { l }).collect::<Vec<_>>().join("\r\n");
        }
        write!(w, "{}\r\n{body}\r\n{END}\r\n", hw.replace(['\r', '\n'], " "))?;
        if id >= n - pages {
            rep.pages += 1;
        } else {
            rep.entries += 1;
        }
        headwords.push(hw);
    }
    for (key, id, anchor) in odix.redirects()? {
        let target = &headwords[id as usize];
        if key == *target {
            continue;
        }
        let place = match &anchor {
            Some(a) if odix.lookup(&format!("{target}#{a}"))?.is_empty() => {
                rep.anchors += 1;
                format!("#{a}")
            }
            Some(a) => {
                rep.anchors_lost.push(format!("{key} → {target}#{a}"));
                String::new()
            }
            None => String::new(),
        };
        write!(w, "{}\r\n@@@LINK={target}{place}\r\n{END}\r\n", key.replace(['\r', '\n'], " "))?;
        rep.redirects += 1;
    }
    let f = w.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;
    drop(f);
    if out.exists() {
        std::fs::remove_file(out)?;
    }
    std::fs::rename(&tmp, out)?;
    rep.bytes = std::fs::metadata(out)?.len();

    let meta = SourceMeta::from_odix(odix, links);
    rep.meta_path = sidecar(out, "meta.json");
    std::fs::write(&rep.meta_path, serde_json::to_string_pretty(&meta)?)?;
    if !meta.compact_styles.is_empty() {
        let p = sidecar(out, "stylesheet.txt");
        std::fs::write(&p, stylesheet_text(&meta.compact_styles).replace('\n', "\r\n"))?;
        rep.stylesheet_path = Some(p);
    }
    if odix.user_section().is_some() {
        let dir = sidecar(out, "user");
        let (n, size) = crate::user_data::write_dir(odix, &dir)?;
        rep.user_dir = Some((dir, n, size));
    }
    if let Some(v) = odix.views()? {
        let dir = sidecar(out, "views");
        let files = crate::views::write_dir(&dir, &v)?;
        rep.views_dir = Some((dir, files));
    }
    if let Some(t) = Toc::from_odix(odix)? {
        let p = sidecar(out, "toc.json");
        std::fs::write(&p, t.to_json()?)?;
        rep.toc = Some((p, t.trees.len()));
    }
    Ok(rep)
}

/// `dir/name.txt` → `dir/name.<suffix>`.
pub fn sidecar(text_path: &Path, suffix: &str) -> PathBuf {
    let stem = text_path.file_stem().unwrap_or_default().to_string_lossy();
    text_path.with_file_name(format!("{stem}.{suffix}"))
}
