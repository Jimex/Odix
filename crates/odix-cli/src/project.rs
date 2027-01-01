//! `odix-cli project`: dictionary projects (docs/project-format.md).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use odix_core::ContentType;
use odix_project::build::{build, current, BuildOptions, Built, Generation};
use odix_project::check::{check_with, CheckOptions, WrongEntry};
use odix_project::import::{import, ImportOptions};
use odix_project::library::LibraryFile;
use odix_project::manifest::ResourceKind;
use odix_project::path::resolve;
use odix_project::update::{compare, is_own, Choice, Comparison, Group, Item, Reason, Relation, Updated};
use odix_project::{media, Mode, Project, Target};
use odix_tools::job::NoJob;
use odix_tools::toc::Toc;

use crate::convert::{count_trees, print_toc, print_toc_remarks, LinkAnchors};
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
    /// Import a newer version of a project's source, another dictionary, or a patch into the project.
    ///
    /// A patch (.jsonl, as DictTango exports edits) and an .odix file built from this project are
    /// changes to the project's own dictionary. For everything else say --newer or --other.
    ///
    /// Entries you changed or deleted stay as they are unless you say otherwise. The import is one
    /// step that ODIX Studio can undo, and a snapshot is made first.
    Update(UpdateArgs),
    /// Build a project's dictionary into a new numbered folder, build/<profile>/<number>.
    Build(BuildArgs),
    /// Show, replace, write out or remove a project's contents trees.
    Toc(TocArgs),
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
    /// One .mdx file, or source text files, read in order. The settings, templates, views, contents
    /// trees and user data `odix-cli export` writes beside the first text are used too.
    #[arg(required = true, num_args = 1..)]
    sources: Vec<PathBuf>,
    /// The project's folder: a new or an empty one.
    folder: PathBuf,
    /// Expand compact HTML markers instead of keeping html-compact.
    #[arg(long)]
    expand_compact: bool,
    /// Leave what all entries share in the entries, instead of moving it into the templates.
    #[arg(long)]
    no_templates: bool,
    /// Lay the entries' HTML out in indented lines. Newer versions of the source are laid out the
    /// same way when they are compared. Entries in JSON always are, since that changes nothing in
    /// the built file.
    #[arg(long)]
    format: bool,
    /// What to do with the anchor of a redirect like @@@LINK=word#anchor, which leads to a place in
    /// the word's entry: keep it, or ignore it. Newer versions of the source are treated the same.
    #[arg(long, value_enum, default_value_t = LinkAnchors::Keep)]
    link_anchors: LinkAnchors,
}

#[derive(clap::Args)]
#[command(group = clap::ArgGroup::new("relation"))]
struct UpdateArgs {
    /// The project's .odixproj file.
    project: PathBuf,
    /// One .mdx or .odix file, or source text files or .jsonl patches, read in order.
    #[arg(required = true, num_args = 1..)]
    sources: Vec<PathBuf>,
    /// The source is a newer version of what the project was made from, or of the import with this
    /// number, as `project info` shows it.
    #[arg(long, group = "relation", value_name = "IMPORT", num_args = 0..=1, require_equals = true)]
    newer: Option<Option<i64>>,
    /// The source is another dictionary.
    #[arg(long, group = "relation")]
    other: bool,
    /// Only show what would change.
    #[arg(long)]
    dry_run: bool,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
    /// What to do where both you and the source changed something: keep yours, take the source's,
    /// or add the source's beside yours.
    #[arg(long, value_enum, default_value_t = Conflicts::Keep)]
    conflicts: Conflicts,
    /// What to do with entries the source doesn't have any more.
    #[arg(long, value_enum, default_value_t = Gone::Keep)]
    gone: Gone,
    /// Don't import the pictures, sounds and other files that belong to the source.
    #[arg(long)]
    no_media: bool,
    /// Mark every entry that gets a text from the source as "needs review".
    #[arg(long)]
    review: bool,
}

#[derive(clap::ValueEnum, Clone, Copy, PartialEq)]
enum Conflicts {
    Keep,
    Take,
    Beside,
}

