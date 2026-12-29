//! Importing into a project that already has entries: `update.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use odix_project::import::{import, ImportOptions};
use odix_project::update::{compare, Choice, Comparison, Group, Reason, Relation, Updated};
use odix_project::{snapshot, Database, Edit, Error, Mode, Project, Target, Uuid};
use odix_tools::job::{Job, NoJob};
use rand::{rngs::StdRng, Rng, SeedableRng};

mod common;
use common::{add, dump, files, redirect, write, CancelAt, Dir};

const NEWER: Relation = Relation::Newer(None);
const OTHER: Relation = Relation::Other { cut_markup: false };
const HEAD: &str = "<link href=\"s.css\"><div class=\"e\">";
const TABLES: &[&str] = &["entry", "entry_body", "redirect", "entry_origin"];

/// Source text whose entries share a header, a footer and a stylesheet. `@word` is a redirect.
fn shared(dir: &Path, name: &str, records: &[(&str, &str)]) {
    let full: Vec<(&str, String)> = records.iter().map(|&(k, t)| (k, if t.starts_with('@') { t.into() } else { format!("{HEAD}{t}</div>") })).collect();
    plain(dir, name, &full.iter().map(|(k, t)| (*k, t.as_str())).collect::<Vec<_>>());
}

fn plain(dir: &Path, name: &str, records: &[(&str, &str)]) {
    let text: String = records.iter().map(|(k, t)| format!("{k}\n{}\n</>\n", t.strip_prefix('@').map_or(t.to_string(), |l| format!("@@@LINK={l}")))).collect();
    write(dir, &[(name, &text)]);
}

fn new_project(dir: &Path, source: &str) -> Project {
    import(&[dir.join(source)], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap().0
}

fn comparison(p: &Project, dir: &Path, source: &str, r: Relation) -> Comparison {
    compare(p, &[dir.join(source)], r, &NoJob).unwrap()
}

/// Every item as `headword group choice`, without those that are the same.
fn listed(c: &Comparison) -> Vec<String> {
    c.items().iter().filter(|i| i.group != Group::Same).map(|i| format!("{} {:?} {:?}", c.headword(i), i.group, i.choice())).collect()
}

fn choose(c: &mut Comparison, group: Group, choice: Choice) {
    for n in 0..c.items().len() {
        if c.items()[n].group == group {
            c.choose(n, choice).unwrap();
        }
    }
}

fn run(p: &mut Project, dir: &Path, source: &str, r: Relation) -> Updated {
    let c = comparison(p, dir, source, r);
    p.update(&c, false, &NoJob).unwrap()
}

fn texts(db: &Database, word: &str) -> Vec<String> {
    db.entries_of(word).unwrap().iter().map(|e| db.text(e.uid).unwrap().unwrap()).collect()
}

fn uid(p: &Project, word: &str, n: usize) -> Uuid {
    p.db().entries_of(word).unwrap()[n].uid
}

type Content = (BTreeMap<String, Vec<String>>, BTreeSet<(String, String)>);

/// The texts of each headword, and the redirects.
fn content(p: &Project, sorted: bool) -> Content {
    let (mut words, mut redirects) = (BTreeMap::new(), BTreeSet::new());
    p.db().for_each_entry(&mut |e| {
        words.entry(e.headword).or_insert_with(Vec::new).push(p.db().text(e.uid)?.unwrap());
        Ok(())
    }).unwrap();
    if sorted {
        words.values_mut().for_each(|v| v.sort());
    }
    p.db().for_each_redirect(&mut |r| {
        redirects.insert((r.key, format!("{:?}", r.target)));
        Ok(())
    }).unwrap();
    (words, redirects)
}

fn set(uid: Uuid, text: &str) -> Edit {
    Edit::SetText { uid, text: text.into() }
}

const V1: &[(&str, &str)] = &[
    ("ant", "one"), ("bee", "small"), ("bee", "large"), ("cat", "pet"), ("dog", "barks"), ("emu", "bird"), ("fox", "red"), ("gnu", "horns"), ("cats", "@cat"), ("hound", "@dog"), ("reynard", "@fox"),
];

#[test]
fn the_same_source_again_changes_nothing() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    let before = (p.db().revision().unwrap(), files(&dir.join("p")));
    let c = comparison(&p, &dir, "v1.txt", NEWER);
    assert_eq!((listed(&c), c.redirects.len(), c.same_redirects, c.follows, c.imported_before), (vec![], 0, 3, Some(1), Some(1)));
    assert!(c.warnings.is_empty() && !c.has_media, "{:?}", c.warnings);
    assert_eq!(p.update(&c, false, &NoJob).unwrap(), Updated::default());
    drop(c);
    assert!(before == (p.db().revision().unwrap(), files(&dir.join("p"))), "not even a snapshot");

    // Also when the author changed the templates, and one new entry lacks the shared header.
    write(&dir, &[("p/templates/entry_header.html", "<div class=\"mine\">"), ("p/templates/page_head.html", "")]);
    let odd = std::fs::read_to_string(dir.join("v1.txt")).unwrap() + "zebu\n<p>odd</p>\n</>\n";
    write(&dir, &[("v2.txt", &odd)]);
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!(listed(&c), ["zebu Conflict Keep"]);
    assert_eq!((c.items().last().unwrap().reason, c.text(c.items().last().unwrap()).unwrap().as_deref()), (Some(Reason::Markup), Some("<p>odd</p>")));
    drop(c);

    // A project from before the header was noted.
    drop(p);
    dir.sqlite().execute_batch("UPDATE import SET header = NULL, footer = NULL, options = '{}'").unwrap();
    let p = Project::open(&dir.join("p/v1.odixproj"), Mode::Write).unwrap();
    // What it was cut by isn't known, but the page head's stylesheet is needed to tell.
    write(&dir, &[("p/templates/entry_header.html", "<div class=\"e\">"), ("p/templates/page_head.html", "<title>x</title><link rel=\"stylesheet\" href=\"s.css\">")]);
    assert_eq!(listed(&comparison(&p, &dir, "v2.txt", NEWER)), ["zebu Conflict Keep"]);
}

