//! Entries that were laid out when they were imported, and builds without what doesn't show:
//! newer versions, files built from the project and patches must still find their entries.

use std::path::{Path, PathBuf};

use odix_core::Odix;
use odix_project::build::{build, BuildOptions, Built};
use odix_project::import::{import, ImportOptions, ImportReport};
use odix_project::layout::{format, minify};
use odix_project::update::{compare, Choice, Comparison, Group, Reason, Relation};
use odix_project::{shared, Edit, Project};
use odix_tools::job::NoJob;
use odix_tools::merge::entry_hash;

mod common;
use common::{write, Dir};

fn body(text: &str) -> String {
    format!("<link rel=\"stylesheet\" href=\"example.css\"><div class=\"entry\"><h2>x</h2><ol><li>{text}</li><li>second <b>{text}</b><ul><li>{text}</li><li>end {text}</li></ul></li></ol></div>")
}

fn source(entries: &[(&str, &str)]) -> String {
    entries.iter().map(|(k, t)| format!("{k}\n{}\n</>\n", body(t))).chain(["cats\n@@@LINK=cat\n</>\n".to_owned()]).collect()
}

const FIRST: &[(&str, &str)] = &[("cat", "an animal"), ("cat", "a whip"), ("dog", "another"), ("eel", "a fish")];

fn load(dir: &Path, o: ImportOptions) -> (Project, ImportReport) {
    write(dir, &[("example.txt", &source(FIRST)), ("example.css", "li { color: red }")]);
    import(&[dir.join("example.txt")], &dir.join("p"), &o, &NoJob).unwrap()
}

const LAID_OUT: ImportOptions = ImportOptions { expand_compact: false, find_shared: true, format: true, link_anchors: true };

fn texts(p: &Project, word: &str) -> Vec<String> {
    let mut v: Vec<_> = p.db().entries_of(word).unwrap().into_iter().map(|e| p.db().text(e.uid).unwrap().unwrap()).collect();
    v.sort();
    v
}

fn set_text(p: &mut Project, word: &str, text: &str) {
    let uid = p.db().entries_of(word).unwrap()[0].uid;
    p.db_mut().apply("edit", &[Edit::SetText { uid, text: text.into() }]).unwrap();
}

fn newer(p: &Project, file: &Path) -> Comparison {
    compare(p, &[file.to_owned()], Relation::Newer(None), &NoJob).unwrap()
}

fn counts(c: &Comparison) -> Vec<(Group, usize)> {
    Group::ALL.into_iter().map(|g| (g, c.count(g))).filter(|x| x.1 > 0).collect()
}

fn made(p: &Project, to: PathBuf, minify: bool) -> Built {
    build(p.manifest_path(), &BuildOptions { profile: Some("release".into()), out: Some(to), check: true, minify, ..Default::default() }, &NoJob).unwrap()
}

fn raw(o: &Odix, word: &str) -> Vec<String> {
    o.lookup(word).unwrap().iter().map(|h| String::from_utf8(o.entry_raw(h.entry_id).unwrap()).unwrap()).collect()
}

#[test]
fn shared_markup_can_stay_in_the_entries() {
    let dir = Dir::new();
    let (p, r) = load(&dir, ImportOptions { find_shared: false, ..Default::default() });
    assert!(r.templates.is_empty() && !dir.join("p/templates").exists());
    assert_eq!(texts(&p, "dog"), [body("another").replace("example.css", "res://example.css")]);
    // The next version isn't cut either.
    write(&dir, &[("v2.txt", &source(&[("cat", "an animal"), ("cat", "a whip"), ("dog", "a pet"), ("eel", "a fish")]))]);
    let c = newer(&p, &dir.join("v2.txt"));
    assert_eq!(counts(&c), [(Group::ChangedInSource, 1), (Group::Same, 3)]);
    // By default it is found, and the dictionary shows the same.
    let other = Dir::new();
    let (q, r) = load(&other, ImportOptions::default());
    assert_eq!(r.templates.len(), 3);
    assert!(!texts(&q, "dog")[0].contains("<h2>"));
}

