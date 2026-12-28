//! `odix-cli res`: resource packages. Sources are MDD files (with their `.1.mdd`, `.2.mdd`, …
//! parts), MDX files (their MDD files and the loose files beside them, as `odix-cli convert`
//! packs them), ZIP files and folders.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::Subcommand;

use odix_core::format::resource_zip_uuid;
use odix_core::Odix;
use odix_tools::resources::{self, for_each_member, safe_member_name, zip_comment, PackStep, ResReport, SourceKind};

use crate::mb;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pack MDD files, MDX resources, ZIPs and folders into one resource ZIP.
    /// When two sources have a file of the same name, the first one wins.
    Pack {
        /// .mdd, .mdx, .zip files or folders.
        #[arg(required = true)]
        sources: Vec<PathBuf>,
        /// The ZIP to write (default with --for: <name>.res.zip beside the ODIX file).
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// The ODIX file the ZIP belongs to: its UUID goes in the ZIP comment.
        #[arg(long = "for", value_name = "ODIX")]
        for_odix: Option<PathBuf>,
        /// The UUID for the ZIP comment, when there is no ODIX file to take it from.
        #[arg(long, conflicts_with = "for_odix")]
        uuid: Option<String>,
        /// Overwrite the ZIP if it exists.
        #[arg(long)]
        force: bool,
    },
    /// List the files in an MDD, a ZIP or a folder.
    List {
        source: PathBuf,
        /// Print the list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Extract MDD or ZIP files into a folder.
    Extract {
        #[arg(required = true)]
        sources: Vec<PathBuf>,
        /// Folder to extract into.
        #[arg(short, long)]
        out: PathBuf,
        /// Overwrite files that already exist (otherwise they are skipped).
        #[arg(long)]
        force: bool,
    },
    /// Read every file of MDD or ZIP files (ZIP CRCs are checked) and, with --for, check
    /// that a ZIP's comment names the ODIX file's UUID.
    Verify {
        #[arg(required = true)]
        sources: Vec<PathBuf>,
        #[arg(long = "for", value_name = "ODIX")]
        for_odix: Option<PathBuf>,
    },
}

pub fn run(a: Args) -> Result<()> {
    match a.command {
        Cmd::Pack { sources, out, for_odix, uuid, force } => pack(&sources, out, for_odix, uuid, force),
        Cmd::List { source, json } => list(&source, json),
        Cmd::Extract { sources, out, force } => extract(&sources, &out, force),
        Cmd::Verify { sources, for_odix } => verify(&sources, for_odix),
    }
}

fn is_ext(p: &Path, ext: &str) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn pack(sources: &[PathBuf], out: Option<PathBuf>, for_odix: Option<PathBuf>, uuid: Option<String>, force: bool) -> Result<()> {
    let uuid = match (&for_odix, uuid) {
        (Some(o), _) => Some(Odix::open(o).with_context(|| format!("opening {}", o.display()))?.uuid()),
        (None, u) => u,
    };
    let out = match (out, &for_odix) {
        (Some(o), _) => o,
        (None, Some(o)) => o.with_file_name(odix_tools::resources::res_zip_name(&o.file_stem().unwrap_or_default().to_string_lossy())),
        (None, None) => bail!("give the ZIP to write with -o, or the ODIX file it belongs to with --for"),
    };
    if out.exists() && !force {
        bail!("{} exists (use --force to overwrite it)", out.display());
    }
    if let Some(o) = &for_odix {
        let odix = Odix::open(o)?;
        let name = out.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let stem_zip = odix_tools::resources::res_zip_name(&o.file_stem().unwrap_or_default().to_string_lossy());
        let listed = odix.meta.resources.iter().any(|r| r.eq_ignore_ascii_case(&name));
        if !listed && !name.eq_ignore_ascii_case(&stem_zip) && !odix.meta.resources.is_empty() {
            eprintln!("note: {} lists {:?} as its resources, not {name}", o.display(), odix.meta.resources);
        }
    }

    let r = resources::pack_with(sources, &out, uuid.as_deref(), &odix_tools::job::NoJob, |step| match step {
        PackStep::LooseBeside(mdx) => {
            let n = resources::loose_files(mdx).len();
            if n > 0 {
                println!("  {n} loose files beside {}", mdx.display());
            }
        }
        PackStep::Source(p) => println!("  {}", p.display()),
    })?;
    print_report(&out, &r, uuid.as_deref());
    Ok(())
}

