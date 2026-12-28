//! Snapshots: what is in them, when they are made, going back, and a damaged project.

use std::path::Path;

use odix_project::snapshot::{self, list, take};
use odix_project::{build, Edit, Error, Mode, Project, Target};
use odix_tools::job::{Cancelled, Job, NoJob, Progress};

mod common;
use common::{add, dump, files, ids, redirect, Dir};

const TABLES: &[&str] = &["entry", "entry_body", "redirect", "change_set", "change_item"];

fn rows(folder: &Path, file: &str) -> Vec<String> {
    dump(&rusqlite::Connection::open(folder.join(file)).unwrap(), TABLES)
}

#[test]
fn a_snapshot_is_made_of_changes_and_brings_everything_back() {
    let dir = Dir::new();
    let mut p = dir.project();
    let (folder, manifest) = (p.folder().to_owned(), p.manifest_path().to_owned());
    let [a, b, r] = ids();
    p.db_mut().apply("add", &[add(a, "ant", "one"), add(b, "bee", "two"), redirect(r, "x", Target::Entry(a))]).unwrap();
    assert_eq!(p.save_template("page_head", "", "<style></style>\r\n").unwrap(), "<style></style>");

    // Made while the project is open, and only when something is different.
    let first = take(&manifest, false).unwrap().unwrap();
    assert!(!first.kept && first.bytes > 0);
    assert_eq!((take(&manifest, false).unwrap(), list(&folder).unwrap()), (None, vec![first.clone()]));
    let kept = take(&manifest, true).unwrap().unwrap();
    assert_eq!((kept.kept, &kept.at, list(&folder).unwrap()), (true, &first.at, vec![kept.clone()]));
    let then = (rows(&folder, &format!("backups/{}/project.db", kept.name)), p.manifest().clone());
    assert_eq!(then.0, rows(&folder, "data/project.db"));

    // Each kind of change alone is reason enough.
    p.db_mut().apply("edit", &[Edit::SetText { uid: a, text: "changed".into() }, Edit::DeleteEntry { uid: b }]).unwrap();
    assert!(take(&manifest, false).unwrap().is_some());
    p.save_template("page_head", "<style></style>", "").unwrap();
    p.save_template("body_footer", "", "<hr>").unwrap();
    assert!(take(&manifest, false).unwrap().is_some());
    let mut m = p.manifest().clone();
    m.dictionary.title = "Other".into();
    m.dictionary.strip_marks = true;
    p.save_manifest(m, &NoJob).unwrap();
    let revision = p.db().revision().unwrap();

    // A cancelled restore changes nothing.
    struct Stop;
    impl Job for Stop {
        fn is_cancelled(&self) -> bool {
            true
        }
        fn progress(&self, _: Progress) {}
    }
    let before = files(&folder);
    assert!(matches!(p.restore(&kept.name, &Stop), Err(Error::Cancelled(Cancelled))));
    let changed: Vec<_> = files(&folder).into_iter().filter(|(k, v)| !k.starts_with("backups/") && before.get(k) != Some(v)).map(|x| x.0).filter(|k| !k.starts_with("data/")).collect();
    assert_eq!((changed, p.db().entry(b).unwrap(), p.manifest().dictionary.title.as_str()), (vec![], None, "Other"));

    p.restore(&kept.name, &NoJob).unwrap();
    assert_eq!((rows(&folder, "data/project.db"), p.manifest()), (then.0.clone(), &then.1));
    let t = build::read_templates(&folder).unwrap();
    assert_eq!((t.page_head.as_str(), t.body_footer.as_str()), ("<style></style>", ""));
    assert!(p.db().revision().unwrap() > revision && !p.db().is_stale().unwrap());
    // The project works on, with the history of that time.
    assert!(p.db_mut().undo().unwrap());
    assert_eq!(p.db().counts().unwrap(), (0, 0));
    p.db_mut().redo().unwrap();

    // What was there before restoring can be brought back too.
    let newest = &list(&folder).unwrap()[0];
    p.restore(&newest.name.clone(), &NoJob).unwrap();
    assert_eq!((p.db().text(a).unwrap().as_deref(), p.manifest().dictionary.title.as_str(), build::read_templates(&folder).unwrap().body_footer.as_str()), (Some("changed"), "Other", "<hr>"));
    drop(p);
    let p = dir.open(Mode::Write).unwrap();
    assert_eq!(p.db().text(a).unwrap().as_deref(), Some("changed"));
    p.db().quick_check().unwrap();
    assert!(!folder.join("backups/.new").exists() && !folder.join("backups/.old").exists());

    snapshot::remove(&folder, &kept.name).unwrap();
    assert!(!folder.join("backups").join(&kept.name).exists());
    for bad in [kept.name.as_str(), "", "..", "../data"] {
        assert_eq!(snapshot::remove(&folder, bad).unwrap_err().code(), "invalid", "{bad}");
    }
    let l = list(&folder).unwrap();
    assert!(snapshot::keep(&folder, &l[0].name).unwrap().kept && list(&folder).unwrap()[0].kept);
}

