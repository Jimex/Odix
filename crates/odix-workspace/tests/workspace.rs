//! Solutions: the file, its projects and building them all.

use std::path::{Path, PathBuf};

use odix_project::build::{build, BuildOptions};
use odix_project::{Document, Edit, EntryStatus, Manifest, Project};
use odix_tools::job::{Job, NoJob};
use odix_workspace::path::{relative, resolve};
use odix_workspace::solution::OnError;
use odix_workspace::{Error, Outcome, Solution, State, Uuid, Workspace};
use serde_json::{json, Value};

#[path = "../../odix-project/tests/common/mod.rs"]
mod common;
use common::{files, write, CancelAt, Dir};

/// The example in docs/project-format.md.
fn example() -> Value {
    let doc = include_str!("../../../docs/project-format.md").replace("\r\n", "\n");
    let at = doc.find("```json\n{\n  \"format\": \"odix-solution\"").unwrap() + 8;
    serde_json::from_str(&doc[at..at + doc[at..].find("```").unwrap()]).unwrap()
}

fn project(dir: &Path, name: &str) -> (Uuid, PathBuf) {
    let mut p = Project::create(&dir.join(name), Manifest::new(name, name)).unwrap();
    p.db_mut().apply("add", &[Edit::AddEntry { uid: Uuid::now_v7(), headword: "word".into(), text: name.into(), status: EntryStatus::None }]).unwrap();
    (p.manifest().project_id, p.manifest_path().to_owned())
}

fn names(w: &Workspace) -> Vec<&str> {
    w.solution().projects.iter().map(|p| p.path.rsplit(['/', '\\']).next().unwrap().split('.').next().unwrap()).collect()
}

#[test]
fn the_documented_example_and_unknown_things_survive_a_save() {
    let dir = Dir::new();
    let mut v = example();
    v["later"] = json!({"b": 1, "a": 2});
    v["groups"][0]["color"] = json!("red");
    v["build_all"]["parallel"] = json!(2);
    let mut other = v["projects"][0].clone();
    (other["id"], other["kind"], other["path"], other["note"]) = (json!("0197a1c2-0000-7000-8000-00000000000a"), json!("composite"), json!("../c/c.x"), json!("n"));
    v["projects"].as_array_mut().unwrap().push(other);
    let path = dir.join("s.odixsln");
    std::fs::write(&path, v.to_string()).unwrap();

    let mut w = Workspace::open(&path).unwrap();
    assert!(!w.is_changed());
    assert!(matches!(w.state(&w.solution().projects[0]), State::Missing));
    assert!(matches!(w.state(&w.solution().projects[1]), State::UnknownKind));
    w.edit(|s| s.name = "Renamed".into()).unwrap();
    assert!(w.is_changed());
    w.save().unwrap();
    v["name"] = json!("Renamed");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), v);
    assert!(text.starts_with("{\n  \"format\": \"odix-solution\",\n  \"format_version\": 1,\n  \"requires\"") && text.ends_with("}\n"));

    // Someone else's change isn't overwritten.
    std::fs::write(&path, text.replace("Renamed", "Theirs")).unwrap();
    w.edit(|s| s.name = "Mine".into()).unwrap();
    assert!(matches!(w.save(), Err(Error::ChangedOnDisk(_))));
}

#[test]
fn files_that_make_no_sense_are_refused() {
    let parse = |v: Value| Solution::parse(&v.to_string(), Path::new("x.odixsln"));
    parse(example()).unwrap();
    let with = |change: &dyn Fn(&mut Value)| {
        let mut v = example();
        change(&mut v);
        parse(v).unwrap_err().code()
    };
    assert_eq!(with(&|v| v["format"] = json!("odix-project")), "not-a-project");
    assert_eq!(with(&|v| v["format_version"] = json!(9)), "newer-version");
    assert_eq!(with(&|v| v["requires"] = json!(["x"])), "missing-feature");
    assert_eq!(with(&|v| v["projects"][0]["group"] = json!("none")), "invalid");
    assert_eq!(with(&|v| v["groups"][0]["parent"] = json!("g1")), "invalid");
    assert_eq!(with(&|v| v["groups"][0]["parent"] = json!("none")), "invalid");
    assert_eq!(with(&|v| v["groups"] = json!([v["groups"][0], v["groups"][0]])), "invalid");
    assert_eq!(with(&|v| v["projects"] = json!([v["projects"][0], v["projects"][0]])), "invalid");
}

