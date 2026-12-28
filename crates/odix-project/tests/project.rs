//! A project's folder and database: opening, locking, edits, order, undo and the rules' versions.

use std::sync::atomic::{AtomicU64, Ordering};

use odix_core::{CaseFold, ContentType};
use odix_project::text::{BodyRules, BODY_RULES};
use odix_project::{Database, Document, Edit, EntryStatus, Error, Manifest, Mode, Project, Target, Uuid};
use odix_tools::job::{Job, NoJob};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

mod common;
use common::{add, dump, ids, redirect, Dir};

const ROWS: &[&str] = &["entry", "entry_body", "redirect"];

fn words(db: &Database) -> Vec<String> {
    let mut v = Vec::new();
    db.for_each_entry(&mut |e| {
        v.push(format!("{} {}", e.headword, db.text(e.uid)?.unwrap()));
        Ok(())
    })
    .unwrap();
    v
}

#[test]
fn creating_makes_a_whole_project_or_nothing() {
    let dir = Dir::new();
    let p = dir.project();
    assert_eq!((p.db().counts().unwrap(), p.db().revision().unwrap(), p.db().modified().unwrap()), ((0, 0), 0, String::new()));
    assert!(matches!(Project::create(&dir.join("p"), Manifest::new("x", "X")), Err(Error::Exists(_))));
    // The name is too long for a file, which shows only when the database is already there.
    let long = Manifest::new(&"x".repeat(300), "X");
    assert!(matches!(Project::create(&dir.join("q"), long), Err(Error::Io(..))));
    assert!(!dir.join("q").exists());
    drop(p);
    let c = dir.sqlite();
    let sql = include_str!("../../../docs/project-format.md").replace("\r\n", "\n");
    assert!(sql.contains(include_str!("../src/schema.sql").replace("\r\n", "\n").trim_end()), "docs/project-format.md shows another schema");
    let pragma = |n: &str| c.pragma_query_value(None, n, |r| r.get::<_, rusqlite::types::Value>(0)).unwrap();
    assert_eq!((pragma("application_id"), pragma("user_version"), pragma("journal_mode")), (0x4F445850i64.into(), 1i64.into(), "wal".to_owned().into()));
}

#[test]
fn a_step_names_its_entries() {
    let dir = Dir::new();
    let mut p = dir.project();
    let [a, b, r] = ids();
    assert!(p.db().step_entries(false).unwrap().is_empty());
    p.db_mut().apply("add", &[add(a, "a", "1"), add(b, "b", "2"), redirect(r, "c", Target::Entry(a))]).unwrap();
    p.db_mut().apply("change", &[Edit::SetText { uid: b, text: "3".into() }]).unwrap();
    assert_eq!((p.db().step_entries(false).unwrap(), p.db().step_entries(true).unwrap()), (vec![b], vec![]));
    p.db_mut().undo().unwrap();
    assert_eq!((p.db().step_entries(false).unwrap(), p.db().step_entries(true).unwrap()), (vec![a, b], vec![b]));
}

#[test]
fn one_writer_and_any_number_of_readers() {
    let dir = Dir::new();
    let mut p = dir.project();
    let [a] = ids();
    assert!(matches!(dir.open(Mode::Write), Err(Error::Locked(_))));
    let mut reader = dir.open(Mode::Read).unwrap();
    p.db_mut().apply("add", &[add(a, "word", "text")]).unwrap();
    assert_eq!(words(reader.db()), ["word text"], "readers see what is saved");
    assert!(matches!(reader.db_mut().apply("x", &[Edit::DeleteEntry { uid: a }]), Err(Error::ReadOnly)));
    assert!(matches!(reader.db_mut().undo(), Err(Error::ReadOnly)));
    let m = reader.manifest().clone();
    assert!(matches!(reader.save_manifest(m, &NoJob), Err(Error::ReadOnly)));
    drop(p);
    let p = dir.open(Mode::Write).unwrap();
    assert_eq!(words(p.db()), ["word text"]);
}

