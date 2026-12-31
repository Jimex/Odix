//! Importing source text and MDX files. That a build of an imported project equals what `convert`
//! makes is in `build.rs`.

use std::path::{Path, PathBuf};

use odix_core::{CaseFold, ContentType};
use odix_project::import::{import, ImportOptions, ImportReport};
use odix_project::{Error, Mode, Project, Target};
use odix_tools::job::{Job, NoJob};
use sha2::{Digest, Sha256};

mod common;
use common::{files, write, CancelAt, Dir};

fn run(dir: &Path, sources: &[&str], job: &dyn Job) -> odix_project::Result<(Project, ImportReport)> {
    let sources: Vec<PathBuf> = sources.iter().map(|s| dir.join(s)).collect();
    import(&sources, &dir.join("p"), &ImportOptions::default(), job)
}

const HEAD: &str = "<link href=\"s.css\"><div class=\"e\">";

fn sources(dir: &Path) {
    let e = |k: &str, t: &str| format!("{k}\r\n{HEAD}{t} </div>\r\n</>\r\n");
    let l = |k: &str, t: &str| format!("{k}\r\n@@@LINK={t}\r\n</>\r\n");
    write(dir, &[
        ("a/one.txt", &(e("bank", "river") + &e("Bank", "a name") + &l("banks", "bank") + &e("bank", "money"))),
        ("a/two.txt", &(e("pear", "<img src=\"i/p.png\">") + &l("lost", "nowhere") + &e("bank", "of a plane"))),
        ("a/s.css", "p{}"),
        ("a/one.res.zip", ""),
        ("a/one.user/notes/x.json", "{}"),
        ("a/one.meta.json", r#"{"title": "Banks", "description": "<b>d</b>", "languages": ["en"], "author": "Someone", "content": "html", "casefold": "none", "strip_chars": ["-"], "fts": false, "custom": {"k": [1]}}"#),
    ]);
    std::fs::remove_file(dir.join("a/one.res.zip")).unwrap();
}

#[test]
fn source_texts_become_a_project() {
    let dir = Dir::new();
    sources(&dir);
    let (p, rep) = run(&dir, &["a/one.txt", "a/two.txt"], &NoJob).unwrap();
    assert_eq!((rep.entries, rep.redirects, rep.user_items, rep.found.len()), (5, 2, 1, 2));
    assert_eq!(rep.media.unwrap().members, 1);
    assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);

    let d = &p.manifest().dictionary;
    assert_eq!((d.title.as_str(), d.description.as_str(), &d.languages[..], d.author.as_deref()), ("Banks", "<b>d</b>", &["en".to_owned()][..], Some("Someone")));
    assert_eq!((d.casefold, d.strip_chars.as_str(), d.content, d.custom["k"][0].as_i64()), (CaseFold::None, "-", ContentType::Html, Some(1)));
    assert_eq!((p.manifest().file_name.as_str(), p.manifest().profiles["release"].fts), ("one", false));
    assert_eq!(p.manifest().resources[1].path, "packages/one.res.zip");

    // The shared markup is in the templates; the space before the shared footer stays in the entry.
    let part = |n: &str| std::fs::read_to_string(dir.join("p/templates").join(n)).unwrap();
    assert_eq!((part("page_head.html").as_str(), part("entry_header.html").as_str(), part("entry_footer.html").as_str()), ("<link href=\"res://s.css\">\n", "<div class=\"e\">\n", "</div>\n"));
    let texts = |w: &str| p.db().entries_of(w).unwrap().iter().map(|e| p.db().text(e.uid).unwrap().unwrap()).collect::<Vec<_>>();
    assert_eq!(texts("bank"), ["river ", "money ", "of a plane "], "in record order, across files");
    assert_eq!((texts("Bank"), texts("pear")), (vec!["a name ".into()], vec!["<img src=\"res://i/p.png\"> ".into()]));
    let mut redirects = Vec::new();
    p.db()
        .for_each_redirect(&mut |r| {
            redirects.push((r.key, r.target));
            Ok(())
        })
        .unwrap();
    assert_eq!(redirects, [("banks".into(), Target::Headword("bank".into())), ("lost".into(), Target::Headword("nowhere".into()))], "also the one that leads nowhere");
    assert_eq!((p.db().modified().unwrap().as_str(), p.db().undo_label().unwrap()), ("", None));
    assert!(p.is_writable() && matches!(Project::open(p.manifest_path(), Mode::Write), Err(Error::Locked(_))));
    drop(p);

    let c = dir.sqlite();
    let files: Vec<(String, i64, Vec<u8>)> = c.prepare("SELECT name, size, sha256 FROM import_file ORDER BY ord").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect();
    for ((name, size, sha), f) in files.iter().zip(["one.txt", "two.txt"]) {
        let b = std::fs::read(dir.join("a").join(f)).unwrap();
        assert_eq!((name.as_str(), *size, sha.as_slice()), (f, b.len() as i64, &Sha256::digest(&b)[..]));
    }
    let origins: Vec<(i64, String, bool)> = c.prepare("SELECT o.record, o.headword, o.body_hash = e.body_hash FROM entry_origin o JOIN entry e ON e.id = o.entry_id ORDER BY 1").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect();
    assert_eq!(origins, [(0, "bank".into(), true), (1, "Bank".into(), true), (3, "bank".into(), true), (4, "pear".into(), true), (6, "bank".into(), true)]);
    // The indexes left out while filling are there, as in a project made empty.
    let other = Dir::new();
    drop(other.project());
    let schema = |c: &rusqlite::Connection| c.prepare("SELECT name, sql FROM sqlite_schema ORDER BY name").unwrap().query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))).unwrap().map(Result::unwrap).collect::<Vec<_>>();
    assert_eq!(schema(&c), schema(&other.sqlite()));
    assert_eq!(c.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    drop(c);
    dir.sqlite().query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0)).map(|m| assert_eq!(m, "wal")).unwrap();
}

