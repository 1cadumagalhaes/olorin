//! S1 task policy snapshots: capture on create, immutable refresh, replay.
//!
//! Every case owns a temporary SQLite file and drives the public storage API;
//! the assertions that need stored bytes use read-only SQL (`SELECT` only)
//! against that same file. Nothing here touches a shared or user-level
//! database, and no production code is exercised beyond its public surface.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::error::ErrorCode;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{StageId, TaskId, WorkItemId};
use olorin::models::{
    ActorMetadata, ClaimStageRequest, CreateGraphTaskRequest, CreateTaskOutcome, CreateTaskRequest,
    CreateWorkItemRequest, StageGraphNodeSpec, StageGraphSpec, TaskPolicyRefreshOutcome,
    TaskPolicyRefreshRequest, TaskPolicySnapshotCapture,
};
use olorin::storage::Database;
use olorin::version::Version;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Sandbox, actor and key helpers
// ---------------------------------------------------------------------------

static NEXT: AtomicU64 = AtomicU64::new(0);

fn next() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "olorin-phase7-policy-{label}-{}-{}",
            std::process::id(),
            next()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch directory");
        Self { dir }
    }

    fn db_path(&self) -> PathBuf {
        self.dir.join("olorin.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn open(scratch: &Scratch) -> Database {
    Database::open_read_write(&scratch.db_path()).expect("database opens at schema v7")
}

fn actor() -> ActorMetadata {
    ActorMetadata::parse(
        "owner",
        Some("sess-policy".into()),
        Some("test-harness".into()),
    )
    .expect("valid actor")
}

fn key(label: &str) -> IdempotencyKey {
    IdempotencyKey::parse(&format!(
        "p7-policy-{label}-{}-{}",
        std::process::id(),
        next()
    ))
    .expect("valid idempotency key")
}

/// A deterministic lowercase SHA-256-shaped digest that still varies per seed.
fn config_digest(seed: &str) -> String {
    let mut out = String::with_capacity(64);
    for (index, byte) in seed.bytes().cycle().take(64).enumerate() {
        let nibble = byte.wrapping_add(index as u8) % 16;
        out.push(char::from(b"0123456789abcdef"[nibble as usize]));
    }
    out
}

// ---------------------------------------------------------------------------
// Fixture builders (public API only)
// ---------------------------------------------------------------------------

fn graph() -> StageGraphSpec {
    StageGraphSpec {
        stages: vec![
            StageGraphNodeSpec {
                key: "build".into(),
                title: "Build".into(),
                description: None,
                required: true,
                assignee: None,
                approver: None,
                depends_on: Vec::new(),
            },
            StageGraphNodeSpec {
                key: "check".into(),
                title: "Check".into(),
                description: Some("Verify the build".into()),
                required: true,
                assignee: None,
                approver: None,
                depends_on: vec!["build".into()],
            },
        ],
        dependencies: Vec::new(),
    }
}

fn capture(template: &str, digest: &str) -> TaskPolicySnapshotCapture {
    TaskPolicySnapshotCapture {
        config_digest: digest.to_owned(),
        source_path: "/work/repo/.olorin/config.toml".into(),
        source_revision: Some("git:0123456789abcdef".into()),
        selected_template: template.into(),
        resolved_graph: serde_json::to_value(graph()).expect("graph serializes"),
        resolved_policy: json!({
            "workflow": template,
            "policy": {"required_verifiers": {"build": ["build"]}},
            "roles": {},
            "verifiers": {},
            "waiver_rules": [],
            "pinned_baselines": {},
            "stage_keys": ["build", "check"],
        }),
    }
}

fn create_work(db: &mut Database, label: &str) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: key(label),
        actor: actor(),
        title: "Policy snapshot work".into(),
        description: None,
        repository_ids: Vec::new(),
    })
    .expect("work item is created")
    .work_item
    .id
}

fn graph_request(
    idempotency_key: IdempotencyKey,
    work_item_id: WorkItemId,
    policy_snapshot: Option<TaskPolicySnapshotCapture>,
) -> CreateGraphTaskRequest {
    CreateGraphTaskRequest {
        idempotency_key,
        actor: actor(),
        work_item_id,
        title: "Policy snapshot task".into(),
        description: Some("Template graph task".into()),
        default_approver: None,
        policy_snapshot,
        graph: graph(),
    }
}

