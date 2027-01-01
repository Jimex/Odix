//! Importing into a project that already has entries: `update.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use odix_project::import::{import, ImportOptions};
use odix_project::shared::{find, Kind};
use odix_project::update::{compare, is_own, look, Choice, Comparison, Group, Reason, Relation, Updated};
use odix_project::{snapshot, Database, Edit, Error, Mode, Project, Target, Uuid};
use odix_core::Odix;
use odix_tools::convert::{convert_source, Options, ResourcePlan};
use odix_tools::job::{Job, NoJob};
use odix_tools::merge::{entry_hash, merge, MergeOptions};
use odix_tools::resources::{for_each_member, ZipPacker};
use odix_tools::source_text::TextSource;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};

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
    updated(p, &c)
}

/// Makes the changes, which has to come out as the comparison said.
fn updated(p: &mut Project, c: &Comparison) -> Updated {
    let (says, writes) = c.outcome();
    let done = p.update(c, false, &NoJob).unwrap();
    assert_eq!((Updated { number: done.number, ..says }, writes || says.media > 0), (done, done.number.is_some()));
    done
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
        redirects.insert((r.key, format!("{:?}{}", r.target, r.anchor.map_or(String::new(), |a| format!(" #{a}")))));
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
    assert_eq!(updated(&mut p, &c), Updated::default());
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
    assert_eq!((c.same_redirects, c.other_redirects), (1, 1), "hound is a conflict, so only reynard is left");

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
    assert_eq!(updated(&mut p, &c).number, None);

    // Everything from the source.
    assert!(p.db_mut().undo().unwrap());
    assert_eq!(content(&p, false), start);
    let mut c = comparison(&p, &dir, "v2.txt", NEWER);
    for g in [Group::HeadwordExists, Group::Conflict, Group::ChangedHere, Group::DeletedHere] {
        choose(&mut c, g, Choice::Take);
    }
    choose(&mut c, Group::Gone, Choice::Delete);
    c.redirects.iter_mut().for_each(|r| r.choice = Choice::Take);
    let done = updated(&mut p, &c);
    assert_eq!(done, Updated { number: Some(2), added: 2, changed: 3, brought_back: 1, deleted: 1, redirects_added: 1, redirects_changed: 1, ..Default::default() });
    assert_eq!((texts(p.db(), "bee"), texts(p.db(), "cat"), texts(p.db(), "dog"), texts(p.db(), "emu"), texts(p.db(), "fox")), (vec!["small".into(), "large".into(), "a letter".into()], vec!["pet, better".into()], vec!["barks".into()], vec!["bird, better".into()], vec![]));
    assert_eq!((uid(&p, "cat", 0), uid(&p, "emu", 0)), (cat, emu), "they stay the same entries");
    assert_eq!(listed(&comparison(&p, &dir, "v2.txt", NEWER)), Vec::<String>::new());

    // Beside: the one added belongs to the source now, the author's doesn't.
    assert!(p.db_mut().undo().unwrap());
    let mut c = comparison(&p, &dir, "v2.txt", NEWER);
    choose(&mut c, Group::Conflict, Choice::Beside);
    c.redirects[0].choice = Choice::Beside;
    updated(&mut p, &c);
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
    v.extend((0..n / 5).map(|i| (format!("r{}", i % (n / 7)), format!("@w{}{}", rng.gen_range(0..n), ["", "", "#a", "#b"][rng.gen_range(0..4)]))));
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
            let done = updated(&mut p, &c);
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
            updated(&mut p, &c);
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
    assert_eq!(updated(&mut p, &c), Updated { number: Some(2), added: 1, redirects_added: 1, ..Default::default() });
    let c = comparison(&p, &dir, "o2.txt", Relation::Newer(Some(2)));
    assert_eq!(listed(&c), ["ant HeadwordExists Keep", "yak ChangedInSource Take", "zebu New Keep", "rat New Keep"]);
    assert_eq!(c.redirects.iter().map(|r| (r.key.as_str(), r.choice)).collect::<Vec<_>>(), [("oxen", Choice::Keep), ("rats", Choice::Keep), ("cats", Choice::Keep)]);
    assert_eq!(updated(&mut p, &c), Updated { number: Some(3), changed: 1, ..Default::default() });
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

/// A newer version is compared with the styles that came with the import, not with what the author
/// made of them.
#[test]
fn styles_the_author_changed() {
    let dir = Dir::new();
    let source = |name: &str, styles: &str, records: &[(&str, &str)]| {
        plain(&dir, &format!("{name}.txt"), records);
        write(&dir, &[(&format!("{name}.meta.json"), &format!(r#"{{"title": "x", "content": "html-compact", "casefold": "full", "compact_styles": {styles}}}"#))]);
    };
    let (old, v) = (r#"{"1": ["<b>", "</b>"], "2": ["<a href='y.html'>", "</a>"]}"#, [("a", "`1`one`2`x"), ("b", "`1`two"), ("c", "`1`three")]);
    source("v1", old, &v);
    source("v2", old, &[v[0], ("b", "`1`2"), v[2]]);
    source("v3", r#"{"1": ["<i>", "</i>"], "2": ["<a href='y.html'>", "</a>"]}"#, &v);
    let mut p = new_project(&dir, "v1.txt");
    let file = p.manifest_path().to_owned();
    let used = odix_project::styles::usage(&file, &[2, 9].into(), &NoJob).unwrap();
    assert_eq!((used.entries, used.any_of), ([(1, 3), (2, 1)].into(), 1));
    // A project from before the styles were noted.
    drop(p);
    dir.sqlite().execute("UPDATE import SET options = json_remove(options, '$.compact_styles')", []).unwrap();
    p = Project::open(&file, Mode::Write).unwrap();
    for text in ["<em>", "<strong>"] {
        let mut m = p.manifest().clone();
        m.dictionary.compact_styles.get_mut("1").unwrap()[0] = text.into();
        p.save_manifest(m, &NoJob).unwrap();
    }
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!((listed(&c), c.warnings.len()), (vec!["b ChangedInSource Take".to_owned()], 0), "{:?}", c.warnings);
    updated(&mut p, &c);
    assert_eq!((texts(p.db(), "b"), p.manifest().dictionary.compact_styles["1"][0].as_str()), (vec!["`1`2".to_owned()], "<strong>"));
    // The next one follows that import, which has its own note.
    assert_eq!(listed(&comparison(&p, &dir, "v2.txt", NEWER)), Vec::<String>::new());
    let c = comparison(&p, &dir, "v3.txt", NEWER);
    assert!(c.count(Group::ChangedInSource) == 3 && c.warnings.iter().any(|w| w.contains("other compact styles")), "{:?}", c.warnings);
    // With a style less.
    let mut m = p.manifest().clone();
    m.dictionary.compact_styles.remove("2");
    p.save_manifest(m, &NoJob).unwrap();
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert!(listed(&c).is_empty() && c.warnings.iter().any(|w| w.contains("no compact style 2")), "{:?}", c.warnings);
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
    updated(&mut p, &c);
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
    assert_eq!(updated(&mut p, &c).changed, 1);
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
    updated(&mut p, &c);
    let all = [TABLES, &["import", "import_file", "change_set"]].concat();
    let after = dump(&side, &all);
    assert!(p.db_mut().undo().unwrap() && p.db_mut().undo().unwrap() && !p.db_mut().undo().unwrap());
    assert!(p.db().entries_of("yak").unwrap().is_empty());
    assert!(matches!(compare(&p, &[dir.join("o2.txt")], Relation::Newer(Some(2)), &NoJob), Err(Error::Invalid(_))), "it is undone");
    assert!(p.db_mut().redo().unwrap() && p.db_mut().redo().unwrap());
    assert_eq!(dump(&side, &all), after);
    p.db_mut().undo().unwrap();
    assert_eq!(updated(&mut p, &c).number, Some(3), "in the place of the undone one");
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
         DROP TABLE import; ALTER TABLE old RENAME TO import; DROP TABLE toc_node; DROP TABLE moved_entry; DROP TABLE markup_move; ALTER TABLE redirect DROP COLUMN anchor; PRAGMA user_version = 1; COMMIT;",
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
    assert_eq!((version(dir.sqlite()), version(rusqlite::Connection::open(&copy).unwrap())), (5, 1));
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
    assert_eq!((content(&p, false), version(dir.sqlite())), (start.clone(), 5));
    run(&mut p, &dir, "v2.txt", NEWER);
    drop(p);
    // A damaged one is replaced by the old copy, which is changed again.
    std::fs::write(dir.join("p/data/project.db"), b"damaged").unwrap();
    snapshot::recover(&path, &kept[0].name).unwrap();
    assert_eq!(version(dir.sqlite()), 1);
    let p = Project::open(&path, Mode::Write).unwrap();
    assert_eq!((content(&p, false), version(dir.sqlite())), (start, 5));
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

/// Converts a source text to `<stem>.odix`, as an MDX file is converted.
fn to_odix(dir: &Path, stem: &str) {
    let src = TextSource::open(&[dir.join(format!("{stem}.txt"))], [("Title".to_owned(), stem.to_owned())].into()).unwrap();
    convert_source(&src, stem, &ResourcePlan::Keep(Vec::new()), dir, &Options::default()).unwrap();
}

/// All a comparison says, without the order.
fn sorted(c: &Comparison) -> (Vec<String>, Vec<String>) {
    let mut items: Vec<String> = c.items().iter().map(|i| format!("{} {:?} {:?} {:?} {:?}", c.headword(i), i.group, i.reason, i.choice(), c.text(i).unwrap())).collect();
    let mut redirects: Vec<String> = c.redirects.iter().map(|r| format!("{r:?}")).collect();
    items.sort();
    redirects.sort();
    (items, redirects)
}

/// An `.odix` file says the same as the source it was converted from.
#[test]
fn an_odix_file_as_the_source() {
    for seed in 200..212 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let mut source = random_source(&mut rng, 60);
        // Every redirect leads to an entry: the file has no others.
        let words: BTreeSet<String> = source.iter().filter(|(_, t)| !t.starts_with('@')).map(|(k, _)| k.clone()).collect();
        source.retain(|(_, t)| t.strip_prefix('@').is_none_or(|t| words.contains(t.split('#').next().unwrap())));
        shared(&dir, "v1.txt", &as_refs(&source));
        to_odix(&dir, "v1");
        let mut p = new_project(&dir, "v1.txt");
        let c = comparison(&p, &dir, "v1.odix", NEWER);
        assert_eq!((listed(&c), c.redirects.len(), c.unloaded.len(), &c.warnings), (vec![], 0, 0, &vec![]), "seed {seed}");
        assert_eq!(updated(&mut p, &c), Updated::default());

        let mut edits = Vec::new();
        p.db().for_each_entry(&mut |e| {
            match rng.gen_range(0..8) {
                0 => edits.push(set(e.uid, "mine")),
                1 => edits.push(Edit::DeleteEntry { uid: e.uid }),
                _ => {}
            }
            Ok(())
        }).unwrap();
        p.db_mut().apply("mine", &edits).unwrap();
        let mut v2: Vec<_> = changed_source(&mut rng, &source).into_iter().filter(|(_, t)| !t.starts_with('@')).collect();
        if seed % 2 == 0 {
            // All entries then share less than before.
            v2.push(("odd".into(), String::new()));
        }
        shared(&dir, "v2.txt", &as_refs(&v2));
        if seed % 4 == 0 {
            let text = std::fs::read_to_string(dir.join("v2.txt")).unwrap() + "zebu\n<p>odd</p>\n</>\n";
            write(&dir, &[("v2.txt", &text)]);
        }
        to_odix(&dir, "v2");
        for r in [NEWER, OTHER, Relation::Other { cut_markup: true }] {
            assert_eq!(sorted(&comparison(&p, &dir, "v2.odix", r)), sorted(&comparison(&p, &dir, "v2.txt", r)), "seed {seed}, {r:?}");
        }
        // One after the other, whichever kind they are.
        run(&mut p, &dir, "v2.odix", NEWER);
        assert_eq!(p.db().imports().unwrap()[1].kind, "odix");
        assert_eq!(run(&mut p, &dir, "v2.txt", NEWER).number, None, "seed {seed}");
        assert_eq!(run(&mut p, &dir, "v2.odix", NEWER).number, None, "seed {seed}");
    }
}

/// The file only has where a redirect ends, as the key rules find it.
#[test]
fn redirects_of_an_odix_file() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", &[("Cat", "pet"), ("dog", "barks"), ("dog", "follows"), ("cats", "@CAT"), ("kitties", "@cats"), ("hound", "@dog"), ("lost", "@nowhere")]);
    to_odix(&dir, "v1");
    let mut p = new_project(&dir, "v1.txt");
    let c = comparison(&p, &dir, "v1.odix", NEWER);
    assert_eq!((listed(&c), c.redirects.len(), c.same_redirects, c.other_redirects), (vec![], 0, 3, 1));
    drop(c);
    let mut redirects = Vec::new();
    p.db().for_each_redirect(&mut |r| { redirects.push(r); Ok(()) }).unwrap();
    let of = |key: &str| redirects.iter().find(|r| r.key == key).unwrap().uid;
    p.db_mut().apply("mine", &[Edit::DeleteRedirect { uid: of("kitties") }, Edit::SetRedirect { uid: of("cats"), key: "cats".into(), target: Target::Headword("dog".into()) }]).unwrap();
    let c = comparison(&p, &dir, "v1.odix", NEWER);
    let r: Vec<_> = c.redirects.iter().map(|r| (r.key.as_str(), r.target.as_str(), r.group, r.choice)).collect();
    assert_eq!(r, [("cats", "Cat", Group::Conflict, Choice::Keep), ("kitties", "Cat", Group::New, Choice::Take)], "deleted here, but it led elsewhere by now");
    drop(c);

    // A redirect to one of two entries, which only a project can hold.
    let dog = uid(&p, "dog", 1);
    p.db_mut().apply("mine", &[Edit::SetRedirect { uid: of("hound"), key: "hound".into(), target: Target::Entry(dog) }]).unwrap();
    let file = build(&p, &dir, "b1");
    let c = compare(&p, std::slice::from_ref(&file), Relation::Own, &NoJob).unwrap();
    assert_eq!((c.redirects.len(), c.warnings.len()), (0, 0));
    let mut q = import(&[dir.join("v1.txt")], &dir.join("q"), &ImportOptions::default(), &NoJob).unwrap().0;
    let c = compare(&q, &[file], OTHER, &NoJob).unwrap();
    assert!(c.warnings.iter().any(|w| w.starts_with("1 redirects lead to only one")), "{:?}", c.warnings);
    q.update(&c, false, &NoJob).unwrap();
}

fn build(p: &Project, dir: &Path, name: &str) -> PathBuf {
    let o = odix_project::build::BuildOptions { out: Some(dir.join(name)), ..Default::default() };
    odix_project::build::build(p.manifest_path(), &o, &NoJob).unwrap().generation.odix
}

/// Headword and stored text of every entry, and where each redirect leads.
type Stored = (Vec<(String, Vec<u8>)>, BTreeSet<(String, String)>);

fn stored(file: &Path) -> Stored {
    let o = Odix::open(file).unwrap();
    let mut redirects = BTreeSet::new();
    o.for_each_variant(|k, id| { redirects.insert((k.to_owned(), o.headword(id).unwrap())); }).unwrap();
    ((0..o.entry_count()).map(|i| (o.headword(i).unwrap(), o.entry_raw(i).unwrap())).collect(), redirects)
}

/// A build of the project, into which DictTango merged edits. Nobody knows who changed what.
#[test]
fn the_projects_own_file() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    let file = build(&p, &dir, "b1");
    assert!(is_own(&p, std::slice::from_ref(&file)).unwrap() && !is_own(&p, &[dir.join("v1.txt")]).unwrap());
    let own = |p: &Project| compare(p, std::slice::from_ref(&file), Relation::Own, &NoJob).unwrap();
    let c = own(&p);
    assert_eq!((listed(&c), c.redirects.len(), c.same_redirects, c.has_media), (vec![], 0, 3, false));
    drop(c);
    for (f, r) in [(&file, NEWER), (&file, OTHER), (&dir.join("v1.txt"), Relation::Own)] {
        assert!(matches!(compare(&p, std::slice::from_ref(f), r, &NoJob), Err(Error::Invalid(_))));
    }

    write(&dir, &[("e.jsonl", concat!(
        r#"{"op": "replace", "headword": "ant", "html": "one!"}"#, "\n", r#"{"op": "add", "headword": "yak", "html": "hairy"}"#, "\n",
        r#"{"op": "add", "headword": "cat", "html": "a whip"}"#, "\n", r#"{"op": "delete", "headword": "fox"}"#, "\n"))]);
    merge(&file, &[dir.join("e.jsonl")], &MergeOptions::default(), &mut |_| {}).unwrap();
    // Meanwhile the author goes on.
    let id = |w: &str, n| uid(&p, w, n);
    let edits = [set(id("dog", 0), "my dog"), Edit::DeleteEntry { uid: id("emu", 0) }, Edit::Rename { uid: id("gnu", 0), headword: "wildebeest".into() }, set(id("bee", 1), "queen"), Edit::DeleteEntry { uid: id("bee", 0) }, add(Uuid::now_v7(), "hen", "lays")];
    p.db_mut().apply("mine", &edits).unwrap();
    let c = own(&p);
    let mut got = listed(&c);
    got.sort();
    assert_eq!(got, ["ant Conflict Keep", "bee Conflict Keep", "bee DeletedHere Keep", "cat HeadwordExists Take", "dog Conflict Keep", "emu DeletedHere Keep", "fox Gone Keep", "hen Gone Keep", "wildebeest ChangedHere Keep", "yak New Take"]);
    assert!(c.items().iter().filter(|i| i.group == Group::Conflict).all(|i| i.reason == Some(Reason::NoBase)));
    let done = updated(&mut p, &c);
    assert_eq!(done, Updated { number: Some(2), added: 2, ..Default::default() });
    assert_eq!((texts(p.db(), "dog"), texts(p.db(), "ant"), texts(p.db(), "cat")), (vec!["my dog".into()], vec!["one".into()], vec!["pet".into(), "a whip".into()]));
    let i = &p.db().imports().unwrap()[1];
    assert!(i.own && !i.partial && i.follows.is_none());
    let e = compare(&p, &[dir.join("v1.txt")], Relation::Newer(Some(2)), &NoJob).err().unwrap();
    assert!(e.to_string().contains("own dictionary"), "{e}");
    let mut c = own(&p);
    choose(&mut c, Group::Conflict, Choice::Take);
    updated(&mut p, &c);
    assert_eq!((texts(p.db(), "ant"), texts(p.db(), "bee")), (vec!["one!".into()], vec!["large".into()]));
}

/// A patch gives the entries that `odix-cli merge` makes of the built file.
#[test]
fn a_patch_does_what_merge_does() {
    for seed in (300..312).chain([471]) {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let compact = seed % 3 == 0;
        let mut source = random_source(&mut rng, 60);
        let words: BTreeSet<String> = source.iter().filter(|(_, t)| !t.starts_with('@')).map(|(k, _)| k.clone()).collect();
        source.retain(|(_, t)| t.strip_prefix('@').is_none_or(|t| words.contains(t)));
        if compact {
            source.iter_mut().filter(|(_, t)| !t.starts_with('@')).for_each(|(_, t)| *t = format!("a `1`{t}`2`<img src=\"x.png\">"));
            plain(&dir, "v1.txt", &as_refs(&source));
            write(&dir, &[("v1.meta.json", r#"{"title": "x", "content": "html-compact", "casefold": "full", "compact_styles": {"1": ["<b>", "</b>"], "2": ["<a href='y.html'>", "</a>"]}}"#)]);
        } else {
            shared(&dir, "v1.txt", &as_refs(&source));
        }
        let mut p = new_project(&dir, "v1.txt");
        let file = build(&p, &dir, "b1");
        let o = Odix::open(&file).unwrap();
        // One change for some of the entries, later ones of a headword first, as DictTango writes them.
        let mut lines: Vec<(String, std::cmp::Reverse<usize>, String)> = Vec::new();
        let mut place: BTreeMap<String, usize> = BTreeMap::new();
        for id in 0..o.entry_count() {
            let w = o.headword(id).unwrap();
            let n = place.entry(w.clone()).and_modify(|n| *n += 1).or_insert(0);
            let new = format!("<img src='n{id}.png'>new {id} ");
            let op = match rng.gen_range(0..12) {
                0 | 1 => serde_json::json!({ "op": "replace", "html": new }),
                2 => serde_json::json!({ "op": "delete" }),
                3 => serde_json::json!({ "op": "hide" }),
                4 => serde_json::json!({ "op": "note-before", "html": new }),
                5 => serde_json::json!({ "op": "note-after", "html": new }),
                _ => continue,
            };
            let mut op = op;
            (op["headword"], op["index"], op["base_hash"]) = (w.clone().into(), (*n).into(), entry_hash(&o, id).unwrap().into());
            lines.push((w, std::cmp::Reverse(*n), op.to_string()));
        }
        lines.sort();
        let mut patch: String = lines.into_iter().map(|l| l.2 + "\n").collect();
        for n in 0..5 {
            patch += &format!("{{\"op\": \"add\", \"headword\": \"w{}\", \"html\": \"added {n}\"}}\n// a comment\n\n", rng.gen_range(0..40));
        }
        write(&dir, &[("e.jsonl", &patch)]);
        drop(o);

        let r = merge(&file, &[dir.join("e.jsonl")], &MergeOptions { out: Some(dir.join("merged.odix")), strict: true, ..Default::default() }, &mut |w| panic!("{w}")).unwrap();
        let c = comparison(&p, &dir, "e.jsonl", Relation::Own);
        assert_eq!((c.count(Group::Conflict), c.not_found.len()), (0, 0), "seed {seed}: {:?}", listed(&c));
        let done = updated(&mut p, &c);
        assert_eq!((done.added, done.changed, done.deleted), (r.added, r.replaced + r.noted, r.deleted), "seed {seed}");
        assert!(stored(&build(&p, &dir, "b2")) == stored(&dir.join("merged.odix")), "seed {seed}");
        // Again: nothing of it is new.
        let c = comparison(&p, &dir, "e.jsonl", Relation::Own);
        assert_eq!(c.imported_before, Some(2));
        assert_eq!(updated(&mut p, &c), Updated::default(), "seed {seed}: {:?}", listed(&c));
        p.db_mut().undo().unwrap();
        assert!(stored(&build(&p, &dir, "b3")) == stored(&file), "seed {seed}");
    }
}

/// What a patch says is only taken when it is known to fit.
#[test]
fn a_patch_in_doubt() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    let o = Odix::open(build(&p, &dir, "b1")).unwrap();
    let hash = |w: &str, n: usize| entry_hash(&o, o.lookup(w).unwrap()[n].entry_id).unwrap();
    let (ant, small, large, cat, dog, emu) = (hash("ant", 0), hash("bee", 0), hash("bee", 1), hash("cat", 0), hash("dog", 0), hash("emu", 0));
    let (b0, b1, c, e) = (uid(&p, "bee", 0), uid(&p, "bee", 1), uid(&p, "cat", 0), uid(&p, "emu", 0));
    p.db_mut().apply("mine", &[Edit::Reorder { headword: "bee".into(), order: vec![b1, b0] }, set(c, "my cat"), Edit::DeleteEntry { uid: e }]).unwrap();
    let patch = [
        format!(r#"{{"op": "replace", "headword": "bee", "index": 0, "html": "tiny", "base_hash": "{small}"}}"#),
        format!(r#"{{"op": "delete", "headword": "bee", "index": 1, "base_hash": "{}"}}"#, large.to_uppercase()),
        format!(r#"{{"op": "replace", "headword": "cat", "index": 0, "html": "their cat", "base_hash": "{cat}"}}"#),
        format!(r#"{{"op": "delete", "headword": "DOG", "base_hash": "{dog}"}}"#),
        format!(r#"{{"op": "replace", "headword": "emu", "index": 0, "html": "big bird", "base_hash": "{emu}"}}"#),
        // As DictTango writes the edits of an MDX file: with its markup, but without a hash.
        format!(r#"{{"op": "replace", "headword": "gnu", "index": 0, "html": {}}}"#, serde_json::json!(format!("{HEAD}big horns</div>\r\n"))),
        format!(r#"{{"op": "replace", "headword": "fox", "index": 0, "html": {}}}"#, serde_json::json!(format!("{HEAD}red</div>"))),
        r#"{"op": "note-after", "headword": "fox", "html": "<i>sly</i>"}"#.into(),
        r#"{"op": "delete", "headword": "zebra"}"#.into(),
        r#"{"op": "redirect", "key": "insect", "target": "ant"}"#.into(),
        r#"{"op": "redirect", "key": "cats", "target": "cat"}"#.into(),
        r#"{"op": "redirect", "key": "x", "target": "nowhere"}"#.into(),
        r#"{"op": "unlink", "key": "reynard"}"#.into(),
        r#"{"op": "unlink", "key": "nobody"}"#.into(),
        format!(r#"{{"op": "note-before", "headword": "ant", "html": "<b>!</b>", "base_hash": "{ant}"}}"#),
        r#"{"op": "add", "headword": "ant", "html": "uno"}"#.into(),
    ].join("\n");
    write(&dir, &[("e.jsonl", &patch)]);
    let mut c = comparison(&p, &dir, "e.jsonl", Relation::Own);
    let got: Vec<String> = c.items().iter().map(|i| format!("{} {:?} {:?} {:?}", c.headword(i), i.group, i.choice(), i.reason)).collect();
    assert_eq!(got, [
        "bee ChangedInSource Take None", "bee Gone Delete None", "cat Conflict Keep Some(BothChanged)", "dog Gone Delete None", "gnu Conflict Keep Some(NoBase)", "fox ChangedInSource Take None",
        "ant ChangedInSource Take None", "ant HeadwordExists Take None", "emu DeletedHere Keep None",
    ]);
    assert_eq!(c.text(&c.items()[4]).unwrap().unwrap(), "big horns", "without the shared markup");
    assert_eq!(c.not_found, ["delete \"zebra\"", "redirect \"x\" → \"nowhere\"", "unlink \"nobody\""]);
    let r: Vec<_> = c.redirects.iter().map(|r| (r.key.as_str(), r.target.as_str(), r.group, r.choice, r.deletes)).collect();
    assert_eq!(r, [("insect", "ant", Group::New, Choice::Take, false), ("reynard", "fox", Group::Conflict, Choice::Keep, true)]);
    assert_eq!((c.same_redirects, c.other_redirects), (1, 0), "a patch says nothing about the others");
    for (n, got) in got.iter().enumerate() {
        let allowed = [Choice::Keep, Choice::Take, Choice::Beside, Choice::Delete].map(|x| c.items()[n].allows(x));
        let want = match n { 1 | 3 => [true, false, false, true], 7 => [true, true, false, false], _ => [true, true, true, false] };
        assert_eq!(allowed, want, "{got}");
    }

    c.redirects[1].choice = Choice::Delete;
    let done = p.update(&c, true, &NoJob).unwrap();
    assert_eq!(done, Updated { number: Some(2), added: 1, changed: 3, deleted: 2, redirects_added: 1, redirects_deleted: 1, ..Default::default() });
    assert_eq!((texts(p.db(), "bee"), texts(p.db(), "cat"), texts(p.db(), "ant"), texts(p.db(), "fox")), (vec!["tiny".into()], vec!["my cat".into()], vec!["<b>!</b>one".into(), "uno".into()], vec!["red<i>sly</i>".into()]));

    // Once more: only what is still in doubt.
    let c = comparison(&p, &dir, "e.jsonl", Relation::Own);
    assert_eq!(listed(&c), ["cat Conflict Keep", "gnu Conflict Keep", "emu DeletedHere Keep"]);
    assert!(c.redirects.iter().all(|r| r.choice == Choice::Keep));
    assert_eq!(updated(&mut p, &c).number, None);

    write(&dir, &[("app.json", "{\n  \"format\": \"dicttango-entry-edits\",\n  \"edits\": []\n}\n"), ("bad.jsonl", "{\"op\": \"add\", \"headword\": \"a\", \"html\": \"b\"}\n{\"op\": \"jump\"}\n"), ("md.txt", "a\nb\n</>\nc\nd\n</>\n"), ("md.meta.json", r#"{"title": "x", "content": "markdown", "casefold": "full"}"#)]);
    let e = compare(&p, &[dir.join("app.json")], Relation::Own, &NoJob).err().unwrap();
    assert!(e.to_string().contains("ODIX patch"), "{e}");
    assert!(compare(&p, &[dir.join("bad.jsonl")], Relation::Own, &NoJob).err().unwrap().to_string().contains("line 2"));
    assert!(compare(&p, &[dir.join("e.jsonl"), dir.join("md.txt")], Relation::Own, &NoJob).is_err());
    let q = import(&[dir.join("md.txt")], &dir.join("q"), &ImportOptions::default(), &NoJob).unwrap().0;
    assert!(compare(&q, &[dir.join("e.jsonl")], Relation::Own, &NoJob).err().unwrap().to_string().contains("Markdown"));
    assert!(import(&[dir.join("e.jsonl")], &dir.join("r"), &ImportOptions::default(), &NoJob).err().unwrap().to_string().contains("source text"));
}

fn zip(path: &Path, files: &[(&str, &str)]) {
    let mut z = ZipPacker::create(path).unwrap();
    files.iter().for_each(|(n, t)| { z.add(n, t.as_bytes()).unwrap(); });
    z.finish(None).unwrap();
}

fn unzip(path: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for_each_member(path, |n, d| { out.insert(n.to_owned(), String::from_utf8(d.to_vec()).unwrap()); Ok(()) }).unwrap();
    out
}

fn with_media(p: &Project, dir: &Path, source: &str, r: Relation) -> Comparison {
    let mut c = comparison(p, dir, source, r);
    c.compare_media(p, &NoJob).unwrap();
    c
}

fn media_of(p: &Project, dir: &Path, name: &str) -> BTreeMap<String, String> {
    unzip(&build(p, dir, name).with_extension("res.zip"))
}

#[test]
fn media_of_a_newer_version() {
    let dir = Dir::new();
    let (v1, v2) = (dir.join("1"), dir.join("2"));
    for (d, css) in [(&v1, "old"), (&v2, "new")] {
        std::fs::create_dir(d).unwrap();
        shared(d, "x.txt", V1);
        write(d, &[("s.css", css), ("own.css", css)]);
    }
    zip(&v1.join("x.res.zip"), &[("a.png", "a"), ("b.png", "b"), ("gone.png", "g"), ("s.css", "not this one")]);
    zip(&v2.join("x.res.zip"), &[("a.png", "a"), ("b.png", "B"), ("c.png", "c"), ("../bad", "x"), ("s.css", "nor this")]);
    let mut p = new_project(&v1, "x.txt");
    // The author's own file, before the package.
    write(&v1, &[("p/resources/own.css", "mine")]);
    let paths = |p: &Project| p.manifest().resources.iter().map(|r| r.path.clone()).collect::<Vec<_>>();
    assert_eq!(paths(&p), ["resources", "packages/x.res.zip"]);
    assert_eq!(p.db().imports().unwrap()[0].package.as_deref(), Some("packages/x.res.zip"));

    assert!(!with_media(&p, &v1, "x.txt", NEWER).media.unwrap().replaced.iter().any(|_| true));
    let c = with_media(&p, &v2, "x.txt", NEWER);
    let m = c.media.as_ref().unwrap();
    assert_eq!((&m.added[..], &m.replaced[..], &m.kept[..]), (&["c.png".to_owned()][..], &["b.png".to_owned(), "s.css".into()][..], &["own.css".to_owned()][..]));
    // The entries are the same: only media are imported.
    let done = updated(&mut p, &c);
    assert_eq!(done, Updated { number: Some(2), media: 4, ..Default::default() });
    assert_eq!(paths(&p), ["resources", "packages/x.zip", "packages/x.res.zip"]);
    let want: BTreeMap<String, String> = [("a.png", "a"), ("b.png", "B"), ("c.png", "c"), ("gone.png", "g"), ("own.css", "mine"), ("s.css", "new")].map(|(a, b)| (a.into(), b.into())).into();
    assert_eq!(media_of(&p, &dir, "b1"), want);
    assert_eq!(unzip(&v1.join("p/packages/x.zip")).len(), 4, "only what is different");
    assert!(std::fs::read_dir(v1.join("p/.work")).unwrap().all(|f| !f.unwrap().file_name().to_string_lossy().contains("media")));

    // Again, and after undoing, which doesn't take media back: nothing more is packed.
    let c = with_media(&p, &v2, "x.txt", NEWER);
    assert_eq!(updated(&mut p, &c), Updated::default());
    p.db_mut().undo().unwrap();
    let c = with_media(&p, &v2, "x.txt", NEWER);
    // Only the author's own file is in doubt: what it hides isn't known to be the new one any more.
    assert!(c.media.as_ref().unwrap().added.is_empty() && c.media.as_ref().unwrap().replaced.is_empty());
    drop(c);
    p.db_mut().redo().unwrap();

    // The next version goes before both; without media wanted, there are none.
    write(&v2, &[("s.css", "newest")]);
    let c = comparison(&p, &v2, "x.txt", NEWER);
    assert!(c.has_media && c.media.is_none());
    assert_eq!(updated(&mut p, &c), Updated::default());
    drop(c);
    let c = with_media(&p, &v2, "x.txt", NEWER);
    assert_eq!(updated(&mut p, &c).media, 1);
    assert_eq!(paths(&p), ["resources", "packages/x 2.zip", "packages/x.zip", "packages/x.res.zip"]);
    assert_eq!(media_of(&p, &dir, "b2")["s.css"], "newest");

    // Settings that were changed outside aren't overwritten.
    write(&v2, &[("s.css", "the very newest")]);
    let c = with_media(&p, &v2, "x.txt", NEWER);
    let path = p.manifest_path().to_owned();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("\"title\": \"x\"", "\"title\": \"y\"")).unwrap();
    assert_eq!(p.update(&c, false, &NoJob).unwrap_err().code(), "changed-on-disk");
    assert_eq!((p.db().imports().unwrap().len(), std::fs::read_dir(v1.join("p/packages")).unwrap().count()), (3, 3));
}

#[test]
fn media_of_another_dictionary() {
    let dir = Dir::new();
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    shared(&a, "x.txt", V1);
    write(&a, &[("s.css", "mine")]);
    shared(&b, "o.txt", &[("yak", "<img src='y.png'>hairy"), ("zebu", "ox")]);
    write(&b, &[("s.css", "theirs"), ("y.png", "picture")]);
    let mut p = new_project(&a, "x.txt");
    let c = with_media(&p, &b, "o.txt", OTHER);
    let m = c.media.as_ref().unwrap();
    assert_eq!((&m.added[..], &m.replaced[..], &m.kept[..]), (&["y.png".to_owned()][..], &[][..], &["s.css".to_owned()][..]));
    assert_eq!(updated(&mut p, &c), Updated { number: Some(2), added: 2, media: 1, ..Default::default() });
    assert_eq!(p.manifest().resources.last().unwrap().path, "packages/o.zip");
    assert_eq!(media_of(&p, &dir, "b1"), [("s.css", "mine"), ("y.png", "picture")].map(|(a, b)| (a.to_owned(), b.to_owned())).into());

    // Its next version, as an .odix file with a resource ZIP, before its own package only.
    shared(&b, "o2.txt", &[("yak", "<img src='y.png'>very hairy"), ("zebu", "ox")]);
    to_odix(&b, "o2");
    zip(&b.join("o2.res.zip"), &[("s.css", "theirs"), ("y.png", "better picture")]);
    let c = with_media(&p, &b, "o2.odix", Relation::Newer(Some(2)));
    let m = c.media.as_ref().unwrap();
    assert_eq!((&m.added[..], &m.replaced[..], &m.kept[..]), (&[][..], &["y.png".to_owned()][..], &["s.css".to_owned()][..]));
    assert_eq!(updated(&mut p, &c), Updated { number: Some(3), changed: 1, media: 2, ..Default::default() });
    assert_eq!(p.manifest().resources.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["resources", "packages/x.res.zip", "packages/o2.zip", "packages/o.zip"]);
    assert_eq!(media_of(&p, &dir, "b2")["s.css"], "mine", "it never wins over the project's own");
    let c = with_media(&p, &b, "o2.odix", Relation::Newer(Some(3)));
    assert_eq!(updated(&mut p, &c), Updated::default());

    // After a crash that left the entries without their media, the same import brings them.
    let mut m = p.manifest().clone();
    m.resources.truncate(2);
    p.save_manifest(m, &NoJob).unwrap();
    let c = with_media(&p, &b, "o2.odix", Relation::Newer(Some(3)));
    assert_eq!(updated(&mut p, &c).media, 2);
}

#[test]
fn media_and_patches_cancelled_at_every_check() {
    let dir = Dir::new();
    shared(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    shared(&dir, "v2.txt", &[("ant", "one, better"), ("cat", "pet"), ("yak", "hairy")]);
    write(&dir, &[("a.png", "a"), ("b.png", "b"), ("e.jsonl", "{\"op\": \"add\", \"headword\": \"rat\", \"html\": \"x\"}\n{\"op\": \"add\", \"headword\": \"rat\", \"html\": \"y\"}\n")]);
    for (source, r, media) in [("v2.txt", NEWER, 2), ("e.jsonl", Relation::Own, 0)] {
        let before = (files(&dir.join("p")).keys().filter(|f| !f.starts_with("data/") && !f.starts_with("backups")).cloned().collect::<Vec<_>>(), content(&p, false));
        let mut n = 0;
        let done = loop {
            let job = CancelAt::new(n);
            let r = compare(&p, &[dir.join(source)], r, &job).and_then(|mut c| {
                c.compare_media(&p, &job)?;
                p.update(&c, false, &job)
            });
            match r {
                Ok(done) => break done,
                Err(Error::Cancelled(_)) => {}
                Err(e) => panic!("check {n}: {e}"),
            }
            let now = (files(&dir.join("p")).keys().filter(|f| !f.starts_with("data/") && !f.starts_with("backups")).cloned().collect::<Vec<_>>(), content(&p, false));
            assert_eq!(now, before, "{source}, check {n}");
            n += 1;
        };
        assert!(n > 10 && done.media == media && done.added > 0, "{n} {done:?}");
    }
}

/// Any choices come out as they were announced, and a comparison made anew takes them over.
#[test]
fn choices_and_their_outcome() {
    const ALL: [Choice; 4] = [Choice::Keep, Choice::Take, Choice::Beside, Choice::Delete];
    for seed in 400..424 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let source = random_source(&mut rng, 60);
        shared(&dir, "v1.txt", &as_refs(&source));
        let mut p = new_project(&dir, "v1.txt");
        let mut uids = Vec::new();
        p.db().for_each_entry(&mut |e| { uids.push(e.uid); Ok(()) }).unwrap();
        let mut edit = |p: &mut Project, rng: &mut StdRng| {
            uids.shuffle(rng);
            let edits: Vec<Edit> = uids.drain(..8).enumerate().map(|(n, u)| if n % 2 == 0 { set(u, "mine") } else { Edit::DeleteEntry { uid: u } }).collect();
            p.db_mut().apply("mine", &edits).unwrap();
        };
        edit(&mut p, &mut rng);
        shared(&dir, "v2.txt", &as_refs(&changed_source(&mut rng, &source)));
        let r = [NEWER, OTHER][seed as usize % 2];
        let mut c = comparison(&p, &dir, "v2.txt", r);
        for n in 0..c.items().len() {
            let choice = ALL[rng.gen_range(0..4)];
            assert_eq!(c.items()[n].allows(choice), c.choose(n, choice).is_ok());
        }
        for r in &mut c.redirects {
            let choice = ALL[rng.gen_range(0..4)];
            if r.allows(choice) {
                r.choice = choice;
            }
        }
        let said = |c: &Comparison| (sorted(c), c.outcome());
        let mut again = comparison(&p, &dir, "v2.txt", r);
        again.choose_as(&c);
        assert_eq!(said(&again), said(&c), "seed {seed}");

        // Meanwhile the author goes on. Whatever is another difference now has to be chosen anew.
        edit(&mut p, &mut rng);
        let fresh = comparison(&p, &dir, "v2.txt", r);
        let mut again = comparison(&p, &dir, "v2.txt", r);
        again.choose_as(&c);
        let of = |c: &Comparison| c.items().iter().map(|i| ((c.entry(i), c.headword(i).to_owned(), c.text(i).unwrap()), (i.group, i.choice()))).collect::<Vec<_>>();
        let old = of(&c);
        for ((key, (group, choice)), (_, fresh)) in of(&again).into_iter().zip(of(&fresh)) {
            let before: Vec<Choice> = old.iter().filter(|o| o.0 == key && o.1.0 == group).map(|o| o.1.1).collect();
            assert!(if before.is_empty() { choice == fresh.1 } else { before.contains(&choice) }, "seed {seed}: {key:?}");
        }
        updated(&mut p, &again);
    }
}

#[test]
fn what_a_source_may_be() {
    let dir = Dir::new();
    shared(&dir, "Words 2025.txt", V1);
    shared(&dir, "words-2026.txt", V1);
    shared(&dir, "other.txt", &[("yak", "hairy"), ("zebu", "ox")]);
    let mut p = new_project(&dir, "Words 2025.txt");
    let l = |p: &Project, name: &str| {
        let l = look(p, &[dir.join(name)]).unwrap();
        (l.own, l.imports.iter().map(|i| i.number).collect::<Vec<_>>(), l.newer)
    };
    assert_eq!(l(&p, "words-2026.txt"), (false, vec![1], Some(1)));
    assert_eq!(l(&p, "other.txt"), (false, vec![1], None));
    run(&mut p, &dir, "other.txt", OTHER);
    shared(&dir, "words-2026.txt", &[("ant", "new")]);
    run(&mut p, &dir, "words-2026.txt", NEWER);
    write(&dir, &[("e.jsonl", "{\"op\": \"add\", \"headword\": \"a\", \"html\": \"b\"}\n")]);
    run(&mut p, &dir, "e.jsonl", Relation::Own);
    assert_eq!(l(&p, "e.jsonl"), (true, vec![], None));
    // Only the newest of each line, and nothing can follow a patch.
    assert_eq!(l(&p, "Words 2025.txt"), (false, vec![2, 3], Some(3)));
    assert_eq!(l(&p, "other.txt"), (false, vec![2, 3], Some(2)));
    // By its title, whatever the file is called.
    std::fs::copy(dir.join("Words 2025.txt"), dir.join("x.txt")).unwrap();
    let src = TextSource::open(&[dir.join("x.txt")], [("Title".to_owned(), "Words 2025".to_owned())].into()).unwrap();
    convert_source(&src, "x", &ResourcePlan::Keep(Vec::new()), &dir, &Options::default()).unwrap();
    assert_eq!(l(&p, "x.odix"), (false, vec![2, 3], Some(3)));
    p.db_mut().undo().unwrap();
    p.db_mut().undo().unwrap();
    assert_eq!(l(&p, "x.odix"), (false, vec![1, 2], Some(1)));
    assert!(look(&p, &[dir.join("missing.mdx")]).is_err());
}

// After markup was moved into the templates

const WRAPPER: (&str, &str) = ("<div class=\"m\">", "</div>");

/// Moves every shared part that is chosen, also where entries lack it.
fn move_parts(p: &mut Project, which: impl Fn(&odix_project::shared::Part) -> bool) {
    let s = find(p, &NoJob).unwrap();
    let choices: Vec<_> = (0..s.parts.len()).filter(|&n| which(&s.parts[n])).map(|part| odix_project::shared::Choice { part, place: s.parts[part].places[0], to_all: true }).collect();
    p.move_shared("Move", &s, &choices, &NoJob).unwrap();
}

/// The markup around a text that the import leaves in the entries, because one entry lacks it.
fn marked(text: &str) -> String {
    let css = if text.len().is_multiple_of(3) { "" } else { "<link href=\"m.css\">" };
    format!("{}{css}<p>{text}</p>{}", WRAPPER.0, WRAPPER.1)
}

fn marked_source(dir: &Path, name: &str, records: &[(&str, &str)]) {
    let full: Vec<(&str, String)> = records.iter().map(|&(k, t)| (k, if t.starts_with('@') { t.into() } else { marked(t) })).chain([("odd", "bare".into())]).collect();
    plain(dir, name, &full.iter().map(|(k, t)| (*k, t.as_str())).collect::<Vec<_>>());
}

/// An entry's text after the outer part was moved, or both.
fn without_moved(text: &str, moves: usize) -> String {
    let inner = |t: &str, a: &str, b: &str| t.strip_prefix(a).and_then(|t| t.strip_suffix(b)).unwrap_or(t).to_owned();
    let mut t = text.to_owned();
    if moves > 0 {
        t = inner(&t.replace("<link href=\"res://m.css\">", ""), WRAPPER.0, WRAPPER.1);
    }
    if moves > 1 { inner(&t, "<p>", "</p>") } else { t }
}

fn move_next(p: &mut Project, moves: &mut usize) {
    *moves += 1;
    let outer = *moves == 1;
    move_parts(p, |x| if outer { x.kind == Kind::Css || x.start == WRAPPER.0 } else { x.start == "<p>" });
}

fn copy_project(dir: &Path, to: &str) {
    for (name, bytes) in files(&dir.join("p")) {
        if !name.contains("backups") && !dir.join("p").join(&name).is_dir() {
            let f = dir.join(to).join(name);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, bytes).unwrap();
        }
    }
}

fn texts_by_uid(p: &Project) -> BTreeMap<Uuid, (String, String)> {
    let mut out = BTreeMap::new();
    p.db().for_each_entry(&mut |e| {
        let text = p.db().text(e.uid)?.unwrap();
        out.insert(e.uid, (e.headword, text));
        Ok(())
    }).unwrap();
    out
}

#[test]
fn a_newer_version_after_a_move() {
    let dir = Dir::new();
    marked_source(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    let [dog, emu, fox] = ["dog", "emu", "fox"].map(|w| uid(&p, w, 0));
    p.db_mut().apply("before", &[set(dog, "my dog"), set(emu, "my emu")]).unwrap();
    move_parts(&mut p, |_| true);
    assert_eq!((texts(p.db(), "ant"), p.templates().unwrap().entry_header.as_str()), (vec!["one".into()], "<div class=\"m\"><p>"));
    p.db_mut().apply("after", &[set(fox, "my fox")]).unwrap();

    // The same source again: nothing has changed in it, and nothing is written.
    let c = comparison(&p, &dir, "v1.txt", NEWER);
    assert_eq!((listed(&c), c.warnings.len()), (["dog ChangedHere Keep", "emu ChangedHere Keep", "fox ChangedHere Keep"].map(String::from).to_vec(), 0), "{:?}", c.warnings);
    assert_eq!(updated(&mut p, &c), Updated::default());

    // Only what the source changed is new.
    let v2 = [("ant", "one, better"), ("bee", "small"), ("bee", "large"), ("cat", "pet"), ("dog", "barks loudly"), ("emu", "bird"), ("fox", "red, sly"), ("yak", "hairy"), ("cats", "@cat"), ("hound", "@dog"), ("reynard", "@fox")];
    marked_source(&dir, "v2.txt", &v2);
    let odd = std::fs::read_to_string(dir.join("v2.txt")).unwrap() + "zebu\n<p>striped</p>\n</>\n";
    write(&dir, &[("v2.txt", &odd)]);
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!(listed(&c), ["ant ChangedInSource Take", "dog Conflict Keep", "emu ChangedHere Keep", "fox Conflict Keep", "yak New Take", "zebu Conflict Keep", "gnu Gone Keep"]);
    let reasons: Vec<_> = c.items().iter().filter_map(|i| i.reason).collect();
    assert_eq!(reasons, [Reason::BothChanged, Reason::BothChanged, Reason::Markup]);
    assert_eq!(c.text(&c.items()[0]).unwrap().unwrap(), "one, better", "as it would be stored");
    assert_eq!(updated(&mut p, &c), Updated { number: Some(2), added: 1, changed: 1, ..Default::default() });
    assert_eq!((texts(p.db(), "ant"), texts(p.db(), "yak"), texts(p.db(), "fox")), (vec!["one, better".into()], vec!["hairy".into()], vec!["my fox".into()]));

    // The version after it knows entries from before the move and from after it.
    marked_source(&dir, "v3.txt", &[("ant", "one, best"), ("bee", "small"), ("bee", "larger"), ("cat", "pet"), ("dog", "barks loudly"), ("emu", "bird"), ("fox", "red, sly"), ("yak", "very hairy"), ("gnu", "horns")]);
    let c = comparison(&p, &dir, "v3.txt", NEWER);
    assert_eq!((c.follows, listed(&c)), (Some(2), ["ant ChangedInSource Take", "bee ChangedInSource Take", "dog ChangedHere Keep", "emu ChangedHere Keep", "fox ChangedHere Keep", "yak ChangedInSource Take"].map(String::from).to_vec()), "the author left zebu out");
}

/// With and without moves, the same edits and versions lead to the same verdicts and texts.
#[test]
fn moves_make_no_difference_to_newer_versions() {
    let mut seen = BTreeMap::new();
    for seed in 600..616 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let mut source = random_source(&mut rng, 60);
        marked_source(&dir, "v0.txt", &as_refs(&source));
        drop(new_project(&dir, "v0.txt"));
        copy_project(&dir, "q");
        let mut p = Project::open(&dir.join("p/v0.odixproj"), Mode::Write).unwrap();
        let mut q = Project::open(&dir.join("q/v0.odixproj"), Mode::Write).unwrap();
        // The entries both have, which get other uids when an update adds them.
        let order = |p: &Project| {
            let mut v = Vec::new();
            p.db().for_each_entry(&mut |e| {
                v.push((e.uid, e.headword));
                Ok(())
            }).unwrap();
            v
        };
        let mut moves = 0;
        for version in 1..6 {
            for _ in 0..2 {
                if moves < 2 && rng.gen_bool(0.35) {
                    move_next(&mut p, &mut moves);
                }
                let (mine, theirs) = (order(&p), order(&q));
                assert!(mine.iter().map(|e| &e.1).eq(theirs.iter().map(|e| &e.1)), "seed {seed}");
                let (mut a, mut b) = (Vec::new(), Vec::new());
                for (x, y) in mine.iter().zip(&theirs).filter(|(x, _)| x.1 != "odd") {
                    let n = rng.gen_range(0..1000);
                    let kind = rng.gen_range(0..30);
                    let edit = |uid: Uuid| match kind {
                        0 => Some(set(uid, &format!("mine {n}"))),
                        1 => Some(Edit::Rename { uid, headword: format!("w{}", n % 60) }),
                        2 => Some(Edit::DeleteEntry { uid }),
                        3 => Some(add(Uuid::now_v7(), &x.1, &format!("mine too {n}"))),
                        _ => None,
                    };
                    a.extend(edit(x.0));
                    b.extend(edit(y.0));
                }
                p.db_mut().apply("mine", &a).unwrap();
                q.db_mut().apply("mine", &b).unwrap();
            }
            source = changed_source(&mut rng, &source);
            let name = format!("v{version}.txt");
            marked_source(&dir, &name, &as_refs(&source));
            let (mut c, mut d) = (comparison(&p, &dir, &name, NEWER), comparison(&q, &dir, &name, NEWER));
            let all = |c: &Comparison| c.items().iter().map(|i| (c.headword(i).to_owned(), i.group, i.reason, i.choice())).collect::<Vec<_>>();
            assert_eq!(all(&c), all(&d), "seed {seed}, version {version}, {moves} moves");
            c.items().iter().for_each(|i| *seen.entry((moves, i.group)).or_insert(0) += 1);
            for n in 0..c.items().len() {
                let any = *[Choice::Keep, Choice::Take, Choice::Beside, Choice::Delete].choose(&mut rng).unwrap();
                if rng.gen_bool(0.2) && c.items()[n].allows(any) {
                    c.choose(n, any).unwrap();
                    d.choose(n, any).unwrap();
                }
            }
            let (a, b) = (updated(&mut p, &c), updated(&mut q, &d));
            assert_eq!(a, b, "seed {seed}, version {version}, {moves} moves");
            let both = |p: &Project, moves| texts_by_uid(p).into_values().map(|(w, t)| (w, without_moved(&t, moves))).collect::<BTreeSet<_>>();
            assert_eq!(both(&p, 0), both(&q, moves), "seed {seed}, version {version}");
            let again = comparison(&p, &dir, &name, NEWER);
            assert_eq!(updated(&mut p, &again), Updated::default(), "seed {seed}, version {version}");
        }
        // All the way back, to texts and templates, and forth again.
        let state = |p: &Project| (texts_by_uid(p), p.templates().unwrap());
        let end = state(&p);
        while p.undo(false, &NoJob).unwrap() {}
        while q.undo(false, &NoJob).unwrap() {}
        assert_eq!(state(&p), state(&q), "seed {seed}");
        while p.redo(false, &NoJob).unwrap() {}
        assert_eq!(state(&p), end, "seed {seed}");
        let again = comparison(&p, &dir, "v5.txt", NEWER);
        assert_eq!(updated(&mut p, &again), Updated::default(), "seed {seed}");
    }
    for g in Group::ALL {
        assert!((0..3).all(|m| seen.contains_key(&(m, g))), "{g:?} is missing: {seen:?}");
    }
}

/// The same for a patch that was made on a build from before the moves.
#[test]
fn moves_make_no_difference_to_older_patches() {
    let mut settled = 0;
    for seed in 700..716 {
        let (dir, mut rng) = (Dir::new(), StdRng::seed_from_u64(seed));
        let source: Vec<(String, String)> = random_source(&mut rng, 60).into_iter().filter(|(_, t)| !t.starts_with('@')).collect();
        marked_source(&dir, "v0.txt", &as_refs(&source));
        let mut p = new_project(&dir, "v0.txt");
        let mut moves = 0;
        if seed % 2 == 0 {
            // The build may also have been made between two moves.
            move_next(&mut p, &mut moves);
        }
        let built = moves;
        let o = Odix::open(build(&p, &dir, "b1")).unwrap();
        drop(p);
        copy_project(&dir, "q");
        let mut p = Project::open(&dir.join("p/v0.odixproj"), Mode::Write).unwrap();
        let mut q = Project::open(&dir.join("q/v0.odixproj"), Mode::Write).unwrap();
        while moves < 2 {
            move_next(&mut p, &mut moves);
        }
        let mine: Vec<Edit> = texts_by_uid(&p).into_iter().filter(|e| e.1 .0 != "odd").filter_map(|(u, _)| match rng.gen_range(0..12) { 0 => Some(set(u, "mine")), 1 => Some(Edit::DeleteEntry { uid: u }), _ => None }).collect();
        p.db_mut().apply("mine", &mine).unwrap();
        q.db_mut().apply("mine", &mine).unwrap();

        let (mut lines, mut place) = (Vec::new(), BTreeMap::new());
        for id in 0..o.entry_count() {
            let w = o.headword(id).unwrap();
            let n = *place.entry(w.clone()).and_modify(|n| *n += 1).or_insert(0usize);
            let new = without_moved(&marked(&format!("new {id}")).replace("m.css", "res://m.css"), built);
            let mut op = match rng.gen_range(0..8) {
                0 | 1 => serde_json::json!({ "op": "replace", "html": new }),
                2 => serde_json::json!({ "op": "delete" }),
                3 => serde_json::json!({ "op": "note-after", "html": "<i>note</i>" }),
                _ => continue,
            };
            (op["headword"], op["index"], op["base_hash"]) = (w.clone().into(), n.into(), entry_hash(&o, id).unwrap().into());
            lines.push((w, std::cmp::Reverse(n), op.to_string()));
        }
        lines.sort();
        let mut patch: String = lines.into_iter().map(|l| l.2 + "\n").collect();
        patch += &serde_json::json!({ "op": "add", "headword": "w1", "html": without_moved(&marked("added"), built) }).to_string();
        write(&dir, &[("e.jsonl", &patch)]);
        drop(o);

        let (c, d) = (comparison(&p, &dir, "e.jsonl", Relation::Own), comparison(&q, &dir, "e.jsonl", Relation::Own));
        let all = |c: &Comparison| c.items().iter().map(|i| (c.headword(i).to_owned(), i.group, i.reason, i.choice())).collect::<Vec<_>>();
        assert_eq!((all(&c), &c.not_found), (all(&d), &d.not_found), "seed {seed}");
        assert_eq!(updated(&mut p, &c), updated(&mut q, &d), "seed {seed}");
        let both = |p: &Project, moves| texts_by_uid(p).into_values().filter(|t| !t.1.contains("note")).map(|(w, t)| (w, without_moved(&t, moves))).collect::<BTreeSet<_>>();
        assert_eq!(both(&p, 0), both(&q, moves), "seed {seed}");
        // Once more, which finds the same as it would without moves: mostly nothing.
        let (c, d) = (comparison(&p, &dir, "e.jsonl", Relation::Own), comparison(&q, &dir, "e.jsonl", Relation::Own));
        assert_eq!(all(&c), all(&d), "seed {seed}");
        settled += usize::from(updated(&mut p, &c) == Updated::default());
    }
    assert!(settled > 12, "{settled}");
}

#[test]
fn an_older_build_and_other_doubts_after_a_move() {
    let dir = Dir::new();
    marked_source(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    let file = build(&p, &dir, "b1");
    let o = Odix::open(&file).unwrap();
    let ant = entry_hash(&o, o.lookup("ant").unwrap()[0].entry_id).unwrap();
    drop(o);
    move_parts(&mut p, |_| true);
    // Nothing in the older build is a change.
    let own = |p: &Project| compare(p, std::slice::from_ref(&file), Relation::Own, &NoJob).unwrap();
    assert_eq!(listed(&own(&p)), Vec::<String>::new());
    let mut edit = String::new();
    for (word, text) in [("cat", marked("pet, really")), ("yak", marked("hairy"))] {
        edit += &(serde_json::json!({ "op": if word == "yak" { "add" } else { "replace" }, "headword": word, "html": text }).to_string() + "\n");
    }
    write(&dir, &[("e.jsonl", &edit)]);
    merge(&file, &[dir.join("e.jsonl")], &MergeOptions::default(), &mut |_| {}).unwrap();
    let c = own(&p);
    assert_eq!(listed(&c), ["cat Conflict Keep", "yak New Take"]);
    assert_eq!(c.items().iter().filter(|i| i.group != Group::Same).map(|i| c.text(i).unwrap().unwrap()).collect::<Vec<_>>(), ["pet, really", "hairy"]);
    drop(c);
    // A newer build has nothing to take off.
    let newer = build(&p, &dir, "b2");
    assert_eq!(listed(&compare(&p, &[newer], Relation::Own, &NoJob).unwrap()), Vec::<String>::new());

    // Who took the wrapper away in an edit doesn't get it back unasked.
    write(&dir, &[("bare.jsonl", &format!(r#"{{"op": "replace", "headword": "ant", "index": 0, "html": "<b>bare</b>", "base_hash": "{ant}"}}"#))]);
    let c = comparison(&p, &dir, "bare.jsonl", Relation::Own);
    assert_eq!((listed(&c), c.items()[0].reason), (vec!["ant Conflict Keep".to_owned()], Some(Reason::Markup)));
    drop(c);

    // A comparison from before a move, or before it was undone, is of no use any more.
    marked_source(&dir, "v2.txt", &[("ant", "one"), ("new", "word")]);
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert!(p.undo(false, &NoJob).unwrap());
    assert!(matches!(p.update(&c, false, &NoJob), Err(Error::Outdated(_))));
    assert!(p.redo(false, &NoJob).unwrap());
    assert_eq!(p.update(&c, false, &NoJob).unwrap().added, 1);
    assert!(p.undo(false, &NoJob).unwrap() && p.undo(false, &NoJob).unwrap());

    // Hashes that were made while the content was something else can't be followed.
    let html = p.manifest().clone();
    let mut text = html.clone();
    text.dictionary.content = odix_core::ContentType::Text;
    p.save_manifest(text, &NoJob).unwrap();
    assert!(p.redo(false, &NoJob).unwrap());
    p.save_manifest(html, &NoJob).unwrap();
    marked_source(&dir, "v2.txt", &[("ant", "one, better"), ("bee", "small"), ("bee", "large")]);
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!((listed(&c)[0].as_str(), c.items()[0].reason), ("ant Conflict Keep", Some(Reason::BaseUnknown)));
}

/// Another dictionary that came after a move keeps its markup, also in its newer versions.
#[test]
fn another_dictionary_after_a_move() {
    let dir = Dir::new();
    marked_source(&dir, "v1.txt", V1);
    let mut p = new_project(&dir, "v1.txt");
    move_parts(&mut p, |_| true);
    marked_source(&dir, "o1.txt", &[("hen", "lays"), ("owl", "night")]);
    assert_eq!(run(&mut p, &dir, "o1.txt", OTHER).added, 2, "odd is there already");
    let kept = |t: &str| marked(t).replace("m.css", "res://m.css");
    assert_eq!(texts(p.db(), "hen"), [kept("lays")]);
    marked_source(&dir, "o2.txt", &[("hen", "lays eggs"), ("owl", "night")]);
    let c = comparison(&p, &dir, "o2.txt", Relation::Newer(Some(2)));
    assert_eq!(listed(&c), ["hen ChangedInSource Take"]);
    updated(&mut p, &c);
    drop(c);
    assert_eq!(texts(p.db(), "hen"), [kept("lays eggs")]);
    // The first dictionary still is what it was.
    assert_eq!(listed(&comparison(&p, &dir, "v1.txt", Relation::Newer(Some(1)))), Vec::<String>::new());
}

/// In a compact dictionary the hash in a patch is of another text, so an older one is in doubt.
#[test]
fn a_compact_dictionary_after_a_move() {
    let dir = Dir::new();
    let styles = r#"{"title": "x", "content": "html-compact", "casefold": "full", "compact_styles": {"1": ["<b>", "</b>"]}}"#;
    let source = |name: &str, bee: &str| {
        plain(&dir, &format!("{name}.txt"), &[("ant", "<hr>`1`one"), ("bee", bee), ("cat", "<hr>`1`three"), ("odd", "`1`bare")]);
        write(&dir, &[(&format!("{name}.meta.json"), styles)]);
    };
    source("v1", "<hr>`1`two");
    let mut p = new_project(&dir, "v1.txt");
    let o = Odix::open(build(&p, &dir, "b1")).unwrap();
    let ant = entry_hash(&o, o.lookup("ant").unwrap()[0].entry_id).unwrap();
    drop(o);
    move_parts(&mut p, |_| true);
    assert_eq!(texts(p.db(), "ant"), ["`1`one"]);
    source("v2", "<hr>`1`two, better");
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!(listed(&c), ["bee ChangedInSource Take"]);
    updated(&mut p, &c);
    assert_eq!(texts(p.db(), "bee"), ["`1`two, better"]);
    write(&dir, &[("e.jsonl", &format!(r#"{{"op": "replace", "headword": "ant", "index": 0, "html": "<hr><b>uno</b>", "base_hash": "{ant}"}}"#))]);
    let c = comparison(&p, &dir, "e.jsonl", Relation::Own);
    assert_eq!((listed(&c), c.items()[0].reason, c.text(&c.items()[0]).unwrap().as_deref()), (vec!["ant Conflict Keep".to_owned()], Some(Reason::BothChanged), Some("<b>uno</b>")));
}

/// Every redirect as `key → target#anchor`.
fn leads(p: &Project) -> Vec<String> {
    let mut v = Vec::new();
    p.db().for_each_redirect(&mut |r| {
        let Target::Headword(t) = r.target else { panic!("{}", r.key) };
        v.push(format!("{} → {t}{}", r.key, r.anchor.map_or(String::new(), |a| format!("#{a}"))));
        Ok(())
    }).unwrap();
    v.sort();
    v
}

fn redirect_items(c: &Comparison) -> Vec<String> {
    c.redirects.iter().map(|r| format!("{} → {} {:?} {:?}", r.key, r.leads_to(), r.group, r.choice)).collect()
}

const PLACES: &[(&str, &str)] = &[("test", "<p id=\"a\">1</p><p id=\"b\">2</p>"), ("dog", "barks"), ("one", "@test#a"), ("two", "@test#b"), ("hound", "@dog")];

#[test]
fn anchors_of_a_newer_version() {
    let dir = Dir::new();
    plain(&dir, "v1.txt", PLACES);
    let mut p = new_project(&dir, "v1.txt");
    let c = comparison(&p, &dir, "v1.txt", NEWER);
    assert_eq!((c.redirects.len(), c.same_redirects), (0, 3));
    assert_eq!(updated(&mut p, &c).number, None);
    // Another place is a conflict, as another target is; taking it changes the place only.
    plain(&dir, "v2.txt", &[PLACES[0], PLACES[1], ("one", "@test#b"), PLACES[3], ("hound", "@dog"), ("new", "@test#a")]);
    let mut c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!(redirect_items(&c), ["one → test#b Conflict Keep", "new → test#a New Take"]);
    assert_eq!((c.redirect(&c.redirects[0]), c.redirect_anchor(&c.redirects[0])), (Some(&Target::Headword("test".into())), Some("a")));
    c.redirects[0].choice = Choice::Take;
    updated(&mut p, &c);
    assert_eq!(leads(&p), ["hound → dog", "new → test#a", "one → test#b", "two → test#b"]);
    assert_eq!(run(&mut p, &dir, "v2.txt", NEWER).number, None);
    p.db_mut().undo().unwrap();
    assert_eq!(leads(&p), ["hound → dog", "one → test#a", "two → test#b"]);
}

/// A project made when `word#anchor` was taken for a word gets the places from the same source.
#[test]
fn redirects_imported_before_anchors() {
    let dir = Dir::new();
    plain(&dir, "v1.txt", PLACES);
    drop(new_project(&dir, "v1.txt"));
    dir.sqlite().execute_batch("UPDATE redirect SET target = target || '#' || anchor, anchor = NULL WHERE anchor IS NOT NULL").unwrap();
    let mut p = Project::open(&dir.join("p/v1.odixproj"), Mode::Write).unwrap();
    assert_eq!(leads(&p), ["hound → dog", "one → test#a", "two → test#b"]);
    let c = comparison(&p, &dir, "v1.txt", NEWER);
    assert_eq!(redirect_items(&c), ["one → test#a ChangedInSource Take", "two → test#b ChangedInSource Take"]);
    assert!(updated(&mut p, &c).number.is_some());
    let mut anchors = Vec::new();
    p.db().for_each_redirect(&mut |r| { anchors.push((r.key, r.anchor)); Ok(()) }).unwrap();
    assert_eq!(anchors.iter().map(|(k, a)| (k.as_str(), a.as_deref())).collect::<Vec<_>>(), [("one", Some("a")), ("two", Some("b")), ("hound", None)]);
    assert_eq!(run(&mut p, &dir, "v1.txt", NEWER).number, None);
}

#[test]
fn anchors_of_files_and_patches() {
    let dir = Dir::new();
    plain(&dir, "v1.txt", PLACES);
    let mut p = new_project(&dir, "v1.txt");
    let file = build(&p, &dir, "b1");
    assert_eq!(Odix::open(&file).unwrap().anchor_count(), 2);
    let own = |p: &Project| redirect_items(&compare(p, std::slice::from_ref(&file), Relation::Own, &NoJob).unwrap());
    assert_eq!(own(&p), [""; 0]);
    write(&dir, &[("e.jsonl", concat!(
        r#"{"op": "redirect", "key": "one", "target": "test"}"#, "\n",
        r#"{"op": "redirect", "key": "two", "target": "test", "anchor": "a"}"#, "\n",
        r#"{"op": "redirect", "key": "three", "target": "test", "anchor": "b"}"#, "\n"))]);
    let c = comparison(&p, &dir, "e.jsonl", Relation::Own);
    assert_eq!(redirect_items(&c), ["two → test#a ChangedInSource Take", "three → test#b New Take"]);
    updated(&mut p, &c);
    assert_eq!(leads(&p), ["hound → dog", "one → test#a", "three → test#b", "two → test#a"]);
    assert_eq!(run(&mut p, &dir, "e.jsonl", Relation::Own).number, None);

    // A file from before anchors, or merged by a program that doesn't know them, takes none away.
    let o = Options { link_anchors: false, ..Default::default() };
    let old = convert_source(&TextSource::open(&[dir.join("v1.txt")], Default::default()).unwrap(), "old", &ResourcePlan::Keep(vec![]), &dir.join("o"), &o).unwrap().odix_path;
    let c = compare(&p, &[old], OTHER, &NoJob).unwrap();
    assert_eq!(redirect_items(&c), [""; 0]);
}

#[test]
fn renaming_a_headword_keeps_the_anchors() {
    let dir = Dir::new();
    plain(&dir, "v1.txt", PLACES);
    let mut p = new_project(&dir, "v1.txt");
    let test = uid(&p, "test", 0);
    p.rename("rename", &[(test, "exam".into())], odix_project::bulk::Links::Follow, &NoJob).unwrap();
    assert_eq!(leads(&p), ["hound → dog", "one → exam#a", "two → exam#b"]);
}

/// Without its word, `word#anchor` can't be taken apart in the newer version. It is still the same.
#[test]
fn an_anchor_whose_word_is_gone_from_the_source() {
    let dir = Dir::new();
    plain(&dir, "v1.txt", PLACES);
    let mut p = new_project(&dir, "v1.txt");
    plain(&dir, "v2.txt", &PLACES[1..]);
    let c = comparison(&p, &dir, "v2.txt", NEWER);
    assert_eq!((redirect_items(&c), c.same_redirects), (vec![], 3));
    let before = leads(&p);
    updated(&mut p, &c);
    assert_eq!(leads(&p), before);
    // And when the project has no such word either.
    let test = uid(&p, "test", 0);
    p.db_mut().apply("mine", &[Edit::DeleteEntry { uid: test }]).unwrap();
    assert_eq!(redirect_items(&comparison(&p, &dir, "v2.txt", NEWER)), [""; 0]);
    // A word that is spelled like that is another one.
    plain(&dir, "v3.txt", &[PLACES[1], ("test#a", "a word"), ("one", "@test#a")]);
    assert_eq!(redirect_items(&comparison(&p, &dir, "v3.txt", NEWER)), ["one → test#a Conflict Keep"]);
}