#[test]
fn given_templates_and_odd_names() {
    let dir = Dir::new();
    write(&dir, &[("a/x .txt", "w\n<b>1\n</>\nw2\n<b>2\n</>\nodd"), ("a/x .templates/entry_footer.html", "</b><a href=\"q\">\n")]);
    let (p, rep) = run(&dir, &["a/x .txt"], &NoJob).unwrap();
    assert_eq!((rep.templates, rep.media.is_none(), rep.warnings.len()), (vec!["entry_footer.html".into()], true, 1));
    assert_eq!(std::fs::read_to_string(dir.join("p/templates/entry_footer.html")).unwrap(), "</b><a href=\"res://q\">\n");
    let e = p.db().entries_of("w").unwrap();
    assert_eq!(p.db().text(e[0].uid).unwrap().unwrap(), "<b>1", "nothing is looked for in the entries");
    assert_eq!((p.manifest().file_name.as_str(), p.manifest().dictionary.title.as_str(), p.manifest().resources.len()), ("x", "x ", 1));
}

#[test]
fn bad_sources_leave_nothing() {
    let dir = Dir::new();
    sources(&dir);
    write(&dir, &[("bad.mdx", "not an mdx"), ("empty.txt", "\n"), ("full/x", "")]);
    let before = files(&dir);
    for (s, code) in [(&["a/one.txt", "bad.mdx"][..], "invalid"), (&[], "invalid"), (&["none.txt"], "io"), (&["bad.mdx"], "tools"), (&["empty.txt"], "tools")] {
        assert_eq!(run(&dir, s, &NoJob).err().unwrap().code(), code, "{s:?}");
    }
    assert!(matches!(import(&[dir.join("a/one.txt")], &dir.join("full"), &ImportOptions::default(), &NoJob), Err(Error::Exists(_))));
    // Found only after the database was written.
    write(&dir, &[("a/one.1.mdd", "")]);
    std::fs::write(dir.join("a/one.mdd"), "not an mdd").unwrap();
    assert_eq!(run(&dir, &["a/one.txt"], &NoJob).err().unwrap().code(), "tools");
    std::fs::remove_file(dir.join("a/one.mdd")).unwrap();
    std::fs::remove_file(dir.join("a/one.1.mdd")).unwrap();
    assert_eq!(files(&dir), before);
}

#[test]
fn a_cancelled_import_leaves_nothing() {
    let dir = Dir::new();
    sources(&dir);
    for existing in [false, true] {
        if existing {
            std::fs::create_dir(dir.join("p")).unwrap();
        }
        let before = files(&dir);
        let mut n = 0;
        while let Err(e) = run(&dir, &["a/one.txt", "a/two.txt"], &CancelAt::new(n)) {
            assert!(matches!(e, Error::Cancelled(_)), "check {n}: {e}");
            assert_eq!(files(&dir), before, "check {n}");
            assert_eq!(dir.join("p").exists(), existing);
            n += 1;
        }
        assert!(n > 20, "only {n} checks");
        std::fs::remove_dir_all(dir.join("p")).unwrap();
    }
}