/// Create one template-selected graph task, the only create path a real
/// `.olorin/config.toml` selection can reach.
fn seeded_graph_task(
    db: &mut Database,
    label: &str,
    template: &str,
    digest: &str,
) -> CreateTaskOutcome {
    let work = create_work(db, label);
    db.create_graph_task(&graph_request(
        key(label),
        work,
        Some(capture(template, digest)),
    ))
    .expect("graph task with a policy snapshot is created")
}

fn refresh_request(
    idempotency_key: IdempotencyKey,
    task_id: TaskId,
    expected_version: i64,
    reason: &str,
    template: &str,
    digest: &str,
) -> TaskPolicyRefreshRequest {
    TaskPolicyRefreshRequest {
        idempotency_key,
        actor: actor(),
        task_id,
        expected_version: Version::new(expected_version).expect("positive version"),
        reason: reason.into(),
        policy_snapshot: capture(template, digest),
    }
}

// ---------------------------------------------------------------------------
// Read-only SQL assertions
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct SnapshotRow {
    revision: i64,
    config_digest: String,
    previous_config_digest: Option<String>,
    source_path: String,
    source_revision: Option<String>,
    selected_template: String,
    resolved_graph_json: String,
    resolved_policy_json: String,
    refresh_reason: Option<String>,
    captured_by_actor: String,
}

fn raw(db_path: &Path) -> Connection {
    Connection::open(db_path).expect("read-only assertion connection")
}

fn snapshot_rows(db_path: &Path, task: TaskId) -> Vec<SnapshotRow> {
    let conn = raw(db_path);
    let mut statement = conn
        .prepare(
            "SELECT revision, config_digest, previous_config_digest, source_path, \
             source_revision, selected_template, resolved_graph_json, resolved_policy_json, \
             refresh_reason, captured_by_actor FROM task_policy_snapshots \
             WHERE task_id = ?1 ORDER BY revision",
        )
        .expect("prepare snapshot read");
    let rows = statement
        .query_map(params![task.to_blob().to_vec()], |row| {
            Ok(SnapshotRow {
                revision: row.get(0)?,
                config_digest: row.get(1)?,
                previous_config_digest: row.get(2)?,
                source_path: row.get(3)?,
                source_revision: row.get(4)?,
                selected_template: row.get(5)?,
                resolved_graph_json: row.get(6)?,
                resolved_policy_json: row.get(7)?,
                refresh_reason: row.get(8)?,
                captured_by_actor: row.get(9)?,
            })
        })
        .expect("query snapshot rows");
    rows.collect::<Result<Vec<_>, _>>()
        .expect("decode snapshot rows")
}

fn snapshot_count(db_path: &Path) -> i64 {
    raw(db_path)
        .query_row("SELECT COUNT(*) FROM task_policy_snapshots", [], |row| {
            row.get(0)
        })
        .expect("snapshot count")
}

fn stored_task_version(db_path: &Path, task: TaskId) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT version FROM tasks WHERE id = ?1",
            params![task.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("stored task version")
}

fn receipt_count(db_path: &Path, key: &str) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT COUNT(*) FROM idempotency_keys WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .expect("receipt count")
}

