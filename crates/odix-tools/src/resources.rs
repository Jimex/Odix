//! MDD and loose files → resource ZIP. Already-compressed media is stored,
//! everything else deflated. The archive comment pairs the ZIP with the ODIX file.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use unicode_normalization::UnicodeNormalization;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use odix_build::job::{Job, Meter, NoJob, Phase};
use odix_build::{move_into_place, TempFile};

use crate::links::clean_path;

const STORED: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "mp3", "ogg", "oga", "opus", "spx", "m4a", "aac", "mp4", "webm",
    "flac", "woff", "woff2", "zip", "gz",
];

/// Loose files next to the MDX that MDict readers load alongside it.
const LOOSE: &[&str] = &["css", "js", "ini", "ttf", "otf", "woff", "woff2", "png", "jpg", "jpeg", "gif", "svg", "webp"];

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ResReport {
    pub members: u64,
    pub stored: u64,
    pub deflated: u64,
    pub loose: u64,
    pub duplicates: u64,
    pub rejected: u64,
    pub input_bytes: u64,
    pub zip_bytes: u64,
}

fn method_for(path: &str) -> CompressionMethod {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    if STORED.contains(&ext.as_str()) {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    }
}

/// The resource ZIP the converter writes for `<stem>.odix`: `<stem>.res.zip`, the name MDict
/// readers give a dictionary's resource ZIP. (A plain `<stem>.zip` is often the archive the
/// dictionary was downloaded in, so it is never written.)
pub fn res_zip_name(stem: &str) -> String {
    format!("{stem}.res.zip")
}

