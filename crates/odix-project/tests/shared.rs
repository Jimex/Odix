//! Moving markup that entries share into the templates: `shared.rs`.

use std::collections::BTreeMap;

use odix_core::format::ContentType;
use odix_core::render::Templates;
use odix_core::Odix;
use odix_project::build::{build, read_templates, BuildOptions};
use odix_project::shared::{find, Choice, Kind, Moved, Place, Shared};
use odix_project::{check, snapshot, Edit, Error, Manifest, Mode, Project, Uuid};
use odix_tools::job::NoJob;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};

mod common;
use common::{add, dump, files, ids, CancelAt, Dir};

const TABLES: &[&str] = &["entry", "entry_body", "change_set", "change_item", "markup_move", "moved_entry", "info"];

fn project(dir: &Dir, texts: &[&str]) -> Project {
    project_of(dir, ContentType::Html, texts)
}

fn project_of(dir: &Dir, content: ContentType, texts: &[&str]) -> Project {
    let mut m = Manifest::new("example", "Example");
    m.dictionary.content = content;
    if content == ContentType::HtmlCompact {
        m.dictionary.compact_styles = [1, 2].map(|n| (n.to_string(), ["<b>".into(), "</b>".into()])).into();
    }
    let mut p = Project::create(&dir.join("p"), m).unwrap();
    let edits: Vec<Edit> = texts.iter().enumerate().map(|(i, t)| add(Uuid::now_v7(), &format!("w{i:04}"), t)).collect();
    p.db_mut().apply("add", &edits).unwrap();
    p
}

fn texts(p: &Project) -> Vec<String> {
    let mut out = Vec::new();
    p.db().for_each_entry(&mut |e| {
        out.push(p.db().text(e.uid)?.unwrap());
        Ok(())
    }).unwrap();
    out
}

/// Every part as `kind start|end entries place`, with `=` when a page part has it, and what it needs.
fn listed(s: &Shared) -> Vec<String> {
    let mark = |b| if b { "=" } else { "" };
    s.parts.iter().map(|p| format!("{:?} {}|{} {} {:?}{}{}", p.kind, p.start, p.end, p.entries, p.places[0], mark(p.known), if p.needs.is_empty() { String::new() } else { format!(" {:?}", p.needs) })).collect()
}

/// Every part to its first place, also where entries lack it.
fn all(s: &Shared) -> Vec<Choice> {
    (0..s.parts.len()).map(|part| Choice { part, place: s.parts[part].places[0], to_all: true }).collect()
}

fn move_all(p: &mut Project) -> Moved {
    let s = find(p, &NoJob).unwrap();
    p.move_shared("Move", &s, &all(&s), &NoJob).unwrap()
}

fn trimmed(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\r', '\n', '\x0c'])
}

/// What is found in two entries with this around different texts.
fn found(around: &str) -> Vec<String> {
    let dir = Dir::new();
    let p = project(&dir, &[&around.replace('#', "one"), &around.replace('#', "two")]);
    listed(&find(&p, &NoJob).unwrap())
}

