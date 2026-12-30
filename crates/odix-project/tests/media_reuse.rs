//! Media that didn't change are packed once, and builds can leave them out.

use std::path::Path;
use std::time::{Duration, SystemTime};

use odix_project::build::{build, current, BuildOptions, Built};
use odix_project::manifest::{Resource, ResourceKind};
use odix_project::Project;
use odix_tools::job::{Job, NoJob};
use odix_tools::resources::pack;

mod common;
use common::{add, ids, write, CancelAt, Dir};

fn make(dir: &Path, profile: &str, no_media: bool, job: &dyn Job) -> odix_project::Result<Built> {
    build(&dir.join("p/example.odixproj"), &BuildOptions { profile: Some(profile.into()), no_media, ..Default::default() }, job)
}

fn draft(dir: &Path) -> Built {
    make(dir, "draft", false, &NoJob).unwrap()
}

fn zip(b: &Built) -> Vec<u8> {
    std::fs::read(b.generation.zip.as_ref().unwrap()).unwrap()
}

/// Says that a file was last changed so many minutes ago. New files could change again unnoticed.
fn age(file: &Path, minutes: u64) {
    std::fs::File::options().write(true).open(file).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60 * minutes)).unwrap();
}

/// A project with a loose file and a ZIP, all of it old enough.
fn project(dir: &Dir) -> Project {
    let mut p = dir.project();
    let [a] = ids();
    p.db_mut().apply("Add", &[add(a, "cat", "<b>cat</b>")]).unwrap();
    write(dir, &[("p/resources/img/a.svg", "<svg>a</svg>"), ("p/resources/style.css", "b { color: red }"), ("z/snd/x.mp3", "x x x"), ("z/style.css", "other")]);
    std::fs::create_dir_all(dir.join("p/packages")).unwrap();
    pack(&[dir.join("z")], &dir.join("p/packages/z.zip"), None).unwrap();
    let mut m = p.manifest().clone();
    m.resources.push(Resource::new(ResourceKind::Zip, "packages/z.zip"));
    p.save_manifest(m, &NoJob).unwrap();
    for f in ["resources/img/a.svg", "resources/style.css", "packages/z.zip"] {
        age(&dir.join("p").join(f), 10);
    }
    p
}

#[test]
fn unchanged_media_are_packed_once() {
    let dir = Dir::new();
    let mut p = project(&dir);
    let first = draft(&dir);
    assert!(!first.media_reused);
    let bytes = zip(&first);
    // Entries and the title have nothing to do with it.
    let [b] = ids();
    p.db_mut().apply("Add", &[add(b, "dog", "<b>dog</b>")]).unwrap();
    let second = draft(&dir);
    assert!(second.media_reused && zip(&second) == bytes);
    assert_eq!((second.report.resources.as_ref().unwrap().members, second.report.entries), (3, 2));
    assert!(!first.generation.zip.unwrap().exists(), "the older generation is gone");
    // Another profile, and a folder of the author's choice, take the same; there it is a file of its own.
    let release = make(&dir, "release", false, &NoJob).unwrap();
    assert!(release.media_reused && release.report.verify.is_some() && zip(&release) == bytes);
    let out = build(p.manifest_path(), &BuildOptions { out: Some(dir.join("out")), ..Default::default() }, &NoJob).unwrap();
    assert!(out.media_reused && zip(&out) == bytes);
    std::fs::write(out.generation.zip.unwrap(), "changed").unwrap();
    assert_eq!(zip(&release), bytes);
    assert!(draft(&dir).media_reused);
}

#[test]
fn any_change_of_the_media_packs_them_again() {
    let dir = Dir::new();
    let mut p = project(&dir);
    draft(&dir);
    let mut last = zip(&draft(&dir));
    let mut again = |what: &str, differs: bool| {
        let b = draft(&dir);
        assert!(!b.media_reused, "{what}");
        assert_eq!(zip(&b) != last, differs, "{what}");
        last = zip(&b);
        assert!(draft(&dir).media_reused, "{what}: the next one");
    };
    let at = |f: &str| dir.join("p").join(f);
    // The same size, but another time.
    std::fs::write(at("resources/style.css"), "b { color: tan }").unwrap();
    age(&at("resources/style.css"), 5);
    again("a file with the same size", true);
    std::fs::write(at("resources/new.css"), "").unwrap();
    age(&at("resources/new.css"), 5);
    again("a new file", true);
    std::fs::rename(at("resources/new.css"), at("resources/other.css")).unwrap();
    again("another name", true);
    std::fs::remove_file(at("resources/style.css")).unwrap();
    again("a file less", true);
    age(&at("packages/z.zip"), 7);
    again("only another time", false);
    let mut m = p.manifest().clone();
    m.resources.reverse();
    p.save_manifest(m.clone(), &NoJob).unwrap();
    again("another order", true);
    m.dictionary.uuid = odix_project::Uuid::new_v4();
    p.save_manifest(m, &NoJob).unwrap();
    again("another UUID", true);
}