/// The resource ZIP of an ODIX file whose META lists none: `<name>.res.zip` beside it, or
/// `<name>.zip`, which converters wrote before.
pub fn default_res_zip(odix: &Path) -> Option<PathBuf> {
    let stem = odix.with_extension("");
    [format!("{}.res.zip", stem.display()), format!("{}.zip", stem.display())]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

/// `name.res.zip`, then `name.res.1.zip`, `name.res.2.zip`, …: the resource ZIPs MDict readers
/// load in place of the MDD files.
pub fn find_res_zips(mdx: &Path) -> Vec<PathBuf> {
    let stem = mdx.with_extension("");
    let mut out = Vec::new();
    let first = PathBuf::from(format!("{}.res.zip", stem.display()));
    if !first.is_file() {
        return out;
    }
    out.push(first);
    for n in 1.. {
        let p = PathBuf::from(format!("{}.res.{n}.zip", stem.display()));
        if !p.is_file() {
            break;
        }
        out.push(p);
    }
    out
}

/// The packed resources an MDX has, as MDict readers choose them: its resource ZIPs when there
/// are any, otherwise its MDD files.
pub fn mdx_resources(mdx: &Path) -> Vec<PathBuf> {
    let zips = find_res_zips(mdx);
    if zips.is_empty() {
        find_mdds(mdx)
    } else {
        zips
    }
}

/// `name.mdd`, then `name.1.mdd`, `name.2.mdd`, … as MDict splits them.
pub fn find_mdds(mdx: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let stem = mdx.with_extension("");
    let first = stem.with_extension("mdd");
    if first.exists() {
        out.push(first);
    }
    for n in 1.. {
        let p = PathBuf::from(format!("{}.{n}.mdd", stem.display()));
        if !p.exists() {
            break;
        }
        out.push(p);
    }
    out
}

/// Files next to the MDX that MDict readers load with it (css, js, fonts, images), sorted.
pub fn loose_files(mdx_path: &Path) -> Vec<PathBuf> {
    // The folder of a bare file name is "", which can't be read.
    let dir = mdx_path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .filter(|p| {
            p.extension()
                .map(|e| LOOSE.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
                .unwrap_or(false)
        })
        .collect();
    v.sort();
    v
}

pub fn has_loose_files(mdx_path: &Path) -> bool {
    !loose_files(mdx_path).is_empty()
}

/// The MDX's packed resources ([`mdx_resources`]: MDD files or resource ZIPs) and the loose files
/// next to it → `out`, as the converter packs them. `out` may be one of those ZIPs: they are read
/// before it is replaced.
pub fn write_zip(mdx_path: &Path, mdds: &[PathBuf], out: &Path, uuid: &str, job: &dyn Job) -> Result<ResReport> {
    let mut meter = Meter::new(job, Phase::Resources, None)?;
    let mut z = ZipPacker::create(out)?;
    // Loose files win over MDD members of the same name, as in MDict readers.
    for p in loose_files(mdx_path) {
        meter.add(1)?;
        let data = std::fs::read(&p)?;
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if z.add(&name, &data)? {
            z.rep.loose += 1;
        }
    }
    for mdd_path in mdds {
        z.add_source(mdd_path, &mut meter)?;
    }
    meter.finish();
    z.finish(Some(uuid))
}

/// A member name that is safe to write under a folder: no `..`, no drive or scheme, not empty.
pub fn safe_member_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.split('/').any(|s| s == ".." || s.contains(':'))
}

/// Writes a resource ZIP: to `<out>.tmp` first, renamed over `out` by [`ZipPacker::finish`]
/// or deleted when the packer is dropped before that.
/// The first member of a name wins; later ones are counted as duplicates.
pub struct ZipPacker {
    zw: ZipWriter<BufWriter<File>>,
    seen: HashSet<String>,
    base: SimpleFileOptions,
    /// After `zw`, which has the file open and is dropped first.
    tmp: TempFile,
    out: PathBuf,
    pub rep: ResReport,
}

impl ZipPacker {
    pub fn create(out: &Path) -> Result<ZipPacker> {
        let tmp = TempFile(PathBuf::from(format!("{}.tmp", out.display())));
        let f = File::create(&tmp.0).with_context(|| format!("creating {}", tmp.0.display()))?;
        Ok(ZipPacker {
            zw: ZipWriter::new(BufWriter::with_capacity(1 << 20, f)),
            seen: HashSet::new(),
            base: SimpleFileOptions::default().last_modified_time(DateTime::default()).large_file(false),
            tmp,
            out: out.to_path_buf(),
            rep: ResReport::default(),
        })
    }

    /// Adds one member; false when the name was rejected or is already in the ZIP.
    pub fn add(&mut self, name: &str, data: &[u8]) -> Result<bool> {
        let name: String = clean_path(name).nfc().collect();
        if !safe_member_name(&name) {
            self.rep.rejected += 1;
            return Ok(false);
        }
        if !self.seen.insert(name.clone()) {
            self.rep.duplicates += 1;
            return Ok(false);
        }
        let m = method_for(&name);
        let opts = if m == CompressionMethod::Deflated {
            self.base.compression_method(m).compression_level(Some(6))
        } else {
            self.base.compression_method(m)
        };
        let opts = opts.large_file(data.len() as u64 >= 0xFFFF_FFFF);
        self.zw.start_file(name, opts)?;
        self.zw.write_all(data)?;
        self.rep.members += 1;
        self.rep.input_bytes += data.len() as u64;
        if m == CompressionMethod::Stored {
            self.rep.stored += 1;
        } else {
            self.rep.deflated += 1;
        }
        Ok(true)
    }

    /// Adds every member of an MDD, a ZIP or a folder (see [`for_each_member`]), counting them in `meter`.
    pub fn add_source(&mut self, path: &Path, meter: &mut Meter) -> Result<()> {
        for_each_member(path, |name, data| {
            meter.add(1)?;
            self.add(name, data).map(|_| ())
        })
    }

    /// [`ZipPacker::add_source`] for the members whose name `want` accepts. The others aren't read.
    pub fn add_source_if(&mut self, path: &Path, want: &dyn Fn(&str) -> bool, meter: &mut Meter) -> Result<()> {
        for_each_member_if(path, want, |name, data| {
            meter.add(1)?;
            self.add(name, data).map(|_| ())
        })
    }

    /// Writes the comment (`ODIX-UUID=…` when a UUID is given) and moves the ZIP into place.
    pub fn finish(mut self, uuid: Option<&str>) -> Result<ResReport> {
        if let Some(u) = uuid {
            self.zw.set_comment(odix_core::format::resource_zip_comment(u));
        }
        let w = self.zw.finish()?;
        let f = w.into_inner().map_err(|e| e.into_error())?;
        f.sync_all()?;
        drop(f);
        move_into_place(&self.tmp.0, &self.out)?;
        self.rep.zip_bytes = std::fs::metadata(&self.out)?.len();
        Ok(self.rep)
    }
}

/// What a resource source is, from its extension (or being a folder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Mdd,
    Zip,
    Folder,
}

