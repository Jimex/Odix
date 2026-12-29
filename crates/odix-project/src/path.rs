//! Paths from a Solution to its projects and from a project to its libraries: relative, with
//! forward slashes, or absolute when the file is on another drive.

use std::path::{Component, Path, PathBuf};

use crate::error::{At, Error, Result};

/// `path` without `.` and `..`, starting from `folder` unless it is absolute. Links aren't followed.
pub fn resolve(folder: &Path, path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in folder.join(path).components() {
        match c {
            Component::CurDir => {}
            // At the root there is nothing to go up to, and `pop` does nothing.
            Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
    }
    out
}

/// The absolute path, without `.` and `..`.
pub fn absolute(p: &Path) -> Result<PathBuf> {
    Ok(resolve(&std::path::absolute(p).at(p)?, ""))
}

/// How a file in `folder` names `target`. Both must be absolute and without `..`.
pub fn relative(folder: &Path, target: &Path) -> Result<String> {
    let (from, to): (Vec<Component>, Vec<Component>) = (folder.components().collect(), target.components().collect());
    let same = from.iter().zip(&to).take_while(|(a, b)| same_name(a, b)).count();
    // Without even the drive in common there is no way from one to the other.
    if same == 0 {
        return as_text(target).map(|t| if cfg!(windows) { t.replace('\\', "/") } else { t });
    }
    let mut parts = vec!["..".to_owned(); from.len() - same];
    for c in &to[same..] {
        parts.push(as_text(c.as_os_str().as_ref())?);
    }
    Ok(parts.join("/"))
}

fn same_name(a: &Component, b: &Component) -> bool {
    if cfg!(windows) {
        a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

fn as_text(p: &Path) -> Result<String> {
    p.to_str().map(str::to_owned).ok_or_else(|| Error::Invalid(format!("{} can't be named in another file: the path is not valid Unicode", p.display())))
}