fn print_report(out: &Path, r: &ResReport, uuid: Option<&str>) {
    println!(
        "{}  {}  ({} files: {} stored, {} deflated, {} loose; {} duplicates and {} unsafe names left out; {} in)",
        out.display(), mb(r.zip_bytes), r.members, r.stored, r.deflated, r.loose, r.duplicates, r.rejected, mb(r.input_bytes)
    );
    match uuid {
        Some(u) => println!("  comment ODIX-UUID={u}"),
        None => println!("  no ODIX-UUID comment (use --for or --uuid to pair it with an ODIX file)"),
    }
}

fn list(source: &Path, json: bool) -> Result<()> {
    let mut items: Vec<(String, u64)> = Vec::new();
    for_each_member(source, |name, data| {
        items.push((name.to_owned(), data.len() as u64));
        Ok(())
    })?;
    let total: u64 = items.iter().map(|x| x.1).sum();
    if json {
        let v: Vec<_> = items.iter().map(|(n, s)| serde_json::json!({"name": n, "size": s})).collect();
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        for (n, s) in &items {
            println!("{s:>12}  {n}");
        }
        println!("{} files, {}", items.len(), mb(total));
    }
    Ok(())
}

fn extract(sources: &[PathBuf], out: &Path, force: bool) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let (mut written, mut skipped, mut unsafe_names) = (0u64, 0u64, 0u64);
    let mut bytes = 0u64;
    for src in sources {
        if resources::source_kind(src)? == SourceKind::Folder {
            bail!("{} is a folder: nothing to extract", src.display());
        }
        for_each_member(src, |name, data| {
            if !safe_member_name(name) {
                unsafe_names += 1;
                eprintln!("left out (unsafe name): {name}");
                return Ok(());
            }
            let p = out.join(name);
            if p.exists() && !force {
                skipped += 1;
                return Ok(());
            }
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(&p, data).with_context(|| format!("writing {}", p.display()))?;
            written += 1;
            bytes += data.len() as u64;
            Ok(())
        })?;
    }
    println!("{written} files written to {} ({}), {skipped} already there and skipped, {unsafe_names} unsafe names left out", out.display(), mb(bytes));
    Ok(())
}

fn verify(sources: &[PathBuf], for_odix: Option<PathBuf>) -> Result<()> {
    let want = match &for_odix {
        Some(o) => Some(Odix::open(o).with_context(|| format!("opening {}", o.display()))?.uuid()),
        None => None,
    };
    let mut bad = 0;
    for src in sources {
        let mut n = 0u64;
        let mut bytes = 0u64;
        let r = for_each_member(src, |_, data| {
            n += 1;
            bytes += data.len() as u64;
            Ok(())
        });
        match r {
            Ok(()) => println!("{}: {n} files, {}, all readable", src.display(), mb(bytes)),
            Err(e) => {
                bad += 1;
                println!("{}: FAILED after {n} files: {e:#}", src.display());
                continue;
            }
        }
        if is_ext(src, "zip") {
            let c = zip_comment(src)?;
            match (resource_zip_uuid(&c), &want) {
                (Some(u), Some(w)) if u.eq_ignore_ascii_case(w) => println!("  ODIX-UUID={u} matches"),
                (Some(u), Some(w)) => {
                    bad += 1;
                    println!("  ODIX-UUID={u} does NOT match the ODIX file's {w}");
                }
                (Some(u), None) => println!("  ODIX-UUID={u}"),
                (None, Some(_)) => {
                    bad += 1;
                    println!("  no ODIX-UUID comment");
                }
                (None, None) => println!("  no ODIX-UUID comment"),
            }
        }
    }
    if bad > 0 {
        bail!("{bad} problem(s) found");
    }
    Ok(())
}