#[test]
fn each_group_and_each_choice() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    shared(&dir, "v2.txt", &[
        ("ant", "one, better"), ("bee", "small"), ("bee", "large"), ("bee", "a letter"), ("cat", "pet, better"), ("dog", "barks"), ("emu", "bird, better"), ("gnu", "horns"), ("hen", "lays"), ("cats", "@cat"), ("hound", "@wolf"), ("chick", "@hen"),
    ]);
    let mut p = new_project(&dir, "v1.txt");
    let id = |w: &str| uid(&p, w, 0);
    let (cat, dog, emu, gnu) = (id("cat"), id("dog"), id("emu"), id("gnu"));
    p.db_mut().apply("mine", &[set(cat, "my pet"), set(dog, "my dog"), Edit::DeleteEntry { uid: emu }, Edit::Rename { uid: gnu, headword: "wildebeest".into() }]).unwrap();
    let start = content(&p, false);

    let c = comparison(&p, &dir, "v2.txt", NEWER);
    let want = ["ant ChangedInSource Take", "bee HeadwordExists Keep", "cat Conflict Keep", "dog ChangedHere Keep", "emu DeletedHere Keep", "hen New Take", "fox Gone Keep"];
    assert_eq!((listed(&c), c.count(Group::Same)), (want.map(String::from).to_vec(), 3), "the renamed entry is found");
    let r: Vec<_> = c.redirects.iter().map(|r| (r.key.as_str(), r.target.as_str(), r.group, r.choice)).collect();
    assert_eq!(r, [("hound", "wolf", Group::Conflict, Choice::Keep), ("chick", "hen", Group::New, Choice::Take)]);
    assert_eq!((c.same_redirects, c.other_redirects), (1, 2));

    // What is preselected.
    let done = p.update(&c, true, &NoJob).unwrap();
    drop(c);
    assert_eq!(done, Updated { number: Some(2), added: 1, changed: 1, redirects_added: 1, ..Default::default() });
    let mut want = start.clone();
    want.0.insert("ant".into(), vec!["one, better".into()]);
    want.0.insert("hen".into(), vec!["lays".into()]);
    want.1.insert(("chick".into(), format!("{:?}", Target::Headword("hen".into()))));
    assert_eq!(content(&p, false), want);
    let review: Vec<String> = { let mut v = Vec::new(); p.db().for_each_entry(&mut |e| { if e.status != Default::default() { v.push(e.headword) } Ok(()) }).unwrap(); v };
    assert_eq!(review, ["ant", "hen"]);
    assert_eq!((p.db().undo_label().unwrap().unwrap().as_str(), snapshot::list(&dir.join("p")).unwrap().len()), ("Import v2.txt", 1));

    // Nothing is asked twice: only what is gone is listed again.
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!((c.follows, c.redirects.iter().filter(|r| r.group != Group::DeletedHere).count()), (Some(2), 0));
    assert_eq!(listed(&c), ["bee DeletedHere Keep", "cat ChangedHere Keep", "dog ChangedHere Keep", "emu DeletedHere Keep", "fox Gone Keep"]);
    assert_eq!(p.update(&c, false, &NoJob).unwrap().number, None);

    // Everything from the source.
    assert!(p.db_mut().undo().unwrap());
    assert_eq!(content(&p, false), start);
    let mut c = comparison(&p, &dir, "v2.txt", NEWER);
    for g in [Group::HeadwordExists, Group::Conflict, Group::ChangedHere, Group::DeletedHere] {
        choose(&mut c, g, Choice::Take);
    }
    choose(&mut c, Group::Gone, Choice::Delete);
    c.redirects.iter_mut().for_each(|r| r.choice = Choice::Take);
    let done = p.update(&c, false, &NoJob).unwrap();
    assert_eq!(done, Updated { number: Some(2), added: 2, changed: 3, brought_back: 1, deleted: 1, redirects_added: 1, redirects_changed: 1 });
    assert_eq!((texts(p.db(), "bee"), texts(p.db(), "cat"), texts(p.db(), "dog"), texts(p.db(), "emu"), texts(p.db(), "fox")), (vec!["small".into(), "large".into(), "a letter".into()], vec!["pet, better".into()], vec!["barks".into()], vec!["bird, better".into()], vec![]));
    assert_eq!((uid(&p, "cat", 0), uid(&p, "emu", 0)), (cat, emu), "they stay the same entries");
    assert_eq!(listed(&comparison(&p, &dir, "v2.txt", NEWER)), Vec::<String>::new());

    // Beside: the one added belongs to the source now, the author's doesn't.
    assert!(p.db_mut().undo().unwrap());
    let mut c = comparison(&p, &dir, "v2.txt", NEWER);
    choose(&mut c, Group::Conflict, Choice::Beside);
    c.redirects[0].choice = Choice::Beside;
    p.update(&c, false, &NoJob).unwrap();
    assert_eq!(texts(p.db(), "cat"), ["my pet", "pet, better"]);
    assert!(!listed(&comparison(&p, &dir, "v2.txt", NEWER)).iter().any(|l| l.starts_with("cat")));
    shared(&dir, "v3.txt", &[("cat", "pet, best")]);
    let c = comparison(&p, &dir, "v3.txt", NEWER);
    assert_eq!((listed(&c)[0].as_str(), c.entry(&c.items()[0])), ("cat ChangedInSource Take", Some(uid(&p, "cat", 1))));
    assert!(c.warnings.iter().any(|w| w.contains("only a part")), "{:?}", c.warnings);

    // What doesn't go together is refused.
    let mut c = comparison(&p, &dir, "v2.txt", NEWER);
    let n = c.items().iter().position(|i| i.group == Group::Gone).unwrap();
    assert!(c.choose(n, Choice::Take).is_err() && c.choose(0, Choice::Delete).is_err());
}

