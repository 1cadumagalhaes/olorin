//! S2 waivers: allowed-rule digest, scope matching, expiry and revocation.

#[path = "phase7_support/mod.rs"]
mod support;

use support::{CONFIG_NO_BASELINE, Fixture};

fn task_ids(task: &serde_json::Value) -> (String, String) {
    let result = &task["result"];
    let task_id = result["task"]["id"].as_str().expect("task id").to_owned();
    let stage_id = result["stages"][0]["id"]
        .as_str()
        .expect("stage id")
        .to_owned();
    (task_id, stage_id)
}

#[test]
fn allowed_rule_digest_grant_list_and_revoke() {
    let fixture = Fixture::new("waivers-flow", CONFIG_NO_BASELINE);
    fixture.register();
    let task = fixture.make_task("standard");
    let (task_id, stage_id) = task_ids(&task);
    let grant = fixture.json(&[
        "verify",
        "waiver",
        "add",
        "scan",
        "--task",
        &task_id,
        "--stage",
        &stage_id,
        "--scope",
        "repo",
        "--reason",
        "legacy debt",
        "--permanent",
        "--idempotency-key",
        "waiver-add-1",
        "--actor",
        "owner",
    ]);
    let waiver = &grant["result"]["verification_waiver"];
    let digest = waiver["config_rule_digest"].as_str().expect("digest");
    assert_eq!(digest.len(), 64);
    assert!(digest.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(waiver["permanent"], true);
    let waiver_id = waiver["id"].as_str().unwrap().to_owned();

    let list = fixture.json(&["verify", "waiver", "list"]);
    assert_eq!(list["result"]["waivers"].as_array().unwrap().len(), 1);

    let revoke = fixture.json(&[
        "verify",
        "waiver",
        "revoke",
        &waiver_id,
        "--reason",
        "debt paid",
        "--idempotency-key",
        "waiver-revoke-1",
        "--actor",
        "owner",
    ]);
    assert!(revoke["result"]["verification_waiver"]["revoked_at_ms"].is_number());
    let active = fixture.json(&["verify", "waiver", "list"]);
    assert!(active["result"]["waivers"].as_array().unwrap().is_empty());
    let all = fixture.json(&["verify", "waiver", "list", "--include-revoked"]);
    assert_eq!(all["result"]["waivers"].as_array().unwrap().len(), 1);
}

#[test]
fn undeclared_scope_and_past_expiry_are_refused() {
    let fixture = Fixture::new("waivers-refused", CONFIG_NO_BASELINE);
    fixture.register();
    let task = fixture.make_task("standard");
    let (task_id, _) = task_ids(&task);

    let (code, document) = fixture.json_failure(&[
        "verify",
        "waiver",
        "add",
        "scan",
        "--task",
        &task_id,
        "--scope",
        "other",
        "--reason",
        "not allowed",
        "--permanent",
        "--idempotency-key",
        "waiver-scope-bad",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 5);
    assert_eq!(document["error"]["details"]["reason"], "waiver_not_allowed");

    let (code, _document) = fixture.json_failure(&[
        "verify",
        "waiver",
        "add",
        "scan",
        "--task",
        &task_id,
        "--scope",
        "repo",
        "--reason",
        "expired",
        "--expires-at",
        "2000-01-01T00:00:00Z",
        "--idempotency-key",
        "waiver-expired-bad",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 2);
}

#[test]
fn rule_with_required_expiry_rejects_permanent_waivers() {
    let config = CONFIG_NO_BASELINE.replace(
        "require_expiry = false\nallow_permanent = true",
        "require_expiry = true\nallow_permanent = false",
    );
    let fixture = Fixture::new("waivers-expiry", &config);
    fixture.register();
    let task = fixture.make_task("standard");
    let (task_id, _) = task_ids(&task);
    let (code, document) = fixture.json_failure(&[
        "verify",
        "waiver",
        "add",
        "scan",
        "--task",
        &task_id,
        "--scope",
        "repo",
        "--reason",
        "permanent not allowed",
        "--permanent",
        "--idempotency-key",
        "waiver-permanent-bad",
        "--actor",
        "owner",
    ]);
    assert_eq!(code, 5);
    assert_eq!(document["error"]["details"]["reason"], "waiver_not_allowed");
}