#[test]
fn a_solution_never_touches_its_projects() {
    let dir = Dir::new();
    let (a, pa) = project(&dir.join("dicts"), "a");
    let (b, pb) = project(&dir.join("dicts"), "b");
    let before = files(&dir.join("dicts"));

    // Opened alone, then saved elsewhere with another project.
    let mut w = Workspace::around(&pa).unwrap();
    assert_eq!((w.path(), w.is_changed(), w.solution().name.as_str()), (None, true, "a"));
    assert!(matches!(w.state(&w.solution().projects[0]), State::Available(m) if m.project_id == a));
    assert!(matches!(w.save(), Err(Error::Invalid(_))));
    std::fs::create_dir(dir.join("work")).unwrap();
    w.save_as(&dir.join("work/one.odixsln")).unwrap();
    assert_eq!(w.solution().projects[0].path, "../dicts/a/a.odixproj");
    assert_eq!(w.add(&dir.join("work/../dicts/b/b.odixproj"), None).unwrap(), b);
    assert_eq!((w.solution().projects[1].path.as_str(), w.manifest_path(&w.solution().projects[1])), ("../dicts/b/b.odixproj", pb.clone()));
    assert!(matches!(w.add(&pb, None), Err(Error::Invalid(_))), "twice");
    assert!(matches!(w.add(&dir.join("dicts/none.odixproj"), None), Err(Error::Io(..))));
    w.save().unwrap();

    // The same projects in a second Solution, inside their folder.
    let mut two = Workspace::new("two");
    two.save_as(&dir.join("dicts/two.odixsln")).unwrap();
    two.add(&pb, None).unwrap();
    two.save().unwrap();
    assert_eq!(two.solution().projects[0].path, "b/b.odixproj");
    std::fs::remove_file(dir.join("dicts/two.odixsln")).unwrap();

    w.remove(a).unwrap();
    assert!(matches!(w.remove(a), Err(Error::NotFound(_))));
    w.remove(b).unwrap();
    w.save().unwrap();
    assert_eq!(files(&dir.join("dicts")), before);
    assert!(Workspace::open(&dir.join("work/one.odixsln")).unwrap().solution().projects.is_empty());
}

#[test]
fn groups_and_order() {
    let dir = Dir::new();
    let ids: Vec<Uuid> = ["a", "b", "c"].map(|n| project(&dir, n)).into_iter().map(|p| p.0).collect();
    let mut w = Workspace::new("s");
    for n in ["a", "b", "c"] {
        w.add(&dir.join(n).join(format!("{n}.odixproj")), None).unwrap();
    }
    let outer = w.add_group("outer", None).unwrap();
    let inner = w.add_group("inner", Some(&outer)).unwrap();
    assert!(w.add_group("x", Some("none")).is_err());
    w.move_project(ids[2], Some(&inner), Some(ids[0])).unwrap();
    w.move_project(ids[0], Some(&outer), None).unwrap();
    // Shown and built in the order of the tree: outer (inner (c), a), b.
    assert_eq!(names(&w), ["c", "a", "b"]);
    let before = w.solution().clone();
    assert!(w.move_project(ids[0], Some("none"), None).is_err());
    assert!(w.move_project(ids[0], None, Some(ids[0])).is_err());
    assert!(w.edit(|s| s.groups[0].parent = Some(inner.clone())).is_err(), "inside itself");
    assert!(w.move_group(&outer, Some(&inner), None).is_err(), "inside itself");
    assert!(w.move_group(&outer, None, Some(&outer)).is_err() && w.move_group("none", None, None).is_err());
    assert_eq!(*w.solution(), before);
    // Groups can be ordered and moved with all that is in them.
    let last = w.add_group("last", None).unwrap();
    w.move_project(ids[1], Some(&last), None).unwrap();
    w.move_group(&last, None, Some(&outer)).unwrap();
    assert_eq!(names(&w), ["b", "c", "a"]);
    w.move_group(&inner, None, None).unwrap();
    assert_eq!(names(&w), ["b", "a", "c"]);
    w.move_group(&inner, Some(&outer), None).unwrap();
    w.remove_group(&last).unwrap();
    assert_eq!(*w.solution(), before);
    // What was in a group moves up, and nothing is lost.
    w.remove_group(&inner).unwrap();
    assert_eq!(w.solution().projects[0].group.as_ref(), Some(&outer));
    w.remove_group(&outer).unwrap();
    assert!(w.solution().groups.is_empty() && w.solution().projects.iter().all(|p| p.group.is_none()));
    assert_eq!(names(&w), ["c", "a", "b"]);
}