fn stored_request_bytes(db_path: &Path, key: &str) -> Vec<u8> {
    raw(db_path)
        .query_row(
            "SELECT request_bytes FROM idempotency_keys WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .expect("stored canonical request bytes")
}

fn resolved_mapping(row: &SnapshotRow) -> BTreeMap<String, StageId> {
    let graph: Value = serde_json::from_str(&row.resolved_graph_json).expect("resolved graph JSON");
    serde_json::from_value(graph["stage_id_by_key"].clone()).expect("stage key mapping")
}

fn stage_title(outcome: &CreateTaskOutcome, stage: StageId) -> String {
    outcome
        .stages
        .iter()
        .find(|record| record.id == stage)
        .expect("stage belongs to the created task")
        .title
        .clone()
}

// ---------------------------------------------------------------------------
// Create paths
// ---------------------------------------------------------------------------

#[test]
fn graph_task_create_captures_revision_one_with_stage_key_mapping() {
    let scratch = Scratch::new("create-graph");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let digest = config_digest("graph-create");

    let outcome = seeded_graph_task(&mut db, "create-graph", "release", &digest);

    assert!(!outcome.replayed, "first call is a fresh mutation");
    assert_eq!(stored_task_version(&db_path, outcome.task.id), 1);
    assert_eq!(
        outcome.key_to_stage_id.keys().cloned().collect::<Vec<_>>(),
        vec!["build".to_owned(), "check".to_owned()],
        "graph creation reports both stage keys"
    );

    let summary = outcome
        .policy_snapshot
        .as_ref()
        .expect("create result carries the snapshot summary");
    assert_eq!(summary.revision, 1);
    assert_eq!(summary.config_digest, digest);
    assert_eq!(summary.selected_template, "release");
    assert_eq!(
        summary.id.to_string().len(),
        "psnap_".len() + 32 + 4,
        "policy snapshot ids use the entity-id prefix"
    );

    // `policy_snapshot` is part of the wire result; `replayed` never is.
    let wire = serde_json::to_value(&outcome).expect("outcome serializes");
    assert_eq!(wire["policy_snapshot"]["revision"], json!(1));
    assert_eq!(wire["policy_snapshot"]["config_digest"], json!(digest));
    assert!(wire.get("replayed").is_none());

    let rows = snapshot_rows(&db_path, outcome.task.id);
    assert_eq!(rows.len(), 1, "creation stores exactly one revision");
    let rows = &rows[0];
    assert_eq!(rows.revision, 1);
    assert_eq!(rows.config_digest, digest);
    assert_eq!(
        rows.previous_config_digest, None,
        "revision 1 has no previous"
    );
    assert_eq!(rows.refresh_reason, None, "creation is not a refresh");
    assert_eq!(rows.source_path, "/work/repo/.olorin/config.toml");
    assert_eq!(
        rows.source_revision.as_deref(),
        Some("git:0123456789abcdef")
    );
    assert_eq!(rows.selected_template, "release");
    assert_eq!(rows.captured_by_actor, "owner");

    // The stored graph carries both the resolved workflow and the complete
    // `stage_key -> stage_id` mapping (stages store no key column).
    let graph: Value = serde_json::from_str(&rows.resolved_graph_json).expect("graph JSON");
    assert_eq!(graph["graph"]["stages"][0]["key"], json!("build"));
    assert_eq!(graph["graph"]["stages"][1]["depends_on"], json!(["build"]));
    let mapping = resolved_mapping(rows);
    assert_eq!(mapping, outcome.key_to_stage_id);
    assert_eq!(mapping.len(), outcome.stages.len());
    assert_eq!(stage_title(&outcome, mapping["build"]), "Build");
    assert_eq!(stage_title(&outcome, mapping["check"]), "Check");

    let policy: Value = serde_json::from_str(&rows.resolved_policy_json).expect("policy JSON");
    assert_eq!(policy["workflow"], json!("release"));
    assert_eq!(policy["pinned_baselines"], json!({}));
}

#[test]
fn plain_task_create_captures_revision_one_without_stages() {
    let scratch = Scratch::new("create-plain");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let digest = config_digest("plain-create");
    let work = create_work(&mut db, "create-plain");

    let outcome = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key("create-plain"),
            actor: actor(),
            work_item_id: work,
            title: "Policy snapshot task".into(),
            description: None,
            simple: false,
            default_approver: None,
            policy_snapshot: Some(capture("release", &digest)),
        })
        .expect("plain task with a policy snapshot is created");

    let summary = outcome
        .policy_snapshot
        .as_ref()
        .expect("plain create also reports the snapshot");
    assert_eq!(summary.revision, 1);
    assert_eq!(summary.config_digest, digest);

    let rows = snapshot_rows(&db_path, outcome.task.id);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].revision, 1);
    assert_eq!(resolved_mapping(&rows[0]), BTreeMap::new());
    assert_eq!(stored_task_version(&db_path, outcome.task.id), 1);
}

#[test]
fn exact_graph_create_replay_stores_no_duplicate_snapshot() {
    let scratch = Scratch::new("create-replay");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let digest = config_digest("create-replay");
    let work = create_work(&mut db, "create-replay");
    let request = graph_request(
        key("create-replay"),
        work,
        Some(capture("release", &digest)),
    );
    let receipt = request.idempotency_key.as_str().to_owned();

    let first = db.create_graph_task(&request).expect("first create");
    let second = db.create_graph_task(&request).expect("replayed create");

    assert!(!first.replayed);
    assert!(second.replayed, "the same key and bytes replay");
    assert_eq!(second.task.id, first.task.id);
    assert_eq!(second.key_to_stage_id, first.key_to_stage_id);
    let first_snapshot = first.policy_snapshot.expect("first snapshot");
    let second_snapshot = second.policy_snapshot.expect("replayed snapshot");
    assert_eq!(second_snapshot.id, first_snapshot.id);
    assert_eq!(second_snapshot.revision, 1);

    assert_eq!(snapshot_count(&db_path), 1, "replay adds no revision");
    assert_eq!(
        receipt_count(&db_path, &receipt),
        1,
        "one receipt, one outcome"
    );
    assert_eq!(stored_task_version(&db_path, first.task.id), 1);
}