#[test]
fn going_back_does_not_wait_for_readers() {
    let dir = Dir::new();
    let mut p = dir.project();
    let [a, b, _] = ids();
    p.db_mut().apply("add", &[add(a, "ant", "one")]).unwrap();
    let s = take(p.manifest_path(), true).unwrap().unwrap();
    p.db_mut().apply("add", &[add(b, "bee", "two")]).unwrap();
    // A build in another program reads what was there when it started, and another window looks on.
    let build = rusqlite::Connection::open(p.folder().join("data/project.db")).unwrap();
    build.execute_batch("BEGIN").unwrap();
    let count = || build.query_row("SELECT count(*) FROM entry WHERE deleted_at IS NULL", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count(), 2);
    let window = dir.open(Mode::Read).unwrap();
    let from = std::time::Instant::now();
    p.restore(&s.name, &NoJob).unwrap();
    assert!(from.elapsed().as_secs() < 10);
    assert_eq!((count(), window.db().counts().unwrap(), p.db().counts().unwrap()), (2, (1, 0), (1, 0)));
    build.execute_batch("COMMIT").unwrap();
    assert_eq!(count(), 1);
    p.db().quick_check().unwrap();
}

#[test]
fn a_reader_cannot_restore_and_another_projects_copy_is_refused() {
    let (dir, other) = (Dir::new(), Dir::new());
    let p = dir.project();
    let s = take(p.manifest_path(), true).unwrap().unwrap();
    assert!(matches!(dir.open(Mode::Read).unwrap().restore(&s.name, &NoJob), Err(Error::ReadOnly)));
    let mut q: Project = other.project();
    let from = q.folder().join("backups");
    std::fs::create_dir_all(from.join(&s.name).join("templates")).unwrap();
    for f in ["project.db", "manifest.json"] {
        std::fs::copy(p.folder().join("backups").join(&s.name).join(f), from.join(&s.name).join(f)).unwrap();
    }
    assert_eq!(q.restore(&s.name, &NoJob).unwrap_err().code(), "invalid");
}

#[test]
fn a_damaged_project_is_recovered_from_a_snapshot() {
    let dir = Dir::new();
    let mut p = dir.project();
    let (folder, manifest) = (p.folder().to_owned(), p.manifest_path().to_owned());
    let edits: Vec<Edit> = (0..2000).map(|i| add(odix_project::Uuid::now_v7(), &format!("word {i}"), &format!("text {i}"))).collect();
    p.db_mut().apply("add", &edits).unwrap();
    let s = take(&manifest, false).unwrap().unwrap();
    let whole = rows(&folder, &format!("backups/{}/project.db", s.name));
    // Not while it is open.
    assert!(matches!(snapshot::recover(&manifest, &s.name), Err(Error::Locked(_))));
    drop(p);

    // A page in the middle, the whole database, the file itself, and the manifest too.
    let file = folder.join("data/project.db");
    let good = std::fs::read(&file).unwrap();
    let settings = std::fs::read(&manifest).unwrap();
    for damage in 0..4 {
        let mut bad = good.clone();
        match damage {
            0 => bad[40960..45056].fill(0xAA),
            1 => bad.fill(0),
            2 => {}
            _ => {
                bad.truncate(1000);
                std::fs::write(&manifest, "{").unwrap();
            }
        }
        if damage == 2 { std::fs::remove_file(&file).unwrap() } else { std::fs::write(&file, &bad).unwrap() }
        let broken = dir.open(Mode::Write).and_then(|p| p.db().quick_check());
        assert!(broken.is_err(), "{damage}");
        let aside = snapshot::recover(&manifest, &s.name).unwrap();
        assert_eq!(aside.join("project.db").exists(), damage != 2);
        if damage != 2 {
            assert_eq!(std::fs::read(aside.join("project.db")).unwrap(), bad);
        }
        dir.open(Mode::Write).unwrap().db().quick_check().unwrap();
        assert_eq!((rows(&folder, "data/project.db"), std::fs::read(&manifest).unwrap()), (whole.clone(), settings.clone()));
    }
    // A damaged snapshot isn't used, and what is there stays.
    std::fs::write(folder.join("backups").join(&s.name).join("project.db"), &good[..5000]).unwrap();
    let before = files(&folder);
    assert!(snapshot::recover(&manifest, &s.name).is_err());
    assert_eq!(files(&folder), before);
}