#[test]
fn a_project_that_moved_is_found_again() {
    let dir = Dir::new();
    let ((a, _), (_, pb)) = (project(&dir, "a"), project(&dir, "b"));
    let mut w = Workspace::new("s");
    w.save_as(&dir.join("s.odixsln")).unwrap();
    w.add(&dir.join("a/a.odixproj"), None).unwrap();
    std::fs::rename(dir.join("a"), dir.join("moved")).unwrap();
    assert!(matches!(w.state(&w.solution().projects[0]), State::Missing));
    assert!(matches!(w.locate(a, &pb), Err(Error::Invalid(_))), "another project");
    w.locate(a, &dir.join("moved/a.odixproj")).unwrap();
    assert_eq!(w.solution().projects[0].path, "moved/a.odixproj");
    assert!(matches!(w.state(&w.solution().projects[0]), State::Available(_)));
    w.save().unwrap();
    assert!(w.is_current().unwrap());
    std::fs::write(dir.join("s.odixsln"), "{}").unwrap();
    assert!(!w.is_current().unwrap());
}

#[test]
fn building_all_is_building_each() {
    let dir = Dir::new();
    let mut w = Workspace::new("s");
    let paths: Vec<PathBuf> = ["a", "b", "c", "d"].iter().map(|n| project(&dir, n).1).collect();
    for p in &paths {
        w.add(p, None).unwrap();
    }
    w.edit(|s| {
        s.build_all.profile = "draft".into();
        s.projects[3].build_all = false;
    })
    .unwrap();
    let alone = build(&paths[0], &BuildOptions { profile: Some("draft".into()), out: Some(dir.join("alone")), check: false, ..Default::default() }, &NoJob).unwrap();
    let run = |w: &Workspace, job: &dyn Job| -> String {
        // A turn is told before its outcome, and one that is skipped has none.
        let mut told = String::new();
        let out = w.build_all(None, job, &mut |_, o| told.push(match o { None => '>', Some(Outcome::Skipped) => 's', Some(_) => '.' }));
        assert_eq!(told, out.iter().map(|(_, o)| if matches!(o, Outcome::Skipped) { "s" } else { ">." }).collect::<String>());
        out.iter().map(|(_, o)| match o { Outcome::Built(_) => 'b', Outcome::Failed(_) => 'f', Outcome::Skipped => 's' }).collect()
    };
    assert_eq!(run(&w, &NoJob), "bbb");
    assert_eq!(std::fs::read(&alone.generation.odix).unwrap(), std::fs::read(dir.join("a/build/draft/1/a.odix")).unwrap());
    assert!(!dir.join("d/build").exists());
    // Another profile for once, and one no project has.
    assert!(w.build_all(Some("release"), &NoJob, &mut |_, _| ()).iter().all(|(_, o)| matches!(o, Outcome::Built(b) if b.profile == "release")));
    assert!(w.build_all(Some("beta"), &NoJob, &mut |_, _| ()).iter().all(|(_, o)| matches!(o, Outcome::Failed(Error::Invalid(_)))));

    // One that went away, one replaced by another project: the rest is built, or nothing after it.
    std::fs::rename(dir.join("a"), dir.join("a2")).unwrap();
    assert_eq!(run(&w, &NoJob), "fbb");
    write(&dir, &[("a/a.odixproj", &Manifest::new("a", "Another").to_text())]);
    assert!(matches!(w.state(&w.solution().projects[0]), State::Other(_)));
    w.edit(|s| s.build_all.on_error = OnError::Stop).unwrap();
    assert_eq!(run(&w, &NoJob), "fss");
    write(&dir, &[("a/a.odixproj", "{")]);
    assert!(matches!(w.state(&w.solution().projects[0]), State::Unusable(_)));

    // Cancelling ends it all, whatever is set for errors.
    w.edit(|s| {
        s.build_all.on_error = OnError::Continue;
        s.projects.remove(0);
    })
    .unwrap();
    assert_eq!(run(&w, &CancelAt::new(5)), "fs");
}

