//! S2 baselines: append-only revisions, refusals and four-state deltas.

#[path = "phase7_support/mod.rs"]
mod support;

use serde_json::{Value, json};
use support::{CONFIG_BASELINE, Fixture};

fn sarif_fingerprinted(results: &[(&str, &str, u32)]) -> String {
    let results: Vec<Value> = results
        .iter()
        .map(|(rule, path, line)| {
            json!({
                "ruleId": rule,
                "level": "error",
                "message": {"text": "finding"},
                "partialFingerprints": {"olorin/v1": format!("{rule}:{path}")},
                "locations": [{"physicalLocation": {
                    "artifactLocation": {"uri": path},
                    "region": {"startLine": line}
                }}]
            })
        })
        .collect();
    json!({
        "version": "2.1.0",
        "runs": [{
            "tool": {"driver": {"name": "scan", "semanticVersion": "1.0"}},
            "invocations": [{"executionSuccessful": true}],
            "results": results
        }]
    })
    .to_string()
}

fn set_baseline(fixture: &Fixture, run: &str, key: &str) -> Value {
    fixture.json(&[
        "verify",
        "baseline",
        "set",
        "scan",
        "--run",
        run,
        "--reason",
        "pin legacy findings",
        "--idempotency-key",
        key,
        "--actor",
        "owner",
    ])
}

fn baseline_show(fixture: &Fixture) -> Value {
    fixture.json(&["verify", "baseline", "show", "scan"])
}

#[test]
fn revisions_are_append_only_and_monotonic() {
    let fixture = Fixture::new("baseline-revisions", CONFIG_BASELINE);
    fixture.register();
    let report = fixture.write_report("clean.sarif", &sarif_fingerprinted(&[]));
    let first = fixture.import(&report, "sarif", &[], "baseline-run-1");
    let first_id = first["result"]["verification_run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let set = set_baseline(&fixture, &first_id, "baseline-set-1");
    assert_eq!(set["result"]["verification_baseline"]["revision"], 1);

    let second_id = first["result"]["verification_run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    set_baseline(&fixture, &second_id, "baseline-set-2");
    assert_eq!(
        baseline_show(&fixture)["result"]["verification_baseline"]["revision"],
        2
    );
    let list = fixture.json(&["verify", "list"]);
    assert!(!list["result"]["runs"].as_array().unwrap().is_empty());
}

#[test]
fn ineligible_runs_never_seed_and_leave_baseline_byte_identical() {
    let fixture = Fixture::new("baseline-refusals", CONFIG_BASELINE);
    fixture.register();
    let clean = fixture.write_report("clean.sarif", &sarif_fingerprinted(&[]));
    let run = fixture.import(&clean, "sarif", &[], "baseline-good");
    let run_id = run["result"]["verification_run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    set_baseline(&fixture, &run_id, "baseline-good-set");
    let before = baseline_show(&fixture);

    let failed = fixture.write_report(
        "failed.sarif",
        &json!({"version":"2.1.0","runs":[{"tool":{"driver":{"name":"scan"}},"invocations":[{"executionSuccessful":false}],"results":[]}]}).to_string(),
    );
    let failed_run = fixture.import(&failed, "sarif", &[], "baseline-failed");
    let failed_id = failed_run["result"]["verification_run"]["id"]
        .as_str()
        .unwrap();
    let (code, document) = fixture.json_failure(&[
        "verify",
        "baseline",
        "set",
        "scan",
        "--run",
        failed_id,
        "--reason",
        "no",
        "--idempotency-key",
        "baseline-failed-set",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 5);
    assert_eq!(
        document["error"]["details"]["reason"],
        "baseline_run_ineligible"
    );

    let truncated = fixture.write_report("truncated.sarif", "{");
    let truncated_run = fixture.import(&truncated, "sarif", &[], "baseline-truncated");
    let truncated_id = truncated_run["result"]["verification_run"]["id"]
        .as_str()
        .unwrap();
    let (code, document) = fixture.json_failure(&[
        "verify",
        "baseline",
        "set",
        "scan",
        "--run",
        truncated_id,
        "--reason",
        "no",
        "--idempotency-key",
        "baseline-truncated-set",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 5);
    assert_eq!(
        document["error"]["details"]["reason"],
        "baseline_run_ineligible"
    );

    assert_eq!(baseline_show(&fixture), before);
}

#[test]
fn ten_diagnostic_mutation_is_nine_unchanged_one_fixed_one_new() {
    let fixture = Fixture::new("baseline-delta", CONFIG_BASELINE);
    fixture.register();
    let baseline: Vec<(&str, &str, u32)> = vec![
        ("R", "src/a.rs", 1),
        ("R", "src/b.rs", 2),
        ("R", "src/c.rs", 3),
        ("R", "src/d.rs", 4),
        ("R", "src/e.rs", 5),
        ("R", "src/f.rs", 6),
        ("R", "src/g.rs", 7),
        ("R", "src/h.rs", 8),
        ("R", "src/i.rs", 9),
        ("R", "src/j.rs", 10),
    ];
    let report = fixture.write_report("baseline.sarif", &sarif_fingerprinted(&baseline));
    let imported = fixture.import(&report, "sarif", &[], "delta-baseline-run");
    let run_id = imported["result"]["verification_run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    set_baseline(&fixture, &run_id, "delta-baseline-set");

    let mut current = baseline[..3].to_vec();
    current.extend_from_slice(&baseline[4..]); // d removed -> fixed
    current.push(("R", "src/new.rs", 11)); // new
    let report = fixture.write_report("current.sarif", &sarif_fingerprinted(&current));
    let imported = fixture.import(&report, "sarif", &[], "delta-current-run");
    let run = &imported["result"]["verification_run"];
    let delta = &run["baseline_delta"];
    assert_eq!(delta["unchanged"], 9);
    assert_eq!(delta["fixed"], 1);
    assert_eq!(delta["new"], 1);
    assert_eq!(delta["reintroduced"], 0);
    assert_eq!(delta["stable_identity"], true);
    // Legacy grandfathering: a policy-failing but complete scan may still seed.
    let run_id = run["id"].as_str().unwrap().to_owned();
    let seeded = set_baseline(&fixture, &run_id, "delta-current-set");
    assert_eq!(seeded["result"]["verification_baseline"]["revision"], 2);
}

#[test]
fn identity_without_fingerprints_is_insufficient() {
    let fixture = Fixture::new("baseline-identity", CONFIG_BASELINE);
    fixture.register();
    let baseline = vec![("R", "src/a.rs", 1)];
    let report = fixture.write_report("baseline.sarif", &support::sarif(&baseline));
    let imported = fixture.import(&report, "sarif", &[], "identity-baseline");
    let run_id = imported["result"]["verification_run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    set_baseline(&fixture, &run_id, "identity-baseline-set");

    let current = vec![("R", "src/a.rs", 1), ("R", "src/b.rs", 2)];
    let report = fixture.write_report("current.sarif", &support::sarif(&current));
    let imported = fixture.import(&report, "sarif", &[], "identity-current");
    let delta = &imported["result"]["verification_run"]["baseline_delta"];
    assert_eq!(delta["stable_identity"], false);
    assert_eq!(delta["new"], 1);
}