#[derive(clap::ValueEnum, Clone, Copy, PartialEq)]
enum Gone {
    Keep,
    Delete,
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
    /// Leave out white space and comments that don't show. The entries then have another base_hash
    /// than in a build without this, so readers' own edits of it no longer fit.
    #[arg(long)]
    minify: bool,
    /// Don't pack the media: only the .odix file is made.
    #[arg(long)]
    no_media: bool,
}

#[derive(clap::Args)]
#[command(group = clap::ArgGroup::new("what"))]
struct TocArgs {
    /// The project's .odixproj file.
    project: PathBuf,
    /// Put the trees of this file in the place of the project's: JSON (docs/toc-input.md has the
    /// format) or an .ncx file. This is one step that ODIX Studio can undo.
    #[arg(long, value_name = "FILE", group = "what")]
    set: Option<PathBuf>,
    /// Write the trees to this file, as `odix-cli export` does for a dictionary.
    #[arg(long, value_name = "JSON", group = "what")]
    get: Option<PathBuf>,
    /// Remove the trees. ODIX Studio can undo this.
    #[arg(long, group = "what")]
    remove: bool,
    /// Overwrite the file of --get if it exists.
    #[arg(long, requires = "get")]
    force: bool,
}

pub fn run(a: Args) -> Result<()> {
    match a.command {
        Command::Import(a) => run_import(a),
        Command::Update(a) => run_update(a),
        Command::Build(a) => run_build(a),
        Command::Toc(a) => run_toc(a),
        Command::Check { project } => run_check(project),
        Command::Info { project, json } => run_info(project, json),
    }
}

