//! TMPL templates given as files: a folder with up to five HTML files, one per part
//! (`page_head.html`, `body_header.html`, `body_footer.html`, `entry_header.html`,
//! `entry_footer.html`). `odix-cli build --templates <folder>` reads them, and `odix-cli export`
//! writes them as `<name>.templates/` beside the text for a dictionary built that way.
//!
//! A dictionary built from given templates is marked in META `source.templates = "given"`, so
//! `export` and `merge` keep its templates as they are instead of putting them back into every
//! entry and finding them again.

use std::path::Path;

use anyhow::{bail, Context, Result};

use odix_core::render::Templates;
use odix_core::{ContentType, Odix};

/// The part names, which are also the file names without `.html`.
pub const PARTS: [&str; 5] = ["page_head", "body_header", "body_footer", "entry_header", "entry_footer"];

/// The META `source` key and value that mark given templates.
pub const SOURCE_KEY: &str = "templates";
pub const SOURCE_GIVEN: &str = "given";

pub fn part<'a>(t: &'a Templates, name: &str) -> &'a String {
    match name {
        "page_head" => &t.page_head,
        "body_header" => &t.body_header,
        "body_footer" => &t.body_footer,
        "entry_header" => &t.entry_header,
        _ => &t.entry_footer,
    }
}

pub fn part_mut<'a>(t: &'a mut Templates, name: &str) -> &'a mut String {
    match name {
        "page_head" => &mut t.page_head,
        "body_header" => &mut t.body_header,
        "body_footer" => &mut t.body_footer,
        "entry_header" => &mut t.entry_header,
        _ => &mut t.entry_footer,
    }
}

/// Every part changed by `f`.
pub fn map(t: &Templates, f: impl Fn(&str) -> String) -> Templates {
    let mut out = Templates::default();
    for name in PARTS {
        *part_mut(&mut out, name) = f(part(t, name));
    }
    out
}

/// Reads the parts in `dir`. A missing file is an empty part, but the folder must hold at least
/// one of them. A byte-order mark is dropped, and so are the line breaks at the end of a file
/// (an editor adds one), so that `entry_header.html` doesn't put a line break before every entry.
pub fn read_dir(dir: &Path) -> Result<Templates> {
    if !dir.is_dir() {
        bail!("template folder {} not found", dir.display());
    }
    let mut t = Templates::default();
    let mut found = 0;
    for name in PARTS {
        let p = dir.join(format!("{name}.html"));
        if !p.is_file() {
            continue;
        }
        let s = std::fs::read_to_string(&p).with_context(|| format!("reading {} (it must be UTF-8)", p.display()))?;
        let s = s.strip_prefix('\u{feff}').unwrap_or(&s);
        *part_mut(&mut t, name) = s.trim_end_matches(['\r', '\n']).to_owned();
        found += 1;
    }
    if found == 0 {
        bail!("{} has none of the template files ({})", dir.display(), PARTS.map(|p| format!("{p}.html")).join(", "));
    }
    Ok(t)
}

/// Writes the non-empty parts to `dir` (created if needed), after removing any part files
/// already there. Returns the files written.
pub fn write_dir(dir: &Path, t: &Templates) -> Result<Vec<String>> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut written = Vec::new();
    for name in PARTS {
        let p = dir.join(format!("{name}.html"));
        if p.exists() {
            std::fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
        }
        let body = part(t, name);
        if !body.is_empty() {
            // Reading drops one byte-order mark, so a part that starts with one gets a second.
            let bom = if body.starts_with('\u{feff}') { "\u{feff}" } else { "" };
            std::fs::write(&p, format!("{bom}{body}\n")).with_context(|| format!("writing {}", p.display()))?;
            written.push(format!("{name}.html"));
        }
    }
    Ok(written)
}

/// Whether the file was built from given templates (META `source.templates`). Those around entries
/// in JSON always are: they can't be put back into the entries.
pub fn is_given(odix: &Odix) -> bool {
    odix.meta.source.as_ref().and_then(|s| s.get(SOURCE_KEY)).and_then(|v| v.as_str()) == Some(SOURCE_GIVEN)
        || odix.meta.content == ContentType::Json && odix.templates().is_ok_and(|t| !t.is_empty())
}

/// One line about the parts: their names and sizes, or "(none)".
pub fn describe(t: &Templates) -> String {
    let v: Vec<String> = PARTS.iter().filter(|n| !part(t, n).is_empty()).map(|n| format!("{n} {} B", part(t, n).len())).collect();
    if v.is_empty() {
        "(none)".into()
    } else {
        v.join(", ")
    }
}
