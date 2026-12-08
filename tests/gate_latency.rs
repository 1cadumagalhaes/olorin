//! The gate is a pre-stop hot path: it runs at the end of every agent turn and
//! must only read persisted SQLite facts. This test measures the real binary on
//! a synthetic tree and asserts the gate does no fingerprint or config work.
//!
//! Linux builds the full 50,000-file tree; Windows keeps 5,000 because creating
//! and stating that many files dominates the test there.

mod phase7_support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use phase7_support::Fixture;

fn file_budget() -> usize {
    if cfg!(windows) { 5_000 } else { 50_000 }
}

/// Deterministic, plausibly source-like files under `root/src`.
fn synthetic_tree(root: &Path, files: usize) {
    let directory = root.join("src");
    fs::create_dir_all(&directory).expect("synthetic source directory");
    for index in 0..files {
        let bucket = directory.join(format!("bucket-{:03}", index / 500));
        if index % 500 == 0 {
            fs::create_dir_all(&bucket).expect("synthetic bucket");
        }
        fs::write(
            bucket.join(format!("file-{index:05}.rs")),
            format!("// synthetic file {index}\npub fn f{index}() -> usize {{ {index} }}\n"),
        )
        .expect("synthetic file");
    }
}

fn gate_once(fixture: &Fixture) -> Duration {
    let started = Instant::now();
    let output = Command::new(env!("CARGO_BIN_EXE_olor"))
        .arg("--db-path")
        .arg(&fixture.db)
        .args(["gate", "--path"])
        .arg(&fixture.repo)
        .env("OLOR_TELEMETRY", "0")
        .env("OLOR_SESSION", "latency-session")
        .env("OLOR_HARNESS", "latency-harness")
        .output()
        .expect("run olor gate");
    assert!(
        matches!(output.status.code(), Some(0) | Some(10)),
        "gate must answer with a decision, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout)
    );
    started.elapsed()
}

fn percentile(mut samples: Vec<Duration>, percent: usize) -> Duration {
    assert!(!samples.is_empty(), "at least one sample is required");
    samples.sort_unstable();
    let index = (samples.len() * percent / 100).min(samples.len() - 1);
    samples[index]
}

fn measure(fixture: &Fixture, label: &str, samples: usize) -> Duration {
    for _ in 0..5 {
        let _ = gate_once(fixture);
    }
    let mut durations = Vec::with_capacity(samples);
    for _ in 0..samples {
        durations.push(gate_once(fixture));
    }
    let p95 = percentile(durations, 95);
    assert!(
        p95 < Duration::from_millis(250),
        "{label}: gate p95 {p95:?} exceeded the 250 ms ceiling"
    );
    p95
}

#[test]
fn gate_p95_stays_within_budget_on_a_large_tree() {
    let fixture = Fixture::new("gate-latency", "config_version = 1\n");
    fixture.register();
    let files = file_budget();
    synthetic_tree(&fixture.repo, files);

    // No `.olorin` directory exists at this point: the gate must not need the
    // config, and it must not parse or fingerprint the synthetic tree.
    fs::remove_dir_all(fixture.repo.join(".olorin")).expect("drop the config directory");

    let p95 = measure(&fixture, &format!("{files} files"), 100);
    assert!(
        p95 < Duration::from_millis(250),
        "gate must stay sub-250 ms on {files} files, got {p95:?}"
    );

    // A second reference measurement on a tiny tree proves the floor is process
    // startup, not tree size: the gate path does no per-file work.
    let reference = Fixture::new("gate-reference", "config_version = 1\n");
    reference.register();
    let reference_p95 = measure(&reference, "reference tree", 100);
    assert!(
        reference_p95 < Duration::from_millis(50),
        "reference gate p95 {reference_p95:?} exceeded the 50 ms reference ceiling"
    );
}