#[test]
fn databases_that_do_not_belong_are_refused_unchanged() {
    let dir = Dir::new();
    drop(dir.project());
    let db = dir.join("p/data/project.db");
    let good = std::fs::read(&db).unwrap();
    let refused = |sql: &str| {
        dir.sqlite().execute_batch(sql).unwrap();
        let before = dump(&dir.sqlite(), &["info"]);
        let e = [Mode::Read, Mode::Write].map(|m| dir.open(m).err().unwrap());
        assert_eq!(e[0].code(), e[1].code());
        assert_eq!(dump(&dir.sqlite(), &["info"]), before);
        for f in ["project.db-wal", "project.db-shm"] {
            let _ = std::fs::remove_file(dir.join("p/data").join(f));
        }
        std::fs::write(&db, &good).unwrap();
        e[0].code()
    };
    assert_eq!(refused("UPDATE info SET value = '0197a1c2-0000-7000-8000-00000000ffff' WHERE key = 'project_id'"), "other-project");
    assert_eq!(refused("PRAGMA user_version = 2"), "newer-version");
    assert_eq!(refused("PRAGMA application_id = 7"), "not-a-project");
    dir.open(Mode::Write).unwrap();
    std::fs::write(&db, [b'x'; 5000]).unwrap();
    assert_eq!(dir.open(Mode::Read).err().unwrap().code(), "not-a-project");
    std::fs::remove_file(&db).unwrap();
    assert_eq!(dir.open(Mode::Write).err().unwrap().code(), "not-a-project");
    assert!(!db.exists(), "opening never makes a database");
}

#[test]
fn text_and_status_come_back_as_they_were_given() {
    let dir = Dir::new();
    let mut p = dir.project();
    let db = p.db_mut();
    let long = "<p>long \r\n é</p>\0 ".repeat(500);
    let texts = ["", " a \r\n", "<img src=\"a.png\">", &long];
    let u: [Uuid; 4] = ids();
    db.apply("add", &std::array::from_fn::<_, 4, _>(|i| add(u[i], &format!("w{i}"), texts[i]))).unwrap();
    for i in 0..4 {
        assert_eq!(db.text(u[i]).unwrap().as_deref(), Some(texts[i]));
    }
    let modified = "2000-01-01T00:00:00Z";
    drop(p);
    let c = dir.sqlite();
    assert!(c.query_row("SELECT length(data) FROM entry_body WHERE codec = 1", [], |r| r.get::<_, i64>(0)).unwrap() < 1000);
    c.execute("UPDATE info SET value = ?1 WHERE key = 'modified'", [modified]).unwrap();
    drop(c);
    let mut p = dir.open(Mode::Write).unwrap();
    let db = p.db_mut();
    let rev = db.revision().unwrap();
    // A status doesn't reach the built file; its undo doesn't either.
    assert!(db.apply("status", &[Edit::SetStatus { uid: u[0], status: EntryStatus::Done }]).unwrap());
    assert_eq!(db.entry(u[0]).unwrap().unwrap().status, EntryStatus::Done);
    assert!(db.undo().unwrap());
    assert_eq!((db.modified().unwrap().as_str(), db.revision().unwrap()), (modified, rev + 2));
    // What changes nothing leaves no trace, and keeps what can be redone.
    let e = db.entry(u[1]).unwrap().unwrap();
    let nothing = [Edit::SetText { uid: u[1], text: texts[1].into() }, Edit::Rename { uid: u[1], headword: "w1".into() }, Edit::SetStatus { uid: u[1], status: EntryStatus::None }, Edit::Reorder { headword: "w1".into(), order: vec![u[1]] }];
    assert!(!db.apply("nothing", &nothing).unwrap());
    assert_eq!((db.entry(u[1]).unwrap().unwrap(), db.revision().unwrap(), db.redo_label().unwrap().as_deref()), (e, rev + 2, Some("status")));
    // The same built text, but not what the author typed.
    assert!(db.apply("text", &[Edit::SetText { uid: u[2], text: "<img src=\"res://a.png\">".into() }]).unwrap());
    assert_ne!(db.modified().unwrap(), modified);
    assert_eq!(db.redo_label().unwrap(), None);
}

#[test]
fn order_among_entries_of_one_headword() {
    let dir = Dir::new();
    let mut p = dir.project();
    let db = p.db_mut();
    let [a, b, c, d, x] = ids();
    db.apply("add", &[add(a, "bank", "a"), add(b, "bank", "b"), add(c, "bank", "c"), add(x, "Bank", "x")]).unwrap();
    let order = |db: &Database| db.entries_of("bank").unwrap().iter().map(|e| e.uid).collect::<Vec<_>>();
    db.apply("order", &[Edit::Reorder { headword: "bank".into(), order: vec![c, a, b] }]).unwrap();
    assert_eq!(order(db), [c, a, b]);
    // A deleted entry's place isn't used up, a renamed one goes last.
    db.apply("delete", &[Edit::DeleteEntry { uid: b }]).unwrap();
    db.apply("add", &[add(d, "bank", "d")]).unwrap();
    db.apply("rename", &[Edit::Rename { uid: c, headword: "shore".into() }, Edit::Rename { uid: c, headword: "bank".into() }]).unwrap();
    assert_eq!(order(db), [a, d, c]);
    assert_eq!(words(db), ["Bank x", "bank a", "bank d", "bank c"]);
    for bad in [vec![a, d], vec![a, d, d], vec![a, d, c, b], vec![a, d, x]] {
        assert!(matches!(db.apply("bad", &[Edit::Reorder { headword: "bank".into(), order: bad }]), Err(Error::Invalid(_))));
    }
    drop(p);
    let c = dir.sqlite();
    let twice = c.execute("UPDATE entry SET seq = (SELECT max(seq) FROM entry WHERE headword = 'bank' AND deleted_at IS NULL) WHERE headword = 'bank' AND deleted_at IS NULL", []);
    assert_eq!(twice.unwrap_err().sqlite_error_code(), Some(rusqlite::ErrorCode::ConstraintViolation));
}

