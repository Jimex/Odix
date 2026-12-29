//! Shared libraries: the file, the link to it, building with one and checking it.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use odix_project::build::{build, BuildOptions, Built};
use odix_project::check::check;
use odix_project::library::{self, LibraryFile};
use odix_project::manifest::{Resource, ResourceKind};
use odix_project::{media, Document, Error, Library, Manifest, Mode, Uuid};
use odix_tools::job::{Job, NoJob};
use odix_tools::resources::{for_each_member, pack};

mod common;
use common::{add, files, ids, write, CancelAt, Dir};

const PROJECT: &str = "p/example.odixproj";
const LIBRARY: &str = "shared/shared.odixlib";

/// A project with an entry and files of its own, and a library beside it with a folder and a ZIP.
fn both(dir: &Dir) -> Uuid {
    let mut p = dir.project();
    let [a] = ids();
    p.db_mut().apply("add", &[add(a, "ant", "<link href=\"style.css\"><img src=\"img/a.png\">")]).unwrap();
    let mut l = library::create(&dir.join("shared"), "Shared").unwrap();
    write(dir, &[("p/resources/own.txt", "own"), ("p/resources/both.txt", "project"), ("shared/resources/both.txt", "library"), ("shared/resources/style.css", "p{}"), ("shared/resources/fonts/\u{e9}.woff", "font"), ("zip/style.css", "hidden"), ("zip/img/a.png", "a"), ("zip/img/b.png", "b")]);
    pack(&[dir.join("zip")], &dir.join("shared/packages.zip"), None).unwrap();
    let mut new = l.get().clone();
    new.resources.push(Resource::new(ResourceKind::Zip, "packages.zip"));
    l.save(new).unwrap();
    let mut m = p.manifest().clone();
    m.add_library(&dir.join("p"), &dir.join(LIBRARY)).unwrap();
    p.save_manifest(m, &NoJob).unwrap();
    l.get().library_id
}

fn change(dir: &Dir, f: impl FnOnce(&mut Manifest)) -> odix_project::Result<()> {
    let mut p = dir.open(Mode::Write)?;
    let mut m = p.manifest().clone();
    f(&mut m);
    p.save_manifest(m, &NoJob)
}

fn try_build(dir: &Dir, job: &dyn Job) -> odix_project::Result<Built> {
    build(&dir.join(PROJECT), &BuildOptions::default(), job)
}

/// The built files' bytes, and the media in them as `path=text`.
fn built(dir: &Dir) -> (Vec<u8>, Option<Vec<u8>>, Vec<String>) {
    let g = try_build(dir, &NoJob).unwrap().generation;
    let mut names = Vec::new();
    if let Some(z) = &g.zip {
        for_each_member(z, |n, d| {
            names.push(format!("{n}={}", String::from_utf8_lossy(d)));
            Ok(())
        })
        .unwrap();
    }
    (std::fs::read(g.odix).unwrap(), g.zip.map(|z| std::fs::read(z).unwrap()), names)
}

fn invalid(r: odix_project::Result<()>, part: &str) {
    match r {
        Err(Error::Invalid(why)) if why.contains(part) => {}
        r => panic!("{part}: {r:?}"),
    }
}

#[test]
fn the_documented_examples_are_read() {
    let doc = include_str!("../../../docs/project-format.md").replace("\r\n", "\n");
    let example = |start: &str| {
        let at = doc.find(start).unwrap() + 8;
        &doc[at..at + doc[at..].find("```").unwrap()]
    };
    let l = Library::parse(example("```json\n{\n  \"format\": \"odix-library\""), Path::new("x")).unwrap();
    let r: Resource = serde_json::from_str(example("```json\n{\n  \"kind\": \"library\"")).unwrap();
    assert_eq!((r.id, r.unknown.len(), l.unknown.len(), l.resources.len()), (Some(l.library_id), 0, 0, 1));
    let mut m = Manifest::new("example", "Example");
    m.resources.push(r);
    m.check().unwrap();
}

#[test]
fn a_link_is_written_and_goes_away_again() {
    let dir = Dir::new();
    let p = dir.project();
    let plain = std::fs::read_to_string(dir.join(PROJECT)).unwrap();
    drop(p);
    let l = library::create(&dir.join("shared"), "Shared").unwrap();
    assert!(matches!(library::create(&dir.join("shared"), "Again"), Err(Error::Exists(_))));
    change(&dir, |m| m.add_library(&dir.join("p"), &dir.join("p/../shared/shared.odixlib")).unwrap()).unwrap();
    let text = std::fs::read_to_string(dir.join(PROJECT)).unwrap();
    assert!(text.contains(&format!("{{\n      \"kind\": \"library\",\n      \"path\": \"../shared/shared.odixlib\",\n      \"id\": \"{}\"\n    }}", l.get().library_id)), "{text}");
    assert!(text.contains("\"requires\": [\n    \"library\"\n  ]"));
    let m = Manifest::parse(&text, Path::new("x")).unwrap();
    assert!(m.library(l.get().library_id).is_some() && m.clone().add_library(&dir.join("p"), &dir.join(LIBRARY)).is_err(), "only once");
    change(&dir, |m| drop(m.resources.pop())).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join(PROJECT)).unwrap(), plain);
}

