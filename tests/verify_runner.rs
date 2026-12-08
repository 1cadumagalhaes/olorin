//! Explicit `verify run`: spawn discipline, environment hygiene, process-tree
//! cleanup, output caps, freshness and the provisional-receipt lifecycle.
//!
//! Every case drives the real compiled binary against a real Git worktree. The
//! POSIX-only cases are gated because they use `sh` scripts and process groups;
//! the Windows backend has its own unit tests in `src/verify/runner.rs`.

#![cfg(unix)]

mod phase7_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use olorin::config::{LoadedConfig, verifier_definition_sha256, verifier_input_scope_digest};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::VerificationRunId;
use olorin::models::{
    ActorMetadata, BeginVerificationRunRequest, VerificationFreshnessMode, VerificationRunBinding,
    VerificationRunStart,
};
use olorin::storage::Database;
use olorin::time::Timestamp;
use olorin::version::Version;
use phase7_support::Fixture;
use serde_json::Value;

fn config(extra: &str) -> String {
    format!("config_version = 1\n\n[verifiers.probe]\n{extra}\n")
}

fn script(fixture: &Fixture, body: &str) {
    let path = fixture.repo.join("probe.sh");
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("write probe script");
    let mut permissions = fs::metadata(&path).expect("probe metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("probe executable");
}

fn run(fixture: &Fixture, key: &str, extra_env: &[(&str, &str)]) -> Value {
    let output = fixture.run_with_env(
        &[
            "verify",
            "run",
            "probe",
            "--path",
            fixture.repo.to_str().expect("utf8 repo"),
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ],
        extra_env,
    );
    assert!(
        output.status.success(),
        "verify run failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("single JSON document")
}

fn run_outcome(fixture: &Fixture, key: &str) -> (i32, Value) {
    fixture.json_failure(&[
        "verify",
        "run",
        "probe",
        "--path",
        fixture.repo.to_str().expect("utf8 repo"),
        "--idempotency-key",
        key,
        "--actor",
        "owner",
    ])
}

fn run_record(value: &Value) -> &Value {
    &value["result"]["verification_run"]
}

fn sentinel_lines(path: &Path) -> usize {
    fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[test]
fn child_environment_is_cleared_and_only_allowlisted_names_survive() {
    let fixture = Fixture::new(
        "runner-env",
        &config("argv = [\"./probe.sh\"]\ntimeout_ms = 5000"),
    );
    fixture.register();
    let root = fixture.root.to_string_lossy().into_owned();
    script(
        &fixture,
        &format!(
            "echo ran >> '{root}/sentinel.txt'\nprintf '%s' \"${{SECRET_TOKEN:-absent}}\" > '{root}/env.txt'\necho passed"
        ),
    );

    let value = run(&fixture, "env-1", &[("SECRET_TOKEN", "hunter2")]);
    let record = run_record(&value);
    assert_eq!(record["outcome"], "passed");
    assert_eq!(record["eligibility"], "valid");
    assert_eq!(
        fs::read_to_string(fixture.root.join("env.txt")).expect("env file"),
        "absent",
        "the child must not inherit SECRET_TOKEN without an allowlist"
    );
    assert_eq!(sentinel_lines(&fixture.root.join("sentinel.txt")), 1);

    let fixture = Fixture::new(
        "runner-env-allow",
        &config("argv = [\"./probe.sh\"]\nenv_allowlist = [\"SECRET_TOKEN\"]\ntimeout_ms = 5000"),
    );
    fixture.register();
    let root = fixture.root.to_string_lossy().into_owned();
    script(
        &fixture,
        &format!("printf '%s' \"${{SECRET_TOKEN:-absent}}\" > '{root}/env.txt'\necho passed"),
    );
    let value = run(&fixture, "env-2", &[("SECRET_TOKEN", "allowed-value")]);
    assert_eq!(run_record(&value)["outcome"], "passed");
    assert_eq!(
        fs::read_to_string(fixture.root.join("env.txt")).expect("env file"),
        "allowed-value",
        "an allowlisted name must be passed through with its value"
    );
}

#[test]
fn shell_forms_are_rejected_unless_explicitly_recognized() {
    let fixture = Fixture::new(
        "runner-shell",
        &config("argv = [\"sh\", \"-c\", \"echo hi\"]"),
    );
    fixture.register();
    let (code, value) = run_outcome(&fixture, "shell-1");
    assert_eq!(code, 2, "shell rejection is a usage error: {value}");
    assert_eq!(value["error"]["details"]["reason"], "shell_not_allowed");

    let fixture = Fixture::new(
        "runner-shell-allowed",
        &config("argv = [\"sh\", \"-c\", \"echo hi\"]\nallow_shell = true"),
    );
    fixture.register();
    let value = run(&fixture, "shell-2", &[]);
    assert_eq!(run_record(&value)["outcome"], "passed");
    assert_eq!(run_record(&value)["eligibility"], "valid");
}

#[cfg(unix)]
fn assert_dead(pid: u32) {
    let status = Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .expect("run kill -0");
    assert!(
        !status.success(),
        "process {pid} survived the verifier deadline (process-tree leak)"
    );
}

#[test]
fn timeout_kills_the_grandchild_process_group() {
    let fixture = Fixture::new(
        "runner-tree",
        &config("argv = [\"./probe.sh\"]\ntimeout_ms = 300"),
    );
    fixture.register();
    script(&fixture, "sleep 60 &\necho $! > grandchild.pid\nsleep 60");
    let started = Instant::now();
    let value = run(&fixture, "tree-1", &[]);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the deadline must be enforced, not waited out"
    );
    let record = run_record(&value);
    assert_eq!(record["outcome"], "timeout");
    assert_eq!(record["eligibility"], "ineligible");
    let pid: u32 = fs::read_to_string(fixture.repo.join("grandchild.pid"))
        .expect("grandchild pid file")
        .trim()
        .parse()
        .expect("numeric pid");
    sleep(Duration::from_millis(250));
    assert_dead(pid);
}

#[test]
fn a_held_pipe_still_finishes_by_the_deadline() {
    let fixture = Fixture::new(
        "runner-held-pipe",
        &config("argv = [\"./probe.sh\"]\ntimeout_ms = 500"),
    );
    fixture.register();
    script(&fixture, "sleep 60 &\necho $! > held.pid\nexit 0");
    let started = Instant::now();
    let value = run(&fixture, "held-1", &[]);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "a leader that exits while a grandchild holds the pipe must hit the deadline"
    );
    let record = run_record(&value);
    assert_eq!(
        record["outcome"], "timeout",
        "leader exit plus a held pipe is not completion"
    );
    let pid: u32 = fs::read_to_string(fixture.repo.join("held.pid"))
        .expect("held pid file")
        .trim()
        .parse()
        .expect("numeric pid");
    sleep(Duration::from_millis(250));
    assert_dead(pid);
}

#[test]
fn a_stream_cap_is_an_execution_error_never_passed() {
    let fixture = Fixture::new(
        "runner-cap",
        &config("argv = [\"./probe.sh\"]\nmax_output_bytes = 64\ntimeout_ms = 5000"),
    );
    fixture.register();
    script(&fixture, "head -c 20000 /dev/zero");
    let value = run(&fixture, "cap-1", &[]);
    let record = run_record(&value);
    assert_eq!(record["outcome"], "execution_error");
    assert_eq!(record["eligibility"], "ineligible");
    assert_eq!(record["reason"], "output_cap_exceeded");
    assert_eq!(record["complete"], false);
}

#[test]
fn an_edit_during_the_run_makes_the_observation_stale() {
    let fixture = Fixture::new(
        "runner-stale",
        &config("argv = [\"./probe.sh\"]\ntimeout_ms = 5000"),
    );
    fixture.register();
    script(&fixture, "sleep 0.2\necho changed >> src.txt\necho passed");
    let value = run(&fixture, "stale-1", &[]);
    let record = run_record(&value);
    assert_eq!(record["outcome"], "passed");
    assert_eq!(
        record["eligibility"], "stale",
        "a complete run whose inputs changed mid-flight must be stale"
    );
    assert_eq!(record["complete"], true);
}

#[test]
fn a_fenced_claim_makes_the_observation_stale_fence() {
    let fixture = Fixture::new(
        "runner-fence",
        "config_version = 1\n\n[workflows.standard]\n\n[[workflows.standard.stages]]\n\
         key = \"implement\"\ntitle = \"Implement\"\nrequired = true\n\n\
         [verifiers.probe]\nargv = [\"./probe.sh\"]\ntimeout_ms = 5000\n",
    );
    let task = fixture.make_task("standard");
    let stage = task["result"]["stages"][0]["id"]
        .as_str()
        .expect("stage id")
        .to_owned();
    let claim = fixture.claim(&stage);
    let claim_id = claim["result"]["claim"]["id"]
        .as_str()
        .expect("claim id")
        .to_owned();
    let generation = claim["result"]["claim"]["generation"]
        .as_i64()
        .expect("claim generation");
    let db = fixture.db.to_string_lossy().into_owned();
    let binary = env!("CARGO_BIN_EXE_olor");
    let root = fixture.root.to_string_lossy().into_owned();
    script(
        &fixture,
        &format!(
            "'{binary}' --db-path '{db}' stage transfer '{stage}' --claim-id '{claim_id}' \
             --generation {generation} --to worker2 --idempotency-key transfer-in-run \
             --session transfer-script --harness transfer-script --actor owner >'{root}/transfer.out' 2>'{root}/transfer.err'\necho passed"
        ),
    );
    let output = fixture.run(&[
        "verify",
        "run",
        "probe",
        "--path",
        fixture.repo.to_str().expect("utf8 repo"),
        "--stage",
        &stage,
        "--claim-id",
        &claim_id,
        "--generation",
        &generation.to_string(),
        "--idempotency-key",
        "fence-1",
        "--actor",
        "owner",
    ]);
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("JSON envelope");
    let record = run_record(&value);
    assert_eq!(record["outcome"], "passed");
    assert_eq!(
        record["eligibility"], "stale_fence",
        "a claim transferred mid-run must invalidate the observation"
    );
    assert_eq!(record["reason"], "claim_fence_changed");
}

#[test]
fn a_same_key_retry_reports_the_running_row_and_never_respawns() {
    let fixture = Fixture::new(
        "runner-orphan",
        &config("argv = [\"./probe.sh\"]\ntimeout_ms = 5000"),
    );
    fixture.register();
    // The script is never run in this test: a provisional row is seeded through
    // the storage API with a provably dead runner pid.
    script(&fixture, "echo ran >> sentinel.txt\necho passed");
    let registered = fixture.register();
    let repository = registered["result"]["repository"]["id"]
        .as_str()
        .expect("repository id")
        .to_owned();
    let worktree = registered["result"]["worktrees"][0]["id"]
        .as_str()
        .expect("worktree id")
        .to_owned();
    let loaded = LoadedConfig::load(&fixture.repo)
        .expect("load config")
        .expect("config exists");
    let verifier = loaded.config.verifiers.get("probe").expect("probe").clone();
    let mut database = Database::open_read_write(&fixture.db).expect("open database");
    let start = VerificationRunStart {
        repository_id: repository.parse().expect("repository id parses"),
        worktree_id: Some(worktree.parse().expect("worktree id parses")),
        verifier_key: "probe".to_owned(),
        verifier_revision: Version::new(1).expect("version 1"),
        definition_sha256: verifier_definition_sha256("probe", &verifier),
        tool_version: None,
        adapter_version: "olorin-raw-exit-v1".to_owned(),
        binding: VerificationRunBinding::default(),
        freshness_mode: VerificationFreshnessMode::PrePostHash,
        verification_class: verifier.verification_class,
        exploration_complete: None,
        scope_declared: true,
        scope_complete: true,
        pre_fingerprint: None,
        input_scope_digest: Some(verifier_input_scope_digest(&verifier)),
        started_at_ms: Timestamp::now().expect("clock"),
    };
    let request = BeginVerificationRunRequest {
        idempotency_key: IdempotencyKey::parse("retry-1").expect("key"),
        actor: ActorMetadata::parse(
            "owner".to_owned(),
            Some("s2-session".to_owned()),
            Some("s2-harness".to_owned()),
        )
        .expect("actor"),
        start,
    };
    let dead_pid = {
        let child = Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn a short-lived process");
        let pid = child.id();
        let mut child = child;
        child.wait().expect("reap the short-lived process");
        i64::from(pid)
    };
    let begun = database
        .begin_verification_run(&request)
        .expect("seed a provisional running row");
    let run_id = begun.verification_run.id;
    assert_eq!(run_id, begun.verification_run.id);
    database
        .stamp_verification_run_runner(run_id, dead_pid, "dead:start-token")
        .expect("stamp a dead runner pid");

    let value = fixture.json(&[
        "verify",
        "run",
        "probe",
        "--path",
        fixture.repo.to_str().expect("utf8 repo"),
        "--idempotency-key",
        "retry-1",
        "--actor",
        "owner",
    ]);
    let record = run_record(&value);
    assert_eq!(record["lifecycle"], "running");
    assert_eq!(record["replayed"], true);
    assert_eq!(
        record["orphaned"], true,
        "a running row whose recorded pid is provably absent is derived orphaned"
    );
    assert_eq!(record["runner_pid"], dead_pid);
    assert_eq!(
        sentinel_lines(&fixture.repo.join("sentinel.txt")),
        0,
        "a same-key retry must never respawn the verifier"
    );
    let count: i64 = database
        .list_verification_runs(&olorin::models::ListVerificationRunsFilter::default())
        .expect("list runs")
        .runs
        .len() as i64;
    assert_eq!(count, 1, "the retry must not insert a second run row");
    assert!(VerificationRunId::from_blob(&run_id.to_blob()).is_ok());
}