#[test]
fn what_is_found_and_where_it_goes() {
    assert_eq!(found("#"), Vec::<String>::new());
    assert_eq!(found("<div class=\"e\">#</div>"), ["Wrapper <div class=\"e\">|</div> 2 Entry"]);
    // White space between two parts belongs to the inner one.
    assert_eq!(found(" <div>\n <p>#</p>\n</div>\n"), ["Wrapper <div>|</div> 2 Entry", "Wrapper \n <p>|</p>\n 2 Entry [0]"]);
    assert_eq!(found("<link rel=\"stylesheet\" href=\"a.css\"><script src='a.js'></script>#"), ["Css <link rel=\"stylesheet\" href=\"a.css\">| 2 PageHead", "Script <script src='a.js'></script>| 2 PageHead"]);
    // A script at the end keeps its place, an inline one on both sides.
    assert_eq!(found("<script>a</script>#<script src=\"b.js\"></script>"), ["Script |<script src=\"b.js\"></script> 2 Entry", "InlineScript <script>a</script>| 2 Entry"].map(String::from).into_iter().collect::<Vec<_>>());
    // Behind a comment and inside a wrapper, which then needs what stands before it.
    assert_eq!(found("<!-- c --><link href=\"a.css\"><div><style>b {}</style><p>#</p></div>"), [
        "Css <link href=\"a.css\">| 2 PageHead",
        "Css <style>b {}</style>| 2 PageHead",
        "Comment <!-- c -->| 2 Entry",
        "Wrapper <div>|</div> 2 Entry [0, 2]",
        "Wrapper <p>|</p> 2 Entry [0, 1, 2, 3]",
    ]);
    assert_eq!(found("<h1>A</h1><hr>#<div>z</div>")[..], ["Element |<div>z</div> 2 Entry", "Element <h1>A</h1>| 2 Entry", "Element <hr>| 2 Entry [1]"]);
    // Tags that don't belong together, or whose content is something else.
    assert_eq!(found("<p>a</p><p>#</p>"), ["Element <p>a</p>| 2 Entry", "Wrapper <p>|</p> 2 Entry [0]"]);
    assert_eq!(found("<p><b>a</b>#</p><p>b</p>")[..], ["Element |<p>b</p> 2 Entry", "Wrapper <p>|</p> 2 Entry [0]", "Element <b>a</b>| 2 Entry [1]"]);
    assert_eq!(found("<div>#<p>b"), Vec::<String>::new());
    assert_eq!(found("<svg>#</svg>"), Vec::<String>::new());
    assert_eq!(found("a <b>#</b>"), Vec::<String>::new());
    assert_eq!(found("&nbsp;<b>#</b>"), Vec::<String>::new());
    assert_eq!(found("\u{a0}<b>#</b>"), Vec::<String>::new(), "a no-break space is text");
    // A template would fill these in.
    assert_eq!(found("<div id=\"{{anchor}}\">#</div>"), Vec::<String>::new());
    assert_eq!(found("<link href=\"{{x}}.css\">#"), Vec::<String>::new());
    // Quotes, comments and scripts with tags in them.
    assert_eq!(found("<div title=\"a > b\"><!-- </div> --><script>'</div>'</script>#</div>").len(), 3);
}

#[test]
fn styles_and_scripts_by_what_they_load() {
    let dir = Dir::new();
    let mut p = project(&dir, &[
        "<link rel=\"stylesheet\" href=\"a.css\">one",
        "<LINK href='res://a.css' rel=stylesheet type='text/css' />two",
        "<link rel=\"stylesheet\" href=\"a.css\" media=\"print\">three",
        "four<link rel=\"stylesheet\" href=\"a.css\">",
        "<link rel=\"stylesheet\" href=\"b.css\">\n five <link href=\"c.css\"> six",
    ]);
    p.save_template("page_head", "", "<link href=\"b.css\" rel=\"stylesheet\">").unwrap();
    let s = find(&p, &NoJob).unwrap();
    assert_eq!(listed(&s), ["Css <link rel=\"stylesheet\" href=\"a.css\">| 3 PageHead", "Css <link rel=\"stylesheet\" href=\"a.css\" media=\"print\">| 1 PageHead", "Css <link rel=\"stylesheet\" href=\"b.css\">| 1 PageHead="]);
    let uids = |n| s.lacking(&p, n, &NoJob).unwrap().into_iter().map(|u| p.db().entry(u).unwrap().unwrap().headword).collect::<Vec<_>>();
    assert_eq!(uids(0), ["w0002", "w0004"]);
    // The known one needs no word about the entries that lack it.
    let one = |part, to_all| Choice { part, place: Place::PageHead, to_all };
    assert!(matches!(s.plan(&[one(0, false)]), Err(Error::Invalid(_))));
    let moved = p.move_shared("Move", &s, &[one(0, true), one(2, false)], &NoJob).unwrap();
    assert_eq!(moved, Moved { entries: 4, templates: vec!["page_head"] });
    assert_eq!(texts(&p), ["one", "two", "<link rel=\"stylesheet\" href=\"a.css\" media=\"print\">three", "four", "five <link href=\"c.css\"> six"]);
    assert_eq!(p.templates().unwrap().page_head, "<link href=\"b.css\" rel=\"stylesheet\"><link rel=\"stylesheet\" href=\"a.css\">");
    // Only taken out of entries: no template changes, and nothing is left to be written.
    p.db_mut().apply("again", &[add(Uuid::now_v7(), "x", "<link rel=stylesheet href=a.css>x")]).unwrap();
    assert_eq!(move_all(&mut p).entries, 2);
    assert_eq!(find(&p, &NoJob).unwrap().parts, []);
    drop(p);
    assert!(!dump(&dir.sqlite(), &["info"]).iter().any(|r| r.contains("templates")));
}