#[test]
fn redirects_and_refused_edits() {
    let dir = Dir::new();
    let mut p = dir.project();
    let db = p.db_mut();
    let [a, b, r, s, none] = ids();
    db.apply("add", &[add(a, "go", "1"), add(b, "go", "2"), redirect(r, "went", Target::Entry(b)), redirect(s, "gone", Target::Headword("nowhere yet".into()))]).unwrap();
    assert_eq!(db.redirect(r).unwrap().unwrap().target, Target::Entry(b));
    // The redirect stays when its entry goes; it can still be corrected.
    db.apply("delete", &[Edit::DeleteEntry { uid: b }]).unwrap();
    db.apply("key", &[Edit::SetRedirect { uid: r, key: "Went".into(), target: Target::Entry(b) }]).unwrap();
    assert_eq!(db.counts().unwrap(), (1, 2));

    let before = (db.revision().unwrap(), db.undo_label().unwrap());
    let set = |uid, target| Edit::SetRedirect { uid, key: "k".into(), target };
    let bad = [
        (add(a, "again", ""), "invalid"),
        (add(b, "a deleted one's id", ""), "invalid"),
        (add(none, " ", ""), "invalid"),
        (add(none, "a\nb", ""), "invalid"),
        (Edit::SetText { uid: b, text: String::new() }, "not-found"),
        (Edit::DeleteEntry { uid: none }, "not-found"),
        (Edit::DeleteRedirect { uid: a }, "not-found"),
        (redirect(none, "x", Target::Entry(b)), "not-found"),
        (set(s, Target::Entry(none)), "not-found"),
        (set(s, Target::Headword(String::new())), "invalid"),
    ];
    for (e, code) in bad {
        // The first edit is good, but nothing of it stays.
        let r = db.apply("bad", &[Edit::SetText { uid: a, text: "changed".into() }, e.clone()]);
        assert_eq!(r.unwrap_err().code(), code, "{e:?}");
    }
    assert_eq!((db.revision().unwrap(), db.undo_label().unwrap()), before);
    assert_eq!(db.text(a).unwrap().unwrap(), "1");
}

#[test]
fn undo_and_redo_restore_the_exact_rows_1() {
    random_steps(1);
}

#[test]
fn undo_and_redo_restore_the_exact_rows_2() {
    random_steps(2);
}

#[test]
fn undo_and_redo_restore_the_exact_rows_3() {
    random_steps(3);
}