#[test]
fn snapshot_less_create_keeps_legacy_receipt_bytes_and_writes_no_snapshot() {
    let scratch = Scratch::new("create-legacy");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let work = create_work(&mut db, "create-legacy");
    let request = graph_request(key("create-legacy"), work, None);
    let receipt = request.idempotency_key.as_str().to_owned();

    let outcome = db
        .create_graph_task(&request)
        .expect("snapshot-less create");
    assert!(outcome.policy_snapshot.is_none());
    assert_eq!(snapshot_count(&db_path), 0, "no snapshot is fabricated");

    let bytes = stored_request_bytes(&db_path, &receipt);
    let canonical: Value = serde_json::from_slice(&bytes).expect("canonical request JSON");
    assert!(
        canonical.get("policy_snapshot").is_none(),
        "a `None` snapshot is omitted so pre-v0.4 receipts keep their exact bytes"
    );
    assert_eq!(canonical["operation"], json!("task.create"));
    assert_eq!(canonical["graph"]["stages"][0]["key"], json!("build"));
}

// ---------------------------------------------------------------------------
// Refresh
// ---------------------------------------------------------------------------
#[test]
fn refresh_creates_revision_two_with_previous_digest_and_one_version_bump() {
    let scratch = Scratch::new("refresh");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let first_digest = config_digest("refresh-one");
    let second_digest = config_digest("refresh-two");
    let created = seeded_graph_task(&mut db, "refresh", "release", &first_digest);
    let task = created.task.id;
    let original_mapping = created.key_to_stage_id.clone();

    let outcome: TaskPolicyRefreshOutcome = db
        .refresh_task_policy(&refresh_request(
            key("refresh"),
            task,
            1,
            "workflow policy changed",
            "release",
            &second_digest,
        ))
        .expect("refresh succeeds on a quiet task");

    assert!(!outcome.replayed);
    assert_eq!(outcome.task_id, task);
    assert_eq!(outcome.task_version.get(), 2, "exactly one version bump");
    assert_eq!(outcome.previous_revision, Some(1));
    assert_eq!(
        outcome.previous_config_digest.as_deref(),
        Some(first_digest.as_str())
    );
    assert_eq!(outcome.policy_snapshot.revision, 2);
    assert_eq!(outcome.policy_snapshot.config_digest, second_digest);

    let rows = snapshot_rows(&db_path, task);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].revision, 1);
    assert_eq!(rows[0].previous_config_digest, None);
    assert_eq!(rows[1].revision, 2);
    assert_eq!(
        rows[1].previous_config_digest.as_deref(),
        Some(first_digest.as_str()),
        "revision 2 records the digest it superseded"
    );
    assert_eq!(rows[1].config_digest, second_digest);
    assert_eq!(
        rows[1].refresh_reason.as_deref(),
        Some("workflow policy changed")
    );
    assert_eq!(rows[1].selected_template, "release");
    assert_eq!(rows[1].source_path, "/work/repo/.olorin/config.toml");
    assert_eq!(stored_task_version(&db_path, task), 2);

    // The refresh re-derives the same `stage_key -> stage_id` mapping from the
    // existing task stages instead of minting new ones.
    assert_eq!(resolved_mapping(&rows[1]), original_mapping);
}