#[test]
fn entries_of_one_headword_are_paired() {
    let dir = Dir::new();
    let words = |v: &[&'static str]| v.iter().map(|t| ("bank", *t)).collect::<Vec<_>>();
    shared(&dir, "v1.txt", &[words(&["a", "b", "c"]), vec![("x", "x")]].concat());
    let check = |v2: &[&'static str], edits: &dyn Fn(&Project) -> Vec<Edit>, want: &[&str]| {
        let _ = std::fs::remove_dir_all(dir.join("p"));
        shared(&dir, "v2.txt", &[words(v2), vec![("x", "x")]].concat());
        let mut p = new_project(&dir, "v1.txt");
        let e = edits(&p);
        p.db_mut().apply("mine", &e).unwrap();
        let c = comparison(&p, &dir, "v2.txt", NEWER);
        let got: Vec<String> = c.items().iter().filter(|i| c.headword(i) == "bank").map(|i| {
            let mine = c.entry(i).map_or("-".into(), |u| p.db().text(u).unwrap().unwrap_or("(deleted)".into()));
            format!("{}/{mine} {:?}", c.text(i).unwrap().unwrap_or("-".into()), i.group)
        }).collect();
        assert_eq!(got, want, "{v2:?}");
    };
    let none = |_: &Project| Vec::new();
    check(&["c", "a", "b"], &none, &["c/c Same", "a/a Same", "b/b Same"]);
    check(&["a", "B", "c"], &none, &["a/a Same", "B/b ChangedInSource", "c/c Same"]);
    check(&["A", "b", "C"], &none, &["A/a ChangedInSource", "b/b Same", "C/c ChangedInSource"]);
    check(&["a", "c"], &none, &["a/a Same", "c/c Same", "-/b Gone"]);
    check(&["new", "a", "b", "c"], &none, &["new/- HeadwordExists", "a/a Same", "b/b Same", "c/c Same"]);
    // As many as before, but in another order here.
    check(&["a", "B", "c"], &|p| vec![Edit::Reorder { headword: "bank".into(), order: vec![uid(p, "bank", 2), uid(p, "bank", 1), uid(p, "bank", 0)] }], &["a/a Same", "B/b ChangedInSource", "c/c Same"]);
    // A part of them: it isn't clear which one.
    check(&["B"], &none, &["B/a Conflict", "-/b Gone", "-/c Gone"]);
    // The author made the same change, or deleted one, or wrote one more.
    check(&["a", "B", "c"], &|p| vec![set(uid(p, "bank", 1), "B")], &["a/a Same", "B/B Same", "c/c Same"]);
    check(&["a", "B", "c"], &|p| vec![Edit::DeleteEntry { uid: uid(p, "bank", 1) }], &["a/a Same", "B/(deleted) DeletedHere", "c/c Same"]);
    check(&["a", "b", "c", "d"], &|_| vec![add(Uuid::now_v7(), "bank", "d")], &["a/a Same", "b/b Same", "c/c Same", "d/d Same"]);
    check(&["a", "b", "c", "D"], &|_| vec![add(Uuid::now_v7(), "bank", "d")], &["a/a Same", "b/b Same", "c/c Same", "D/- HeadwordExists"]);
}

#[test]
fn an_order_changed_by_the_source_is_followed() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", &[("w", "a"), ("w", "b"), ("w", "c"), ("x", "x")]);
    shared(&dir, "v2.txt", &[("w", "b"), ("w", "a"), ("x", "x")]);
    shared(&dir, "v3.txt", &[("w", "B"), ("w", "A"), ("x", "x")]);
    let mut p = new_project(&dir, "v1.txt");
    // No text is different, but the next version needs to know the order, and that one is gone.
    assert_eq!(run(&mut p, &dir, "v2.txt", NEWER), Updated { number: Some(2), ..Default::default() });
    assert_eq!(run(&mut p, &dir, "v2.txt", NEWER).number, None);
    assert_eq!(run(&mut p, &dir, "v3.txt", NEWER).changed, 2);
    assert_eq!(texts(p.db(), "w"), ["A", "B", "c"]);
    // The same when the one that is gone was deleted here before.
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!(c.count(Group::Conflict), 0);
    drop((c, p));
    std::fs::remove_dir_all(dir.join("p")).unwrap();
    let mut p = new_project(&dir, "v1.txt");
    let c = uid(&p, "w", 2);
    p.db_mut().apply("mine", &[Edit::DeleteEntry { uid: c }]).unwrap();
    shared(&dir, "v2.txt", &[("w", "a"), ("w", "b"), ("x", "x")]);
    shared(&dir, "v3.txt", &[("w", "A"), ("w", "b"), ("x", "x")]);
    run(&mut p, &dir, "v2.txt", NEWER);
    assert_eq!(listed(&comparison(&p, &dir, "v3.txt", NEWER)), ["w ChangedInSource Take"]);
}