pub fn source_kind(path: &Path) -> Result<SourceKind> {
    if path.is_dir() {
        return Ok(SourceKind::Folder);
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mdd" => Ok(SourceKind::Mdd),
        "zip" => Ok(SourceKind::Zip),
        _ if !path.exists() => anyhow::bail!("{} not found", path.display()),
        _ => anyhow::bail!("{}: not an .mdd, a .zip or a folder", path.display()),
    }
}

/// Calls `f(name, data)` for every member of an MDD, every file of a ZIP, or every file
/// under a folder (names relative to it). Names are cleaned (forward slashes, no leading
/// slash) and NFC, as they are stored in a resource ZIP.
pub fn for_each_member(path: &Path, f: impl FnMut(&str, &[u8]) -> Result<()>) -> Result<()> {
    for_each_member_if(path, &|_| true, f)
}

/// [`for_each_member`] for the members whose name `want` accepts. The others aren't read.
pub fn for_each_member_if(path: &Path, want: &dyn Fn(&str) -> bool, mut f: impl FnMut(&str, &[u8]) -> Result<()>) -> Result<()> {
    match source_kind(path)? {
        SourceKind::Mdd => {
            let mdd = mdx::Mdx::open(path, mdx::Inflater::Libdeflate).with_context(|| format!("opening {}", path.display()))?;
            mdd.for_each_record(|i, data| {
                let name: String = clean_path(&mdd.keys[i].key).nfc().collect();
                if want(&name) { f(&name, data) } else { Ok(()) }
            })
        }
        SourceKind::Zip => {
            let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
            let mut za = zip::ZipArchive::new(std::io::BufReader::new(file)).with_context(|| format!("reading {}", path.display()))?;
            let mut buf = Vec::new();
            for i in 0..za.len() {
                let mut m = za.by_index(i)?;
                if m.is_dir() {
                    continue;
                }
                let name: String = clean_path(m.name()).nfc().collect();
                if !want(&name) {
                    continue;
                }
                buf.clear();
                std::io::Read::read_to_end(&mut m, &mut buf).with_context(|| format!("reading {name} in {}", path.display()))?;
                f(&name, &buf)?;
            }
            Ok(())
        }
        SourceKind::Folder => {
            let mut files = Vec::new();
            walk(path, &mut files)?;
            files.sort();
            for p in files {
                let rel = p.strip_prefix(path).unwrap().to_string_lossy().replace('\\', "/");
                let name: String = rel.nfc().collect();
                if !want(&name) {
                    continue;
                }
                let data = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
                f(&name, &data)?;
            }
            Ok(())
        }
    }
}

/// The names [`for_each_member`] gives for a ZIP or a folder, without reading the files.
pub fn member_names(path: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    match source_kind(path)? {
        SourceKind::Folder => {
            let mut files = Vec::new();
            walk(path, &mut files)?;
            out.extend(files.iter().map(|p| p.strip_prefix(path).unwrap().to_string_lossy().replace('\\', "/").nfc().collect::<String>()));
        }
        SourceKind::Zip => {
            let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
            let za = zip::ZipArchive::new(std::io::BufReader::new(file)).with_context(|| format!("reading {}", path.display()))?;
            out.extend(za.file_names().filter(|n| !n.ends_with(['/', '\\'])).map(|n| clean_path(n).nfc().collect::<String>()));
        }
        SourceKind::Mdd => {
            let mdd = mdx::Mdx::open(path, mdx::Inflater::Libdeflate).with_context(|| format!("opening {}", path.display()))?;
            out.extend(mdd.keys.iter().map(|k| clean_path(&k.key).nfc().collect::<String>()));
        }
    }
    Ok(out)
}