#[test]
fn exact_refresh_replay_returns_the_original_without_new_revision_or_bump() {
    let scratch = Scratch::new("refresh-replay");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let first_digest = config_digest("refresh-replay-one");
    let second_digest = config_digest("refresh-replay-two");
    let created = seeded_graph_task(&mut db, "refresh-replay", "release", &first_digest);
    let task = created.task.id;
    let request = refresh_request(
        key("refresh-replay"),
        task,
        1,
        "policy refreshed",
        "release",
        &second_digest,
    );
    let receipt = request.idempotency_key.as_str().to_owned();

    let first = db.refresh_task_policy(&request).expect("first refresh");
    let second = db.refresh_task_policy(&request).expect("replayed refresh");

    assert!(!first.replayed);
    assert!(second.replayed, "the same key and bytes replay");
    assert_eq!(second.task_version.get(), first.task_version.get());
    assert_eq!(second.policy_snapshot.id, first.policy_snapshot.id);
    assert_eq!(second.policy_snapshot.revision, 2);
    assert_eq!(second.previous_revision, Some(1));
    assert_eq!(second.previous_config_digest, first.previous_config_digest);

    assert_eq!(snapshot_count(&db_path), 2, "replay adds no third revision");
    assert_eq!(
        stored_task_version(&db_path, task),
        2,
        "replay does not bump"
    );
    assert_eq!(receipt_count(&db_path, &receipt), 1);
}

#[test]
fn refresh_is_refused_while_a_claim_is_open() {
    let scratch = Scratch::new("refresh-open-claim");
    let mut db = open(&scratch);
    let db_path = scratch.db_path();
    let first_digest = config_digest("open-claim-one");
    let second_digest = config_digest("open-claim-two");
    let created = seeded_graph_task(&mut db, "open-claim", "release", &first_digest);
    let task = created.task.id;

    db.claim_stage(&ClaimStageRequest {
        idempotency_key: key("open-claim"),
        actor: actor(),
        stage_id: created.key_to_stage_id["build"],
        lease_ms: None,
        resume_blocked: false,
        resume_deferred: false,
    })
    .expect("an unassigned stage of an open task is claimable");
    assert_eq!(
        stored_task_version(&db_path, task),
        1,
        "claiming a stage does not advance the task version"
    );

    let request = refresh_request(
        key("open-claim-refresh"),
        task,
        1,
        "policy refreshed",
        "release",
        &second_digest,
    );
    let receipt = request.idempotency_key.as_str().to_owned();
    let error = db
        .refresh_task_policy(&request)
        .expect_err("an open claim refuses the refresh");

    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(error.code().exit_code(), 5);
    assert_eq!(
        error.details().get("reason"),
        Some(&json!("task_has_open_claims"))
    );
    assert_eq!(
        error.details().get("task_id"),
        Some(&json!(task.to_string()))
    );

    let rows = snapshot_rows(&db_path, task);
    assert_eq!(rows.len(), 1, "the refusal wrote no revision");
    assert_eq!(rows[0].revision, 1);
    assert_eq!(rows[0].config_digest, first_digest);
    assert_eq!(stored_task_version(&db_path, task), 1);
    assert_eq!(
        receipt_count(&db_path, &receipt),
        0,
        "no receipt for a failure"
    );
    assert_eq!(snapshot_count(&db_path), 1);
}

// ---------------------------------------------------------------------------
// S1 CLI surface: `task create --template` and `task policy refresh`
// ---------------------------------------------------------------------------

#[path = "phase7_support/mod.rs"]
mod support;

mod s1_cli {
    use super::support::{CONFIG_NO_BASELINE, Fixture};

    fn work(fixture: &Fixture) -> String {
        let registered = fixture.register();
        let repository = registered["result"]["repository"]["id"]
            .as_str()
            .expect("repository id")
            .to_owned();
        let work = fixture.json(&[
            "work",
            "create",
            "--title",
            "CLI policy work",
            "--repository",
            &repository,
            "--idempotency-key",
            "cli-work",
            "--actor",
            "owner",
        ]);
        work["result"]["work_item"]["id"]
            .as_str()
            .expect("work id")
            .to_owned()
    }

    #[test]
    fn task_create_template_resolves_the_workflow_through_the_cli() {
        let fixture = Fixture::new("s1-cli-create", CONFIG_NO_BASELINE);
        let work_id = work(&fixture);
        let task = fixture.json(&[
            "task",
            "create",
            "--work",
            &work_id,
            "--title",
            "templated",
            "--template",
            "standard",
            "--path",
            fixture.repo.to_str().expect("utf8"),
            "--idempotency-key",
            "cli-template-create",
            "--actor",
            "owner",
        ]);
        assert_eq!(
            task["result"]["policy_snapshot"]["selected_template"],
            "standard"
        );
        assert_eq!(task["result"]["policy_snapshot"]["revision"], 1);
        assert!(task["result"]["key_to_stage_id"]["verify"].is_string());

        let (code, error) = fixture.json_failure(&[
            "task",
            "create",
            "--work",
            &work_id,
            "--title",
            "bad template",
            "--template",
            "ghost",
            "--path",
            fixture.repo.to_str().expect("utf8"),
            "--idempotency-key",
            "cli-template-unknown",
            "--actor",
            "owner",
        ]);
        assert_eq!(code, 2);
        assert_eq!(error["error"]["code"], "usage");
        assert_eq!(error["error"]["details"]["reason"], "unknown_template");
    }

