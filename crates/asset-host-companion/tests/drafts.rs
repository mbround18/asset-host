#![allow(clippy::unwrap_used)]

use std::{
    fs::File,
    path::Path,
    time::{Duration, SystemTime},
};

use asset_host_companion::Drafts;
use asset_host_core::{About, Format, Generated};
use asset_host_testkit::picture;

fn about(prompt: &str) -> About {
    let generated = Generated { generator: "g".into(), prompt: prompt.into(), seed: Some(7) };
    About { labels: vec!["fox".into()], generated: Some(generated) }
}

#[test]
fn a_draft_comes_back_as_it_was_until_removed() {
    let folder = tempfile::tempdir().unwrap();
    let drafts = Drafts::new(folder.path().join("drafts"));
    let png = picture(Format::Png);
    let (name, file) = drafts.keep(&png, &about("a fox")).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), png);
    let (bytes, back) = drafts.open(&name).unwrap();
    assert_eq!((bytes, back.generated.unwrap().prompt), (png, "a fox".to_owned()));
    assert_eq!(back.labels, ["fox"]);
    drafts.remove(&name);
    assert!(drafts.open(&name).is_err());
    assert!(!file.exists());
}

#[test]
fn only_names_of_drafts_open_something() {
    let folder = tempfile::tempdir().unwrap();
    let drafts = Drafts::new(folder.path().join("drafts"));
    drafts.keep(&picture(Format::Png), &about("a fox")).unwrap();
    std::fs::write(folder.path().join("secret.json"), "{}").unwrap();
    for name in ["../secret", "", "/etc/passwd", "0000000g", "00000000"] {
        assert!(drafts.open(name).is_err(), "{name}");
    }
}

#[test]
fn old_drafts_go_and_other_files_stay() {
    let folder = tempfile::tempdir().unwrap();
    let drafts = Drafts::new(folder.path().to_owned());
    let png = picture(Format::Png);
    let other = folder.path().join("holiday.png");
    std::fs::write(&other, &png).unwrap();
    let aged = |path: &Path, days: u64| {
        let then = SystemTime::now() - Duration::from_secs(days * 24 * 3600);
        File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
    };
    aged(&other, 90);
    let (week, file) = drafts.keep(&png, &about("old")).unwrap();
    aged(&file, 8);
    aged(&file.with_extension("json"), 8);
    let (recent, file) = drafts.keep(&png, &about("recent")).unwrap();
    aged(&file, 1);
    aged(&file.with_extension("json"), 1);
    assert!(drafts.open(&week).is_err());
    assert!(drafts.open(&recent).is_ok());
    // More than 100, and the oldest goes first.
    for _ in 0..100 {
        drafts.keep(&png, &about("new")).unwrap();
    }
    assert!(drafts.open(&recent).is_err());
    assert!(other.exists());
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 201);
}