/// Random steps of one to four edits, all undone and redone, with a few new steps in between.
fn random_steps(seed: u64) {
    let dir = Dir::new();
    let mut p = dir.project();
    let side = dir.sqlite();
    let mut rng = StdRng::seed_from_u64(seed);
    let heads = ["a", "A", "b", "b c"];
    let db = p.db_mut();
    let mut states = vec![dump(&side, ROWS)];
    let mut pos = 0usize;
    for step in 0..500 {
        match rng.gen_range(0..10) {
            0..=1 => {
                assert_eq!(db.undo().unwrap(), pos > 0);
                pos = pos.saturating_sub(1);
            }
            2 => {
                assert_eq!(db.redo().unwrap(), pos + 1 < states.len());
                pos = (pos + 1).min(states.len() - 1);
            }
            _ => {
                let (mut entries, mut redirects) = (Vec::new(), Vec::new());
                db.for_each_entry(&mut |e| {
                    entries.push(e);
                    Ok(())
                })
                .unwrap();
                db.for_each_redirect(&mut |r| {
                    redirects.push(r.uid);
                    Ok(())
                })
                .unwrap();
                let mut edits = Vec::new();
                for _ in 0..rng.gen_range(1..5) {
                    let head = heads[rng.gen_range(0..heads.len())].to_owned();
                    let text = format!("<a href=\"{}\"> ", rng.gen_range(0..4)).repeat([1, 40][rng.gen_range(0..2)]);
                    let some = (!entries.is_empty()).then(|| rng.gen_range(0..entries.len().max(1)));
                    match (rng.gen_range(0..9), some) {
                        (0, Some(i)) => {
                            // Not used again in this step.
                            edits.push(Edit::DeleteEntry { uid: entries.swap_remove(i).uid });
                        }
                        (1, Some(i)) => edits.push(Edit::Rename { uid: entries[i].uid, headword: head }),
                        (2, Some(i)) => edits.push(Edit::SetText { uid: entries[i].uid, text }),
                        (3, Some(i)) => edits.push(Edit::SetStatus { uid: entries[i].uid, status: EntryStatus::Draft }),
                        (4, _) if edits.is_empty() => {
                            let mut order: Vec<Uuid> = db.entries_of(&head).unwrap().iter().map(|e| e.uid).collect();
                            for i in (1..order.len()).rev() {
                                order.swap(i, rng.gen_range(0..=i));
                            }
                            edits.push(Edit::Reorder { headword: head, order });
                        }
                        (5, Some(i)) => edits.push(redirect(Uuid::now_v7(), "r", Target::Entry(entries[i].uid))),
                        (6, _) if !redirects.is_empty() => {
                            let uid = redirects.swap_remove(rng.gen_range(0..redirects.len()));
                            edits.push(if rng.gen() { Edit::DeleteRedirect { uid } } else { Edit::SetRedirect { uid, key: head, target: some.map_or(Target::Headword("a".into()), |i| Target::Entry(entries[i].uid)) } });
                        }
                        _ => {
                            let uid = Uuid::now_v7();
                            edits.push(add(uid, &head, &text));
                            // An entry of the same step that gets another text and a redirect.
                            edits.push(Edit::SetText { uid, text: "second".into() });
                            edits.extend(redirects.first().map(|&r| Edit::SetRedirect { uid: r, key: "s".into(), target: Target::Entry(uid) }));
                            if rng.gen_range(0..4) == 0 {
                                edits.push(Edit::DeleteEntry { uid });
                            }
                        }
                    }
                }
                if db.apply(&step.to_string(), &edits).unwrap() {
                    states.truncate(pos + 1);
                    states.push(dump(&side, ROWS));
                    pos += 1;
                }
            }
        }
        assert_eq!(dump(&side, ROWS), states[pos], "step {step}");
    }
    assert!(states.len() > 100, "{} states", states.len());
    while pos > 0 {
        assert!(db.undo().unwrap());
        pos -= 1;
        assert_eq!(dump(&side, ROWS), states[pos]);
    }
    assert!(!db.undo().unwrap() && dump(&side, ROWS).is_empty());
    while db.redo().unwrap() {
        pos += 1;
        assert_eq!(dump(&side, ROWS), states[pos]);
    }
    assert_eq!(pos, states.len() - 1);
    assert_eq!(side.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    assert!(side.prepare("PRAGMA foreign_key_check").unwrap().query([]).unwrap().next().unwrap().is_none());
}

/// These may never change; other rules need another name.
#[test]
fn body_rules_have_fixed_results() {
    let html = BodyRules::new(ContentType::Html);
    assert_eq!((html.name.as_str(), html.html, BodyRules::new(ContentType::HtmlCompact).html, BodyRules::new(ContentType::Markdown).html), (BODY_RULES, true, true, false));
    let fixed = [
        ("", "", "2d06800538d394c2"),
        (" a \r\n", " a \r\n", "c673ef5f9cda950b"),
        ("<a href=\"sound://x.mp3\"><a href='bword://y'>", "<a href=\"res://x.mp3\"><a href='entry://y'>", "b26ba7455b87c761"),
        ("<img src=\"./i\\p.png\"><a href=\"#n\"><a href=\"https://e.example/\">", "<img src=\"res://i/p.png\"><a href=\"#n\"><a href=\"https://e.example/\">", "4a18a77c464d3c94"),
    ];
    for (text, built, hash) in fixed {
        assert_eq!(html.built_text(text), built);
        assert_eq!(html.built_text(built), built, "twice changes nothing more");
        let hex = |r: &BodyRules, t: &str| format!("{:016x}", u64::from_be_bytes(r.hash(t)));
        assert_eq!((hex(&html, text), hex(&html, built)), (hash.into(), hash.into()), "{text:?}");
        let plain = BodyRules::new(ContentType::Text);
        assert_eq!((plain.built_text(text), hex(&plain, built)), (text.into(), hash.into()));
    }
}

#[test]
fn hashes_are_stored_as_text_can_show_them() {
    let dir = Dir::new();
    let mut p = dir.project();
    let edits: Vec<Edit> = (0..64).map(|i| add(Uuid::now_v7(), &format!("{i:02}"), &i.to_string())).collect();
    p.db_mut().apply("add", &edits).unwrap();
    let mut seen = Vec::new();
    p.db()
        .for_each_entry(&mut |e| {
            seen.push(u64::from_be_bytes(e.body_hash));
            Ok(())
        })
        .unwrap();
    assert!(seen.iter().any(|h| *h >= 1 << 63) && seen.iter().any(|h| *h < 1 << 63));
    let c = dir.sqlite();
    let mut s = c.prepare("SELECT lower(hex(body_hash)) FROM entry ORDER BY headword").unwrap();
    let hex: Vec<String> = s.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    for (i, h) in hex.iter().enumerate() {
        assert_eq!((h, seen[i]), (&format!("{:016x}", xxhash_rust::xxh3::xxh3_64(i.to_string().as_bytes())), u64::from_str_radix(h, 16).unwrap()));
    }
}

#[test]
fn new_rules_compute_keys_and_hashes_again() {
    let dir = Dir::new();
    let mut p = dir.project();
    let [a, b, c, r] = ids();
    let link = "<a href=\"x\">";
    p.db_mut().apply("add", &[add(a, "Zoo", link), add(b, "ant-hill", "b"), add(c, "bee", "c"), redirect(r, "R-r", Target::Entry(a))]).unwrap();
    p.db_mut().apply("text", &[Edit::SetText { uid: a, text: "other".into() }]).unwrap();
    p.db_mut().apply("delete", &[Edit::DeleteEntry { uid: c }]).unwrap();
    let html = p.db().entry(b).unwrap().unwrap().body_hash;

    // Through the project, with the history made under the old rules.
    let (rev, modified) = (p.db().revision().unwrap(), p.db().modified().unwrap());
    let mut m = p.manifest().clone();
    (m.dictionary.casefold, m.dictionary.strip_chars, m.dictionary.content) = (CaseFold::None, "-".into(), ContentType::Text);
    p.save_manifest(m.clone(), &NoJob).unwrap();
    assert_eq!((p.db().revision().unwrap(), p.db().modified().unwrap()), (rev + 1, modified));
    assert_eq!((p.db().entry(a).unwrap().unwrap().norm_key, p.db().entry(b).unwrap().unwrap().norm_key, p.db().redirect(r).unwrap().unwrap().norm_key), ("Zoo".into(), "anthill".into(), "Rr".into()));
    p.db_mut().undo().unwrap();
    p.db_mut().undo().unwrap();
    let e = p.db().entry(a).unwrap().unwrap();
    assert_eq!((e.norm_key.as_str(), e.body_hash), ("Zoo", BodyRules::new(ContentType::Text).hash(link)), "not the values the history was made with");
    assert_ne!(e.body_hash, BodyRules::new(ContentType::Html).hash(link));
    assert_eq!(p.db().entry(c).unwrap().unwrap().norm_key, "bee");
    assert_eq!(p.db().entry(b).unwrap().unwrap().body_hash, html, "no links, so the same");
    drop(p);

    // By hand: a reader says so, a writer puts it right, unless it is cancelled.
    m.dictionary.casefold = CaseFold::Full;
    std::fs::write(dir.join("p/example.odixproj"), m.to_text()).unwrap();
    let p = dir.open(Mode::Read).unwrap();
    assert!(p.db().is_stale().unwrap());
    assert_eq!(p.db().entry(a).unwrap().unwrap().norm_key, "Zoo");
    drop(p);
    struct After(AtomicU64);
    impl Job for After {
        fn is_cancelled(&self) -> bool {
            self.0.fetch_sub(1, Ordering::Relaxed) == 0
        }
    }
    let before = dump(&dir.sqlite(), &["info", "entry", "redirect"]);
    let mut stopped = 0;
    while let Err(e) = Project::open_with(&dir.join("p/example.odixproj"), Mode::Write, &After(AtomicU64::new(stopped))) {
        assert!(matches!(e, Error::Cancelled(_)), "{e}");
        assert_eq!(dump(&dir.sqlite(), &["info", "entry", "redirect"]), before);
        stopped += 1;
    }
    assert_eq!(stopped, 5, "at the start, for three entries and one redirect");
    let p = dir.open(Mode::Write).unwrap();
    assert!(!p.db().is_stale().unwrap());
    assert_eq!(p.db().entry(a).unwrap().unwrap().norm_key, "zoo");
}