/// The data of the member with this name, which is one of [`member_names`]; of several the first.
pub fn read_member(path: &Path, name: &str) -> Result<Vec<u8>> {
    let mut out = None;
    if source_kind(path)? == SourceKind::Mdd {
        // Only the block it is in is unpacked.
        let mdd = mdx::Mdx::open(path, mdx::Inflater::Libdeflate).with_context(|| format!("opening {}", path.display()))?;
        if let Some(i) = mdd.keys.iter().position(|k| clean_path(&k.key).nfc().eq(name.chars())) {
            let (a, b) = mdd.record_range(i);
            out = Some(mdd.read_range(a, b, &mut None).with_context(|| format!("reading {name} in {}", path.display()))?);
        }
    } else {
        for_each_member_if(path, &|n| n == name, |_, data| {
            out.get_or_insert_with(|| data.to_vec());
            Ok(())
        })?;
    }
    out.with_context(|| format!("{} has no {name}", path.display()))
}

/// The first of `names` that any of these MDDs, ZIPs and folders has: where it is, its name there and
/// its data. Case doesn't count, as in the lookups of MDict readers.
pub fn first_member(sources: &[PathBuf], names: &[String]) -> Result<Option<(PathBuf, String, Vec<u8>)>> {
    let plain = |n: &str| n.nfc().collect::<String>().to_lowercase();
    let names: Vec<String> = names.iter().map(|n| plain(n)).collect();
    let mut best: Option<(usize, &PathBuf, String)> = None;
    for s in sources {
        for n in member_names(s)? {
            let rank = names.iter().position(|w| *w == plain(&n));
            if let Some(r) = rank.filter(|r| best.as_ref().is_none_or(|b| *r < b.0)) {
                best = Some((r, s, n));
            }
        }
    }
    best.map(|(_, s, n)| Ok((s.clone(), n.clone(), read_member(s, &n)?))).transpose()
}

/// The size and CRC-32 of a member.
pub type Sum = (u64, u32);

pub fn sum(data: &[u8]) -> Sum {
    (data.len() as u64, crc32fast::hash(data))
}

/// The [`Sum`] of each member whose name `want` accepts; of several with one name the first one's.
/// A ZIP says it without its files being read.
pub fn sums(path: &Path, want: &dyn Fn(&str) -> bool, meter: &mut Meter) -> Result<HashMap<String, Sum>> {
    let mut out = HashMap::new();
    if source_kind(path)? != SourceKind::Zip {
        for_each_member_if(path, want, |name, data| {
            meter.add(1)?;
            out.entry(name.to_owned()).or_insert_with(|| sum(data));
            Ok(())
        })?;
        return Ok(out);
    }
    for_each_zip_member(path, want, |name, m| {
        meter.add(1)?;
        out.entry(name).or_insert((m.size(), m.crc32()));
        Ok(())
    })?;
    Ok(out)
}

/// About how many bytes the members whose name `want` accepts take in a ZIP, at most.
pub fn packed_size(path: &Path, want: &dyn Fn(&str) -> bool) -> Result<u64> {
    let mut n = 0;
    match source_kind(path)? {
        SourceKind::Zip => for_each_zip_member(path, want, |_, m| {
            n += m.compressed_size();
            Ok(())
        })?,
        SourceKind::Mdd => {
            let mdd = mdx::Mdx::open(path, mdx::Inflater::Libdeflate).with_context(|| format!("opening {}", path.display()))?;
            let wanted = (0..mdd.keys.len()).filter(|&i| want(&clean_path(&mdd.keys[i].key).nfc().collect::<String>()));
            n = wanted.map(|i| mdd.record_range(i)).map(|(a, b)| b.saturating_sub(a)).sum();
        }
        SourceKind::Folder => {
            for name in member_names(path)?.iter().filter(|n| want(n)) {
                n += std::fs::metadata(path.join(name)).map_or(0, |m| m.len());
            }
        }
    }
    Ok(n)
}

