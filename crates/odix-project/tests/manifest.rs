//! The manifest: reading, refusing and saving it.

use std::path::Path;

use odix_core::{CaseFold, ContentType};
use odix_project::manifest::ManifestFile;
use odix_project::{Document, Error, Manifest, Uuid};
use serde_json::{json, Value};

mod common;
use common::Dir;

/// The example in docs/project-format.md.
fn example() -> String {
    let doc = include_str!("../../../docs/project-format.md").replace("\r\n", "\n");
    let at = doc.find("```json\n{\n  \"format\": \"odix-project\"").unwrap() + 8;
    doc[at..at + doc[at..].find("```").unwrap()].to_owned()
}

fn parse(v: &Value) -> Result<Manifest, Error> {
    Manifest::parse(&v.to_string(), Path::new("x.odixproj"))
}

#[test]
fn the_documented_example_is_read_and_written_in_field_order() {
    let m = Manifest::parse(&example(), Path::new("x")).unwrap();
    assert_eq!((m.file_name.as_str(), m.dictionary.content, m.dictionary.casefold), ("example-english", ContentType::Html, CaseFold::Full));
    assert_eq!((m.profile("release").unwrap().level, m.resources.len()), (19, 2));
    let text = m.to_text();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), serde_json::from_str::<Value>(&example()).unwrap());
    let fields = |t: &str| -> Vec<String> { t.split('"').skip(1).step_by(2).map(str::to_owned).collect() };
    assert_eq!(fields(&text), fields(&example()), "same order");
    assert!(text.ends_with("}\n") && !text.contains('\r'));
    assert!(matches!(m.profile("beta"), Err(Error::Invalid(e)) if e.contains("draft, release")));
}

#[test]
fn unknown_fields_survive_a_save() {
    let mut v: Value = serde_json::from_str(&example()).unwrap();
    v["zebra"] = json!([1, {"b": 2, "a": 1}]);
    v["ant"] = json!("x");
    v["dictionary"]["edition"] = json!(3);
    v["resources"][0]["note"] = json!("n");
    v["profiles"]["draft"]["threads"] = json!(4);
    let dir = Dir::new();
    let path = dir.join("x.odixproj");
    std::fs::write(&path, v.to_string()).unwrap();
    let mut f = ManifestFile::open(&path).unwrap();
    let mut m = f.get().clone();
    m.dictionary.title = "Other".into();
    f.save(m).unwrap();
    v["dictionary"]["title"] = json!("Other");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), v);
    assert!(text.find("default_profile") < text.find("\"ant\"") && text.find("\"ant\"") < text.find("\"zebra\""));
    assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 1, "no temporary file is left");
}

#[test]
fn files_that_cannot_be_understood_are_refused() {
    let base: Value = serde_json::from_str(&example()).unwrap();
    let with = |pointer: &str, x: Value| {
        let mut v = base.clone();
        *v.pointer_mut(pointer).unwrap() = x;
        parse(&v)
    };
    assert!(matches!(with("/format", json!("odix-solution")), Err(Error::NotAProject(..))));
    assert!(matches!(Manifest::parse("{", Path::new("x")), Err(Error::NotAProject(..))));
    // Newer wins over fields that can't be read.
    let mut v = base.clone();
    v["format_version"] = json!(2);
    v["dictionary"] = json!("moved");
    assert!(matches!(parse(&v), Err(Error::Newer(_, 2, 1))));
    match with("/requires", json!(["composite"])) {
        Err(Error::Requires(_, f)) => assert_eq!(f, "composite"),
        r => panic!("{r:?}"),
    }
    for path in ["../media", "/media", "C:/media", "a\\b", "a//b", "", "a/./b", "a/..", "nul", "a/COM1.zip", "a."] {
        assert!(matches!(with("/resources/0/path", json!(path)), Err(Error::Invalid(_))), "{path:?}");
    }
    for name in ["", "a/b", "..", "con", "x "] {
        assert!(matches!(with("/file_name", json!(name)), Err(Error::Invalid(_))), "{name:?}");
    }
    // Each profile needs a folder, also where case doesn't matter.
    let profile = |names: &[&str]| {
        let mut v = base.clone();
        v["profiles"] = names.iter().map(|n| (n.to_string(), base["profiles"]["draft"].clone())).collect();
        parse(&v)
    };
    for bad in [&["a/b"][..], &["Draft", "draft"], &[".new"], &[""]] {
        assert!(matches!(profile(bad), Err(Error::Invalid(_))), "{bad:?}");
    }
    profile(&["草稿", "for print"]).unwrap();
    let mut v = base.clone();
    v["dictionary"]["content"] = json!("html-compact");
    assert!(matches!(parse(&v), Err(Error::Invalid(_))), "no styles");
    for (n, open, good) in [("1", "<b>", true), ("x", "<b>", false), ("01", "<b>", false), ("1", "a\nb", false)] {
        v["dictionary"]["compact_styles"] = json!({ n: [open, ""] });
        assert_eq!(parse(&v).is_ok(), good, "{n} {open:?}");
    }
    for path in ["media/set 1", "词典.res.zip", "console", ".hidden"] {
        with("/resources/0/path", json!(path)).unwrap();
    }
}

#[test]
fn saving_stops_when_the_file_changed_on_disk() {
    let dir = Dir::new();
    let path = dir.join("x.odixproj");
    let mut f = ManifestFile::create(&path, Manifest::new("x", "X")).unwrap();
    assert!(matches!(ManifestFile::create(&path, Manifest::new("x", "X")), Err(Error::Exists(_))));
    let mut m = f.get().clone();
    m.dictionary.title = "Mine".into();
    f.save(m.clone()).unwrap();
    let theirs = std::fs::read_to_string(&path).unwrap().replace("Mine", "Theirs");
    std::fs::write(&path, &theirs).unwrap();
    m.dictionary.title = "Mine again".into();
    assert!(matches!(f.save(m.clone()), Err(Error::ChangedOnDisk(_))));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);

    let mut f = ManifestFile::open(&path).unwrap();
    m.project_id = Uuid::now_v7();
    assert!(matches!(f.save(m), Err(Error::Invalid(_))), "the database would no longer fit");
}
