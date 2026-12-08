//! S2 fingerprint integration: determinism and working-tree sensitivity through
//! `verify import` (the fingerprint module itself stays crate-private).
#![cfg(unix)]

#[path = "phase7_support/mod.rs"]
mod support;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use support::{CONFIG_NO_BASELINE, Fixture, git, sarif};

fn fingerprint(fixture: &Fixture, key: &str) -> String {
    let report = fixture.write_report(&format!("{key}.sarif"), &sarif(&[]));
    let imported = fixture.import(&report, "sarif", &[], key);
    imported["result"]["verification_run"]["pre_fingerprint"]
        .as_str()
        .expect("fingerprint")
        .to_owned()
}

#[test]
fn fingerprints_are_deterministic_and_sensitive_to_tree_changes() {
    let fixture = Fixture::new("fingerprint-tree", CONFIG_NO_BASELINE);
    fixture.register();
    let base = fingerprint(&fixture, "fp-base");
    assert_eq!(
        base,
        fingerprint(&fixture, "fp-repeat"),
        "same tree, same digest"
    );

    fs::write(fixture.repo.join("src.txt"), "two\n").unwrap();
    let changed = fingerprint(&fixture, "fp-changed");
    assert_ne!(base, changed);

    git(&fixture.repo, &["add", "src.txt"]);
    let staged = fingerprint(&fixture, "fp-staged");
    assert_ne!(changed, staged, "index state participates in the digest");

    fs::write(fixture.repo.join("untracked.txt"), "u\n").unwrap();
    let untracked = fingerprint(&fixture, "fp-untracked");
    assert_ne!(staged, untracked);

    symlink("src.txt", fixture.repo.join("link.txt")).unwrap();
    let linked = fingerprint(&fixture, "fp-symlink");
    assert_ne!(untracked, linked);

    fs::remove_file(fixture.repo.join("src.txt")).unwrap();
    let deleted = fingerprint(&fixture, "fp-deleted");
    assert_ne!(linked, deleted);
}

#[test]
fn mode_and_ignore_edits_change_the_digest() {
    let fixture = Fixture::new("fingerprint-mode", CONFIG_NO_BASELINE);
    fixture.register();
    fs::write(fixture.repo.join("ignored.log"), "noise\n").unwrap();
    fs::write(fixture.repo.join(".gitignore"), "ignored.log\n").unwrap();
    git(&fixture.repo, &["add", ".gitignore"]);
    git(&fixture.repo, &["commit", "-q", "-m", "ignore"]);
    let base = fingerprint(&fixture, "fp-mode-base");

    fs::write(fixture.repo.join(".gitignore"), "ignored.log\nother.log\n").unwrap();
    let ignore_edited = fingerprint(&fixture, "fp-ignore-edited");
    assert_ne!(base, ignore_edited);

    fs::set_permissions(
        fixture.repo.join("src.txt"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let executable = fingerprint(&fixture, "fp-executable");
    assert_ne!(ignore_edited, executable);
}

#[test]
fn narrow_scope_isolates_out_of_scope_edits() {
    let narrow = CONFIG_NO_BASELINE.replace("input_scope = [\".\"]", "input_scope = [\"src/**\"]");
    let fixture = Fixture::new("fingerprint-scope", &narrow);
    fixture.register();
    fs::create_dir_all(fixture.repo.join("src")).unwrap();
    fs::write(fixture.repo.join("src/in.txt"), "in\n").unwrap();
    let base = fingerprint(&fixture, "fp-narrow-base");

    fs::write(fixture.repo.join("outside.txt"), "out\n").unwrap();
    assert_eq!(base, fingerprint(&fixture, "fp-narrow-outside"));

    fs::write(fixture.repo.join("src/in.txt"), "changed\n").unwrap();
    assert_ne!(base, fingerprint(&fixture, "fp-narrow-inside"));
}

#[test]
fn unmerged_index_is_incomplete_scope_and_never_reusable() {
    let fixture = Fixture::new("fingerprint-unmerged", CONFIG_NO_BASELINE);
    fixture.register();
    let ours = fixture.repo.join("ours.txt");
    let theirs = fixture.repo.join("theirs.txt");
    fs::write(&ours, "ours\n").unwrap();
    fs::write(&theirs, "theirs\n").unwrap();
    let ours = String::from_utf8(
        std::process::Command::new("git")
            .current_dir(&fixture.repo)
            .args(["hash-object", "-w", "ours.txt"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let theirs = String::from_utf8(
        std::process::Command::new("git")
            .current_dir(&fixture.repo)
            .args(["hash-object", "-w", "theirs.txt"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let index_info = format!("100644 {ours} 2\tconflict.txt\n100644 {theirs} 3\tconflict.txt\n");
    let mut child = std::process::Command::new("git")
        .current_dir(&fixture.repo)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(index_info.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());

    let report = fixture.write_report("unmerged.sarif", &sarif(&[]));
    let imported = fixture.import(&report, "sarif", &[], "unmerged");
    let run = &imported["result"]["verification_run"];
    assert_eq!(run["scope_complete"], false);
    assert_eq!(run["reusable"], false);
    assert_ne!(run["eligibility"], "valid");
}