fn run_import(a: ImportArgs) -> Result<()> {
    let (p, r) = import(&a.sources, &a.folder, &ImportOptions { expand_compact: a.expand_compact, find_shared: !a.no_templates, format: a.format, link_anchors: a.link_anchors == LinkAnchors::Keep }, &NoJob)?;
    println!("Imported {}", a.sources.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    println!("  {} entries, {} redirects", r.entries, r.redirects);
    if r.anchors > 0 {
        println!("  {} of the redirects lead to a place in an entry (--link-anchors ignore leaves the places out)", r.anchors);
    }
    if r.anchors_ignored > 0 {
        println!("  {} of the redirects had an anchor, which was left out", r.anchors_ignored);
    }
    for f in &r.found {
        println!("  used      {}", f.display());
    }
    println!("  templates {}", if r.templates.is_empty() { "(none)".into() } else { r.templates.join(", ") });
    if !r.views.is_empty() {
        println!("  views     {}", r.views.join(", "));
    }
    match &r.media {
        Some(m) => println!("  media     {} files, {}", m.members, mb(m.zip_bytes)),
        None => println!("  media     (none)"),
    }
    if r.user_items > 0 {
        println!("  user data {} items", r.user_items);
    }
    if let Some(t) = r.toc.as_ref().filter(|t| t.unreadable.is_none()) {
        println!("  contents  {}{}", count_trees(t.trees, t.nodes), t.found.as_ref().map_or(String::new(), |f| format!(", from {f}")));
        print_toc_remarks(t);
    }
    for w in &r.warnings {
        eprintln!("warning: {w}");
    }
    println!("  {}", p.manifest_path().display());
    Ok(())
}

fn run_toc(a: TocArgs) -> Result<()> {
    let change = a.set.is_some() || a.remove;
    let mut p = Project::open(&a.project, if change { Mode::Write } else { Mode::Read })?;
    if change {
        let toc = a.set.as_deref().map(Toc::read).transpose()?.unwrap_or_default();
        if toc.trees.is_empty() && !a.remove {
            bail!("there are no contents trees in the file (--remove takes those of the project away)");
        }
        let (r, changed) = p.set_toc(&toc, &NoJob)?;
        println!("{}: {}{}", a.project.display(), count_trees(r.trees, r.nodes), if changed { "" } else { ", as before" });
        print_toc(Some(&r));
        return Ok(());
    }
    let toc = p.toc()?;
    if let Some(f) = &a.get {
        let toc = toc.context("the project has no contents trees")?;
        if f.exists() && !a.force {
            bail!("{} exists (use --force to overwrite it)", f.display());
        }
        std::fs::write(f, toc.to_json()?).with_context(|| format!("writing {}", f.display()))?;
        for x in &toc.incomplete {
            eprintln!("warning: written as a heading: {x}");
        }
        println!("Wrote {}", f.display());
        return Ok(());
    }
    print_trees(&a.project, toc.as_ref(), p.db().toc_counts()?);
    Ok(())
}

/// The trees of a project by name.
fn print_trees(project: &Path, toc: Option<&Toc>, (trees, nodes): (usize, usize)) {
    println!("{}: {}", project.display(), count_trees(trees, nodes));
    for t in toc.iter().flat_map(|t| &t.trees) {
        fn count(n: &odix_tools::toc::Node) -> usize {
            n.children.iter().map(|c| 1 + count(c)).sum()
        }
        let n = count(t);
        println!("  {}: {n} node{}", t.title.as_deref().unwrap_or("(no title)"), if n == 1 { "" } else { "s" });
    }
}

fn run_update(a: UpdateArgs) -> Result<()> {
    let mut p = Project::open(&a.project, if a.dry_run { Mode::Read } else { Mode::Write })?;
    let relation = match (a.newer, a.other) {
        (Some(n), _) => Relation::Newer(n),
        (_, true) => Relation::Other { cut_markup: false },
        _ if is_own(&p, &a.sources)? => Relation::Own,
        _ => bail!("say what the source is: --newer for a newer version of what is in the project, or --other for another dictionary"),
    };
    let mut c = compare(&p, &a.sources, relation, &NoJob)?;
    if !a.no_media {
        c.compare_media(&p, &NoJob)?;
    }
    for n in 0..c.items().len() {
        let i = &c.items()[n];
        let choice = match (i.group, a.conflicts) {
            // What a patch deletes has no text to take or to put beside.
            (Group::Conflict, Conflicts::Take) => if i.allows(Choice::Take) { Choice::Take } else { Choice::Delete },
            (Group::Conflict, Conflicts::Beside) if i.allows(Choice::Delete) => Choice::Keep,
            // A new record has nothing to be put beside.
            (Group::Conflict, Conflicts::Beside) => if i.allows(Choice::Beside) { Choice::Beside } else { Choice::Take },
            (Group::Gone, _) if a.gone == Gone::Delete => Choice::Delete,
            _ => continue,
        };
        c.choose(n, choice)?;
    }
    for r in c.redirects.iter_mut().filter(|r| r.group == Group::Conflict) {
        r.choice = match a.conflicts {
            Conflicts::Take if r.deletes => Choice::Delete,
            Conflicts::Beside if r.deletes => Choice::Keep,
            Conflicts::Keep => Choice::Keep,
            Conflicts::Take => Choice::Take,
            Conflicts::Beside => Choice::Beside,
        };
    }
    let done = if a.dry_run { None } else { Some(p.update(&c, a.review, &NoJob)?) };
    if a.json {
        println!("{}", serde_json::to_string_pretty(&update_json(&c, done.as_ref()))?);
    } else {
        print_update(&a, relation, &c, done.as_ref());
    }
    Ok(())
}

/// Why this is a conflict, in words.
fn reason(r: Option<Reason>, own: bool) -> &'static str {
    match r {
        Some(Reason::BothChanged) if own => "changed here since the edit was made",
        Some(Reason::BothChanged) => "changed here and in the source",
        Some(Reason::NoBase) => "different here, and the file doesn't say who changed it",
        Some(Reason::BaseUnknown) => "different, and the text imported before can't be compared any more",
        Some(Reason::Unsure) => "the headword has another number of entries in the source, so this may be the wrong one",
        Some(Reason::Markup) => "lacks the header or footer the project puts around entries",
        Some(Reason::Marker) => "holds something the project's compact HTML reads as a style marker",
        None => "different",
    }
}

fn target(t: Option<&Target>) -> String {
    match t {
        Some(Target::Headword(h)) => h.clone(),
        Some(Target::Entry(_)) => "a single entry".into(),
        None => String::new(),
    }
}

