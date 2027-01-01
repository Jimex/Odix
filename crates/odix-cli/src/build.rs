//! `odix-cli build`: MDict source text (what MdxBuilder reads) → .odix (+ resource ZIP).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use odix_core::format::ContentType;
use odix_core::Odix;
use odix_tools::convert::{convert_source, ResourcePlan};
use odix_tools::export::{sidecar, SourceMeta};
use odix_tools::source_text::TextSource;
use odix_tools::toc::Toc;

use crate::convert::{casefold, print_report, Flags};

#[derive(clap::Args)]
pub struct Args {
    /// Source text files, read in order: each entry is a headword line, its text, then a
    /// line holding only </>. A text of `@@@LINK=word` makes a redirect.
    #[arg(required = true)]
    sources: Vec<PathBuf>,
    /// The .odix file to write (default: beside the first source, with its name).
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Take the title, description, key rules, content type and style sheet from this
    /// settings file (as `odix-cli export` writes it). Default: <first source name>.meta.json
    /// when it exists.
    #[arg(long, value_name = "JSON")]
    meta: Option<PathBuf>,
    /// Take the same settings from an existing ODIX file.
    #[arg(long, value_name = "ODIX", conflicts_with = "meta")]
    like: Option<PathBuf>,
    /// Dictionary title (default: the output file's name).
    #[arg(long)]
    title: Option<String>,
    /// Description (HTML).
    #[arg(long, conflicts_with = "description_file")]
    description: Option<String>,
    /// Read the description (HTML) from a file.
    #[arg(long, value_name = "FILE")]
    description_file: Option<PathBuf>,
    /// MDict style sheet for compact HTML: for each style its number, opening and closing
    /// string on three lines. Makes the entries compact HTML.
    #[arg(long, value_name = "FILE")]
    stylesheet: Option<PathBuf>,
    /// What the entries are.
    #[arg(long, value_parser = ["html", "text", "markdown", "json"])]
    format: Option<String>,
    /// Languages of the dictionary, as BCP 47 tags (en, zh-Hans, …), comma separated.
    #[arg(long, value_delimiter = ',')]
    languages: Option<Vec<String>>,
    #[arg(long)]
    author: Option<String>,
    #[arg(long)]
    licence: Option<String>,
    /// Page and entry templates (TMPL): a folder with any of page_head.html, body_header.html,
    /// body_footer.html, entry_header.html and entry_footer.html. The entry parts may use
    /// {{headword}}, {{entry_id}}, {{anchor}} and {{dict_title}}, the page parts {{dict_title}}.
    /// Default: the <first source name>.templates folder when it exists, then the templates of
    /// --like when that file was built from given templates. Without any, the shared style sheet
    /// and script links and the text every entry starts and ends with are moved into TMPL.
    #[arg(long, value_name = "FOLDER")]
    templates: Option<PathBuf>,
    /// For entries in JSON: a folder with their views, entry.html and those it includes. Default: the <first source name>.views folder when it exists, then those of --like.
    #[arg(long, value_name = "FOLDER", conflicts_with = "stylesheet")]
    views: Option<PathBuf>,
    /// Contents trees (TOCS) from a JSON file (docs/toc-input.md has the format) or an .ncx file.
    /// Default: <first source name>.toc.json when it exists, then the trees of --like.
    #[arg(long, value_name = "FILE")]
    toc: Option<PathBuf>,
    /// Write no contents trees.
    #[arg(long, conflicts_with = "toc")]
    no_toc: bool,
    /// Resource sources for <name>.res.zip: MDD, MDX, ZIP files or folders (see `odix-cli res pack`).
    #[arg(long, num_args = 1.., value_name = "SOURCE")]
    resources: Vec<PathBuf>,
    #[command(flatten)]
    flags: Flags,
}