fn random_source(rng: &mut StdRng, n: usize) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = (0..n).map(|_| (format!("w{}", rng.gen_range(0..n / 2)), format!("text {}", rng.gen_range(0..n * 4)))).collect();
    v.extend((0..n / 5).map(|i| (format!("r{}", i % (n / 7)), format!("@w{}", rng.gen_range(0..n)))));
    v
}

fn changed_source(rng: &mut StdRng, v: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (k, t) in v {
        match rng.gen_range(0..10) {
            0 => continue,
            1 if !t.starts_with('@') => out.push((k.clone(), format!("{t} newer {}", rng.gen_range(0..1000)))),
            2 => out.extend([(k.clone(), t.clone()), (format!("w{}", rng.gen_range(0..v.len())), format!("added {}", rng.gen_range(0..1000)))]),
            _ => out.push((k.clone(), t.clone())),
        }
    }
    out
}

fn as_refs(v: &[(String, String)]) -> Vec<(&str, &str)> {
    v.iter().map(|(k, t)| (k.as_str(), t.as_str())).collect()
}

/// Random edits, then random newer versions: what the author did stays, nothing is asked twice, and
/// undo and redo give the exact rows.
#[test]
fn the_authors_work_is_never_lost() {
    for seed in 0..12 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let mut source = random_source(&mut rng, 80);
        shared(&dir, "v0.txt", &as_refs(&source));
        let mut p = new_project(&dir, "v0.txt");
        let side = || rusqlite::Connection::open(dir.join("p/data/project.db")).unwrap();
        for version in 1..5 {
            let (mut mine, mut deleted, mut edits) = (BTreeMap::new(), Vec::new(), Vec::new());
            p.db().for_each_entry(&mut |e| {
                match rng.gen_range(0..12) {
                    0 => edits.push(set(e.uid, &format!("mine {}", mine.len()))),
                    1 => edits.push(Edit::Rename { uid: e.uid, headword: format!("w{}", rng.gen_range(0..80)) }),
                    2 => {
                        edits.push(Edit::DeleteEntry { uid: e.uid });
                        deleted.push(e.uid);
                    }
                    3 => edits.push(add(Uuid::now_v7(), &e.headword, "mine too")),
                    _ => return Ok(()),
                }
                mine.insert(e.uid, ());
                Ok(())
            }).unwrap();
            p.db_mut().apply("mine", &edits).unwrap();
            let mut keep = BTreeMap::new();
            p.db().for_each_entry(&mut |e| {
                let text = p.db().text(e.uid)?.unwrap();
                keep.insert(e.uid, (e.headword, text));
                Ok(())
            }).unwrap();

            source = changed_source(&mut rng, &source);
            let name = format!("v{version}.txt");
            shared(&dir, &name, &as_refs(&source));
            let before = dump(&side(), TABLES);
            let c = comparison(&p, &dir, &name, NEWER);
            assert_eq!(c.items().iter().filter(|i| i.choice() == Choice::Delete).count(), 0);
            let done = p.update(&c, false, &NoJob).unwrap();
            for (uid, (headword, text)) in &keep {
                let e = p.db().entry(*uid).unwrap().expect("no entry is deleted");
                assert_eq!(e.headword, *headword);
                if text.starts_with("mine") {
                    assert_eq!(p.db().text(*uid).unwrap().unwrap(), *text, "seed {seed}");
                }
            }
            assert!(deleted.iter().all(|u| p.db().entry(*u).unwrap().is_none()));
            let again = comparison(&p, &dir, &name, NEWER);
            assert!(again.items().iter().all(|i| !matches!(i.group, Group::Conflict | Group::New | Group::HeadwordExists | Group::ChangedInSource)), "seed {seed}, version {version}: {:?}", listed(&again));
            assert!(again.redirects.iter().all(|r| r.group == Group::DeletedHere), "seed {seed}");
            let revision = p.db().revision().unwrap();
            assert_eq!((p.update(&again, false, &NoJob).unwrap().number, p.db().revision().unwrap()), (None, revision), "seed {seed}, version {version}");
            if done.number.is_some() {
                let after = dump(&side(), TABLES);
                assert!(p.db_mut().undo().unwrap());
                let undone: Vec<String> = dump(&side(), TABLES).into_iter().filter(|r| !r.starts_with("entry_origin") || before.contains(r)).collect();
                assert_eq!(undone, before, "seed {seed}");
                assert!(p.db_mut().redo().unwrap());
                assert_eq!(dump(&side(), TABLES), after, "seed {seed}");
            }
        }
        // All the way back and forth again.
        let (imports, end) = (p.db().imports().unwrap(), dump(&side(), TABLES));
        while p.db_mut().undo().unwrap() {}
        assert!(p.db().imports().unwrap().iter().all(|i| i.undone == (i.number > 1)));
        while p.db_mut().redo().unwrap() {}
        assert_eq!((p.db().imports().unwrap(), dump(&side(), TABLES)), (imports, end), "seed {seed}");
        p.db().quick_check().unwrap();
    }
}