fn update_json(c: &Comparison, done: Option<&Updated>) -> serde_json::Value {
    let counts: serde_json::Map<String, serde_json::Value> = Group::ALL.iter().map(|g| (serde_json::json!(g).as_str().unwrap_or_default().to_owned(), c.count(*g).into())).collect();
    let conflicts: Vec<_> = c.items().iter().filter(|i| i.group == Group::Conflict).map(|i| serde_json::json!({ "headword": c.headword(i), "uid": c.entry(i), "reason": i.reason })).collect();
    let redirect_conflicts: Vec<_> = c.redirects.iter().filter(|r| r.group == Group::Conflict).map(|r| serde_json::json!({ "key": r.key, "target": r.target, "anchor": r.anchor, "here": target(c.redirect(r)), "anchor_here": c.redirect_anchor(r), "deletes": r.deletes })).collect();
    let redirects = |g| c.redirects.iter().filter(|r| r.group == g).count();
    let media = c.media.as_ref().map(|m| serde_json::json!({ "new": m.added.len(), "replaced": m.replaced, "kept": m.kept }));
    serde_json::json!({
        "follows": c.follows, "imported_before": c.imported_before, "entries": counts, "conflicts": conflicts,
        "redirects": { "new": redirects(Group::New), "changed-in-source": redirects(Group::ChangedInSource), "conflict": redirect_conflicts.len(), "deleted-here": redirects(Group::DeletedHere), "gone": redirects(Group::Gone), "same": c.same_redirects, "only-here": c.other_redirects },
        "redirect_conflicts": redirect_conflicts, "unloaded": c.unloaded, "not_found": c.not_found, "media": media, "warnings": c.warnings, "done": done,
    })
}

