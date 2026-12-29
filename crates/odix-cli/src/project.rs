//! `odix-cli project`: dictionary projects (docs/project-format.md).

use std::path::PathBuf;

use anyhow::{bail, Result};

use odix_project::build::{build, current, BuildOptions, Built, Generation};
use odix_project::check::check;
use odix_project::import::{import, ImportOptions};
use odix_project::library::LibraryFile;
use odix_project::manifest::ResourceKind;
use odix_project::path::resolve;
use odix_project::{media, Mode, Project};
use odix_tools::job::NoJob;

use crate::mb;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Make a project from an MDX file or MDict source text, with the media beside it.
    Import(ImportArgs),
    /// Build a project's dictionary into a new numbered folder, build/<profile>/<number>.
    Build(BuildArgs),
    /// Look for redirects that lead nowhere, missing media and words that can't be looked up.
    Check {
        /// The project's .odixproj file.
        project: PathBuf,
    },
    /// Show a project's settings, how much is in it and its newest builds.
    Info {
        /// The project's .odixproj file.
        project: PathBuf,
        /// Print everything as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::Args)]
struct ImportArgs {
    /// One .mdx file, or source text files, read in order. The settings, templates and user data
    /// `odix-cli export` writes beside the first text are used too.
    #[arg(required = true, num_args = 1..)]
    sources: Vec<PathBuf>,
    /// The project's folder: a new or an empty one.
    folder: PathBuf,
    /// Expand compact HTML markers instead of keeping html-compact.
    #[arg(long)]
    expand_compact: bool,
}

#[derive(clap::Args)]
struct BuildArgs {
    /// The project's .odixproj file.
    project: PathBuf,
    /// The build profile (default: the project's default_profile).
    #[arg(long)]
    profile: Option<String>,
    /// Write the files to this folder, which must not exist yet, instead of build/.
    #[arg(short, long, value_name = "FOLDER")]
    out: Option<PathBuf>,
}

pub fn run(a: Args) -> Result<()> {
    match a.command {
        Command::Import(a) => run_import(a),
        Command::Build(a) => run_build(a),
        Command::Check { project } => run_check(project),
        Command::Info { project, json } => run_info(project, json),
    }
}

fn run_import(a: ImportArgs) -> Result<()> {
    let (p, r) = import(&a.sources, &a.folder, &ImportOptions { expand_compact: a.expand_compact }, &NoJob)?;
    println!("Imported {}", a.sources.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    println!("  {} entries, {} redirects", r.entries, r.redirects);
    for f in &r.found {
        println!("  used      {}", f.display());
    }
    println!("  templates {}", if r.templates.is_empty() { "(none)".into() } else { r.templates.join(", ") });
    match &r.media {
        Some(m) => println!("  media     {} files, {}", m.members, mb(m.zip_bytes)),
        None => println!("  media     (none)"),
    }
    if r.user_items > 0 {
        println!("  user data {} items", r.user_items);
    }
    for w in &r.warnings {
        eprintln!("warning: {w}");
    }
    println!("  {}", p.manifest_path().display());
    Ok(())
}

fn run_build(a: BuildArgs) -> Result<()> {
    let start = std::time::Instant::now();
    let b = build(&a.project, &BuildOptions { profile: a.profile, out: a.out }, &NoJob)?;
    println!("Built {} ({})", a.project.display(), b.profile);
    print_built(&b);
    println!("  {:.2} s", start.elapsed().as_secs_f64());
    Ok(())
}

/// What is in a finished build, and its files.
pub fn print_built(b: &Built) {
    println!("  {} entries, {} redirects", b.report.entries, b.report.redirects);
    list("lead nowhere and were left out", &b.report.dangling_redirects);
    list("only lead to each other and were left out", &b.report.redirect_loops);
    if let Some(v) = &b.report.verify {
        println!("  checked {} entries and {} redirects", v.checked, v.redirects_checked);
    }
    for f in std::iter::once(&b.generation.odix).chain(&b.generation.zip) {
        println!("  {}  {}", f.display(), mb(std::fs::metadata(f).map_or(0, |m| m.len())));
    }
}

/// The number of redirects with a problem, and the first of them.
fn list(what: &str, redirects: &[String]) {
    if !redirects.is_empty() {
        println!("  {} redirects {what}:", redirects.len());
        redirects.iter().take(10).for_each(|r| println!("    {r}"));
    }
}

fn run_check(project: PathBuf) -> Result<()> {
    let c = check(&project, &NoJob)?;
    println!("{}: {} entries, {} redirects", project.display(), c.entries, c.redirects);
    list("lead nowhere", &c.nowhere);
    list("only lead to each other", &c.circles);
    if !c.missing_media.is_empty() {
        println!("  {} linked media files are missing:", c.missing_media.len());
        for m in c.missing_media.iter().take(20) {
            println!("    {}  (linked {} times, first in {:?})", m.path, m.links, m.first);
        }
    }
    for s in &c.missing_sources {
        println!("  media source {s} is missing");
    }
    for s in &c.library_problems {
        println!("  {s}");
    }
    if c.without_key != (0, 0) {
        println!("  {} entries and {} redirects have a blank headword or key, so no lookup finds them", c.without_key.0, c.without_key.1);
    }
    for k in c.control_characters.iter().take(20) {
        println!("  {k:?} contains a line break or another control character");
    }
    if c.stale {
        println!("  note: the lists are sorted by other key rules than the project's; opening it for writing puts that right");
    }
    if c.problems() > 0 {
        bail!("{} problem(s) found", c.problems());
    }
    println!("  OK");
    Ok(())
}

fn run_info(project: PathBuf, json: bool) -> Result<()> {
    let p = Project::open(&project, Mode::Read)?;
    let (m, d) = (p.manifest(), &p.manifest().dictionary);
    let (entries, redirects) = p.db().counts()?;
    let (imports, revision, modified) = (p.db().imports()?, p.db().revision()?, p.db().modified()?);
    let builds: Vec<(&String, Option<Generation>)> = m.profiles.keys().map(|n| Ok((n, current(p.folder(), n)?))).collect::<Result<_>>()?;
    let libraries: Vec<(PathBuf, odix_project::Result<LibraryFile>)> = m.resources.iter().filter(|r| r.kind == ResourceKind::Library).map(|r| (resolve(p.folder(), &r.path), media::library(p.folder(), r))).collect();
    if json {
        let libraries: Vec<_> = libraries.iter().map(|(path, l)| serde_json::json!({ "path": path, "name": l.as_ref().ok().map(|l| &l.get().name), "problem": l.as_ref().err().map(ToString::to_string) })).collect();
        let profiles: serde_json::Map<_, _> = builds
            .iter()
            .map(|(n, g)| {
                let g = g.as_ref().map(|g| serde_json::json!({ "number": g.number, "odix": g.odix, "zip": g.zip }));
                (n.to_string(), serde_json::json!({ "settings": m.profiles[*n], "current": g }))
            })
            .collect();
        let v = serde_json::json!({
            "manifest": p.manifest_path(), "project_id": m.project_id, "file_name": m.file_name, "dictionary": d,
            "entries": entries, "redirects": redirects, "revision": revision, "modified": modified,
            "imports": imports, "resources": m.resources, "libraries": libraries, "default_profile": m.default_profile, "profiles": profiles,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    println!("{}", p.manifest_path().display());
    println!("  title      {}", d.title);
    println!("  entries    {entries}, {redirects} redirects");
    println!("  modified   {}", if modified.is_empty() { "(not since it was made)" } else { &modified });
    println!("  content    {:?}; keys ignore {}, case folding {:?}", d.content, odix_core::normalize::describe_chars(&d.strip_chars), d.casefold);
    println!("  project    {}", m.project_id);
    println!("  dictionary {}", d.uuid);
    for i in &imports {
        println!("  imported   {} by {}", i.files.join(", "), i.tool);
    }
    let mut library = libraries.iter();
    for r in &m.resources {
        if r.kind != ResourceKind::Library {
            println!("  media      {}", r.path);
        } else if let Some((path, l)) = library.next() {
            let part = r.only.as_ref().map_or(String::new(), |v| format!(", only {}", v.join(", ")));
            match l {
                Ok(l) => println!("  library    {} ({}{part})", path.display(), l.get().name),
                Err(e) => println!("  library    {} (problem: {e})", path.display()),
            }
        }
    }
    for (n, g) in &builds {
        let default = if **n == m.default_profile { " (default)" } else { "" };
        match g {
            Some(g) => println!("  build      {n}{default}: {}", g.odix.display()),
            None => println!("  build      {n}{default}: not built yet"),
        }
    }
    Ok(())
}