#[test]
fn paths_between_a_solution_and_its_projects() {
    let root = if cfg!(windows) { "C:\\" } else { "/" };
    let p = |s: &str| PathBuf::from(format!("{root}{}", s.replace('/', std::path::MAIN_SEPARATOR_STR)));
    for (folder, target, path) in [("s", "s/a/x", "a/x"), ("s/t", "a b/词/x", "../../a b/词/x"), ("s", "s x/a", "../s x/a"), ("", "a/x", "a/x")] {
        assert_eq!(relative(&p(folder), &p(target)).unwrap(), path);
        assert_eq!(resolve(&p(folder), path), p(target));
    }
    assert_eq!(resolve(&p("s"), "./a/../b"), p("s/b"));
    #[cfg(windows)]
    {
        assert_eq!(relative(Path::new("C:\\S\\t"), Path::new("c:\\s\\a\\x")).unwrap(), "../a/x", "case doesn't matter");
        let other = relative(Path::new("C:\\s"), Path::new("D:\\a\\x.odixproj")).unwrap();
        assert_eq!(other, "D:/a/x.odixproj");
        assert_eq!(resolve(Path::new("C:\\s"), &other), Path::new("D:\\a\\x.odixproj"));
    }
}

#[test]
fn libraries_are_listed_but_never_built() {
    let dir = Dir::new();
    let ((a, _), (b, pb)) = (project(&dir, "a"), project(&dir, "b"));
    let lib = odix_project::library::create(&dir.join("shared"), "Shared").unwrap();
    let id = lib.get().library_id;
    let mut w = Workspace::new("s");
    w.save_as(&dir.join("s.odixsln")).unwrap();
    w.add(&dir.join("a/a.odixproj"), None).unwrap();
    assert_eq!(w.add(&dir.join("shared/shared.odixlib"), None).unwrap(), id);
    w.add(&pb, None).unwrap();
    assert!(matches!(w.add(&lib.path, None), Err(Error::Invalid(_))), "twice");
    w.save().unwrap();
    let text = std::fs::read_to_string(dir.join("s.odixsln")).unwrap();
    assert!(text.contains(&format!("\"id\": \"{id}\",\n      \"kind\": \"library\",\n      \"path\": \"shared/shared.odixlib\",\n      \"group\": null,\n      \"build_all\": false")), "{text}");
    assert!(matches!(w.state(w.solution().project(id).unwrap()), State::Library(l) if l.name == "Shared"));

    // Ordered and grouped like a project, and left out of Build All whatever the file says.
    let g = w.add_group("g", None).unwrap();
    w.move_project(id, Some(&g), None).unwrap();
    assert_eq!(names(&w), ["shared", "a", "b"]);
    w.edit(|s| s.projects[0].build_all = true).unwrap();
    let done = w.build_all(Some("draft"), &NoJob, &mut |i, _| assert_ne!(i.id, id));
    assert_eq!(done.iter().map(|(i, o)| (i.id, matches!(o, Outcome::Built(_)))).collect::<Vec<_>>(), [(a, true), (b, true)]);

    // Moved, and something else in its place.
    std::fs::rename(dir.join("shared"), dir.join("moved")).unwrap();
    let state = |w: &Workspace| w.state(w.solution().project(id).unwrap());
    assert!(matches!(state(&w), State::Missing));
    let other = odix_project::library::create(&dir.join("shared"), "Other").unwrap();
    assert!(matches!(state(&w), State::Other(o) if o == other.get().library_id));
    assert!(matches!(w.locate(id, &other.path), Err(Error::Invalid(why)) if why.contains("another library")));
    assert!(w.locate(id, &pb).is_err() && w.locate(a, &other.path).is_err());
    w.locate(id, &dir.join("moved/shared.odixlib")).unwrap();
    assert!(matches!(state(&w), State::Library(_)));
    let before = files(&dir.join("moved"));
    w.remove(id).unwrap();
    w.save().unwrap();
    assert_eq!(files(&dir.join("moved")), before);
}