fn print_update(a: &UpdateArgs, relation: Relation, c: &Comparison, done: Option<&Updated>) {
    let own = relation == Relation::Own;
    let what = match c.follows {
        Some(f) => format!("a newer version of import {f}"),
        None if own => "changes to its own dictionary".into(),
        None => "another dictionary".into(),
    };
    println!("Compared {} with {} as {what}", a.sources.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "), a.project.display());
    let all = |g, choice| c.items().iter().filter(|i: &&Item| i.group == g).all(|i| i.choice() == choice);
    let line = |n: usize, what: &str, then: &str| {
        if n > 0 {
            println!("  {n:>8} {what}{then}");
        }
    };
    let or = |g, choice, yes: &'static str, no: &'static str| if all(g, choice) { yes } else { no };
    line(c.count(Group::Same), "the same", "");
    line(c.count(Group::ChangedInSource), "changed in the source", ": taken");
    line(c.count(Group::New), "new", or(Group::New, Choice::Take, ": added", ": left out, because only a part of the dictionary was taken before"));
    line(c.count(Group::HeadwordExists), "new, for headwords that are already here", or(Group::HeadwordExists, Choice::Take, ": added beside them", ": left out"));
    line(c.count(Group::ChangedHere), "changed only here", ": kept");
    line(c.count(Group::DeletedHere), "deleted here", ": stay deleted");
    // A patch deletes by itself; an .odix file built from the project may be older than the entry.
    line(c.count(Group::Gone), if own { "not in the source" } else { "not in the source any more" }, or(Group::Gone, Choice::Delete, ": deleted", ": kept"));
    let settled = match a.conflicts {
        Conflicts::Keep => ": yours kept, or left out where you have none",
        Conflicts::Take => ": the source's taken",
        Conflicts::Beside => ": the source's added beside yours",
    };
    line(c.count(Group::Conflict), "conflicts", settled);
    let redirects = |g| c.redirects.iter().filter(move |r| r.group == g);
    line(redirects(Group::New).filter(|r| r.choice == Choice::Take).count(), "new redirects", ": added");
    line(redirects(Group::New).filter(|r| r.choice == Choice::Keep).count(), "new redirects to headwords that aren't here", ": left out");
    line(redirects(Group::ChangedInSource).count(), "redirects to another place in their entry", ": taken");
    line(redirects(Group::DeletedHere).count(), "redirects deleted here", ": stay deleted");
    line(redirects(Group::Gone).count(), "redirects of deleted headwords", ": deleted");
    line(redirects(Group::Conflict).filter(|r| !r.deletes).count(), "redirects that lead elsewhere here", settled);
    line(redirects(Group::Conflict).filter(|r| r.deletes).count(), "redirects that the patch deletes", if a.conflicts == Conflicts::Take { ": deleted" } else { ": kept" });
    line(c.other_redirects, "redirects only here", ": kept");
    let conflicts = c.items().iter().filter(|i| i.group == Group::Conflict).map(|i| format!("{}: {}", c.headword(i), reason(i.reason, own)));
    let conflicts: Vec<String> = conflicts.chain(redirects(Group::Conflict).map(|r| if r.deletes { format!("{} → {}: the patch deletes it", r.key, r.leads_to()) } else { format!("{} → {}: leads to {}{} here", r.key, r.leads_to(), c.redirect(r).map_or("another place".into(), |t| target(Some(t))), c.redirect_anchor(r).map_or(String::new(), |a| format!("#{a}"))) })).collect();
    if !conflicts.is_empty() {
        println!("  conflicts:");
        conflicts.iter().take(20).for_each(|l| println!("    {l}"));
        if conflicts.len() > 20 {
            println!("    … and {} more (--json lists all)", conflicts.len() - 20);
        }
    }
    if !c.unloaded.is_empty() {
        println!("  the source's entries need these styles and scripts, which the project's page head doesn't load:");
        c.unloaded.iter().take(20).for_each(|t| println!("    {}", t.chars().take(80).collect::<String>()));
    }
    if let Some(n) = c.imported_before {
        println!("  note: the same files were imported before, as import {n}");
    }
    list("changes of the patch fit to nothing here", &c.not_found);
    if let Some(m) = &c.media {
        line(m.added.len(), "new media files", ": added");
        line(m.replaced.len(), "media files with other content", ": the source's used");
        line(m.kept.len(), "media files with other content", ": yours stay in use");
        m.kept.iter().take(20).for_each(|n| println!("    {n}"));
        if m.kept.len() > 20 {
            println!("    … and {} more (--json lists all)", m.kept.len() - 20);
        }
    } else if c.has_media {
        println!("  note: the media that belong to the source are left out (--no-media)");
    }
    for w in &c.warnings {
        eprintln!("warning: {w}");
    }
    match done {
        None => println!("Nothing was changed (--dry-run)."),
        Some(Updated { number: None, .. }) => println!("There was nothing to change."),
        Some(d @ Updated { number: Some(n), .. }) => {
            println!("Import {n}: {} added, {} changed, {} brought back, {} deleted; {} redirects added, {} changed, {} deleted; {} media files", d.added, d.changed, d.brought_back, d.deleted, d.redirects_added, d.redirects_changed, d.redirects_deleted, d.media);
        }
    }
}

fn run_build(a: BuildArgs) -> Result<()> {
    let start = std::time::Instant::now();
    let b = build(&a.project, &BuildOptions { profile: a.profile, out: a.out, minify: a.minify, no_media: a.no_media, check: false }, &NoJob)?;
    println!("Built {} ({})", a.project.display(), b.profile);
    print_built(&b);
    if a.minify && !b.minified {
        println!("  not minified: the entries aren't plain HTML");
    }
    println!("  {:.2} s", start.elapsed().as_secs_f64());
    Ok(())
}

/// What is in a finished build, and its files.
pub fn print_built(b: &Built) {
    println!("  {} entries, {} redirects", b.report.entries, b.report.redirects);
    list("redirects lead nowhere and were left out", &b.report.dangling_redirects);
    list("redirects only lead to each other and were left out", &b.report.redirect_loops);
    if b.report.anchors > 0 {
        println!("  {} redirects lead to a place in their entry", b.report.anchors);
    }
    list("redirects lead to a place that isn't in their entry, so it opens at its start", &b.report.anchors_missing);
    if let Some(t) = &b.report.toc {
        println!("  {}", count_trees(t.trees, t.nodes));
        print_toc_remarks(t);
    }
    if let Some(v) = &b.report.verify {
        println!("  checked {} entries and {} redirects", v.checked, v.redirects_checked);
    }
    for f in std::iter::once(&b.generation.odix).chain(&b.generation.zip) {
        println!("  {}  {}", f.display(), mb(std::fs::metadata(f).map_or(0, |m| m.len())));
    }
}

/// How many things have a problem, and the first of them.
fn list(what: &str, things: &[String]) {
    if !things.is_empty() {
        println!("  {} {what}:", things.len());
        things.iter().take(10).for_each(|t| println!("    {t}"));
    }
}

fn run_check(project: PathBuf) -> Result<()> {
    let c = check_with(&project, &CheckOptions { anchors: true }, &NoJob)?;
    println!("{}: {} entries, {} redirects", project.display(), c.entries, c.redirects);
    list("redirects lead nowhere", &c.nowhere);
    list("redirects only lead to each other", &c.circles);
    list("contents nodes lead to a word that nothing has, or to a deleted entry", &c.contents_nowhere);
    list("links to contents nodes have a slug that no node has", &c.contents_links.iter().map(|l| format!("toc://{}  (linked {} times, first in {:?})", l.word, l.links, l.first)).collect::<Vec<_>>());
    for p in &c.view_problems {
        println!("  views: {p}");
    }
    let entries = |v: &[WrongEntry]| v.iter().map(|w| format!("{}: {}", w.headword, w.problem)).collect::<Vec<_>>();
    list("entries are wrong, and no build takes them", &entries(&c.wrong_entries));
    list("entries don't fit views/schema.json", &entries(&c.against_schema));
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
    for f in &c.unused_fields {
        println!("  note: nothing in any entry is what the settings have in {f}");
    }
    if !c.dead_links.is_empty() {
        println!("  note: {} linked words have no entry:", c.dead_links.len());
        for l in c.dead_links.iter().take(10) {
            println!("    {}  (linked {} times, first in {:?})", l.word, l.links, l.first);
        }
    }
    if !c.missing_anchors.is_empty() {
        println!("  note: {} redirects lead to a place that isn't in their entry:", c.missing_anchors.len());
        c.missing_anchors.iter().take(10).for_each(|a| println!("    {a}"));
    }
    if !c.contents_anchors.is_empty() {
        println!("  note: {} contents nodes lead to a place that isn't in their entry:", c.contents_anchors.len());
        c.contents_anchors.iter().take(10).for_each(|a| println!("    {a}"));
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
    let (trees, nodes) = p.db().toc_counts()?;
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
            "toc": { "trees": trees, "nodes": nodes },
            "imports": imports, "resources": m.resources, "libraries": libraries, "default_profile": m.default_profile, "profiles": profiles,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    println!("{}", p.manifest_path().display());
    println!("  title      {}", d.title);
    println!("  entries    {entries}, {redirects} redirects");
    if trees > 0 {
        println!("  contents   {}", count_trees(trees, nodes));
    }
    println!("  modified   {}", if modified.is_empty() { "(not since it was made)" } else { &modified });
    println!("  content    {:?}; keys ignore {}, case folding {:?}", d.content, odix_core::normalize::describe_chars(&d.strip_chars), d.casefold);
    if d.content == ContentType::Json {
        let v = p.views()?.0.into_keys().collect::<Vec<_>>();
        println!("  views      {}", if v.is_empty() { "(none)".into() } else { v.join(", ") });
    }
    println!("  project    {}", m.project_id);
    println!("  dictionary {}", d.uuid);
    for i in &imports {
        let follows = i.follows.map_or(String::new(), |f| format!(", newer version of import {f}"));
        let follows = if i.own { ", changes to this dictionary".into() } else { follows };
        let part = if i.partial { ", only a part taken" } else { "" };
        let undone = if i.undone { ", undone" } else { "" };
        println!("  import {:<4}{} by {}{follows}{part}{undone}", i.number, i.files.join(", "), i.tool);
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
