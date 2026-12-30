//! The last check, made in what is built, and putting a finished build in a chosen folder.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use odix_core::Odix;
use odix_project::build::{build, BuildOptions, Built, Generation};
use odix_project::check::{check, Remarks};
use odix_project::manifest::{Resource, ResourceKind};
use odix_project::publish::publish;
use odix_project::{library, Edit, EntryStatus, Error, Project, Target, Uuid};
use odix_tools::job::{Job, NoJob};

mod common;
use common::{add, files, ids, redirect, write, CancelAt, Dir};

const DAY: &str = "2026-12-29";

fn checked(p: &Project, profile: &str, job: &dyn Job) -> Built {
    build(p.manifest_path(), &BuildOptions { profile: Some(profile.into()), out: None, check: true, ..Default::default() }, job).unwrap()
}

fn text(g: &Generation, word: &str) -> String {
    let o = Odix::open(&g.odix).unwrap();
    String::from_utf8(o.entry_raw(o.lookup(word).unwrap()[0].entry_id).unwrap()).unwrap()
}

/// A project with an entry, a redirect and a picture.
fn small(dir: &Dir) -> Project {
    let mut p = dir.project();
    let [a, r] = ids();
    p.db_mut().apply("add", &[add(a, "ant", "<img src=\"a.png\"><a href=\"entry://ants\">ants</a>"), redirect(r, "ants", Target::Headword("ant".into()))]).unwrap();
    write(&dir.join("p"), &[("resources/a.png", "picture")]);
    write(dir, &[("out/readme.txt", "the author's own"), ("out/example/x.txt", "too")]);
    p
}

#[test]
fn a_checked_build_says_what_an_author_may_want_to_know() {
    let dir = Dir::new();
    let mut p = small(&dir);
    let b = checked(&p, "draft", &NoJob);
    let (found, remarks) = b.checked.unwrap();
    assert_eq!((found.problems(), found.dead_links.len()), (0, 0));
    assert_eq!(remarks, Remarks { unset: vec!["author", "licence", "languages"], draft: 0, needs_review: 0, no_full_text: true, ..Default::default() });
    assert!(b.report.verify.is_some(), "it is compared with the project although the profile doesn't ask for it");
    let without = build(p.manifest_path(), &BuildOptions::default(), &NoJob).unwrap();
    assert!(without.checked.is_none() && without.report.verify.is_none());

    let mut m = p.manifest().clone();
    (m.dictionary.author, m.dictionary.licence, m.dictionary.languages) = (Some("Someone".into()), Some(" ".into()), vec!["en".into()]);
    p.save_manifest(m, &NoJob).unwrap();
    let [x, y, z, gone] = ids();
    let of = |uid, status| Edit::AddEntry { uid, headword: "bee".into(), text: "<img src=\"b.png\">".into(), status };
    p.db_mut().apply("add", &[of(x, EntryStatus::Draft), of(y, EntryStatus::NeedsReview), of(z, EntryStatus::Done), of(gone, EntryStatus::Draft)]).unwrap();
    p.db_mut().apply("delete", &[Edit::DeleteEntry { uid: gone }]).unwrap();
    let b = checked(&p, "release", &NoJob);
    let (found, remarks) = b.checked.unwrap();
    assert_eq!(remarks, Remarks { unset: vec!["licence"], draft: 1, needs_review: 1, no_full_text: false, ..Default::default() });
    let alone = check(p.manifest_path(), &NoJob).unwrap();
    assert_eq!(format!("{found:?}"), format!("{alone:?}"));
    assert_eq!((found.problems(), found.missing_media[0].links), (1, 3));
}

#[test]
fn what_is_checked_is_what_is_built() {
    /// Repairs the entry and the template at one of the job's checks.
    struct RepairAt<'a>(AtomicU64, u64, Mutex<&'a mut Project>);
    impl Job for RepairAt<'_> {
        fn is_cancelled(&self) -> bool {
            if self.0.fetch_add(1, Ordering::Relaxed) == self.1 {
                let mut p = self.2.lock().unwrap();
                let uid = p.db().entries_of("ant").unwrap()[0].uid;
                p.db_mut().apply("repair", &[Edit::SetText { uid, text: "whole".into() }]).unwrap();
                write(p.folder(), &[("templates/entry_header.html", "whole")]);
            }
            false
        }
    }
    let dir = Dir::new();
    let mut p = small(&dir);
    let uid = p.db().entries_of("ant").unwrap()[0].uid;
    let mut seen = [0, 0];
    for at in 0..40 {
        p.db_mut().apply("break", &[Edit::SetText { uid, text: "<img src=\"gone.png\">".into() }]).unwrap();
        write(p.folder(), &[("templates/entry_header.html", "<img src=\"lost.png\">")]);
        let job = RepairAt(AtomicU64::new(0), at, Mutex::new(&mut p));
        let path = dir.join("p/example.odixproj");
        let b = build(&path, &BuildOptions { profile: None, out: None, check: true, ..Default::default() }, &job).unwrap();
        if job.0.into_inner() <= at {
            break;
        }
        let missing: Vec<String> = b.checked.unwrap().0.missing_media.into_iter().map(|m| m.path).collect();
        let whole = text(&b.generation, "ant") == "whole";
        let header = Odix::open(&b.generation.odix).unwrap().templates().unwrap().entry_header.clone();
        assert_eq!(header == "whole", whole, "check {at}");
        assert_eq!(missing, if whole { vec![] } else { vec!["gone.png", "lost.png"] }, "check {at}");
        seen[whole as usize] += 1;
    }
    assert!(seen[0] > 5 && seen[1] > 0, "{seen:?}");
}

