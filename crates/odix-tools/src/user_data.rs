//! The dictionary author's own data (the USER section) as a folder: each file is an item, named
//! by its path in the folder with `/` between folders. `odix-cli build --user-data` reads such a
//! folder and `odix-cli export` writes one (`<name>.user`).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use odix_core::user::name_problem;
use odix_core::Odix;

/// Every file under `dir`, named by its path in it.
pub fn read_dir(dir: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    if !dir.is_dir() {
        bail!("user data folder {} not found", dir.display());
    }
    let mut out = Vec::new();
    walk(dir, String::new(), &mut out)?;
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    Ok(out)
}

fn walk(dir: &Path, prefix: String, out: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?.collect::<std::io::Result<_>>()?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let fname = e.file_name();
        let Some(fname) = fname.to_str() else {
            bail!("{}: the name is not valid Unicode", e.path().display());
        };
        let name = format!("{prefix}{fname}");
        let ty = e.file_type()?;
        if ty.is_dir() {
            walk(&e.path(), format!("{name}/"), out)?;
        } else {
            if let Some(p) = name_problem(&name) {
                bail!("user data file {name:?} can't be stored: its name {p}");
            }
            let bytes = std::fs::read(e.path()).with_context(|| format!("reading {}", e.path().display()))?;
            out.push((name, bytes));
        }
    }
    Ok(())
}

/// The USER section for the files under `dir`.
pub fn encode_dir(dir: &Path) -> Result<Vec<u8>> {
    Ok(odix_core::user::encode(read_dir(dir)?)?)
}

/// Writes every item of `odix` under `dir`, which is emptied first. Returns the item count and
/// their total size.
pub fn write_dir(odix: &Odix, dir: &Path) -> Result<(usize, u64)> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).with_context(|| format!("removing the old {}", dir.display()))?;
    }
    let mut total = 0;
    let items = odix.user_items()?;
    for it in items {
        // Names were checked when the file was built; check again, as a file may come from anywhere.
        if let Some(p) = name_problem(&it.name) {
            bail!("user data item {:?} can't be written: its name {p}", it.name);
        }
        let path: PathBuf = it.name.split('/').fold(dir.to_path_buf(), |p, part| p.join(part));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = odix.user_item(&it.name)?.expect("listed item");
        std::fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
        total += it.size;
    }
    Ok((items.len(), total))
}

/// Item count and total size, for reports.
pub fn summary(section: &[u8]) -> Result<(usize, u64)> {
    let items = odix_core::user::parse(section)?;
    Ok((items.len(), items.iter().map(|i| i.size).sum()))
}