/// Calls `f` for the files of a ZIP whose name `want` accepts, without unpacking them.
fn for_each_zip_member(path: &Path, want: &dyn Fn(&str) -> bool, mut f: impl FnMut(String, &zip::read::ZipFile<std::io::BufReader<File>>) -> Result<()>) -> Result<()> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut za = zip::ZipArchive::new(std::io::BufReader::new(file)).with_context(|| format!("reading {}", path.display()))?;
    for i in 0..za.len() {
        let m = za.by_index_raw(i)?;
        let name: String = clean_path(m.name()).nfc().collect();
        if !m.is_dir() && want(&name) {
            f(name, &m)?;
        }
    }
    Ok(())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for e in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let p = e?.path();
        if p.is_dir() {
            walk(&p, out)?;
        } else if p.is_file() {
            out.push(p);
        }
    }
    Ok(())
}

/// The comment of a ZIP (empty when it has none).
pub fn zip_comment(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let za = zip::ZipArchive::new(std::io::BufReader::new(file)).with_context(|| format!("reading {}", path.display()))?;
    Ok(String::from_utf8_lossy(za.comment()).into_owned())
}

fn is_ext(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// One step of [`pack`]: the loose files beside an MDX, or an MDD, ZIP or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackStep {
    LooseBeside(PathBuf),
    Source(PathBuf),
}

/// The steps for `sources` (MDD, MDX, ZIP files and folders): an MDX becomes the loose
/// files beside it and its MDD files, an MDD is followed by its `.1.mdd`, `.2.mdd` parts,
/// and a file named twice is used once.
pub fn pack_steps(sources: &[PathBuf]) -> Result<Vec<PackStep>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf, out: &mut Vec<PackStep>| {
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(PackStep::Source(p));
        }
    };
    for s in sources {
        if is_ext(s, "mdx") {
            if !s.is_file() {
                anyhow::bail!("{} not found", s.display());
            }
            out.push(PackStep::LooseBeside(s.clone()));
            for m in find_mdds(s) {
                push(m, &mut out);
            }
        } else if is_ext(s, "mdd") {
            if !s.is_file() {
                anyhow::bail!("{} not found", s.display());
            }
            for m in find_mdds(s) {
                push(m, &mut out);
            }
            push(s.clone(), &mut out);
        } else {
            source_kind(s)?;
            push(s.clone(), &mut out);
        }
    }
    Ok(out)
}

/// Packs `sources` (see [`pack_steps`]) into the resource ZIP `out`; the first file of a name wins.
pub fn pack(sources: &[PathBuf], out: &Path, uuid: Option<&str>) -> Result<ResReport> {
    pack_with(sources, out, uuid, &NoJob, |_| {})
}

/// [`pack`], reporting to `job` and calling `on_step` before each step.
pub fn pack_with(sources: &[PathBuf], out: &Path, uuid: Option<&str>, job: &dyn Job, mut on_step: impl FnMut(&PackStep)) -> Result<ResReport> {
    let steps = pack_steps(sources)?;
    let mut meter = Meter::new(job, Phase::Resources, None)?;
    let mut z = ZipPacker::create(out)?;
    for step in &steps {
        on_step(step);
        match step {
            PackStep::LooseBeside(mdx) => {
                for p in loose_files(mdx) {
                    meter.add(1)?;
                    let data = std::fs::read(&p)?;
                    if z.add(&p.file_name().unwrap().to_string_lossy(), &data)? {
                        z.rep.loose += 1;
                    }
                }
            }
            PackStep::Source(p) => z.add_source(p, &mut meter)?,
        }
    }
    meter.finish();
    z.finish(uuid)
}