#[test]
fn choosing() {
    let dir = Dir::new();
    let texts_in = ["<div><p>one</p></div><script src=\"a.js\"></script>", "<div><p>two</p></div><script src=\"a.js\"></script>", "<div>three</div><script src=\"a.js\"></script>", "<p>four</p>"];
    let mut p = project(&dir, &texts_in);
    p.save_template("entry_header", "", "<h2>{{headword}}</h2>").unwrap();
    p.save_template("entry_footer", "", "<hr>").unwrap();
    let s = find(&p, &NoJob).unwrap();
    assert_eq!(listed(&s), ["Script |<script src=\"a.js\"></script> 3 Entry", "Wrapper <div>|</div> 3 Entry [0]", "Wrapper <p>|</p> 3 Entry [0, 1]"]);
    let c = |part, place| Choice { part, place, to_all: true };
    let refused = |v: &[Choice]| assert!(matches!(s.plan(v), Err(Error::Invalid(_))), "{v:?}");
    refused(&[]);
    refused(&[c(1, Place::Entry)]);
    refused(&[c(0, Place::Entry), c(1, Place::PageHead)]);
    refused(&[c(0, Place::Entry), c(0, Place::Entry)]);
    refused(&[c(9, Place::Entry)]);
    refused(&[Choice { to_all: false, ..c(0, Place::Entry) }]);
    let plan = s.plan(&[c(0, Place::BodyFooter), c(1, Place::Entry)]).unwrap();
    assert_eq!((plan.text(texts_in[0]).as_deref(), plan.text(texts_in[3])), (Some("<p>one</p>"), None));
    let done = p.move_shared("Move", &s, &[c(1, Place::Entry), c(0, Place::BodyFooter)], &NoJob).unwrap();
    assert_eq!(done, Moved { entries: 3, templates: vec!["body_footer", "entry_header", "entry_footer"] });
    assert_eq!(texts(&p), ["<p>one</p>", "<p>two</p>", "three", "<p>four</p>"]);
    let t = Templates { body_footer: "<script src=\"a.js\"></script>".into(), entry_header: "<h2>{{headword}}</h2><div>".into(), entry_footer: "</div><hr>".into(), ..Default::default() };
    assert_eq!((p.templates().unwrap(), plan.templates), (t.clone(), t));

    // Anything that was changed since the search asks for a new one.
    let s = find(&p, &NoJob).unwrap();
    let again = |p: &mut Project, s: &Shared| assert!(matches!(p.move_shared("Move", s, &all(s), &NoJob), Err(Error::Outdated(_))));
    p.save_template("page_head", "", "<meta>").unwrap();
    again(&mut p, &s);
    let s = find(&p, &NoJob).unwrap();
    p.db_mut().apply("more", &[add(Uuid::now_v7(), "z", "z")]).unwrap();
    again(&mut p, &s);
    drop(p);
    let mut p = dir.open(Mode::Read).unwrap();
    let s = find(&p, &NoJob).unwrap();
    assert!(matches!(p.move_shared("Move", &s, &all(&s), &NoJob), Err(Error::ReadOnly)));
}

#[test]
fn other_content_and_small_projects() {
    // Before the first marker only, and no wrappers.
    let dir = Dir::new();
    let compact = ["<link href=\"a.css\"><hr>`1`one`2`two<hr>", "<link href=\"a.css\"><hr>\n`1`three<hr>", "<hr><div>`1`x</div><hr>"];
    let mut p = project_of(&dir, ContentType::HtmlCompact, &compact);
    assert_eq!(listed(&find(&p, &NoJob).unwrap()), ["Css <link href=\"a.css\">| 2 PageHead", "Element <hr>| 3 Entry [0]"]);
    move_all(&mut p);
    assert_eq!(texts(&p), ["`1`one`2`two<hr>", "\n`1`three<hr>", "<div>`1`x</div><hr>"]);
    let dir = Dir::new();
    assert!(matches!(find(&project_of(&dir, ContentType::Markdown, &["<b>a</b>", "<b>b</b>"]), &NoJob), Err(Error::Invalid(_))));
    for few in [&[][..], &["<div>a</div>"]] {
        let dir = Dir::new();
        let s = find(&project(&dir, few), &NoJob).unwrap();
        assert_eq!((s.parts.len(), s.total), (0, few.len()));
    }
}