    #[test]
    fn task_policy_refresh_returns_the_frozen_top_level_shape_and_replays() {
        let fixture = Fixture::new("s1-cli-refresh", CONFIG_NO_BASELINE);
        let work_id = work(&fixture);
        let task = fixture.json(&[
            "task",
            "create",
            "--work",
            &work_id,
            "--title",
            "refresh through CLI",
            "--template",
            "standard",
            "--path",
            fixture.repo.to_str().expect("utf8"),
            "--idempotency-key",
            "cli-refresh-create",
            "--actor",
            "owner",
        ]);
        let task_id = task["result"]["task"]["id"].as_str().expect("task id");
        let args = [
            "task",
            "policy",
            "refresh",
            task_id,
            "--expected-version",
            "1",
            "--reason",
            "refresh",
            "--template",
            "standard",
            "--path",
            fixture.repo.to_str().expect("utf8"),
            "--idempotency-key",
            "cli-refresh",
            "--actor",
            "owner",
        ];
        let first = fixture.json(&args);
        let result = &first["result"];
        assert_eq!(result["task_id"], task_id);
        assert_eq!(result["task_version"], 2);
        assert_eq!(result["previous_revision"], 1);
        assert_eq!(result["policy_snapshot"]["revision"], 2);
        assert_eq!(result["policy_snapshot"]["selected_template"], "standard");
        assert!(result["previous_config_digest"].is_string());
        assert!(result["captured_at_ms"].is_number());
        assert!(result.get("outcome").is_none(), "no extra result wrapper");
        let second = fixture.json(&args);
        assert_eq!(second, first, "same key and bytes replay byte-identically");
    }
}

mod s2 {
    use super::support::{CONFIG_NO_BASELINE, Fixture, sarif};
    use serde_json::Value;

    struct Flow {
        stage: String,
        claim: String,
        generation: i64,
        attempt: String,
    }

    fn make_flow(fixture: &Fixture) -> Flow {
        let task = fixture.make_task("standard");
        let stage = task["result"]["stages"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let claim = fixture.claim(&stage);
        Flow {
            stage,
            claim: claim["result"]["claim"]["id"].as_str().unwrap().to_owned(),
            generation: claim["result"]["claim"]["generation"].as_i64().unwrap(),
            attempt: claim["result"]["claim"]["attempt_id"]
                .as_str()
                .unwrap()
                .to_owned(),
        }
    }

    fn submit(fixture: &Fixture, flow: &Flow, key: &str) -> (i32, Value) {
        fixture.evidence(&flow.attempt);
        let generation = flow.generation.to_string();
        let output = fixture.run(&[
            "stage",
            "submit",
            &flow.stage,
            "--claim-id",
            &flow.claim,
            "--generation",
            &generation,
            "--outcome",
            "succeeded",
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ]);
        (
            output.status.code().unwrap(),
            serde_json::from_slice(&output.stdout).unwrap(),
        )
    }

    fn assert_run(fixture: &Fixture, flow: &Flow, key: &str, class: &str, explore: bool) {
        let generation = flow.generation.to_string();
        let mut args = vec![
            "verify",
            "assert",
            "scan",
            "--stage",
            &flow.stage,
            "--claim-id",
            &flow.claim,
            "--generation",
            &generation,
            "--outcome",
            "passed",
            "--reason",
            "asserted",
            "--class",
            class,
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ];
        if explore {
            args.push("--exploration-complete");
        }
        fixture.json(&args);
    }

    fn import_run(fixture: &Fixture, flow: &Flow, key: &str, text: &str) {
        let report = fixture.write_report(&format!("{key}.sarif"), text);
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
        );
    }