const PLACES: &str = "test\n<p id=\"one\">1</p><p id=\"two\">2</p>\n</>\nc#\na language\n</>\nfirst\n@@@LINK=test#one\n</>\nsharp\n@@@LINK=c#\n</>\nlost\n@@@LINK=test#three\n</>\n";

fn places(p: &Project) -> Vec<(String, Target, Option<String>)> {
    let mut v = Vec::new();
    p.db().for_each_redirect(&mut |r| { v.push((r.key, r.target, r.anchor)); Ok(()) }).unwrap();
    v
}

#[test]
fn anchors_are_kept_or_left_out() {
    let dir = Dir::new();
    write(&dir, &[("x.txt", PLACES)]);
    let to = |w: &str, a: Option<&str>| (Target::Headword(w.into()), a.map(str::to_owned));
    let of = |p: &Project| places(p).into_iter().map(|(_, t, a)| (t, a)).collect::<Vec<_>>();
    let (p, rep) = import(&[dir.join("x.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap();
    assert_eq!((rep.anchors, rep.anchors_ignored), (2, 0));
    assert_eq!(of(&p), [to("test", Some("one")), to("c#", None), to("test", Some("three"))]);
    // Anchors are looked for only when that is asked.
    assert_eq!(odix_project::check::check(p.manifest_path(), &NoJob).unwrap().missing_anchors.len(), 0);
    let c = odix_project::check::check_with(p.manifest_path(), &odix_project::check::CheckOptions { anchors: true }, &NoJob).unwrap();
    assert_eq!((c.missing_anchors, c.nowhere.len()), (vec!["lost → test#three".to_owned()], 0));

    let (mut q, rep) = import(&[dir.join("x.txt")], &dir.join("q"), &ImportOptions { link_anchors: false, ..Default::default() }, &NoJob).unwrap();
    assert_eq!((rep.anchors, rep.anchors_ignored), (0, 2));
    assert_eq!(of(&q), [to("test", None), to("c#", None), to("test", None)]);
    // The same source again has nothing new: it is read as it was at the import.
    let c = odix_project::update::compare(&q, &[dir.join("x.txt")], odix_project::update::Relation::Newer(None), &NoJob).unwrap();
    assert_eq!(c.redirects.len(), 0);
    assert_eq!(q.update(&c, false, &NoJob).unwrap().number, None);
}

#[test]
fn an_anchor_is_set_and_undone() {
    let dir = Dir::new();
    write(&dir, &[("x.txt", PLACES)]);
    let (mut p, _) = import(&[dir.join("x.txt")], &dir.join("p"), &ImportOptions::default(), &NoJob).unwrap();
    let mut uid = None;
    p.db().for_each_redirect(&mut |r| { uid = uid.or(Some(r.uid)); Ok(()) }).unwrap();
    let uid = uid.unwrap();
    let set = |a: Option<&str>| odix_project::Edit::SetAnchor { uid, anchor: a.map(str::to_owned) };
    let first = |p: &Project| places(p)[0].2.clone();
    p.db_mut().apply("place", &[set(Some("two"))]).unwrap();
    assert_eq!(first(&p).as_deref(), Some("two"));
    // Another key leaves the place alone.
    p.db_mut().apply("key", &[odix_project::Edit::SetRedirect { uid, key: "1st".into(), target: Target::Headword("test".into()) }]).unwrap();
    assert_eq!(first(&p).as_deref(), Some("two"));
    p.db_mut().apply("none", &[set(None)]).unwrap();
    assert_eq!(first(&p), None);
    for bad in ["", " x", "a\nb"] {
        assert!(matches!(p.db_mut().apply("bad", &[set(Some(bad))]), Err(Error::Invalid(_))), "{bad:?}");
    }
    for want in [Some("two"), Some("two"), Some("one")] {
        p.db_mut().undo().unwrap();
        assert_eq!(first(&p).as_deref(), want);
    }
    p.db_mut().redo().unwrap();
    assert_eq!(first(&p).as_deref(), Some("two"));
}