#[test]
fn a_newer_version_is_laid_out_like_the_first() {
    let dir = Dir::new();
    let (mut p, r) = load(&dir, LAID_OUT);
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    let dog = texts(&p, "dog").remove(0);
    assert!(dog.contains("</li>\n") && format(&dog) == dog, "{dog}");
    assert_eq!(counts(&newer(&p, &dir.join("example.txt"))), [(Group::Same, 4)]);

    let second = [("cat", "an animal"), ("cat", "a whip"), ("dog", "a pet"), ("eel", "a fish"), ("fox", "new")];
    write(&dir, &[("v2.txt", &source(&second))]);
    let c = newer(&p, &dir.join("v2.txt"));
    assert_eq!(counts(&c), [(Group::ChangedInSource, 1), (Group::New, 1), (Group::Same, 3)]);
    p.update(&c, false, &NoJob).unwrap();
    assert!(texts(&p, "fox")[0].contains("</li>\n"));
    // It is noted for that import too, so the third follows it.
    assert_eq!(counts(&newer(&p, &dir.join("v2.txt"))), [(Group::Same, 5)]);
    write(&dir, &[("v3.txt", &source(&second[..4]))]);
    assert_eq!(counts(&newer(&p, &dir.join("v3.txt"))), [(Group::Gone, 1), (Group::Same, 4)]);
}

#[test]
fn compact_html_is_not_laid_out() {
    let dir = Dir::new();
    let meta = r#"{"title": "T", "content": "html-compact", "casefold": "full", "compact_styles": {"1": ["<p>", "</p>"], "2": ["<pre>", "</pre>"]}}"#;
    write(&dir, &[("c.txt", "a\n`1`one`1`two\n</>\nb\n`1`x  y`2`a  b\n</>\n"), ("c.meta.json", meta)]);
    let compact = [dir.join("c.txt")];
    let (p, r) = import(&compact, &dir.join("a"), &LAID_OUT, &NoJob).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("aren't laid out")), "{:?}", r.warnings);
    assert_eq!(texts(&p, "a"), ["`1`one`1`two"]);
    // Nor is it minified: a style may be a `<pre>`.
    let b = made(&p, dir.join("m"), true);
    assert!(!b.minified && raw(&Odix::open(&b.generation.odix).unwrap(), "b") == ["`1`x  y`2`a  b"]);
    let (p, r) = import(&compact, &dir.join("b"), &ImportOptions { expand_compact: true, ..LAID_OUT }, &NoJob).unwrap();
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    assert_eq!(texts(&p, "a"), ["one</p>\n<p>two</p>"], "their common start is a template");
}

#[test]
fn styles_that_keep_white_space_are_told() {
    let dir = Dir::new();
    write(&dir, &[("example.txt", &source(FIRST)), ("example.css", ".entry { white-space: pre-line }")]);
    let (p, r) = import(&[dir.join("example.txt")], &dir.join("p"), &LAID_OUT, &NoJob).unwrap();
    assert!(r.warnings.iter().any(|w| w.contains("example.css")), "{:?}", r.warnings);
    assert_eq!(made(&p, dir.join("a"), true).checked.unwrap().1.keeps_space, ["example.css"]);
    assert!(made(&p, dir.join("b"), false).checked.unwrap().1.keeps_space.is_empty());
}

#[test]
fn a_minified_build_is_known_as_the_projects_own() {
    let dir = Dir::new();
    let (mut p, _) = load(&dir, LAID_OUT);
    let (full, small) = (made(&p, dir.join("a"), false), made(&p, dir.join("b"), true));
    assert!(small.minified && !full.minified && small.report.verify.is_some());
    let (a, b) = (Odix::open(&full.generation.odix).unwrap(), Odix::open(&small.generation.odix).unwrap());
    let (x, y) = (raw(&a, "dog").remove(0), raw(&b, "dog").remove(0));
    assert!(y == minify(&x) && y.len() < x.len());
    assert!(a.meta.source.as_ref().unwrap().get("minified").is_none());
    assert_eq!(raw(&b, "cats").len(), 2);

    let own = |p: &Project| compare(p, std::slice::from_ref(&small.generation.odix), Relation::Own, &NoJob).unwrap();
    assert_eq!(counts(&own(&p)), [(Group::Same, 4)]);
    // Changed here since: only that one differs.
    set_text(&mut p, "eel", "<p>a long fish</p>");
    let mut c = own(&p);
    assert_eq!(counts(&c), [(Group::Conflict, 1), (Group::Same, 3)]);
    // Taking the file's text and comparing again finds nothing more to do.
    let n = c.items().iter().position(|i| i.group == Group::Conflict).unwrap();
    c.choose(n, Choice::Take).unwrap();
    p.update(&c, false, &NoJob).unwrap();
    assert_eq!(counts(&own(&p)), [(Group::Same, 4)]);
}

