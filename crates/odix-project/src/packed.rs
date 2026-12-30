//! Media that didn't change since an earlier build aren't packed again: the new build gets the ZIP
//! of that one. `.work/media.json` says what each profile's ZIP was made from. It is only a cache:
//! without it, or when anything looks different, the media are packed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use odix_tools::job::{self, Job};
use odix_tools::resources::{self, ResReport};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::build::Listing;
use crate::error::Result;
use crate::media::{self, Part};

/// How a ZIP is made of the media. A change to what `ZipPacker` writes needs a new name.
const RULES: &str = "odix-media-1";

/// A file that was changed this shortly before it was packed could be changed once more without
/// getting another time, so its ZIP isn't used again.
const SETTLED: Duration = Duration::from_secs(3);

/// What a build's ZIP was made from.
pub(crate) struct Packed {
    made_from: String,
    report: ResReport,
    pub reused: bool,
}

/// A ZIP in `build/`, as it was when it was made.
#[derive(Serialize, Deserialize)]
struct Known {
    /// In the project's folder, with `/`.
    path: String,
    size: u64,
    modified: u128,
    made_from: String,
    report: ResReport,
}

/// By profile.
type Notes = BTreeMap<String, Known>;

fn notes_file(folder: &Path) -> PathBuf {
    folder.join(".work").join("media.json")
}

fn read(folder: &Path) -> Notes {
    std::fs::read(notes_file(folder)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn nanos(t: SystemTime) -> Option<u128> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_nanos())
}

/// A file's size and time.
fn state(path: &Path) -> Option<(u64, u128)> {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some((m.len(), nanos(m.modified().ok()?)?))
}

/// The hash of everything the ZIP is made from, by the names, sizes and times of the files. `None`
/// when these can't show a later change.
fn made_from(parts: &[Part], files: &Listing, uuid: &str) -> Option<String> {
    let mut h = Sha256::new();
    let mut put = |s: &str| {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s);
    };
    put(RULES);
    put(uuid);
    let settled = SystemTime::now().checked_sub(SETTLED)?;
    for p in parts {
        // An own ZIP counts even when it is empty.
        put(if p.is_zip { "zip" } else { "folder" });
        put(if p.shared { "shared" } else { "own" });
        match &p.only {
            Some(only) => {
                put(&only.len().to_string());
                only.iter().for_each(|o| put(o));
            }
            None => put("all"),
        }
        // The listing is sorted by path, so what is in a folder is together.
        for (path, (size, modified)) in files.range(p.path.clone()..).take_while(|f| f.0.starts_with(&p.path)) {
            let modified = modified.filter(|t| *t < settled)?;
            put(path.strip_prefix(&p.path).ok()?.to_str()?);
            put(&format!("{size} {}", nanos(modified)?));
        }
        put("end");
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Makes the ZIP of a build, or takes that of an earlier one. `files` lists what the build reads;
/// the caller sees to it that none of it changes meanwhile. `link`: the ZIP goes into `build/`, where
/// nobody changes it, so it can be the same file under another name.
pub(crate) fn pack(folder: &Path, parts: &[Part], files: &Listing, out: &Path, uuid: &str, link: bool, job: &dyn Job) -> Result<(Option<ResReport>, Option<Packed>)> {
    let made_from = made_from(parts, files, uuid);
    if let Some(from) = &made_from {
        for k in read(folder).into_values().filter(|k| k.made_from == *from) {
            job::check(job)?;
            if take(folder, &k, out, uuid, link) {
                return Ok((Some(k.report.clone()), Some(Packed { made_from: k.made_from, report: k.report, reused: true })));
            }
        }
    }
    // What a failed attempt left would be in the way.
    let _ = std::fs::remove_file(out);
    let report = media::pack(parts, out, uuid, job)?;
    let packed = made_from.zip(report.clone()).map(|(made_from, report)| Packed { made_from, report, reused: false });
    Ok((report, packed))
}

/// Puts a known ZIP at `out`; false when it isn't there any more as it was made, or can't be taken.
fn take(folder: &Path, k: &Known, out: &Path, uuid: &str, link: bool) -> bool {
    let from = folder.join(&k.path);
    let same = |p: &Path| state(p) == Some((k.size, k.modified));
    let paired = resources::zip_comment(&from).is_ok_and(|c| c == odix_core::format::resource_zip_comment(uuid));
    if !same(&from) || !paired {
        return false;
    }
    let _ = std::fs::remove_file(out);
    // A disk may have no links.
    if link && std::fs::hard_link(&from, out).is_ok() {
        return same(out);
    }
    std::fs::copy(&from, out).is_ok_and(|n| n == k.size) && std::fs::File::options().write(true).open(out).and_then(|f| f.sync_all()).is_ok()
}

/// Notes what the ZIP of a finished build was made from. When that fails, the next build packs.
pub(crate) fn remember(folder: &Path, profile: &str, zip: &Path, p: &Packed) {
    let (Some((size, modified)), Ok(path)) = (state(zip), zip.strip_prefix(folder)) else { return };
    let mut notes = read(folder);
    // Those of profiles whose builds are gone.
    notes.retain(|_, k| folder.join(&k.path).is_file());
    let path = path.to_string_lossy().replace('\\', "/");
    notes.insert(profile.into(), Known { path, size, modified, made_from: p.made_from.clone(), report: p.report.clone() });
    let file = notes_file(folder);
    let new = file.with_extension("json.new");
    let text = serde_json::to_vec_pretty(&notes).unwrap_or_default();
    if std::fs::write(&new, text).and_then(|_| std::fs::rename(&new, &file)).is_err() {
        let _ = std::fs::remove_file(&new);
    }
}
