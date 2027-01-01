//! The views of a dictionary in JSON given as files: a folder with `entry.html`, the views it
//! includes and perhaps `schema.json`. `odix-cli build --views <folder>` reads them, and
//! `odix-cli export` writes them as `<name>.views/` beside the text.

use std::path::Path;

use anyhow::{bail, Context, Result};

use odix_core::view::engine::{ENTRY, SCHEMA};
use odix_core::view::Views;

/// Whether a file of this name belongs to the views.
pub fn is_view(name: &str) -> bool {
    name == SCHEMA || name.strip_suffix(".html").is_some_and(|s| !s.is_empty() && !s.starts_with('.') && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)))
}

/// Reads the views in `dir`. As with templates, a byte-order mark and the line breaks at the end of
/// a file are dropped. Any other file is an error: it is probably a view with a name that can't be.
pub fn read_dir(dir: &Path) -> Result<Views> {
    let mut v = Views::default();
    for f in std::fs::read_dir(dir).with_context(|| format!("reading the views in {}", dir.display()))? {
        let p = f?.path();
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !p.is_file() || !is_view(&name) {
            bail!("{} isn't a view: only {SCHEMA} and .html files with letters, digits, - and _ in their names can be there", p.display());
        }
        v.0.insert(name, read_file(&p)?);
    }
    if !v.0.contains_key(ENTRY) {
        bail!("{} has no {ENTRY}", dir.display());
    }
    Ok(v)
}

/// Reads one file of the views, as [`read_dir`] does.
pub fn read_file(file: &Path) -> Result<String> {
    let s = std::fs::read_to_string(file).with_context(|| format!("reading {} (it must be UTF-8)", file.display()))?;
    Ok(s.strip_prefix('\u{feff}').unwrap_or(&s).trim_end_matches(['\r', '\n']).replace("\r\n", "\n"))
}

/// Writes the views to `dir` (created if needed). Views there that the dictionary doesn't have are
/// removed.
pub fn write_dir(dir: &Path, v: &Views) -> Result<Vec<String>> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    for f in std::fs::read_dir(dir)? {
        let f = f?;
        let name = f.file_name().to_string_lossy().into_owned();
        if is_view(&name) && !v.0.contains_key(&name) {
            std::fs::remove_file(f.path()).with_context(|| format!("removing {}", f.path().display()))?;
        }
    }
    for (name, text) in &v.0 {
        // The names in a file come from whoever made it.
        if !is_view(name) {
            bail!("the dictionary has a view with the name {name:?}, which can't be written as a file");
        }
        std::fs::write(dir.join(name), format!("{text}\n")).with_context(|| format!("writing {name}"))?;
    }
    Ok(v.0.keys().cloned().collect())
}