/// Entries with shared markup, some without it, and with odd HTML inside.
fn random_texts(r: &mut StdRng) -> Vec<String> {
    const SPACE: [&str; 5] = ["", "", "\n", " ", "\r\n\t"];
    const OUTER: [(&str, &str); 9] = [("<div class=\"e\">", "</div>"), ("<p>", "</p>"), ("<!-- a -->", ""), ("<hr>", ""), ("", "<script src=\"e.js\"></script>"), ("<script>s()</script>", ""), ("", "<div>end</div>"), ("<h1>A</h1>", "<!-- z -->"), ("<span title='a > b'>", "</span>")];
    const INNER: [&str; 12] = ["text", "<b>b</b>", "<p>open", "</p>", "</div>", "<div>", "<img src=\"a.png\">", "<!-- c -->", "a < b", "<svg><style>x</style></svg>", "<script>1</script>", "\u{a0}"];
    let mut around: Vec<(&str, &str, &str, &str)> = Vec::new();
    for _ in 0..r.gen_range(0..5) {
        let (a, b) = *OUTER.choose(r).unwrap();
        around.push((a, b, SPACE.choose(r).unwrap(), SPACE.choose(r).unwrap()));
    }
    let odd = *[0.0, 0.1, 0.4].choose(r).unwrap();
    (0..r.gen_range(2..12)).map(|_| {
        let mut t: String = (0..r.gen_range(0..5)).map(|_| *INNER.choose(r).unwrap()).collect();
        for (a, b, x, y) in around.iter().rev() {
            if !r.gen_bool(odd) {
                t = format!("{a}{x}{t}{y}{b}");
            }
        }
        t
    }).collect()
}

#[test]
fn a_page_stays_the_same() {
    let mut moved = 0;
    for seed in 0..250 {
        let mut r = StdRng::seed_from_u64(seed);
        let before = random_texts(&mut r);
        let dir = Dir::new();
        let mut p = project(&dir, &before.iter().map(String::as_str).collect::<Vec<_>>());
        let s = find(&p, &NoJob).unwrap();
        // Any of them, as long as those around are too.
        let mut choices: Vec<Choice> = Vec::new();
        for (part, x) in s.parts.iter().enumerate() {
            if x.places[0] == Place::Entry && x.needs.iter().all(|n| choices.iter().any(|c| c.part == *n)) && r.gen_bool(0.8) {
                choices.push(Choice { part, place: Place::Entry, to_all: true });
            }
        }
        if choices.is_empty() {
            continue;
        }
        let lacking: Vec<Vec<Uuid>> = choices.iter().map(|c| s.lacking(&p, c.part, &NoJob).unwrap()).collect();
        choices.iter().zip(&lacking).for_each(|(c, l)| assert_eq!(l.len(), s.parts[c.part].lacking, "{seed}"));
        let mut uids = Vec::new();
        p.db().for_each_entry(&mut |e| {
            uids.push(e.uid);
            Ok(())
        }).unwrap();
        p.move_shared("Move", &s, &choices, &NoJob).unwrap();
        let t = p.templates().unwrap();
        for ((old, new), uid) in before.iter().zip(texts(&p)).zip(uids) {
            let page = format!("{}{new}{}", t.entry_header, t.entry_footer);
            if lacking.iter().all(|l| !l.contains(&uid)) {
                assert_eq!(trimmed(&page), trimmed(old), "{seed}: {:?}", listed(&s));
                moved += 1;
            } else {
                // It gets what it lacked. One that is nothing but a script counts as lacking it at its end.
                assert!(page.len() > trimmed(old).len() || trimmed(&page) == trimmed(old), "{seed}: {old:?} -> {page:?}, {choices:?} of {:?}", listed(&s));
            }
        }
        assert!(p.undo(false, &NoJob).unwrap());
        assert_eq!((texts(&p), p.templates().unwrap()), (before, Templates::default()), "{seed}");
    }
    assert!(moved > 300, "{moved}");
}