/// A project nobody edited, with everything taken, shows what a new import of the source does.
#[test]
fn everything_taken_equals_a_new_import() {
    for seed in 100..110 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let mut source = random_source(&mut rng, 70);
        shared(&dir, "v0.txt", &as_refs(&source));
        let mut p = new_project(&dir, "v0.txt");
        for n in 0..4 {
            source = changed_source(&mut rng, &source);
            shared(&dir, "next.txt", &as_refs(&source));
            let mut c = comparison(&p, &dir, "next.txt", NEWER);
            for g in Group::ALL {
                match g {
                    Group::Gone => choose(&mut c, g, Choice::Delete),
                    Group::Same => {}
                    _ => choose(&mut c, g, Choice::Take),
                }
            }
            p.update(&c, false, &NoJob).unwrap();
            let fresh = Dir::new();
            let q = import(&[dir.join("next.txt")], &fresh.join("p"), &ImportOptions::default(), &NoJob).unwrap().0;
            assert_eq!(content(&p, true).0, content(&q, true).0, "seed {seed}, version {n}");
        }
    }
}

#[test]
fn another_dictionary() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    let other = |t: &str| format!("<link href=\"o.css\"><script src=\"s.js\"></script><p class=o>{t}</p>");
    let records = |v: &[(&'static str, &str)]| -> Vec<(String, String)> { v.iter().map(|(k, t)| (k.to_string(), if t.starts_with('@') { t.to_string() } else { other(t) })).collect() };
    let v1 = records(&[("ant", "insect"), ("yak", "hairy"), ("zebu", "ox"), ("oxen", "@zebu"), ("yaks", "@yak"), ("cats", "@lion")]);
    plain(&dir, "o1.txt", &as_refs(&v1));
    let v2 = records(&[("ant", "insect"), ("yak", "very hairy"), ("zebu", "ox"), ("rat", "rodent"), ("oxen", "@zebu"), ("yaks", "@yak"), ("rats", "@rat"), ("cats", "@lion")]);
    plain(&dir, "o2.txt", &as_refs(&v2));
    let mut p = new_project(&dir, "v1.txt");

    let mut c = comparison(&p, &dir, "o1.txt", OTHER);
    assert_eq!(listed(&c), ["ant HeadwordExists Take", "yak New Take", "zebu New Take"]);
    assert_eq!((&c.unloaded[..], c.follows), (&["res://o.css".to_owned(), "res://s.js".into()][..], None));
    // Its own markup stays in its entries, unless that isn't wanted.
    assert_eq!(c.text(&c.items()[1]).unwrap().unwrap(), "<p class=o>hairy</p>");
    let cut = comparison(&p, &dir, "o1.txt", Relation::Other { cut_markup: true });
    assert_eq!(cut.text(&cut.items()[1]).unwrap().unwrap(), "hairy");

    // Only a part of it is taken. The next version then offers nothing that was left out.
    choose(&mut c, Group::HeadwordExists, Choice::Keep);
    c.choose(2, Choice::Keep).unwrap();
    c.redirects.iter_mut().filter(|r| r.key == "oxen").for_each(|r| r.choice = Choice::Keep);
    assert_eq!(p.update(&c, false, &NoJob).unwrap(), Updated { number: Some(2), added: 1, redirects_added: 1, ..Default::default() });
    let c = comparison(&p, &dir, "o2.txt", Relation::Newer(Some(2)));
    assert_eq!(listed(&c), ["ant HeadwordExists Keep", "yak ChangedInSource Take", "zebu New Keep", "rat New Keep"]);
    assert_eq!(c.redirects.iter().map(|r| (r.key.as_str(), r.choice)).collect::<Vec<_>>(), [("oxen", Choice::Keep), ("rats", Choice::Keep), ("cats", Choice::Keep)]);
    assert_eq!(p.update(&c, false, &NoJob).unwrap(), Updated { number: Some(3), changed: 1, ..Default::default() });
    assert_eq!(texts(p.db(), "yak"), ["<p class=o>very hairy</p>"]);
    let i = p.db().imports().unwrap();
    assert_eq!(i.iter().map(|i| (i.number, i.follows, i.partial)).collect::<Vec<_>>(), [(1, None, false), (2, None, true), (3, Some(2), true)]);

    // The first dictionary's own line isn't touched by it.
    let c = comparison(&p, &dir, "v1.txt", NEWER);
    assert_eq!((listed(&c), c.follows), (vec![], Some(1)));

    // Whole, with its own markup given beside it: the entries get it, also in the next version.
    let bare = |t: &str| write(&dir, &[("g.txt", &format!("kid\ngoat\n</>\nlamb\n{t}\n</>\n")), ("g.templates/entry_header.html", "<i class=g>"), ("g.templates/entry_footer.html", "</i>")]);
    bare("sheep");
    run(&mut p, &dir, "g.txt", OTHER);
    assert_eq!(texts(p.db(), "kid"), ["<i class=g>goat</i>"]);
    bare("a sheep");
    assert_eq!(listed(&comparison(&p, &dir, "g.txt", Relation::Newer(Some(4)))), ["lamb ChangedInSource Take"]);
    assert!(matches!(compare(&p, &[dir.join("g.txt")], Relation::Newer(Some(9)), &NoJob), Err(Error::Invalid(_))));
}

#[test]
fn content_types_that_meet() {
    let dir = Dir::new();
    let source = |name: &str, content: &str, style: &str, records: &[(&str, &str)]| {
        plain(&dir, &format!("{name}.txt"), records);
        write(&dir, &[(&format!("{name}.meta.json"), &format!(r#"{{"title": "x", "content": "{content}", "casefold": "full", "compact_styles": {{"1": ["<{style}>", "</{style}>"]}}}}"#))]);
    };
    let v = [("a", "`1`one"), ("b", "`1`two"), ("c", "plain")];
    source("v1", "html-compact", "b", &v);
    source("same", "html-compact", "b", &[v[0], ("b", "`1`2"), v[2]]);
    source("styles", "html-compact", "i", &v);
    source("html", "html", "b", &[("a", "price `1` x"), v[2]]);
    write(&dir, &[("html.meta.json", r#"{"title": "x", "content": "html", "casefold": "full"}"#)]);
    source("md", "markdown", "b", &v);
    let p = new_project(&dir, "v1.txt");
    assert_eq!(listed(&comparison(&p, &dir, "same.txt", NEWER)), ["b ChangedInSource Take"]);
    let c = comparison(&p, &dir, "styles.txt", NEWER);
    assert_eq!((c.count(Group::ChangedInSource), c.text(&c.items()[0]).unwrap().unwrap().as_str()), (2, "<i>one</i>"));
    assert!(c.warnings.iter().any(|w| w.contains("compact styles")), "{:?}", c.warnings);
    let c = comparison(&p, &dir, "html.txt", NEWER);
    assert_eq!((listed(&c), c.items()[0].reason), (vec!["a Conflict Keep".into(), "b Gone Keep".into()], Some(Reason::Marker)));
    let e = compare(&p, &[dir.join("md.txt")], NEWER, &NoJob).err().unwrap();
    assert!(e.to_string().contains("Markdown"), "{e}");
}

/// After the content type was changed, the hashes of what was imported mean nothing.
#[test]
fn without_a_base_a_difference_is_a_conflict() {
    let dir = Dir::new();
    write(&dir, &[("v1.meta.json", r#"{"title": "x", "content": "text", "casefold": "full"}"#), ("v2.meta.json", r#"{"title": "x", "content": "markdown", "casefold": "full"}"#), ("v3.meta.json", r#"{"title": "x", "content": "html", "casefold": "full"}"#)]);
    plain(&dir, "v1.txt", &[("a", "one"), ("b", "two")]);
    plain(&dir, "v3.txt", &[("a", "one"), ("b", "2")]);
    let mut p = new_project(&dir, "v1.txt");
    let mut m = p.manifest().clone();
    m.dictionary.content = odix_core::ContentType::Html;
    p.save_manifest(m, &NoJob).unwrap();
    let c = comparison(&p, &dir, "v3.txt", NEWER);
    assert_eq!((listed(&c), c.items()[1].reason), (vec!["b Conflict Keep".into()], Some(Reason::BaseUnknown)));
    p.update(&c, false, &NoJob).unwrap();
    // From here on there is a base again.
    assert_eq!(listed(&comparison(&p, &dir, "v3.txt", NEWER)), ["b ChangedHere Keep"]);
}

#[test]
fn a_comparison_is_of_one_moment() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    shared(&dir, "v2.txt", &[("ant", "one, better"), ("cat", "pet"), ("yak", "hairy")]);
    let mut p = new_project(&dir, "v1.txt");
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    let (ant, cat) = (uid(&p, "ant", 0), uid(&p, "cat", 0));
    // What it doesn't touch may change; what it does may not.
    p.db_mut().apply("mine", &[set(cat, "my pet")]).unwrap();
    p.db_mut().apply("mine", &[set(ant, "my ant")]).unwrap();
    let before = files(&dir.join("p/data"));
    let e = p.update(&c, false, &NoJob).unwrap_err();
    assert_eq!(e.code(), "outdated", "{e}");
    assert!(p.db().imports().unwrap().len() == 1 && files(&dir.join("p/data")).keys().eq(before.keys()));
    p.db_mut().undo().unwrap();
    assert_eq!(p.update(&c, false, &NoJob).unwrap().changed, 1);
    assert_eq!(p.update(&c, false, &NoJob).unwrap_err().code(), "outdated", "only once");
    assert_eq!(texts(p.db(), "cat"), ["my pet"]);
    drop(p);
    let mut p = Project::open(&dir.join("p/v1.odixproj"), Mode::Read).unwrap();
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!(p.update(&c, false, &NoJob).unwrap_err().code(), "read-only");
}

/// An entry that an import added keeps its origins when undo removes it and redo brings it back; a
/// new change instead removes the undone import.
#[test]
fn undone_imports() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    plain(&dir, "o1.txt", &[("yak", "<p>hairy</p>"), ("zebu", "<p>ox</p>")]);
    plain(&dir, "o2.txt", &[("yak", "<p>very hairy</p>"), ("zebu", "<p>ox</p>")]);
    let mut p = new_project(&dir, "v1.txt");
    let side = rusqlite::Connection::open(dir.join("p/data/project.db")).unwrap();
    run(&mut p, &dir, "o1.txt", OTHER);
    let c = comparison(&p, &dir, "o2.txt", Relation::Newer(Some(2)));
    p.update(&c, false, &NoJob).unwrap();
    let all = [TABLES, &["import", "import_file", "change_set"]].concat();
    let after = dump(&side, &all);
    assert!(p.db_mut().undo().unwrap() && p.db_mut().undo().unwrap() && !p.db_mut().undo().unwrap());
    assert!(p.db().entries_of("yak").unwrap().is_empty());
    assert!(matches!(compare(&p, &[dir.join("o2.txt")], Relation::Newer(Some(2)), &NoJob), Err(Error::Invalid(_))), "it is undone");
    assert!(p.db_mut().redo().unwrap() && p.db_mut().redo().unwrap());
    assert_eq!(dump(&side, &all), after);
    p.db_mut().undo().unwrap();
    assert_eq!(p.update(&c, false, &NoJob).unwrap().number, Some(3), "in the place of the undone one");
    p.db_mut().undo().unwrap();
    p.db_mut().apply("mine", &[redirect(Uuid::now_v7(), "yaks", Target::Headword("yak".into()))]).unwrap();
    assert_eq!((p.db().imports().unwrap().len(), p.db().redo_label().unwrap()), (2, None));
    let left: i64 = side.query_row("SELECT count(*) FROM entry_origin WHERE import_id > 2", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
}

/// Temporary files of comparisons.
fn spilled(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("p/.work")).unwrap().filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().starts_with("compare-")).count()
}

#[test]
fn cancelled_at_every_check() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    shared(&dir, "v2.txt", &[("ant", "one, better"), ("cat", "pet"), ("yak", "hairy"), ("yaks", "@yak")]);
    let mut p = new_project(&dir, "v1.txt");
    let side = rusqlite::Connection::open(dir.join("p/data/project.db")).unwrap();
    let all = [TABLES, &["import", "import_file", "change_set", "change_item", "info"]].concat();
    let mut before = dump(&side, &all);
    // Every step of a job, until it isn't cancelled any more.
    let every = |p: &mut Project, before: &[String], f: &mut dyn FnMut(&mut Project, &dyn Job) -> odix_project::Result<()>| {
        for n in 0.. {
            match f(p, &CancelAt::new(n)) {
                Ok(()) => {
                    assert!(n > 3, "it was checked {n} times");
                    return;
                }
                Err(Error::Cancelled(_)) => assert_eq!(dump(&side, &all), before, "check {n}"),
                Err(e) => panic!("check {n}: {e}"),
            }
        }
    };
    let mut c = None;
    every(&mut p, &before, &mut |p, job| compare(p, &[dir.join("v2.txt")], NEWER, job).map(|x| c = Some(x)));
    assert!(spilled(&dir) == 1);
    let c = c.unwrap();
    every(&mut p, &before, &mut |p, job| p.update(&c, false, job).map(|_| ()));
    let done = rusqlite::Connection::open(dir.join("p/data/project.db")).unwrap();
    before = dump(&done, &all);
    every(&mut p, &before, &mut |p, job| p.db_mut().undo_with(job).map(|_| ()));
    before = dump(&done, &all);
    every(&mut p, &before, &mut |p, job| p.db_mut().redo_with(job).map(|_| ()));
    drop(c);
    assert!(spilled(&dir) == 0);
}

/// Makes a closed project's database one of format 1.
fn to_format_1(c: &rusqlite::Connection) {
    c.execute_batch(
        "PRAGMA foreign_keys = OFF; PRAGMA legacy_alter_table = ON; BEGIN;
         CREATE TABLE old (id INTEGER PRIMARY KEY, kind TEXT NOT NULL, options TEXT NOT NULL, source_note TEXT NOT NULL, body_rules TEXT NOT NULL, tool TEXT NOT NULL, at INTEGER NOT NULL) STRICT;
         INSERT INTO old SELECT id, kind, '{\"expand_compact\":false}', source_note, body_rules, tool, at FROM import;
         DROP TABLE import; ALTER TABLE old RENAME TO import; PRAGMA user_version = 1; COMMIT;",
    )
    .unwrap();
}

#[test]
fn a_project_of_format_1() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    shared(&dir, "v2.txt", &[("ant", "one, better"), ("cat", "pet"), ("yak", "hairy")]);
    drop(new_project(&dir, "v1.txt"));
    let path = dir.join("p/v1.odixproj");
    to_format_1(&dir.sqlite());
    let version = |c: rusqlite::Connection| c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0)).unwrap();
    let build = |p: &Path, to: &str| odix_project::build::build(p, &odix_project::build::BuildOptions { out: Some(dir.join(to)), ..Default::default() }, &NoJob).unwrap();
    let mut old = files(&dir.join("p"));
    old.retain(|f, _| !f.starts_with("data/project.db-"));

    // Read, compared and built as it is.
    let p = Project::open(&path, Mode::Read).unwrap();
    assert_eq!((p.db().imports().unwrap().len(), listed(&comparison(&p, &dir, "v2.txt", NEWER))[0].as_str()), (1, "ant ChangedInSource Take"));
    drop(p);
    build(&path, "b1");
    assert_eq!(version(dir.sqlite()), 1);

    // Changed when it is opened for writing, after a copy was made.
    let mut p = Project::open(&path, Mode::Write).unwrap();
    let kept = snapshot::list(&dir.join("p")).unwrap();
    assert!(kept.len() == 1 && kept[0].kept);
    let copy = dir.join("p/backups").join(&kept[0].name).join("project.db");
    assert_eq!((version(dir.sqlite()), version(rusqlite::Connection::open(&copy).unwrap())), (2, 1));
    build(&path, "b2");
    assert_eq!(std::fs::read(dir.join("b1/v1.odix")).unwrap(), std::fs::read(dir.join("b2/v1.odix")).unwrap());
    let schema = |c: &rusqlite::Connection| c.prepare("SELECT name, type, pk, \"notnull\" FROM pragma_table_info('import')").unwrap().query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))).unwrap().map(Result::unwrap).collect::<Vec<_>>();
    let other = Dir::new();
    drop(other.project());
    assert_eq!(schema(&dir.sqlite()), schema(&other.sqlite()));

    let start = content(&p, false);
    run(&mut p, &dir, "v2.txt", NEWER);
    assert_ne!(content(&p, false), start);
    p.restore(&kept[0].name, &NoJob).unwrap();
    assert_eq!((content(&p, false), version(dir.sqlite())), (start.clone(), 2));
    run(&mut p, &dir, "v2.txt", NEWER);
    drop(p);
    // A damaged one is replaced by the old copy, which is changed again.
    std::fs::write(dir.join("p/data/project.db"), b"damaged").unwrap();
    snapshot::recover(&path, &kept[0].name).unwrap();
    assert_eq!(version(dir.sqlite()), 1);
    let p = Project::open(&path, Mode::Write).unwrap();
    assert_eq!((content(&p, false), version(dir.sqlite())), (start, 2));
}

/// META `source` says where the dictionary came from, whatever was added to it.
#[test]
fn the_source_note_is_the_first_dictionarys() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    shared(&dir, "v2.txt", &[("ant", "one, better")]);
    plain(&dir, "o1.txt", &[("yak", "<p>hairy</p>"), ("zebu", "<p>ox</p>")]);
    let mut p = new_project(&dir, "v1.txt");
    let path: PathBuf = p.manifest_path().into();
    let n = std::cell::Cell::new(0);
    let source = || {
        n.set(n.get() + 1);
        let b = odix_project::build::build(&path, &odix_project::build::BuildOptions { out: Some(dir.join(format!("b{}", n.get()))), ..Default::default() }, &NoJob).unwrap();
        odix_core::Odix::open(&b.generation.odix).unwrap().meta.source.as_ref().unwrap()["file"].as_str().unwrap().to_owned()
    };
    assert_eq!(source(), "v1.txt");
    run(&mut p, &dir, "o1.txt", OTHER);
    assert_eq!(source(), "v1.txt");
    run(&mut p, &dir, "v2.txt", NEWER);
    assert_eq!(source(), "v2.txt");
    p.db_mut().undo().unwrap();
    assert_eq!(source(), "v1.txt");
}