#[test]
fn links_and_libraries_that_make_no_sense_are_refused() {
    let dir = Dir::new();
    let id = both(&dir);
    let link = |f: &dyn Fn(&mut Resource)| change(&dir, |m| f(m.resources.last_mut().unwrap()));
    let before = files(&dir);
    invalid(link(&|r| r.id = None), "has no id");
    invalid(link(&|r| r.path = "//server/share/shared.odixlib".into()), "network share");
    invalid(link(&|r| r.path = "..\\shared\\shared.odixlib".into()), "forward slashes");
    invalid(link(&|r| r.path = "../shared".into()), "must name");
    invalid(link(&|r| r.only = Some(vec![])), "takes no file");
    for bad in ["", "/", "../x", "a/../../x", "/a", "C:/x"] {
        invalid(link(&|r| r.only = Some(vec!["style.css".into(), bad.into()])), "can't be a file");
    }
    // Only a library can be elsewhere, and only it has these fields.
    invalid(link(&|r| r.kind = ResourceKind::Folder), "inside the project's folder");
    invalid(change(&dir, |m| m.resources[0].path = "../shared/resources".into()), "inside the project's folder");
    invalid(change(&dir, |m| m.resources[0].only = Some(vec!["a".into()])), "only a library");
    invalid(change(&dir, |m| m.resources.push(m.library(id).unwrap().clone())), "already");
    let mut l = LibraryFile::open(&dir.join(LIBRARY)).unwrap();
    let mut with = |r: Resource| {
        let mut n = l.get().clone();
        n.resources.push(r);
        l.save(n)
    };
    invalid(with(Resource::new(ResourceKind::Library, "../x/x.odixlib")), "can't use another");
    invalid(with(Resource::new(ResourceKind::Folder, "../p")), "inside");
    assert_eq!(files(&dir), before);
    let parse = |t: &str| Library::parse(t, Path::new("x")).unwrap_err().code();
    let text = l.get().to_text();
    assert_eq!([parse("{}"), parse(&text.replace(": 1,", ": 2,")), parse(&text.replace("[],", "[\"x\"],"))], ["not-a-project", "newer-version", "missing-feature"]);
}

#[test]
fn a_build_has_the_librarys_files_in_the_order_of_the_sources() {
    let dir = Dir::new();
    let id = both(&dir);
    let below = built(&dir);
    assert_eq!(below.2, ["both.txt=project", "own.txt=own", "fonts/\u{e9}.woff=font", "style.css=p{}", "img/a.png=a", "img/b.png=b"]);

    // The same files of its own make the same dictionary, in either order and with a choice.
    for (first, only) in [(false, None), (true, None), (false, Some(vec!["style.css", "img/"])), (true, Some(vec!["both.txt", "fonts/e\u{301}.woff"]))] {
        change(&dir, |m| {
            let at = m.resources.iter().position(|r| r.id.is_some()).unwrap();
            let mut r = m.resources.remove(at);
            r.only = only.as_ref().map(|v| v.iter().map(|s| s.to_string()).collect());
            m.resources.insert(if first { 0 } else { m.resources.len() }, r);
        })
        .unwrap();
        let shared = built(&dir);
        assert_eq!(shared.2.contains(&"both.txt=library".to_owned()), first);
        if let Some(only) = &only {
            assert_eq!(shared.2.len(), 5 - 2 * first as usize, "{only:?}: {:?}", shared.2);
        }
        let link = std::fs::read(dir.join(PROJECT)).unwrap();
        let own = media::own_copy(&dir.join(PROJECT), id, &NoJob).unwrap();
        assert!(own.path.starts_with("packages/Shared"));
        change(&dir, |m| *m.resources.iter_mut().find(|r| r.id == Some(id)).unwrap() = own.clone()).unwrap();
        std::fs::rename(dir.join("shared"), dir.join("away")).unwrap();
        assert_eq!(built(&dir), shared, "{first} {only:?}");
        std::fs::rename(dir.join("away"), dir.join("shared")).unwrap();
        std::fs::write(dir.join(PROJECT), link).unwrap();
    }

    // Changing the library changes the next build, and nothing of it is no media at all.
    change(&dir, |m| {
        m.resources.rotate_left(1);
        m.resources[1].only = None;
    })
    .unwrap();
    assert_eq!(built(&dir), below);
    write(&dir, &[("shared/resources/style.css", "p{color:red}")]);
    let new = built(&dir);
    assert!(new.0 == below.0 && new.2.contains(&"style.css=p{color:red}".to_owned()));
    std::fs::remove_dir_all(dir.join("p/resources")).unwrap();
    change(&dir, |m| m.resources[1].only = Some(vec!["none/".into()])).unwrap();
    let none = built(&dir);
    assert!(none.1.is_none());
    assert!(matches!(media::own_copy(&dir.join(PROJECT), id, &NoJob), Err(Error::Invalid(why)) if why.contains("nothing to copy")));
    // An empty ZIP of its own still makes a package, as `convert` does.
    std::fs::create_dir(dir.join("empty")).unwrap();
    pack(&[dir.join("empty")], &dir.join("p/empty.zip"), None).unwrap();
    change(&dir, |m| m.resources.push(Resource::new(ResourceKind::Zip, "empty.zip"))).unwrap();
    let empty = built(&dir);
    assert!(empty.1.is_some() && empty.2.is_empty());
}