#[test]
fn undo_takes_the_templates_along() {
    let dir = Dir::new();
    let mut p = project(&dir, &["<link href=\"a.css\"><div>one</div>", "<link href=\"a.css\"><div>two</div>"]);
    p.save_template("entry_header", "", "<hr>").unwrap();
    let state = |p: &Project| (texts(p), p.templates().unwrap(), read_templates(p.folder()).unwrap());
    let before = state(&p);
    move_all(&mut p);
    let after = state(&p);
    assert_eq!((after.0.join(","), after.1.entry_header.as_str(), after.2 == after.1), ("one,two".into(), "<hr><div>", true));
    assert_eq!(snapshot::list(&dir.join("p")).unwrap().len(), 1, "of the state before");
    for _ in 0..2 {
        assert!(matches!(p.db_mut().undo(), Err(Error::Invalid(_))), "it doesn't know the files");
        assert!(p.undo(false, &NoJob).unwrap());
        assert_eq!(state(&p), before);
        assert!(p.redo(false, &NoJob).unwrap());
        assert_eq!(state(&p), after);
    }
    // One the author changed since is only given up when that is wanted, and stays in a snapshot.
    p.save_template("page_head", "<link href=\"a.css\">", "<link href=\"a.css\"><title>").unwrap();
    assert!(matches!(p.undo(false, &NoJob), Err(Error::ChangedOnDisk(f)) if f.ends_with("page_head.html")));
    assert_eq!(texts(&p), ["one", "two"]);
    assert!(p.undo(true, &NoJob).unwrap());
    assert_eq!(state(&p), before);
    let kept = dir.join("p/backups").join(&snapshot::list(&dir.join("p")).unwrap()[0].name).join("templates/page_head.html");
    assert_eq!(std::fs::read_to_string(kept).unwrap(), "<link href=\"a.css\"><title>\n");
    // Others don't matter.
    p.save_template("body_header", "", "<nav>").unwrap();
    assert!(p.redo(false, &NoJob).unwrap() && p.undo(false, &NoJob).unwrap());
    assert_eq!(p.templates().unwrap().body_header, "<nav>");
    // A new change ends what could be redone.
    p.db_mut().apply("new", &[add(Uuid::now_v7(), "x", "x")]).unwrap();
    assert!(!p.redo(false, &NoJob).unwrap());
    assert_eq!(dump(&dir.sqlite(), &["markup_move", "moved_entry"]), Vec::<String>::new());
}

#[test]
fn the_hashes_are_noted_again_when_a_step_is_redone() {
    let dir = Dir::new();
    let mut p = project(&dir, &["<div>one</div>", "<div>two</div>", "three"]);
    p.db_mut().apply("more", &[add(Uuid::now_v7(), "x", "<div>four</div>")]).unwrap();
    move_all(&mut p);
    let rows = |t| dump(&dir.sqlite(), &[t]);
    let noted = rows("moved_entry");
    assert_eq!(noted.len(), 3);
    // The entry itself goes too, and with it what refers to it.
    assert!(p.undo(false, &NoJob).unwrap() && rows("moved_entry").is_empty() && p.undo(false, &NoJob).unwrap());
    assert_eq!(texts(&p).len(), 3);
    assert!(p.redo(false, &NoJob).unwrap() && p.redo(false, &NoJob).unwrap());
    assert_eq!((rows("moved_entry"), texts(&p)), (noted.clone(), ["one", "two", "three", "four"].map(String::from).to_vec()));
    // And with the rules of that time.
    assert!(p.undo(false, &NoJob).unwrap());
    let mut m = p.manifest().clone();
    m.dictionary.content = ContentType::Text;
    let old = rows("markup_move");
    p.save_manifest(m, &NoJob).unwrap();
    assert!(p.redo(false, &NoJob).unwrap());
    assert!(rows("markup_move") != old && rows("moved_entry").len() == 3);
}

/// The project as it is when a program ends right after it has changed the entries.
fn interrupted(dir: &Dir) -> (Vec<String>, Templates) {
    let mut p = project(dir, &["<div>one</div>", "<div>two</div>"]);
    p.save_template("page_head", "", "<meta>").unwrap();
    move_all(&mut p);
    let state = (texts(&p), p.templates().unwrap());
    drop(p);
    dir.sqlite().execute("INSERT INTO info VALUES ('templates', '{\"entry_header\":\"<div>\",\"entry_footer\":\"</div>\"}')", []).unwrap();
    for f in ["entry_header", "entry_footer"] {
        std::fs::remove_file(dir.join(format!("p/templates/{f}.html"))).unwrap();
    }
    state
}