#[test]
fn edits_made_on_a_minified_build_find_their_entries() {
    let dir = Dir::new();
    let (mut p, _) = load(&dir, LAID_OUT);
    let small = Odix::open(&made(&p, dir.join("b"), true).generation.odix).unwrap();
    let cats: Vec<u32> = small.lookup("cat").unwrap().iter().map(|h| h.entry_id).collect();
    // The second "cat", without an index: only the hash says which.
    let (html, hash) = (raw(&small, "cat").remove(1), entry_hash(&small, cats[1]).unwrap());
    let edited = html.replace("second", "2nd");
    let line = |h: &str, html: &str, hash: &str| serde_json::json!({"op": "replace", "headword": h, "html": html, "base_hash": hash}).to_string() + "\n";
    let dog = small.lookup("dog").unwrap()[0].entry_id;
    let gone = serde_json::json!({"op": "delete", "headword": "dog", "base_hash": entry_hash(&small, dog).unwrap()}).to_string();
    write(&dir, &[("e.jsonl", &(line("cat", &edited, &hash) + &gone))]);
    let patch = |p: &Project| compare(p, &[dir.join("e.jsonl")], Relation::Own, &NoJob).unwrap();
    let c = patch(&p);
    assert_eq!(counts(&c), [(Group::ChangedInSource, 1), (Group::Gone, 1)]);
    p.update(&c, false, &NoJob).unwrap();
    let now = texts(&p, "cat");
    assert_eq!(now.iter().filter(|t| **t == edited).count(), 1);
    assert_eq!(now.iter().filter(|t| t.contains("second")).count(), 1);
    assert!(texts(&p, "dog").is_empty());
    // Once more: it is there already.
    let c = patch(&p);
    assert!(c.items().iter().all(|i| i.choice() == Choice::Keep), "{:?}", counts(&c));

    // On an entry that was changed here since the build, an edit is a conflict.
    let eel = small.lookup("eel").unwrap()[0].entry_id;
    write(&dir, &[("e.jsonl", &line("eel", "<p>edited</p>", &entry_hash(&small, eel).unwrap()))]);
    assert_eq!(counts(&patch(&p)), [(Group::ChangedInSource, 1)]);
    set_text(&mut p, "eel", "<p>a long fish</p>");
    let c = patch(&p);
    assert_eq!((counts(&c), c.items()[0].reason), (vec![(Group::Conflict, 1)], Some(Reason::BothChanged)));
}

#[test]
fn a_newer_version_after_markup_was_moved() {
    let dir = Dir::new();
    let (mut p, _) = load(&dir, ImportOptions { find_shared: false, ..LAID_OUT });
    assert!(texts(&p, "dog")[0].starts_with("<link rel=\"stylesheet\" href=\"res://example.css\">"), "{:?}", texts(&p, "dog"));
    let s = shared::find(&p, &NoJob).unwrap();
    let all: Vec<shared::Choice> = (0..s.parts.len()).map(|part| shared::Choice { part, place: s.parts[part].places[0], to_all: true }).collect();
    assert!(!all.is_empty());
    p.move_shared("Move", &s, &all, &NoJob).unwrap();
    assert!(!texts(&p, "dog")[0].contains("<h2>"), "{:?}", texts(&p, "dog"));
    assert_eq!(counts(&newer(&p, &dir.join("example.txt"))), [(Group::Same, 4)]);
    write(&dir, &[("v2.txt", &source(&[("cat", "an animal"), ("cat", "a whip"), ("dog", "a pet"), ("eel", "a fish")]))]);
    let c = newer(&p, &dir.join("v2.txt"));
    assert_eq!(counts(&c), [(Group::ChangedInSource, 1), (Group::Same, 3)]);
    p.update(&c, false, &NoJob).unwrap();
    assert!(texts(&p, "dog")[0].contains("a pet</li>\n") && !texts(&p, "dog")[0].contains("<h2>"), "{:?}", texts(&p, "dog"));
}
