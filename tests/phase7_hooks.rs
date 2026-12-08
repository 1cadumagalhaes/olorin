//! S2 submit/accept hooks: ordering, replay, rollback, gate disclosure and the
//! proof that no non-run verb spawns a verifier.
#![cfg(unix)]

#[path = "phase7_support/mod.rs"]
mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::Value;
use support::{CONFIG_BASELINE, CONFIG_NO_BASELINE, Fixture, sarif};

struct Flow {
    stage: String,
    claim: String,
    generation: i64,
    attempt: String,
}

fn create_flow(fixture: &Fixture) -> Flow {
    let task = fixture.make_task("standard");
    let stage_id = task["result"]["stages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let claim = fixture.claim(&stage_id);
    let claim_id = claim["result"]["claim"]["id"].as_str().unwrap().to_owned();
    let generation = claim["result"]["claim"]["generation"].as_i64().unwrap();
    let attempt = claim["result"]["claim"]["attempt_id"]
        .as_str()
        .unwrap()
        .to_owned();
    Flow {
        stage: stage_id,
        claim: claim_id,
        generation,
        attempt,
    }
}

fn import_bound(fixture: &Fixture, flow: &Flow, key: &str) -> Value {
    let report = fixture.write_report(&format!("{key}.sarif"), &sarif(&[]));
    let generation = flow.generation.to_string();
    fixture.import(
        &report,
        "sarif",
        &[
            "--stage",
            &flow.stage,
            "--claim-id",
            &flow.claim,
            "--generation",
            &generation,
        ],
        key,
    )
}

fn submit(fixture: &Fixture, flow: &Flow, key: &str, extra: &[&str]) -> (i32, Value) {
    fixture.submit(&flow.stage, &flow.claim, flow.generation, extra, key)
}

#[test]
fn submit_requires_a_run_rolls_back_then_passes_after_import() {
    let fixture = Fixture::new("hooks-submit", CONFIG_NO_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    fixture.evidence(&flow.attempt);

    let (code, document) = submit(&fixture, &flow, "submit-missing", &[]);
    assert_eq!(code, 5);
    assert_eq!(
        document["error"]["details"]["reason"],
        "verification_required"
    );
    let stage = fixture.json(&["stage", "show", &flow.stage]);
    assert!(
        stage["result"]["open_claim"].is_object(),
        "refusal rolls back"
    );

    import_bound(&fixture, &flow, "submit-run");
    let (code, document) = submit(&fixture, &flow, "submit-ok", &[]);
    assert_eq!(code, 0, "{document}");
    assert_eq!(
        document["result"]["attempt"]["state"]["lifecycle"],
        "submitted"
    );
}

#[test]
fn replay_returns_the_receipt_without_hashing_changed_inputs() {
    let fixture = Fixture::new("hooks-replay", CONFIG_NO_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    fixture.evidence(&flow.attempt);
    import_bound(&fixture, &flow, "replay-run");
    let (code, document) = submit(&fixture, &flow, "submit-replay", &[]);
    assert_eq!(code, 0, "{document}");

    // The working tree now differs; a hashing replay would refuse as stale.
    fs::write(fixture.repo.join("src.txt"), "changed after submit\n").unwrap();
    let (code, document) = submit(&fixture, &flow, "submit-replay", &[]);
    assert_eq!(code, 0, "{document}");
    assert_eq!(
        document["result"]["attempt"]["state"]["lifecycle"],
        "submitted"
    );
}

#[test]
fn changed_inputs_are_stale_and_self_accept_shares_the_predicate() {
    let fixture = Fixture::new("hooks-stale", CONFIG_NO_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    fixture.evidence(&flow.attempt);
    import_bound(&fixture, &flow, "stale-run");
    fs::write(fixture.repo.join("src.txt"), "changed\n").unwrap();

    let (code, document) = submit(&fixture, &flow, "submit-stale", &[]);
    assert_eq!(code, 5);
    assert_eq!(document["error"]["details"]["reason"], "verification_stale");

    let flow2 = create_flow_second(&fixture);
    fixture.evidence(&flow2.attempt);
    let (code, document) = submit(&fixture, &flow2, "self-accept-missing", &["--self-accept"]);
    assert_eq!(code, 5);
    assert_eq!(
        document["error"]["details"]["reason"],
        "verification_required"
    );
    import_bound(&fixture, &flow2, "self-accept-run");
    let (code, document) = submit(&fixture, &flow2, "self-accept-ok", &["--self-accept"]);
    assert_eq!(code, 0, "{document}");
    assert_eq!(
        document["result"]["attempt"]["state"]["submission"]["review"]["state"],
        "accepted"
    );
}

fn create_flow_second(fixture: &Fixture) -> Flow {
    // A fresh work item and task keep the second stage independent of the first.
    let work = fixture.json(&[
        "work",
        "create",
        "--title",
        "S2 work two",
        "--idempotency-key",
        "work-s2-two",
        "--actor",
        "owner",
    ]);
    let work_id = work["result"]["work_item"]["id"].as_str().unwrap();
    let task = fixture.json(&[
        "task",
        "create",
        "--work",
        work_id,
        "--title",
        "S2 task two",
        "--template",
        "standard",
        "--idempotency-key",
        "task-s2-two",
        "--actor",
        "owner",
    ]);
    let stage_id = task["result"]["stages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let claim = fixture.claim(&stage_id);
    Flow {
        stage: stage_id,
        claim: claim["result"]["claim"]["id"].as_str().unwrap().to_owned(),
        generation: claim["result"]["claim"]["generation"].as_i64().unwrap(),
        attempt: claim["result"]["claim"]["attempt_id"]
            .as_str()
            .unwrap()
            .to_owned(),
    }
}

#[test]
fn accept_withholds_preflight_until_approver_and_reject_is_never_gated() {
    let fixture = Fixture::new("hooks-accept", CONFIG_NO_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    fixture.evidence(&flow.attempt);

    // No run and no evidence-free shortcut: submit is refused, so produce a
    // pending attempt with --no-evidence (which skips the verifier branch).
    let (code, document) = submit(
        &fixture,
        &flow,
        "submit-no-evidence",
        &["--no-evidence", "--reason", "manual review"],
    );
    assert_eq!(code, 0, "{document}");

    // A non-approver learns nothing about verification: authorization comes first.
    let output = fixture.run(&[
        "stage",
        "accept",
        &flow.stage,
        "--attempt",
        &flow.attempt,
        "--idempotency-key",
        "accept-intruder",
        "--actor",
        "intruder",
    ]);
    let code = output.status.code().unwrap();
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(code, 5);
    assert_ne!(
        document["error"]["details"]["reason"],
        "verification_required"
    );

    // Rejection is never gated by verification.
    let reject = fixture.json(&[
        "stage",
        "reject",
        &flow.stage,
        "--attempt",
        &flow.attempt,
        "--reason",
        "redo",
        "--idempotency-key",
        "reject-no-run",
        "--actor",
        "owner",
    ]);
    assert_eq!(
        reject["result"]["attempt"]["state"]["submission"]["review"]["state"],
        "rejected"
    );
}

#[test]
fn accept_passes_with_a_bound_run() {
    let fixture = Fixture::new("hooks-accept-ok", CONFIG_NO_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    fixture.evidence(&flow.attempt);
    import_bound(&fixture, &flow, "accept-run");
    let (code, document) = submit(&fixture, &flow, "accept-submit", &[]);
    assert_eq!(code, 0, "{document}");
    let accepted = fixture.json(&[
        "stage",
        "accept",
        &flow.stage,
        "--attempt",
        &flow.attempt,
        "--idempotency-key",
        "accept-ok",
        "--actor",
        "owner",
    ]);
    assert_eq!(
        accepted["result"]["attempt"]["state"]["submission"]["review"]["state"],
        "accepted"
    );
}

#[test]
fn no_verifier_is_spawned_outside_verify_run() {
    let fixture = Fixture::new("hooks-spy", CONFIG_NO_BASELINE);
    fixture.register();
    let bin = fixture.root.join("spy-bin");
    fs::create_dir_all(&bin).unwrap();
    let marker = fixture.root.join("spawned");
    let spy = bin.join("scan");
    fs::write(
        &spy,
        format!("#!/bin/sh\nprintf x >> '{}'\nexit 0\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&spy, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let env = [("PATH", path.as_str())];

    let report = fixture.write_report("spy.sarif", &sarif(&[]));
    for args in [
        vec![
            "repo",
            "register",
            "--path",
            fixture.repo.to_str().unwrap(),
            "--idempotency-key",
            "spy-register",
            "--actor",
            "owner",
        ],
        vec![
            "verify",
            "import",
            "scan",
            "--format",
            "sarif",
            "--report",
            report.to_str().unwrap(),
            "--idempotency-key",
            "spy-import",
            "--actor",
            "owner",
        ],
        vec!["verify", "list"],
        vec![
            "verify",
            "assert",
            "scan",
            "--outcome",
            "passed",
            "--reason",
            "spy assert",
            "--idempotency-key",
            "spy-assert",
            "--actor",
            "owner",
        ],
        vec!["gate"],
        vec!["status"],
    ] {
        let output = fixture.run_with_env(&args, &env);
        assert!(
            output.status.success(),
            "spy command failed: {args:?}\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    assert!(!marker.exists(), "a non-run verb spawned the verifier");
}

#[test]
fn zero_policy_gate_json_is_unchanged_and_has_no_verification_key() {
    let fixture = Fixture::new("hooks-gate", "");
    fixture.remove_config();
    fixture.register();
    let work = fixture.json(&[
        "work",
        "create",
        "--title",
        "gate work",
        "--idempotency-key",
        "gate-work",
        "--actor",
        "owner",
    ]);
    let work_id = work["result"]["work_item"]["id"].as_str().unwrap();
    let task = fixture.json(&[
        "task",
        "create",
        "--work",
        work_id,
        "--title",
        "gate task",
        "--simple",
        "--idempotency-key",
        "gate-task",
        "--actor",
        "owner",
    ]);
    let stage_id = task["result"]["stages"][0]["id"].as_str().unwrap();
    fixture.claim(stage_id);

    let first = fixture.run(&["gate"]);
    let second = fixture.run(&["gate"]);
    assert!(first.status.success());
    assert_eq!(
        first.stdout, second.stdout,
        "gate output must be deterministic"
    );
    let text = String::from_utf8_lossy(&first.stdout);
    assert!(
        !text.contains("\"verification\""),
        "zero-policy JSON changed: {text}"
    );
    assert!(text.contains("\"runnable\""));
    assert!(text.contains("\"blocked\""));
}

fn sarif_one_finding(path: &str) -> String {
    serde_json::json!({
        "version": "2.1.0",
        "runs": [{
            "tool": {"driver": {"name": "scan", "version": "1.0", "rules": [{"id": "R"}]}},
            "invocations": [{"executionSuccessful": true}],
            "results": [{
                "ruleId": "R",
                "level": "error",
                "message": {"text": "finding"},
                "partialFingerprints": {"primary": "fp-1"},
                "locations": [{"physicalLocation": {
                    "artifactLocation": {"uri": path},
                    "region": {"startLine": 1}
                }}]
            }]
        }]
    })
    .to_string()
}

#[test]
fn no_new_findings_submit_and_accept_after_seeding_a_baseline() {
    let fixture = Fixture::new("hooks-baseline-green", CONFIG_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    fixture.evidence(&flow.attempt);
    let report = fixture.write_report("baseline-green.sarif", &sarif_one_finding("src.txt"));
    let generation = flow.generation.to_string();
    let imported = fixture.import(
        &report,
        "sarif",
        &[
            "--stage",
            &flow.stage,
            "--claim-id",
            &flow.claim,
            "--generation",
            &generation,
        ],
        "baseline-green-run",
    );
    let run_id = imported["result"]["verification_run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.json(&[
        "verify",
        "baseline",
        "set",
        "scan",
        "--run",
        &run_id,
        "--reason",
        "seed",
        "--idempotency-key",
        "baseline-green-set",
        "--actor",
        "owner",
    ]);
    let (code, document) = submit(&fixture, &flow, "baseline-green-submit", &[]);
    assert_eq!(code, 0, "{document}");
    let accepted = fixture.json(&[
        "stage",
        "accept",
        &flow.stage,
        "--attempt",
        &flow.attempt,
        "--idempotency-key",
        "baseline-green-accept",
        "--actor",
        "owner",
    ]);
    assert_eq!(
        accepted["result"]["attempt"]["state"]["submission"]["review"]["state"],
        "accepted"
    );
}

#[test]
fn no_new_findings_baseline_missing_is_waived_by_a_snapshot_authorized_waiver() {
    let fixture = Fixture::new("hooks-baseline-waiver", CONFIG_BASELINE);
    fixture.register();
    let flow = create_flow(&fixture);
    let stage = fixture.json(&["stage", "show", &flow.stage]);
    let task_id = stage["result"]["stage"]["task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.json(&[
        "verify",
        "waiver",
        "add",
        "scan",
        "--task",
        &task_id,
        "--scope",
        "repo",
        "--reason",
        "accepted risk",
        "--permanent",
        "--idempotency-key",
        "baseline-waiver",
        "--actor",
        "owner",
    ]);
    fixture.evidence(&flow.attempt);
    let (code, document) = submit(&fixture, &flow, "baseline-waiver-submit", &[]);
    assert_eq!(code, 0, "{document}");
}
