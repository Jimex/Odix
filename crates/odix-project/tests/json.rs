//! Projects whose entries are JSON.

use std::path::Path;

use odix_core::{ContentType, Odix};
use odix_project::build::{build, BuildOptions, Generation};
use odix_project::bulk::{find_texts, links_to, Links, Replacer};
use odix_project::check::{check, check_with, CheckOptions};
use odix_project::import::{import, ImportOptions};
use odix_project::manifest::JsonSettings;
use odix_project::update::{compare, Choice, Group, Relation, Updated};
use odix_project::{snapshot, Edit, Error, Manifest, Mode, Project, Target, Uuid};
use odix_tools::job::NoJob;

mod common;
use common::{add, files, ids, redirect, write, Dir};

const META: &str = r#"{"title": "T", "content": "json", "casefold": "full", "json": {"no_search": ["/id"], "markup": ["/note"], "words": ["/see/*"]}}"#;
const ENTRY: &str = "<h1>{{ headword }}</h1>{% for w in entry.see %}<a href=\"{{ w|entry_link }}\">{{ w }}</a>{% endfor %}<b>{{ entry.n }}</b>{{ entry.note|default('')|markup }}{% if entry.img %}<img src=\"{{ entry.img|res }}\">{% endif %}";
const WORDS: &[(&str, &str)] = &[
    ("ant", r#"{"n":1.10,"see":["bee","cat#x"],"note":"<a href=\"entry://bee\">b</a>"}"#),
    ("bee", r#"{"n": 2, "id": "bee", "see": []}"#),
    ("cat", r#"{"n":3,"img":"i.png"}"#),
    ("dog", "@@@LINK=bee"),
];

fn source(dir: &Path, name: &str, words: &[(&str, &str)]) {
    let text: String = words.iter().map(|(k, t)| format!("{k}\n{t}\n</>\n")).collect();
    write(dir, &[(&format!("{name}/s.txt"), &text), (&format!("{name}/s.meta.json"), META), (&format!("{name}/s.views/entry.html"), ENTRY), (&format!("{name}/i.png"), "png")]);
}

fn project(dir: &Path) -> Project {
    source(dir, "1", WORDS);
    import(&[dir.join("1/s.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap().0
}

fn uid(p: &Project, word: &str) -> Uuid {
    p.db().entries_of(word).unwrap()[0].uid
}

fn text(p: &Project, word: &str) -> String {
    p.db().text(uid(p, word)).unwrap().unwrap()
}

fn set(p: &mut Project, word: &str, text: &str) {
    let uid = uid(p, word);
    p.db_mut().apply("Edit", &[Edit::SetText { uid, text: text.into() }]).unwrap();
}

fn built(p: &Project) -> odix_project::Result<Generation> {
    build(p.manifest_path(), &BuildOptions::default(), &NoJob).map(|b| b.generation)
}

fn html(o: &Odix, word: &str) -> String {
    o.entry_html(o.lookup(word).unwrap()[0].entry_id).unwrap()
}

#[test]
fn text_stays_as_it_was_typed() {
    let dir = Dir::new();
    let mut p = project(&dir);
    assert_eq!(p.manifest().dictionary.content, ContentType::Json);
    assert_eq!(text(&p, "bee"), "{\n  \"n\": 2,\n  \"id\": \"bee\",\n  \"see\": []\n}", "laid out by the import");
    let first = Odix::open(&built(&p).unwrap().odix).unwrap();
    let hash = |p: &Project| format!("{:016x}", u64::from_be_bytes(p.db().entries_of("bee").unwrap()[0].body_hash));
    assert_eq!(first.entry_hash(first.lookup("bee").unwrap()[0].entry_id).unwrap(), hash(&p), "the base_hash");

    let before = hash(&p);
    let typed = "{\r\n\t\"n\" : 2,\r\n\r\n\t\"id\":\"bee\", \"see\":[ ]\r\n}\r\n";
    set(&mut p, "bee", typed);
    assert_eq!((text(&p, "bee").as_str(), hash(&p)), (typed, before.clone()));
    let second = Odix::open(&built(&p).unwrap().odix).unwrap();
    assert_eq!(second.entry_raw(second.lookup("bee").unwrap()[0].entry_id).unwrap(), br#"{"n":2,"id":"bee","see":[]}"#);
    set(&mut p, "bee", "{\"n\":2.0,\"id\":\"bee\",\"see\":[]}");
    assert_ne!(hash(&p), before, "another number");
    assert!(p.undo(false, &NoJob).unwrap() && text(&p, "bee") == typed);
    assert_eq!(html(&second, "ant"), "<h1>ant</h1><a href=\"entry://bee\">bee</a><a href=\"entry://cat#x\">cat#x</a><b>1.10</b><a href=\"entry://bee\">b</a>");
}

#[test]
fn what_is_wrong_stops_a_build_and_is_named() {
    let dir = Dir::new();
    let mut p = project(&dir);
    let found = check(p.manifest_path(), &NoJob).unwrap();
    assert_eq!((found.problems(), found.dead_links.len(), &found.unused_fields), (0, 0, &Vec::new()));

    // Text that isn't right is kept, like all that the author wrote.
    set(&mut p, "cat", "{\n  \"n\": 3,\n}");
    set(&mut p, "bee", r#"{"n":{"x":1},"see":["gone","cat"]}"#);
    set(&mut p, "ant", r#"{"n":1,"note":"<i>x","see":["a&b"]}"#);
    let found = check(p.manifest_path(), &NoJob).unwrap();
    let wrong: Vec<String> = found.wrong_entries.iter().map(|w| format!("{}: {}", w.headword, w.problem)).collect();
    assert_eq!((wrong.len(), found.problems()), (3, 3), "{wrong:?}");
    assert!(wrong[0].contains("/note: <i> isn't closed") && wrong[1].starts_with("bee: ") && wrong[2].starts_with("cat: line 3, column 1: "), "{wrong:?}");
    let e = built(&p).err().unwrap().to_string();
    assert!(e.contains("3 entries are wrong") && e.contains("\"ant\"") && e.contains("\"bee\"") && e.contains("\"cat\""), "{e}");
    assert!(!dir.join("p/build").exists());

    set(&mut p, "cat", r#"{"n":3,"img":"none.png"}"#);
    set(&mut p, "ant", r#"{"n":1,"see":["cat#x","bee"]}"#);
    set(&mut p, "bee", r#"{"n":2,"see":["gone","gone#x","cat"]}"#);
    p.save_view("schema.json", "", r#"{"type":"object","properties":{"n":{"maximum":2},"see":{"maxItems":2}}}"#).unwrap();
    // A word is looked for whether or not the view makes a link of it, and counts once.
    for view in [ENTRY.to_owned(), ENTRY.replace("<a href=\"{{ w|entry_link }}\">{{ w }}</a>", "{{ w }}")] {
        let old = p.views().unwrap().0["entry.html"].clone();
        p.save_view("entry.html", &old, &view).unwrap();
        let found = check(p.manifest_path(), &NoJob).unwrap();
        assert_eq!((found.missing_media[0].path.as_str(), found.missing_media[0].first.as_str()), ("none.png", "cat"));
        assert_eq!((found.dead_links.len(), found.dead_links[0].word.as_str(), found.dead_links[0].links), (1, "gone", 2));
        assert_eq!(found.unused_fields, ["no_search: /id", "markup: /note"]);
        let misfits: Vec<&str> = found.against_schema.iter().map(|w| w.headword.as_str()).collect();
        assert_eq!((misfits, found.problems()), (vec!["bee", "cat"], 3), "{:?}", found.against_schema);
        assert!(found.against_schema[1].problem.starts_with("/n: "), "{:?}", found.against_schema);
    }
    // Neither of them stops a build.
    built(&p).unwrap();

    // Anchors are looked for in what the views make.
    let [r] = ids();
    p.db_mut().apply("x", &[redirect(r, "kitten", Target::Headword("cat".into())), Edit::SetAnchor { uid: r, anchor: Some("paw".into()) }]).unwrap();
    let missing = || check_with(p.manifest_path(), &CheckOptions { anchors: true }, &NoJob).unwrap().missing_anchors;
    assert_eq!(missing(), ["kitten → cat#paw"]);
    let old = p.views().unwrap().0["entry.html"].clone();
    p.save_view("entry.html", &old, &format!("{old}<i id=\"paw\"></i>")).unwrap();
    assert_eq!(missing(), Vec::<String>::new());
}

#[test]
fn a_schema_cannot_read_or_fetch_anything() {
    let dir = Dir::new();
    let p = project(&dir);
    write(&dir, &[("other.json", r#"{"type":"string"}"#)]);
    let file = format!("file:///{}", dir.join("other.json").to_string_lossy().replace('\\', "/"));
    let mut old = String::new();
    for to in [file.as_str(), "http://127.0.0.1:9/x.json", "other.json"] {
        old = p.save_view("schema.json", &old, &format!("{{\"$ref\":\"{to}\"}}")).unwrap();
        let found = check(p.manifest_path(), &NoJob).unwrap();
        assert!(found.view_problems.len() == 1 && found.view_problems[0].starts_with("schema.json: ") && found.against_schema.is_empty(), "{:?}", found.view_problems);
    }
    p.save_view("schema.json", &old, "{").unwrap();
    assert_eq!(check(p.manifest_path(), &NoJob).unwrap().view_problems.len(), 1);
    built(&p).unwrap();
}

#[test]
fn views_are_files_of_the_project() {
    let dir = Dir::new();
    let mut p = project(&dir);
    for bad in ["a.txt", "../entry.html", "a b.html", ".html", "con.html", "Entry.html", "é.html"] {
        assert!(matches!(p.save_view(bad, "", "x"), Err(Error::Invalid(_))), "{bad}");
    }
    assert!(matches!(p.save_view("entry.html", "other", "x"), Err(Error::ChangedOnDisk(_))));
    assert_eq!(p.save_view("part.html", "", "a\r\nb\r\n\n").unwrap(), "a\nb");
    assert_eq!(std::fs::read_to_string(dir.join("p/views/part.html")).unwrap(), "a\nb\n");
    // Not ours.
    write(&dir, &[("p/views/.DS_Store", "x"), ("p/views/notes.txt", "x")]);
    assert_eq!(p.views().unwrap().0.into_keys().collect::<Vec<_>>(), ["entry.html", "part.html"]);

    // A snapshot has them, and going back brings them back and takes new ones away.
    let s = snapshot::take(p.manifest_path(), false).unwrap().unwrap();
    assert!(snapshot::take(p.manifest_path(), false).unwrap().is_none());
    p.save_view("entry.html", ENTRY, "{{ headword }}").unwrap();
    p.save_view("part.html", "a\nb", "").unwrap();
    p.save_view("new.html", "", "n").unwrap();
    assert!(!dir.join("p/views/part.html").exists());
    p.restore(&s.name, &NoJob).unwrap();
    let v = p.views().unwrap().0;
    assert_eq!((v.len(), v["entry.html"].as_str(), v["part.html"].as_str()), (2, ENTRY, "a\nb"));
    assert!(dir.join("p/views/notes.txt").exists());

    // A wrong one, and none.
    p.save_view("part.html", "a\nb", "{% nothing %}").unwrap();
    let found = check(p.manifest_path(), &NoJob).unwrap();
    assert!(found.view_problems.len() == 1 && found.view_problems[0].contains("part.html") && found.wrong_entries.is_empty(), "{:?}", found.view_problems);
    assert!(built(&p).err().unwrap().to_string().contains("part.html"));
    std::fs::remove_dir_all(dir.join("p/views")).unwrap();
    assert!(built(&p).err().unwrap().to_string().contains("views/entry.html"));
    assert_eq!(check(p.manifest_path(), &NoJob).unwrap().view_problems.len(), 1);
}

#[test]
fn imports_without_settings_or_views() {
    let dir = Dir::new();
    source(&dir, "1", WORDS);
    // Views alone say that it is JSON, as for `odix-cli build`.
    std::fs::remove_file(dir.join("1/s.meta.json")).unwrap();
    let (p, r) = import(&[dir.join("1/s.txt")], &dir.join("p"), &ImportOptions { format: true, ..Default::default() }, &NoJob).unwrap();
    assert_eq!((r.views, r.warnings), (vec!["entry.html".to_owned()], vec![]));
    assert_eq!(p.manifest().dictionary.json, Some(JsonSettings::default()));
    built(&p).unwrap();
    // And an author may begin with the entries alone. One that isn't JSON is kept.
    source(&dir, "2", &[("a", "{ \"n\" : }"), ("b", "{}")]);
    std::fs::remove_dir_all(dir.join("2/s.views")).unwrap();
    let (p, r) = import(&[dir.join("2/s.txt")], &dir.join("q"), &ImportOptions::default(), &NoJob).unwrap();
    assert!(r.warnings.len() == 1 && r.warnings[0].contains("without views"), "{:?}", r.warnings);
    assert_eq!((text(&p, "a").as_str(), text(&p, "b").as_str()), ("{ \"n\" : }", "{}"));
    let found = check(p.manifest_path(), &NoJob).unwrap();
    assert_eq!((found.view_problems.len(), found.wrong_entries.len()), (1, 1));
}

#[test]
fn the_manifest_says_what_the_entries_are() {
    let dir = Dir::new();
    let mut p = project(&dir);
    let old = p.manifest().clone();
    let mut try_with = |f: &dyn Fn(&mut JsonSettings)| {
        let mut m = old.clone();
        f(m.dictionary.json.as_mut().unwrap());
        p.save_manifest(m, &NoJob)
    };
    assert!(try_with(&|j| j.meta.words = vec!["see".into()]).is_err());
    assert!(try_with(&|j| j.meta.views = "odix-view-9".into()).is_err());
    try_with(&|j| drop(j.unknown.insert("later".into(), 1.into()))).unwrap();
    let mut m = old.clone();
    m.dictionary.json = None;
    assert!(p.save_manifest(m, &NoJob).is_err());
    let s = std::fs::read_to_string(p.manifest_path()).unwrap();
    assert!(s.contains(r#""rules": "odix-json-1""#) && s.contains(r#""later": 1"#), "{s}");
    assert!(!Manifest::new("x", "X").dictionary.json.is_some());
    // Hashes of another content type are made again.
    let hash = |p: &Project| p.db().entries_of("bee").unwrap()[0].body_hash;
    let (json, mut m) = (hash(&p), p.manifest().clone());
    m.dictionary.content = ContentType::Text;
    p.save_manifest(m.clone(), &NoJob).unwrap();
    assert_ne!(hash(&p), json);
    m.dictionary.content = ContentType::Json;
    p.save_manifest(m, &NoJob).unwrap();
    assert_eq!(hash(&p), json);
}

#[test]
fn replacing_leaves_json() {
    let dir = Dir::new();
    let mut p = project(&dir);
    let r = |a: &str, b: &str| Replacer::new(a, b, false, true).unwrap();
    // In "cat" the quotes would end a string, in "ant" they don't.
    set(&mut p, "ant", r#"{"n":1,"a":"x"}"#);
    set(&mut p, "cat", r#"{"n":1,"a":"y x y"}"#);
    let rep = Replacer::new(r#"(")?x(")?"#, r#""z""#, true, true).unwrap();
    let (found, unfit) = find_texts(&p, &rep, None, &NoJob).unwrap();
    assert_eq!((found.len(), found[0].headword.as_str(), unfit), (1, "ant", 1));
    assert_eq!(p.replace("Replace", &rep, &found, &NoJob).unwrap(), (1, 1));
    assert_eq!((text(&p, "ant").as_str(), text(&p, "cat").as_str()), (r#"{"n":1,"a":"z"}"#, r#"{"n":1,"a":"y x y"}"#));
    // One that isn't right can be repaired, step by step.
    set(&mut p, "cat", r#"{"n":1,,"a":[}"#);
    let (found, unfit) = find_texts(&p, &r(",,", ","), None, &NoJob).unwrap();
    assert_eq!((found.len(), unfit), (1, 0));
    // The same field twice isn't an entry either.
    assert_eq!(find_texts(&p, &r("\"a\"", "\"n\""), None, &NoJob).unwrap().1, 1);
}

#[test]
fn renaming_follows_words_and_links() {
    let dir = Dir::new();
    let mut p = project(&dir);
    let typed = "{ \"see\": [\"Bee\", \"bee#x\" ,\"bees\"],\n\"n\":1.10, \"id\":\"bee\", \"t\":\"entry://bee\",\n \"note\":\"<a href='entry://bee'>\\u00e9</a>\" }";
    set(&mut p, "ant", typed);
    set(&mut p, "cat", "{\"see\":[\"bee\"");
    let to = links_to(&p, "bee", &NoJob).unwrap();
    assert_eq!((to.links, to.linking, to.redirects, to.templates.len()), (3, 1, 1, 0));
    let bee = uid(&p, "bee");
    let done = p.rename("Rename", &[(bee, "w\"asp #2".into())], Links::Follow, &NoJob).unwrap();
    assert_eq!((done.links, done.linking, done.redirects), (3, 1, 1));
    // Only those strings are written again, and only the word in them changes.
    assert_eq!(text(&p, "ant"), "{ \"see\": [\"w\\\"asp #2\", \"w\\\"asp #2#x\" ,\"bees\"],\n\"n\":1.10, \"id\":\"bee\", \"t\":\"entry://bee\",\n \"note\":\"<a href='entry://w&quot;asp %232'>é</a>\" }");
    assert_eq!(text(&p, "cat"), "{\"see\":[\"bee\"", "left alone");
    assert!(p.undo(false, &NoJob).unwrap() && text(&p, "ant") == typed);
    // A view is a file, so it is only named.
    p.save_view("about.html", "", "<a href=\"entry://bee\">about</a>").unwrap();
    assert_eq!(links_to(&p, "bee", &NoJob).unwrap().templates, ["about.html"]);
}

fn groups(c: &odix_project::update::Comparison) -> Vec<(String, Group, Choice)> {
    c.items().iter().filter(|i| i.group != Group::Same).map(|i| (c.headword(i).to_owned(), i.group, i.choice())).collect()
}

#[test]
fn a_newer_version() {
    let dir = Dir::new();
    let mut p = project(&dir);
    // Another layout of the source isn't a change, and another number is.
    source(&dir, "2", &[("ant", r#"{"n":1.1,"see":["bee","cat#x"],"note":"<a href=\"entry://bee\">b</a>"}"#), ("bee", "{\"n\":2,\n\n\"id\" :\"bee\",\"see\":[]}"), ("cat", WORDS[2].1), ("dog", "@@@LINK=bee"), ("eel", "{\"n\":5}")]);
    // Its templates and views aren't the project's, and nothing of them gets into the entries.
    write(&dir, &[("2/s.templates/entry_header.html", "<div>"), ("2/s.templates/page_head.html", "<link href=\"x.css\">"), ("2/s.views/entry.html", "{{ headword }}")]);
    let new = [dir.join("2/s.txt")];
    let c = compare(&p, &new, Relation::Newer(None), &NoJob).unwrap();
    assert_eq!(groups(&c), [("ant".into(), Group::ChangedInSource, Choice::Take), ("eel".into(), Group::New, Choice::Take)]);
    assert!(c.warnings.iter().any(|w| w.contains("other views")), "{:?}", c.warnings);
    p.update(&c, false, &NoJob).unwrap();
    assert_eq!((text(&p, "eel").as_str(), &text(&p, "ant")[..12]), ("{\n  \"n\": 5\n}", "{\n  \"n\": 1.1"));
    let before = files(&dir.join("p"));
    let c = compare(&p, &new, Relation::Newer(None), &NoJob).unwrap();
    assert_eq!((groups(&c).len(), p.update(&c, false, &NoJob).unwrap()), (0, Updated::default()));
    assert_eq!(files(&dir.join("p")), before, "importing it twice writes nothing");
    // The author's layout alone isn't a change either.
    let tabs = text(&p, "ant").replace("  ", "\t");
    set(&mut p, "ant", &tabs);
    assert!(groups(&compare(&p, &new, Relation::Newer(None), &NoJob).unwrap()).is_empty());

    // Even when every entry changed, they come as they are.
    source(&dir, "3", &[("ant", "{\"n\":7}"), ("bee", "{\"n\":8}"), ("cat", "{\"n\":9}"), ("eel", "{\"n\":6}")]);
    write(&dir, &[("3/s.templates/entry_header.html", "<div>")]);
    let c = compare(&p, &[dir.join("3/s.txt")], Relation::Newer(None), &NoJob).unwrap();
    assert!(c.items().iter().all(|i| i.reason.is_none() || i.reason == Some(odix_project::update::Reason::BothChanged)));
    assert_eq!(c.text(&c.items()[1]).unwrap().unwrap(), "{\n  \"n\": 8\n}");

    // HTML doesn't fit.
    write(&dir, &[("4/h.txt", "x\n<b>x</b>\n</>\n")]);
    let e = compare(&p, &[dir.join("4/h.txt")], Relation::Other { cut_markup: false }, &NoJob).err().unwrap().to_string();
    assert!(e.contains("HTML") && e.contains("JSON"), "{e}");
}

#[test]
fn patches_and_the_own_file() {
    let dir = Dir::new();
    let mut p = project(&dir);
    let odix = built(&p).unwrap().odix;
    let hash = |w: &str| {
        let o = Odix::open(&odix).unwrap();
        o.entry_hash(o.lookup(w).unwrap()[0].entry_id).unwrap()
    };
    let (ant, cat) = (hash("ant"), hash("cat"));
    set(&mut p, "cat", r#"{"n":33}"#);
    let patch = [
        format!(r#"{{"op":"replace","headword":"ant","json":"{{ \"n\" : 1.100 }}","index":0,"base_hash":"{ant}"}}"#),
        format!(r#"{{"op":"replace","headword":"cat","json":"{{\"n\":4}}","index":0,"base_hash":"{cat}"}}"#),
        r#"{"op":"add","headword":"fox","json":"{\"n\":6}"}"#.into(),
        r#"{"op":"redirect","key":"vixen","target":"fox"}"#.into(),
    ];
    write(&dir, &[("e.jsonl", &patch.join("\n"))]);
    let c = compare(&p, &[dir.join("e.jsonl")], Relation::Own, &NoJob).unwrap();
    assert_eq!(groups(&c), [("ant".into(), Group::ChangedInSource, Choice::Take), ("cat".into(), Group::Conflict, Choice::Keep), ("fox".into(), Group::New, Choice::Take)]);

    // The same patch merged into the file, and that file imported, say the same.
    let merged = dir.join("merged.odix");
    let o = odix_tools::merge::MergeOptions { out: Some(merged.clone()), ..Default::default() };
    odix_tools::merge::merge(&odix, &[dir.join("e.jsonl")], &o, &mut |_| {}).unwrap();
    let own = compare(&p, &[merged], Relation::Own, &NoJob).unwrap();
    assert_eq!(groups(&own).iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["ant", "cat", "fox"]);
    assert_eq!(own.text(&own.items()[0]).unwrap(), c.text(&c.items()[0]).unwrap());

    p.update(&c, false, &NoJob).unwrap();
    assert_eq!((text(&p, "ant").as_str(), text(&p, "cat").as_str(), text(&p, "fox").as_str()), ("{\n  \"n\": 1.100\n}", r#"{"n":33}"#, "{\n  \"n\": 6\n}"));
    let c = compare(&p, &[dir.join("e.jsonl")], Relation::Own, &NoJob).unwrap();
    assert_eq!(groups(&c).len(), 1, "only the conflict is left: {:?}", groups(&c));

    for (line, why) in [
        (r#"{"op":"replace","headword":"ant","html":"<b>x</b>"}"#, "has HTML for \"ant\""),
        (r#"{"op":"note-after","headword":"ant","html":"x"}"#, "has HTML for \"ant\""),
        (r#"{"op":"add","headword":"ant","json":"{\"n\":}"}"#, "\"ant\" that isn't right: line 1, column 6"),
    ] {
        write(&dir, &[("bad.jsonl", line)]);
        let e = compare(&p, &[dir.join("bad.jsonl")], Relation::Own, &NoJob).err().unwrap().to_string();
        assert!(e.contains(why), "{e}");
    }
}

#[test]
fn a_project_from_nothing() {
    let dir = Dir::new();
    let mut m = Manifest::new("example", "Example");
    (m.dictionary.content, m.dictionary.json) = (ContentType::Json, Some(JsonSettings::default()));
    let mut p = Project::create(&dir.join("p"), m).unwrap();
    let [a] = ids();
    p.db_mut().apply("Add", &[add(a, "a", "{\"n\": 1}")]).unwrap();
    p.save_view("entry.html", "", "{{ entry.n }}").unwrap();
    let o = Odix::open(&built(&p).unwrap().odix).unwrap();
    assert_eq!(html(&o, "a"), "1");
    drop(p);
    assert_eq!(Project::open(&dir.join("p/example.odixproj"), Mode::Read).unwrap().views().unwrap().0.len(), 1);
}

/// The steps of `examples/cli/JsonProjects`.
#[test]
fn the_examples_work() {
    let dir = Dir::new();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/cli/JsonProjects");
    let mut p = import(&[examples.join("01-first-project/source/verbs.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap().0;
    let clean = |p: &Project| {
        let found = check(p.manifest_path(), &NoJob).unwrap();
        assert_eq!((found.problems(), found.dead_links.len(), &found.unused_fields), (0, 0, &Vec::new()));
    };
    clean(&p);
    let first = built(&p).unwrap();
    assert!(first.zip.is_some(), "the style sheet and the picture");
    let chop = html(&Odix::open(&first.odix).unwrap(), "chop");
    assert!(chop.contains("<img src=\"res://knife.svg\"") && chop.contains("onions &amp; the") && chop.contains("<b>rough</b>"), "{chop}");

    for (file, relation) in [("edits.jsonl", Relation::Own), ("newer/verbs.txt", Relation::Newer(None))] {
        let c = compare(&p, &[examples.join("02-update").join(file)], relation, &NoJob).unwrap();
        p.update(&c, false, &NoJob).unwrap();
    }
    clean(&p);
    let o = Odix::open(&built(&p).unwrap().odix).unwrap();
    let simmer = html(&o, "simmer");
    assert!(simmer.contains("lid off") && simmer.contains("just below") && simmer.contains("95.0"), "yours is kept: {simmer}");
    assert!(html(&o, "boil").contains("kettle") && html(&o, "steam").contains("entry://boil"));
}