#[test]
fn a_library_that_is_not_the_right_one_stops_a_build() {
    let dir = Dir::new();
    let id = both(&dir);
    let problems = || {
        let c = check(&dir.join(PROJECT), &NoJob).unwrap();
        assert_eq!(c.problems(), c.missing_media.len() + c.library_problems.len());
        (c.missing_media.len(), c.library_problems)
    };
    assert_eq!(problems(), (0, vec![]));
    let refused = |part: &str| {
        for r in [try_build(&dir, &NoJob).map(drop), media::own_copy(&dir.join(PROJECT), id, &NoJob).map(drop)] {
            let e = r.unwrap_err();
            assert!(e.code() == "library" && e.to_string().contains(part), "{e}");
        }
        let (missing, p) = problems();
        assert!(missing == 2 && p.len() == 1 && p[0].contains(part), "{p:?}");
        assert!(!dir.join("p/build").exists());
        dir.open(Mode::Write).unwrap();
    };
    std::fs::rename(dir.join("shared"), dir.join("away")).unwrap();
    refused("there is no such file");
    library::create(&dir.join("shared"), "Other").unwrap();
    refused("another library is there, \"Other\"");
    write(&dir, &[(LIBRARY, "{")]);
    refused("shared.odixlib can't be used");
    std::fs::remove_dir_all(dir.join("shared")).unwrap();
    std::fs::rename(dir.join("away"), dir.join("shared")).unwrap();

    // What is chosen but not there, and what is needed but not chosen.
    change(&dir, |m| m.resources[1].only = Some(vec!["style.css".into(), "none/".into(), "Style.css".into()])).unwrap();
    let (missing, p) = problems();
    assert!(missing == 1 && p.len() == 2 && p[0].ends_with("nothing at none/") && p[1].ends_with("nothing at Style.css"), "{p:?}");
    // Its loose folder may be missing like a project's, its ZIP may not.
    change(&dir, |m| m.resources[1].only = None).unwrap();
    std::fs::remove_dir_all(dir.join("shared/resources")).unwrap();
    assert_eq!(problems(), (0, vec![]));
    std::fs::remove_file(dir.join("shared/packages.zip")).unwrap();
    assert!(problems().1[0].contains("has no packages.zip") && try_build(&dir, &NoJob).is_err());
}

/// Changes something at one of the checks.
struct At<F: Fn() + Sync>(AtomicU64, u64, F);

impl<F: Fn() + Sync> Job for At<F> {
    fn is_cancelled(&self) -> bool {
        if self.0.fetch_add(1, Ordering::Relaxed) == self.1 {
            (self.2)();
        }
        false
    }
}

#[test]
fn a_build_never_mixes_two_states_of_a_library() {
    let dir = Dir::new();
    both(&dir);
    write(&dir, &[("shared/other/both.txt", "x"), ("shared/other/style.css", "x")]);
    let manifest = std::fs::read_to_string(dir.join(LIBRARY)).unwrap();
    change(&dir, |m| m.resources.reverse()).unwrap();
    let set = |state: &str| {
        // The newer state also has its files in another folder.
        let text = if state == "old" { manifest.clone() } else { manifest.replace("\"resources\"\n", "\"other\"\n").replacen("\"path\": \"resources\"", "\"path\": \"other\"", 1) };
        let of = if state == "old" { "resources" } else { "other" };
        write(&dir, &[(LIBRARY, &text), (&format!("shared/{of}/both.txt"), state), (&format!("shared/{of}/style.css"), state)]);
    };
    let mut seen = [0, 0];
    for at in 0..14 {
        set("old");
        let g = try_build(&dir, &At(AtomicU64::new(0), at, || set("newer"))).unwrap().generation;
        let mut states = Vec::new();
        for_each_member(g.zip.as_ref().unwrap(), |n, d| {
            if n == "both.txt" || n == "style.css" {
                states.push(String::from_utf8_lossy(d).into_owned());
            }
            Ok(())
        })
        .unwrap();
        assert!(states.len() == 2 && states[0] == states[1], "check {at}: {states:?}");
        seen[(states[0] == "newer") as usize] += 1;
    }
    assert!(seen[0] > 0 && seen[1] > 0, "{seen:?}");
    // Cancelled anywhere, a copy leaves nothing behind.
    let id = LibraryFile::open(&dir.join(LIBRARY)).unwrap().get().library_id;
    let before = files(&dir.join("p"));
    for at in 0..4 {
        assert!(matches!(media::own_copy(&dir.join(PROJECT), id, &CancelAt::new(at)), Err(Error::Cancelled(_))));
        assert_eq!(files(&dir.join("p")), before);
    }
}