#[test]
fn a_program_that_ends_in_the_middle() {
    let dir = Dir::new();
    let state = interrupted(&dir);
    let path = dir.join("p/example.odixproj");
    let now = |p: &Project| (texts(p), p.templates().unwrap());
    // For whoever only reads, the note counts.
    let p = dir.open(Mode::Read).unwrap();
    assert!(now(&p) == state && read_templates(p.folder()).unwrap() != state.1);
    drop(p);
    let built = |to: &str| build(&path, &BuildOptions { out: Some(dir.join(to)), ..Default::default() }, &NoJob).unwrap();
    let page = |to: &str| Odix::open(dir.join(to).join("example.odix")).unwrap().page(&[0]).unwrap();
    built("b1");
    assert!(page("b1").contains("<meta>") && page("b1").contains("<div>one</div>"), "{}", page("b1"));
    check::check(&path, &NoJob).unwrap();
    let made = snapshot::take(&path, true).unwrap().unwrap();
    // The next one that may write finishes it.
    let p = dir.open(Mode::Write).unwrap();
    assert_eq!((now(&p), read_templates(p.folder()).unwrap()), (state.clone(), state.1.clone()));
    drop(p);
    assert!(!dump(&dir.sqlite(), &["info"]).iter().any(|r| r.contains("templates")));
    built("b2");
    assert_eq!(page("b1"), page("b2"));
    // So does going back to a snapshot of that moment.
    let mut p = dir.open(Mode::Write).unwrap();
    assert!(p.undo(false, &NoJob).unwrap());
    p.restore(&made.name, &NoJob).unwrap();
    assert_eq!((now(&p), read_templates(p.folder()).unwrap()), (state.clone(), state.1));
    assert!(p.undo(false, &NoJob).unwrap() && texts(&p) != state.0);
}

#[test]
fn a_file_that_cannot_be_written() {
    let dir = Dir::new();
    let mut p = project(&dir, &["<div>one</div>", "<div>two</div>"]);
    move_all(&mut p);
    // What is left when writing the files failed. The entries are changed, so the templates count
    // as changed too, and a later save of one doesn't get lost.
    dir.sqlite().execute("INSERT INTO info VALUES ('templates', '{\"entry_header\":\"<div>\",\"entry_footer\":\"</div>\"}')", []).unwrap();
    std::fs::remove_dir_all(dir.join("p/templates")).unwrap();
    assert_eq!((texts(&p).join(","), p.templates().unwrap().entry_header.as_str()), ("one,two".into(), "<div>"));
    assert!(matches!(p.save_template("entry_header", "", "<p>"), Err(Error::ChangedOnDisk(_))));
    p.save_template("entry_header", "<div>", "<p>").unwrap();
    let t = read_templates(p.folder()).unwrap();
    assert_eq!((t.entry_header.as_str(), t.entry_footer.as_str(), t == p.templates().unwrap()), ("<p>", "</div>", true));
}

#[test]
fn cancelling_leaves_everything() {
    let dir = Dir::new();
    let texts_in: Vec<String> = (0..2500).map(|i| format!("<link href=\"a.css\"><div>{i}</div>")).collect();
    let mut p = project(&dir, &texts_in.iter().map(String::as_str).collect::<Vec<_>>());
    let s = find(&p, &NoJob).unwrap();
    let state = |dir: &Dir| {
        let mut f = files(&dir.join("p"));
        f.retain(|n, _| n.starts_with("templates"));
        (dump(&dir.sqlite(), TABLES), f)
    };
    let every = |p: &mut Project, f: &mut dyn FnMut(&mut Project, &CancelAt) -> odix_project::Result<()>| {
        let before = state(&dir);
        for n in 0.. {
            match f(p, &CancelAt::new(n)) {
                Err(Error::Cancelled(_)) => assert!(state(&dir) == before, "cancelled at {n}"),
                r => return r.map(|_| assert!(n > 2, "{n}")).unwrap(),
            }
        }
    };
    every(&mut p, &mut |p, job| find(p, job).map(|_| ()));
    every(&mut p, &mut |p, job| s.lacking(p, 0, job).map(|_| ()));
    every(&mut p, &mut |p, job| p.move_shared("Move", &s, &all(&s), job).map(|_| ()));
    // Every entry is one check.
    for redo in [false, true] {
        let before = state(&dir);
        for n in [0, 1, 500, 2400] {
            let job = CancelAt::new(n);
            assert!(matches!(if redo { p.redo(false, &job) } else { p.undo(false, &job) }, Err(Error::Cancelled(_))));
            assert!(state(&dir) == before, "{redo} {n}");
        }
        assert!(if redo { p.redo(false, &NoJob) } else { p.undo(false, &NoJob) }.unwrap());
    }
}