    #[test]
    fn imported_bounded_check_cannot_meet_an_inductive_proof_requirement() {
        let config = CONFIG_NO_BASELINE
            .replace(
                "[workflows.standard.policy.required_verifiers]",
                "[workflows.standard.policy.minimum_class]\nscan = \"inductive_proof\"\n\
                 [workflows.standard.policy.required_verifiers]",
            )
            .replace(
                "[verifiers.scan]\nargv",
                "[verifiers.scan]\nverification_class = \"bounded_check\"\nargv",
            );
        let fixture = Fixture::new("policy-proof-floor", &config);
        fixture.register();
        let flow = make_flow(&fixture);
        import_run(&fixture, &flow, "proof-floor-import", &sarif(&[]));
        let (code, document) = submit(&fixture, &flow, "proof-floor-submit");
        assert_eq!(code, 5);
        assert_eq!(
            document["error"]["details"]["reason"],
            "verification_class_insufficient"
        );
    }

    #[test]
    fn provenance_must_be_allowed_by_the_snapshot() {
        let config = CONFIG_NO_BASELINE.replace("allow_import = [\"scan\"]\n", "");
        let fixture = Fixture::new("policy-provenance", &config);
        fixture.register();
        let flow = make_flow(&fixture);
        import_run(&fixture, &flow, "prov-run", &sarif(&[]));
        let (code, document) = submit(&fixture, &flow, "prov-submit");
        assert_eq!(code, 5);
        assert_eq!(
            document["error"]["details"]["reason"],
            "provenance_not_allowed"
        );
    }

    #[test]
    fn class_floor_and_exploration_completeness_are_enforced() {
        let config = CONFIG_NO_BASELINE.replace(
            "[workflows.standard.policy.required_verifiers]",
            "[workflows.standard.policy.minimum_class]\nscan = \"bounded_check\"\n\
             [workflows.standard.policy.required_verifiers]",
        );
        let fixture = Fixture::new("policy-class", &config);
        fixture.register();
        let flow = make_flow(&fixture);
        assert_run(&fixture, &flow, "class-assert", "command", false);
        let (code, document) = submit(&fixture, &flow, "class-submit");
        assert_eq!(code, 5);
        assert_eq!(
            document["error"]["details"]["reason"],
            "verification_class_insufficient"
        );

        let config = CONFIG_NO_BASELINE.replace(
            "[workflows.standard.policy.required_verifiers]",
            "require_exploration_complete = [\"scan\"]\n\
             [workflows.standard.policy.required_verifiers]",
        );
        let fixture = Fixture::new("policy-explore", &config);
        fixture.register();
        let flow = make_flow(&fixture);
        assert_run(&fixture, &flow, "explore-assert", "command", false);
        let (code, document) = submit(&fixture, &flow, "explore-submit");
        assert_eq!(code, 5);
        assert_eq!(
            document["error"]["details"]["reason"],
            "exploration_incomplete"
        );
    }

    #[test]
    fn a_matching_active_waiver_wins_after_the_run_predicate_fails() {
        let fixture = Fixture::new("policy-waiver", CONFIG_NO_BASELINE);
        fixture.register();
        let task = fixture.make_task("standard");
        let task_id = task["result"]["task"]["id"].as_str().unwrap().to_owned();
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
        fixture.json(&[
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
            "approved",
            "--permanent",
            "--idempotency-key",
            "waiver-policy",
            "--actor",
            "owner",
        ]);
        fixture.evidence(&attempt);
        let generation = generation.to_string();
        let submitted = fixture.json(&[
            "stage",
            "submit",
            &stage_id,
            "--claim-id",
            &claim_id,
            "--generation",
            &generation,
            "--outcome",
            "succeeded",
            "--idempotency-key",
            "waiver-submit",
            "--actor",
            "owner",
        ]);
        assert_eq!(
            submitted["result"]["attempt"]["state"]["lifecycle"],
            "submitted"
        );
    }

    #[test]
    fn a_newer_failure_is_never_overridden_by_an_older_pass() {
        let fixture = Fixture::new("policy-latest", CONFIG_NO_BASELINE);
        fixture.register();
        let flow = make_flow(&fixture);
        import_run(&fixture, &flow, "latest-pass", &sarif(&[]));
        let failed = serde_json::json!({
            "version": "2.1.0",
            "runs": [{
                "tool": {"driver": {"name": "scan"}},
                "invocations": [{"executionSuccessful": false}],
                "results": []
            }]
        })
        .to_string();
        import_run(&fixture, &flow, "latest-fail", &failed);
        let (code, document) = submit(&fixture, &flow, "latest-submit");
        assert_eq!(code, 5);
        assert_eq!(
            document["error"]["details"]["reason"],
            "verification_required"
        );
    }
}