#[test]
fn a_publication_is_a_new_folder_beside_what_was_there() {
    let dir = Dir::new();
    let mut p = small(&dir);
    let out = dir.join("out");
    let before = files(&out);
    let put = |p: &Project, g: &Generation, day: &str| publish(p.manifest_path(), g, &out, day, &NoJob);
    let first = checked(&p, "release", &NoJob).generation;
    let g = put(&p, &first, DAY).unwrap();
    let folder = out.join("example 2026-12-29");
    assert_eq!(g, Generation { number: None, odix: folder.join("example.odix"), zip: Some(folder.join("example.res.zip")) });
    assert_eq!(files(&folder), files(first.odix.parent().unwrap()));

    // The same day again, now without media, and another day. All earlier ones stay.
    let uid = p.db().entries_of("ant").unwrap()[0].uid;
    p.db_mut().apply("change", &[Edit::SetText { uid, text: "changed".into() }]).unwrap();
    std::fs::remove_dir_all(dir.join("p/resources")).unwrap();
    let second = checked(&p, "release", &NoJob).generation;
    let g2 = put(&p, &second, DAY).unwrap();
    assert_eq!((g2.odix.parent().unwrap(), &g2.zip), (out.join("example 2026-12-29 (2)").as_path(), &None));
    put(&p, &second, "2026-12-30").unwrap();
    assert_eq!((text(&g, "ant").contains("a.png"), text(&g2, "ant").as_str()), (true, "changed"));
    let mut now = files(&out);
    assert!(before.iter().all(|(n, f)| now.remove(n).as_ref() == Some(f)));
    let names = ["example 2026-12-29", "example 2026-12-29 (2)", "example 2026-12-29 (2)/example.odix", "example 2026-12-29/example.odix", "example 2026-12-29/example.res.zip", "example 2026-12-30", "example 2026-12-30/example.odix"];
    assert_eq!(now.into_keys().collect::<Vec<_>>(), names);

    // The build that was looked at was replaced by a newer one.
    let before = files(&out);
    assert!(matches!(put(&p, &first, DAY), Err(Error::BuildGone(_))));
    assert!(matches!(put(&p, &second, "../x"), Err(Error::Invalid(_))));
    assert!(matches!(publish(p.manifest_path(), &second, &dir.join("nowhere"), DAY, &NoJob), Err(Error::Io(..))));
    assert!(matches!(publish(p.manifest_path(), &second, &out.join("readme.txt"), DAY, &NoJob), Err(Error::Invalid(_))));
    assert!(files(&out) == before);
}

#[test]
fn a_stopped_publication_leaves_nothing_behind() {
    let dir = Dir::new();
    let p = small(&dir);
    // More than one piece, so that it stops in the middle of a file too.
    write(&dir.join("p"), &[("resources/big.png", &"0123456789".repeat(400_000))]);
    let g = checked(&p, "draft", &NoJob).generation;
    let out = dir.join("out");
    let before = files(&dir);
    let mut n = 0;
    while let Err(e) = publish(p.manifest_path(), &g, &out, DAY, &CancelAt::new(n)) {
        assert!(matches!(e, Error::Cancelled(_)), "check {n}: {e}");
        assert!(files(&dir) == before, "check {n}");
        n += 1;
    }
    assert!(n > 10, "only {n} checks");
    std::fs::remove_dir_all(out.join("example 2026-12-29")).unwrap();

    // Killed while copying: what it left goes with the next one. Another project's stays.
    let ours = format!("out/.odix-{}.new/example.odix", p.manifest().project_id);
    let other = format!("out/.odix-{}.new/example.odix", Uuid::now_v7());
    write(&dir, &[(&ours, "half"), (&other, "half")]);
    publish(p.manifest_path(), &g, &out, DAY, &NoJob).unwrap();
    assert!(!dir.join(ours).parent().unwrap().exists() && dir.join(other).exists());
    assert_eq!(files(&out.join("example 2026-12-29")), files(g.odix.parent().unwrap()));

    // A build can't take the files away meanwhile.
    struct Build<'a>(&'a Path, Mutex<Option<Error>>);
    impl Job for Build<'_> {
        fn is_cancelled(&self) -> bool {
            if let Err(e) = build(self.0, &BuildOptions::default(), &NoJob) {
                *self.1.lock().unwrap() = Some(e);
            }
            false
        }
    }
    let job = Build(p.manifest_path(), Mutex::new(None));
    publish(p.manifest_path(), &g, &out, DAY, &job).unwrap();
    assert!(matches!(job.1.into_inner().unwrap(), Some(Error::Building(_))));
}

#[test]
fn nothing_is_published_among_a_projects_media() {
    let dir = Dir::new();
    let mut p = small(&dir);
    let lib = library::create(&dir.join("lib"), "Shared").unwrap();
    write(&dir, &[("lib/files/x/s.css", "p{}")]);
    let mut m = p.manifest().clone();
    let name = lib.path.file_name().unwrap().to_string_lossy().into_owned();
    m.resources.push(Resource { id: Some(lib.get().library_id), ..Resource::new(ResourceKind::Library, &format!("../lib/{name}")) });
    m.requires.push("library".into());
    p.save_manifest(m, &NoJob).unwrap();
    let g = checked(&p, "draft", &NoJob).generation;
    let before = files(&dir);
    for to in ["p", "p/resources", "p/../p/build", "lib", "lib/files/x"] {
        assert!(matches!(publish(p.manifest_path(), &g, &dir.join(to), DAY, &NoJob), Err(Error::Invalid(_))), "{to}");
    }
    assert!(files(&dir) == before);
    // Beside them is fine, also when the name begins the same.
    std::fs::create_dir(dir.join("p2")).unwrap();
    publish(p.manifest_path(), &g, &dir.join("p2"), DAY, &NoJob).unwrap();
}