#[test]
fn a_built_page_stays_the_same() {
    let dir = Dir::new();
    let words = ["<div class=\"e\">\n<p>one <a href=\"sound://a.mp3\">x</a></p>\n</div>", "<div class=\"e\">\n<p>two</p><p>more</p>\n</div>", "<div class=\"e\">three</div>"];
    let mut p = project(&dir, &words);
    let path = p.manifest_path().to_path_buf();
    let pages = |to: &str| {
        build(&path, &BuildOptions { out: Some(dir.join(to)), ..Default::default() }, &NoJob).unwrap();
        let o = Odix::open(dir.join(to).join("example.odix")).unwrap();
        (0..3).map(|i| o.page(&[i]).unwrap()).collect::<Vec<_>>()
    };
    let before = pages("b1");
    assert_eq!(move_all(&mut p).entries, 3);
    assert_eq!((pages("b2"), texts(&p)[0].starts_with("\n<p>one")), (before, true));
}

#[test]
fn many_different_ones() {
    let dir = Dir::new();
    let t: Vec<String> = (0..250).map(|i| format!("<style>.c{i} {{}}</style><link href=\"a.css\">{i}")).collect();
    let p = project(&dir, &t.iter().map(String::as_str).collect::<Vec<_>>());
    let s = find(&p, &NoJob).unwrap();
    assert_eq!((s.parts.len(), s.more, s.total), (100, 151, 250));
    assert!(s.parts.iter().any(|x| x.kind == Kind::Css && x.entries == 250));
}

#[test]
fn a_database_of_format_2() {
    let dir = Dir::new();
    let [a] = ids();
    let mut p = project(&dir, &["<div>one</div>", "<div>two</div>"]);
    p.db_mut().apply("add", &[add(a, "a", "<div>a</div>")]).unwrap();
    drop(p);
    // Without comments and white space, which a column that was added doesn't have as the others do.
    let bare = |sql: Option<String>| sql.map(|s| s.lines().flat_map(|l| l.split("--").next()).collect::<String>().split_whitespace().collect::<String>());
    let schema = |c: &rusqlite::Connection| -> BTreeMap<String, Option<String>> { c.prepare("SELECT name, sql FROM sqlite_schema").unwrap().query_map([], |r| Ok((r.get(0)?, bare(r.get(1)?)))).unwrap().map(Result::unwrap).collect() };
    let new = schema(&dir.sqlite());
    dir.sqlite().execute_batch("DROP TABLE toc_node; DROP TABLE moved_entry; DROP TABLE markup_move; ALTER TABLE redirect DROP COLUMN anchor; PRAGMA user_version = 2;").unwrap();
    // It is read, searched and built as it is.
    let p = dir.open(Mode::Read).unwrap();
    assert_eq!(find(&p, &NoJob).unwrap().parts.len(), 1);
    drop(p);
    build(&dir.join("p/example.odixproj"), &BuildOptions { out: Some(dir.join("b")), ..Default::default() }, &NoJob).unwrap();
    let mut p = dir.open(Mode::Write).unwrap();
    let kept = snapshot::list(&dir.join("p")).unwrap();
    assert!(kept.len() == 1 && kept[0].kept);
    assert_eq!(schema(&dir.sqlite()), new);
    assert_eq!(move_all(&mut p).entries, 3);
    // Going back to it brings the old format, which is then changed again.
    p.restore(&kept[0].name, &NoJob).unwrap();
    assert_eq!((texts(&p)[0].as_str(), p.templates().unwrap()), ("<div>a</div>", Templates::default()));
    assert_eq!((move_all(&mut p).entries, schema(&dir.sqlite()) == new), (3, true));
}