#[test]
fn a_file_changed_just_now_is_not_trusted() {
    let dir = Dir::new();
    let _p = project(&dir);
    std::fs::write(dir.join("p/resources/style.css"), "b { color: tan }").unwrap();
    assert!(!draft(&dir).media_reused);
    assert!(!draft(&dir).media_reused);
    age(&dir.join("p/resources/style.css"), 5);
    assert!(!draft(&dir).media_reused);
    assert!(draft(&dir).media_reused);
}

#[test]
fn a_damaged_cache_only_costs_time() {
    let dir = Dir::new();
    let _p = project(&dir);
    let bytes = zip(&draft(&dir));
    let note = dir.join("p/.work/media.json");
    for damage in ["", "{", "{\"draft\": 1}"] {
        std::fs::write(&note, damage).unwrap();
        let b = draft(&dir);
        assert!(!b.media_reused && zip(&b) == bytes);
    }
    // Somebody changed or removed the built ZIP.
    std::fs::write(current(&dir.join("p"), "draft").unwrap().unwrap().zip.unwrap(), "short").unwrap();
    let b = draft(&dir);
    assert!(!b.media_reused && zip(&b) == bytes);
    std::fs::remove_dir_all(dir.join("p/build")).unwrap();
    assert_eq!(zip(&draft(&dir)), bytes);
    std::fs::remove_dir_all(dir.join("p/.work")).unwrap();
    let b = draft(&dir);
    assert!(!b.media_reused && zip(&b) == bytes);
}

#[test]
fn media_can_be_left_out() {
    let dir = Dir::new();
    let _p = project(&dir);
    let release = make(&dir, "release", false, &NoJob).unwrap();
    let with = std::fs::read(&draft(&dir).generation.odix).unwrap();
    let b = make(&dir, "draft", true, &NoJob).unwrap();
    assert!(b.generation.zip.is_none() && b.report.resources.is_none() && !b.media_reused);
    assert!(current(&dir.join("p"), "draft").unwrap().unwrap().zip.is_none());
    // The dictionary is the same: META still names the ZIP, for the reader who has it.
    assert_eq!(std::fs::read(&b.generation.odix).unwrap(), with);
    // The release still has it, so it needn't be packed.
    let b = draft(&dir);
    assert!(b.media_reused && zip(&b) == zip(&release));
}

/// Windows doesn't rename a folder that has an open file in it; a phone may be reading the old one.
#[test]
fn a_zip_that_is_being_read_can_be_used_again() {
    let dir = Dir::new();
    let _p = project(&dir);
    let first = draft(&dir);
    let mut o = std::fs::File::options();
    o.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 1);
    let open = o.open(first.generation.zip.as_ref().unwrap()).unwrap();
    let second = draft(&dir);
    assert_eq!(second.generation.number, Some(2));
    assert_eq!(zip(&second), zip(&second));
    drop(open);
    assert_eq!(draft(&dir).generation.number, Some(3));
}

#[test]
fn a_cancelled_build_leaves_the_zip_it_wanted_to_use() {
    let dir = Dir::new();
    let _p = project(&dir);
    let bytes = zip(&draft(&dir));
    let mut n = 0;
    while let Err(e) = make(&dir, "draft", false, &CancelAt::new(n)) {
        assert_eq!(e.code(), "cancelled");
        let g = current(&dir.join("p"), "draft").unwrap().unwrap();
        assert!(g.number == Some(1) && std::fs::read(g.zip.unwrap()).unwrap() == bytes, "check {n}");
        n += 1;
    }
    assert!(n > 5);
    let b = draft(&dir);
    assert!(b.media_reused && zip(&b) == bytes);
}