pub fn run(a: Args) -> Result<()> {
    let first = &a.sources[0];
    let out = a.out.clone().unwrap_or_else(|| first.with_extension("odix"));
    a.flags.check_overwrite(&out)?;
    let stem = out.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let out_dir = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };

    // Settings: --like, --meta, <source>.meta.json, then the options on the command line.
    let auto = sidecar(first, "meta.json");
    let mut like_templates = None;
    let mut like_user = None;
    let mut like_views = None;
    let mut like_toc = None;
    let base: Option<SourceMeta> = if let Some(o) = &a.like {
        let odix = Odix::open(o).with_context(|| format!("opening {}", o.display()))?;
        like_user = odix.user_section().map(|s| s.to_vec());
        like_views = odix.views()?;
        if !a.no_toc {
            like_toc = Toc::from_odix(&odix)?;
        }
        if odix_tools::templates::is_given(&odix) {
            like_templates = Some(odix_tools::templates::map(odix.templates()?, |x| odix_tools::links::unrewrite(x).into_owned()));
        }
        Some(SourceMeta::from_odix(&odix, true))
    } else if let Some(m) = &a.meta {
        Some(SourceMeta::read(m)?)
    } else if auto.is_file() {
        println!("Settings from {}", auto.display());
        Some(SourceMeta::read(&auto)?)
    } else {
        None
    };
    let mut meta = base.clone().unwrap_or(SourceMeta {
        title: stem.clone(),
        description: String::new(),
        languages: Vec::new(),
        author: None,
        licence: None,
        content: ContentType::Html,
        compact_styles: Default::default(),
        json: None,
        casefold: odix_core::CaseFold::Full,
        strip_marks: false,
        strip_chars: String::new(),
        fts: true,
        custom: Default::default(),
    });
    if let Some(t) = &a.title {
        meta.title = t.clone();
    }
    if let Some(d) = &a.description {
        meta.description = d.clone();
    }
    if let Some(f) = &a.description_file {
        meta.description = odix_tools::source_text::read_text(f)?;
    }
    if let Some(f) = &a.stylesheet {
        meta.compact_styles = odix_tools::convert::parse_stylesheet(&odix_tools::source_text::read_text(f)?);
        if meta.compact_styles.is_empty() {
            anyhow::bail!("{}: no styles found (each style is its number, opening and closing string on three lines)", f.display());
        }
        meta.content = ContentType::HtmlCompact;
    }
    if let Some(f) = &a.format {
        meta.content = match f.as_str() {
            "text" => ContentType::Text,
            "markdown" => ContentType::Markdown,
            "json" => ContentType::Json,
            _ if !meta.compact_styles.is_empty() => ContentType::HtmlCompact,
            _ => ContentType::Html,
        };
        if meta.content != ContentType::HtmlCompact {
            meta.compact_styles.clear();
        }
    }
    // Views are only for entries in JSON, so without other settings they say what the entries are.
    let auto_views = sidecar(first, "views");
    if a.format.is_none() && (a.views.is_some() || base.is_none() && a.stylesheet.is_none() && auto_views.is_dir()) {
        meta.content = ContentType::Json;
        meta.compact_styles.clear();
    }
    if let Some(l) = &a.languages {
        meta.languages = l.iter().map(|x| x.trim().to_owned()).filter(|x| !x.is_empty()).collect();
    }
    if a.author.is_some() {
        meta.author = a.author.clone();
    }
    if a.licence.is_some() {
        meta.licence = a.licence.clone();
    }

    let mut o = a.flags.options();
    o.casefold = a.flags.casefold.as_deref().map(casefold).unwrap_or(meta.casefold);
    o.casefold_from_source = false;
    // Accents are only ever removed for a file made that way before (its settings file says so).
    o.strip_marks = meta.strip_marks;
    o.strip_chars = a.flags.strip_chars.clone().unwrap_or_else(|| meta.strip_chars.clone());
    o.settings.fts = !a.flags.no_fts && meta.fts;
    o.languages = meta.languages.clone();
    o.author = meta.author.clone();
    o.licence = meta.licence.clone();
    o.custom = meta.custom.clone();

    // Templates: --templates, <source>.templates, --like's given templates, or found in the entries.
    let auto_templates = sidecar(first, "templates");
    o.given_templates = if let Some(d) = &a.templates {
        Some(odix_tools::templates::read_dir(d)?)
    } else if auto_templates.is_dir() {
        println!("Templates from {}", auto_templates.display());
        Some(odix_tools::templates::read_dir(&auto_templates)?)
    } else {
        like_templates
    };
    if o.given_templates.is_some() && a.flags.no_templates {
        anyhow::bail!("--no-templates can't be used with given templates (--templates, a .templates folder or --like)");
    }

    // User data: --user-data, <source>.user, then --like's.
    let auto_user = sidecar(first, "user");
    o.user_data = if let Some(d) = &a.flags.user_data {
        Some(odix_tools::user_data::encode_dir(d)?)
    } else if auto_user.is_dir() {
        println!("User data from {}", auto_user.display());
        Some(odix_tools::user_data::encode_dir(&auto_user)?)
    } else {
        like_user
    };

    // Contents trees: --toc, <source>.toc.json, then --like's.
    let auto_toc = sidecar(first, "toc.json");
    o.toc = if a.no_toc {
        None
    } else if let Some(f) = &a.toc {
        Some(Toc::read(f)?)
    } else if auto_toc.is_file() {
        println!("Contents trees from {}", auto_toc.display());
        Some(Toc::read(&auto_toc)?)
    } else {
        like_toc
    };

    // Entries in JSON: --views, <source>.views, then --like's.
    if meta.content == ContentType::Json {
        let views = if let Some(d) = &a.views {
            odix_tools::views::read_dir(d)?
        } else if auto_views.is_dir() {
            println!("Views from {}", auto_views.display());
            odix_tools::views::read_dir(&auto_views)?
        } else {
            like_views.context("entries in JSON need views: --views <folder>, or a <source name>.views folder")?
        };
        let json = meta.json.clone().unwrap_or_default();
        if !json.is_supported() {
            anyhow::bail!("the rules {} and {} for JSON aren't known here", json.rules, json.views);
        }
        o.json = Some((json, views));
    } else if a.views.is_some() {
        anyhow::bail!("--views is only for entries in JSON");
    }

    let src = TextSource::open(&a.sources, meta.to_header())?;
    for w in &src.warnings {
        eprintln!("warning: {w}");
    }
    for r in &a.resources {
        if !r.exists() {
            anyhow::bail!("resource source {} not found", r.display());
        }
    }
    let start = std::time::Instant::now();
    let r = convert_source(&src, &stem, &ResourcePlan::Sources(a.resources.clone()), &out_dir, &o)?;
    let total = start.elapsed().as_secs_f64();
    let label = a.sources.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
    print_report(&format!("Built {} from {label}", out.display()), Path::new(first), &r, total, &a.flags, false)?;
    if let Some(v) = &r.verify {
        if v.lookup_failures + v.body_mismatches + v.redirect_failures + v.toc_failures > 0 {
            anyhow::bail!("the check against the source found problems (see above)");
        }
    }
    Ok(())
}
