//! Schema-v7 migration and constraint coverage (v0.4 frozen contract).
//!
//! The v7 migration is additive: fresh v0 and populated v1…v6 fixtures reach
//! v7; the final step creates four tables and eleven indexes, touches no legacy
//! row, no legacy `CREATE TABLE` text and no idempotency receipt, and writes
//! `PRAGMA user_version = 7` only after every object exists. This target proves
//! that promise and the SQLite-level refusals the frozen DDL relies on:
//!
//! 1. populated v1…v6 fixtures (built by driving this binary's own write path,
//!    then dropping later-version tables) migrate to v7 with identical legacy
//!    row counts; the v6 case also proves identical legacy table DDL;
//! 2. the frozen inventory is 28 owned tables and exactly 15 v7 objects;
//! 3. every v7 table is `STRICT` and refuses mis-typed values;
//! 4. malformed digests, lifecycle/eligibility contradictions, and unknown
//!    class/provenance/freshness/outcome/policy-verdict enums are refused;
//! 5. a colliding v6 table name refuses the migration with no version and no
//!    object change, and a failing `CREATE` inside the v7 DDL rolls the whole
//!    migration back.
//!
//! Every test owns a unique scratch directory under the temporary directory;
//! no fixture is a copy of the developer's real state database and nothing is
//! written outside the scratch directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::error::ErrorCode;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{AttemptId, ClaimId, RepositoryId, StageId, TaskId};
use olorin::models::{
    ActorMetadata, AddEvidenceRequest, CreateSimpleClaimedTaskRequest, CreateWorkItemRequest,
    EvidenceTarget, GitLocation, PhysicalGitContext, RegisterRepositoryRequest,
};
use olorin::storage::{Database, SCHEMA_VERSION};
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};

/// Every table in the frozen v6 schema, in creation order.
const V6_TABLES: [&str; 24] = [
    "repositories",
    "repository_remotes",
    "worktrees",
    "idempotency_keys",
    "work_items",
    "work_item_repositories",
    "tasks",
    "task_editors",
    "stages",
    "stage_dependencies",
    "task_closures",
    "stage_assignments",
    "stage_supersessions",
    "attempts",
    "claims",
    "findings",
    "evidence",
    "external_refs",
    "worktree_work_item_bindings",
    "stage_deferrals",
    "task_deferrals",
    "attempt_blockers",
    "attempt_evidence_waivers",
    "evidence_artifacts",
];

/// The four tables the additive v7 migration creates, in DDL order.
const V7_TABLES: [&str; 4] = [
    "task_policy_snapshots",
    "verification_runs",
    "verification_waivers",
    "verification_baselines",
];

/// Every object (table or index) introduced by v7, in DDL order.
const V7_OBJECT_NAMES: [&str; 15] = [
    "task_policy_snapshots",
    "task_policy_snapshots_config",
    "task_policy_snapshots_source",
    "verification_runs",
    "verification_runs_repo_verifier",
    "verification_runs_task",
    "verification_runs_attempt",
    "verification_runs_claim_generation",
    "verification_runs_artifact_sha256",
    "verification_runs_running",
    "verification_waivers",
    "verification_waivers_scope",
    "verification_waivers_active_expiry",
    "verification_baselines",
    "verification_baselines_run",
];

/// Every table this binary owns at v7 (the v6 list plus the four v7 tables).
const OWNED_TABLES: [&str; 28] = [
    "repositories",
    "repository_remotes",
    "worktrees",
    "idempotency_keys",
    "work_items",
    "work_item_repositories",
    "tasks",
    "task_editors",
    "stages",
    "stage_dependencies",
    "task_closures",
    "stage_assignments",
    "stage_supersessions",
    "attempts",
    "claims",
    "findings",
    "evidence",
    "external_refs",
    "worktree_work_item_bindings",
    "stage_deferrals",
    "task_deferrals",
    "attempt_blockers",
    "attempt_evidence_waivers",
    "evidence_artifacts",
    "task_policy_snapshots",
    "verification_runs",
    "verification_waivers",
    "verification_baselines",
];

// ---------------------------------------------------------------------------
// Scratch databases and raw inspection
// ---------------------------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "olorin-phase7-schema-{label}-{}-{unique}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }

    fn db_path(&self) -> PathBuf {
        self.path.join("olorin.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn raw(db_path: &Path) -> Connection {
    Connection::open(db_path).expect("raw connection")
}

/// A raw connection with foreign-key enforcement on, as every write path runs.
fn enforced(db_path: &Path) -> Connection {
    let conn = raw(db_path);
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");
    conn
}

fn user_version(db_path: &Path) -> i64 {
    raw(db_path)
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version")
}

fn objects(db_path: &Path, kind: &str) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .expect("prepare object list");
    statement
        .query_map(rusqlite::params![kind], |row| row.get::<_, String>(0))
        .expect("query object list")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect object list")
}

fn table_names(db_path: &Path) -> Vec<String> {
    objects(db_path, "table")
}

fn index_names(db_path: &Path) -> Vec<String> {
    objects(db_path, "index")
}

fn object_kind(db_path: &Path, name: &str) -> Option<String> {
    raw(db_path)
        .query_row(
            "SELECT type FROM sqlite_master WHERE name = ?1 AND name NOT LIKE 'sqlite_%'",
            rusqlite::params![name],
            |row| row.get::<_, String>(0),
        )
        .ok()
}

fn table_sql(db_path: &Path, table: &str) -> String {
    raw(db_path)
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
            rusqlite::params![table],
            |row| row.get::<_, String>(0),
        )
        .expect("table DDL")
}

fn count(db_path: &Path, table: &str) -> i64 {
    raw(db_path)
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("row count")
}

/// Every row of a query as text, so "unchanged" is provable value by value.
fn dump(db_path: &Path, sql: &str) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn.prepare(sql).expect("prepare dump");
    let columns = statement.column_count();
    let mut rows = statement.query([]).expect("query dump");
    let mut dumped = Vec::new();
    while let Some(row) = rows.next().expect("dump row") {
        let mut parts = Vec::with_capacity(columns);
        for index in 0..columns {
            let value: Value = row.get(index).expect("dump column");
            parts.push(format!("{value:?}"));
        }
        dumped.push(parts.join(" | "));
    }
    dumped
}

fn snapshot(db_path: &Path, tables: &[&str]) -> Vec<(String, Vec<String>)> {
    tables
        .iter()
        .map(|table| {
            (
                (*table).to_owned(),
                dump(db_path, &format!("SELECT * FROM {table} ORDER BY rowid")),
            )
        })
        .collect()
}

fn sorted(names: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
    names.sort();
    names
}

/// Parent tables of every persisted foreign-key violation; empty is the goal.
fn foreign_key_violations(db_path: &Path) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn.prepare("PRAGMA foreign_key_check").expect("prepare");
    statement
        .query_map([], |row| {
            let child: String = row.get(0)?;
            let parent: String = row.get(2)?;
            Ok(format!("{child} -> {parent}"))
        })
        .expect("query foreign_key_check")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect foreign_key_check")
}

fn integrity_check(db_path: &Path) -> String {
    raw(db_path)
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity_check")
}

// ---------------------------------------------------------------------------
// Fixture: a genuinely populated database, then rolled back to schema v6
// ---------------------------------------------------------------------------

struct Seed {
    repository_id: RepositoryId,
    task_id: TaskId,
    stage_id: StageId,
    attempt_id: AttemptId,
    claim_id: ClaimId,
    generation: i64,
}

fn actor() -> ActorMetadata {
    ActorMetadata::parse("tester", Some("sess".into()), Some("codex".into())).expect("actor")
}

fn key(label: &str) -> IdempotencyKey {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    IdempotencyKey::parse(&format!(
        "p7-schema-{label}-{}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("idempotency key")
}

fn worktree_context(label: &str) -> PhysicalGitContext {
    let root = std::env::temp_dir().join(format!(
        "olorin-phase7-repo-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default()
    ));
    let root_text = root.display().to_string();
    let git_dir = format!("{root_text}/.git");
    PhysicalGitContext {
        input_path: root_text.clone(),
        location: GitLocation::Worktree {
            root: root_text,
            git_dir: git_dir.clone(),
            git_common_dir: git_dir,
            linked: false,
            branch: Some("main".into()),
            head_commit: None,
        },
        remotes: Vec::new(),
    }
}

/// Drive the public write path so the fixture holds real tasks, stages,
/// attempts, claims, evidence and idempotency receipts.
fn populate(db_path: &Path) -> Seed {
    let mut db = Database::open_read_write(db_path).expect("create populated database");
    let repository = db
        .register_repository(&RegisterRepositoryRequest {
            idempotency_key: key("repo"),
            actor: actor(),
            context: worktree_context("seed"),
        })
        .expect("repo.register")
        .repository;
    let work_item = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work"),
            actor: actor(),
            title: "Phase 7 fixture work".into(),
            description: Some("Seeded work item".into()),
            repository_ids: vec![repository.id],
        })
        .expect("work.create")
        .work_item;
    let created = db
        .create_simple_claimed_task(&CreateSimpleClaimedTaskRequest {
            idempotency_key: key("task"),
            actor: actor(),
            work_item_id: work_item.id,
            title: "Phase 7 fixture task".into(),
            description: None,
            lease_ms: None,
        })
        .expect("task.create --simple --claim");
    let claim = created.initial_claim.expect("initial claim");
    db.add_evidence(&AddEvidenceRequest {
        idempotency_key: key("evidence"),
        actor: actor(),
        target: EvidenceTarget::Attempt {
            attempt_id: claim.attempt.id,
        },
        kind: "note".into(),
        reference: None,
        inline_text: Some("v6 evidence preserved by the v7 migration".into()),
        description: Some("preserved".into()),
        source: Some("unit".into()),
        artifact: None,
        sha256: None,
        media_type: None,
    })
    .expect("evidence.add");
    Seed {
        repository_id: repository.id,
        task_id: created.task.id,
        stage_id: created.stages[0].id,
        attempt_id: claim.attempt.id,
        claim_id: claim.claim.id,
        generation: claim.claim.generation.get(),
    }
}

/// Remove exactly the objects v6 could not hold and record `user_version = 6`.
fn strip_v7(db_path: &Path) {
    raw(db_path)
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS verification_baselines;
             DROP TABLE IF EXISTS verification_waivers;
             DROP TABLE IF EXISTS verification_runs;
             DROP TABLE IF EXISTS task_policy_snapshots;
             PRAGMA user_version = 6;",
        )
        .expect("downgrade fixture to v6");
    assert_eq!(user_version(db_path), 6);
    assert_eq!(
        table_names(db_path),
        sorted(&V6_TABLES),
        "the v6 fixture holds only its 24 tables"
    );
}

fn populated_v6(label: &str) -> (Scratch, PathBuf, Seed) {
    let scratch = Scratch::new(label);
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    strip_v7(&db_path);
    (scratch, db_path, seed)
}

fn table_introduced_version(table: &str) -> i64 {
    if V7_TABLES.contains(&table) {
        return 7;
    }
    let index = V6_TABLES
        .iter()
        .position(|candidate| *candidate == table)
        .expect("owned table has an introduction version");
    match index {
        0..=3 => 1,
        4..=9 => 2,
        10..=14 => 3,
        15..=18 => 4,
        19..=20 => 5,
        21..=23 => 6,
        _ => unreachable!("V6_TABLES has 24 entries"),
    }
}

fn tables_at_version(version: i64) -> Vec<&'static str> {
    OWNED_TABLES
        .iter()
        .copied()
        .filter(|table| table_introduced_version(table) <= version)
        .collect()
}

/// Convert a populated current-schema file to the exact owned-table boundary
/// named by `user_version`, removing later-version tables and their indexes.
fn strip_to_version(db_path: &Path, version: i64) {
    let mut statements = vec!["PRAGMA foreign_keys = OFF;".to_owned()];
    for table in OWNED_TABLES.iter().rev() {
        if table_introduced_version(table) > version {
            statements.push(format!("DROP TABLE IF EXISTS {table};"));
        }
    }
    statements.push(format!("PRAGMA user_version = {version};"));
    raw(db_path)
        .execute_batch(&statements.join("\n"))
        .expect("downgrade populated fixture");
    assert_eq!(
        table_names(db_path),
        sorted(&tables_at_version(version)),
        "the v{version} fixture holds only its owned tables"
    );
}

// ---------------------------------------------------------------------------
// Small typed row builders shared by the constraint tests
// ---------------------------------------------------------------------------

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

fn blob(bytes: [u8; 16]) -> Value {
    Value::Blob(bytes.to_vec())
}

fn int(value: i64) -> Value {
    Value::Integer(value)
}

fn digest(byte: char) -> String {
    std::iter::repeat_n(byte, 64).collect()
}

fn slot(columns: &mut Vec<(&'static str, Value)>, name: &'static str, value: Value) {
    match columns.iter_mut().find(|(existing, _)| *existing == name) {
        Some(entry) => entry.1 = value,
        None => columns.push((name, value)),
    }
}

fn insert_row(
    conn: &Connection,
    table: &str,
    columns: &[(&str, Value)],
) -> rusqlite::Result<usize> {
    let names = columns
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = (1..=columns.len())
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(", ");
    conn.execute(
        &format!("INSERT INTO {table} ({names}) VALUES ({placeholders})"),
        params_from_iter(columns.iter().map(|(_, value)| value)),
    )
}

/// Insert a row that must be refused, and return SQLite's complaint.
fn refusal(conn: &Connection, table: &str, columns: &[(&str, Value)]) -> String {
    match insert_row(conn, table, columns) {
        Ok(_) => panic!("{table} accepted a row the frozen v7 contract forbids"),
        Err(error) => error.to_string(),
    }
}

fn policy_snapshot(seed: &Seed) -> Vec<(&'static str, Value)> {
    vec![
        ("id", blob([0x21; 16])),
        ("task_id", blob(seed.task_id.to_blob())),
        ("revision", int(1)),
        ("config_digest", text(&digest('d'))),
        ("source_path", text(".olorin/config.toml")),
        ("resolved_graph_json", text("{}")),
        ("resolved_policy_json", text("{}")),
        ("captured_at_ms", int(1_000)),
        ("captured_by_actor", text("tester")),
    ]
}

/// A `running` observation: every finalization field NULL, `complete = 0`.
fn running_run(seed: &Seed) -> Vec<(&'static str, Value)> {
    vec![
        ("id", blob([0x11; 16])),
        ("repository_id", blob(seed.repository_id.to_blob())),
        ("verifier_key", text("cargo-test")),
        ("verifier_revision", int(1)),
        ("definition_sha256", text(&digest('a'))),
        ("adapter_version", text("raw-exit@1")),
        ("provenance", text("observed_by_olor")),
        ("freshness_mode", text("pre_post_hash")),
        ("verification_class", text("command")),
        ("lifecycle", text("running")),
        ("started_at_ms", int(1_000)),
    ]
}

/// A finished, complete, fresh observation. `outcome = failed` is deliberate:
/// eligibility means "complete, fresh observation", not "the tool passed".
fn finished_run(seed: &Seed) -> Vec<(&'static str, Value)> {
    let mut columns = running_run(seed);
    slot(&mut columns, "lifecycle", text("finished"));
    slot(&mut columns, "finished_at_ms", int(1_500));
    slot(&mut columns, "duration_ms", int(500));
    slot(&mut columns, "outcome", text("failed"));
    slot(&mut columns, "eligibility", text("valid"));
    slot(&mut columns, "complete", int(1));
    slot(&mut columns, "scope_declared", int(1));
    slot(&mut columns, "scope_complete", int(1));
    slot(&mut columns, "reusable", int(1));
    slot(&mut columns, "input_scope_digest", text(&digest('b')));
    slot(&mut columns, "pre_fingerprint", text(&digest('c')));
    slot(&mut columns, "post_fingerprint", text(&digest('c')));
    columns
}

fn waiver(seed: &Seed) -> Vec<(&'static str, Value)> {
    vec![
        ("id", blob([0x31; 16])),
        ("repository_id", blob(seed.repository_id.to_blob())),
        ("task_id", blob(seed.task_id.to_blob())),
        ("verifier_key", text("cargo-test")),
        ("scope_key", text("workspace")),
        ("config_rule_digest", text(&digest('e'))),
        ("reason", text("flaky on shared CI")),
        ("granted_by_actor", text("tester")),
        ("created_at_ms", int(1_000)),
        ("expires_at_ms", int(2_000)),
        ("permanent", int(0)),
    ]
}

fn baseline(seed: &Seed, run_id: [u8; 16]) -> Vec<(&'static str, Value)> {
    vec![
        ("id", blob([0x41; 16])),
        ("repository_id", blob(seed.repository_id.to_blob())),
        ("verifier_key", text("clippy")),
        ("definition_sha256", text(&digest('f'))),
        ("input_scope_digest", text(&digest('0'))),
        ("revision", int(1)),
        ("run_id", blob(run_id)),
        ("reason", text("seed baseline")),
        ("set_at_ms", int(2_000)),
        ("set_by_actor", text("tester")),
    ]
}

// ---------------------------------------------------------------------------
// Fresh database and frozen inventory
// ---------------------------------------------------------------------------

#[test]
fn v7_fresh_database_reaches_the_frozen_table_and_object_inventory() {
    let scratch = Scratch::new("fresh");
    let db_path = scratch.db_path();
    {
        let db = Database::open_read_write(&db_path).expect("create schema v7");
        drop(db);
    }
    assert_eq!(SCHEMA_VERSION, 7);
    assert_eq!(user_version(&db_path), 7);

    assert_eq!(OWNED_TABLES.len(), 28);
    assert_eq!(V7_OBJECT_NAMES.len(), 15);
    assert_eq!(
        table_names(&db_path),
        sorted(&OWNED_TABLES),
        "v7 owns exactly 28 tables"
    );

    let mut v7_tables = 0;
    let mut v7_indexes = 0;
    for name in V7_OBJECT_NAMES {
        let kind =
            object_kind(&db_path, name).unwrap_or_else(|| panic!("missing v7 object {name}"));
        match kind.as_str() {
            "table" => v7_tables += 1,
            "index" => v7_indexes += 1,
            other => panic!("v7 object {name} is a {other}"),
        }
    }
    assert_eq!((v7_tables, v7_indexes), (4, 11), "4 tables and 11 indexes");
    assert_eq!(v7_tables + v7_indexes, 15, "the frozen v7 inventory");

    for table in V7_TABLES {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }

    // A second open is a no-op: no duplicated DDL, same version and inventory.
    drop(Database::open_read_write(&db_path).expect("second open"));
    assert_eq!(user_version(&db_path), 7);
    assert_eq!(table_names(&db_path), sorted(&OWNED_TABLES));
    assert!(foreign_key_violations(&db_path).is_empty());
    assert_eq!(integrity_check(&db_path), "ok");
}

// ---------------------------------------------------------------------------
// Populated v6 fixture → v7
// ---------------------------------------------------------------------------

fn table_columns(db_path: &Path, table: &str) -> Vec<String> {
    raw(db_path)
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare table_info")
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query table_info")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect table_info")
}

#[test]
fn v7_migration_is_create_only_and_matches_the_frozen_column_inventory() {
    let (_scratch, db_path, _seed) = populated_v6("v7-columns");
    let before: Vec<(String, Vec<String>)> = V6_TABLES
        .iter()
        .map(|table| ((*table).to_owned(), table_columns(&db_path, table)))
        .collect();
    Database::migrate_only(&db_path).expect("migrate v6 fixture");
    let after: Vec<(String, Vec<String>)> = V6_TABLES
        .iter()
        .map(|table| ((*table).to_owned(), table_columns(&db_path, table)))
        .collect();
    assert_eq!(after, before, "v7 renames or drops no legacy column");

    let expected = [
        (
            "task_policy_snapshots",
            vec![
                "id",
                "task_id",
                "revision",
                "config_digest",
                "previous_config_digest",
                "source_path",
                "source_revision",
                "selected_template",
                "resolved_graph_json",
                "resolved_policy_json",
                "captured_at_ms",
                "captured_by_actor",
                "captured_by_session",
                "captured_by_harness",
                "refresh_reason",
            ],
        ),
        (
            "verification_runs",
            vec![
                "id",
                "repository_id",
                "worktree_id",
                "verifier_key",
                "verifier_revision",
                "definition_sha256",
                "tool_version",
                "adapter_version",
                "task_id",
                "stage_id",
                "attempt_id",
                "claim_id",
                "generation",
                "policy_snapshot_revision",
                "provenance",
                "freshness_mode",
                "verification_class",
                "exploration_complete",
                "lifecycle",
                "outcome",
                "eligibility",
                "complete",
                "scope_declared",
                "scope_complete",
                "reusable",
                "started_at_ms",
                "finished_at_ms",
                "duration_ms",
                "pre_fingerprint",
                "post_fingerprint",
                "input_scope_digest",
                "errors",
                "warnings",
                "notes",
                "policy_verdict",
                "reason",
                "artifact_uri",
                "artifact_sha256",
                "artifact_bytes",
                "artifact_refs_json",
                "bounds_json",
                "assumptions_json",
                "counterexamples_json",
                "runner_pid",
                "runner_start_token",
                "exit_code",
                "signal",
            ],
        ),
        (
            "verification_waivers",
            vec![
                "id",
                "repository_id",
                "task_id",
                "stage_id",
                "verifier_key",
                "scope_key",
                "diagnostic_identity",
                "config_rule_digest",
                "reason",
                "granted_by_actor",
                "granted_by_session",
                "granted_by_harness",
                "created_at_ms",
                "expires_at_ms",
                "permanent",
                "revoked_at_ms",
                "revoked_by_actor",
                "revoked_by_session",
                "revoked_by_harness",
                "revoke_reason",
            ],
        ),
        (
            "verification_baselines",
            vec![
                "id",
                "repository_id",
                "verifier_key",
                "definition_sha256",
                "input_scope_digest",
                "revision",
                "run_id",
                "reason",
                "set_at_ms",
                "set_by_actor",
                "set_by_session",
                "set_by_harness",
            ],
        ),
    ];
    for (table, columns) in expected {
        assert_eq!(table_columns(&db_path, table), columns, "{table} columns");
    }

    let source = include_str!("../src/storage/schema.rs");
    let start = source
        .find("pub(crate) const V7_DDL")
        .expect("V7_DDL is present");
    let end = source[start..].find("\"#;").expect("V7_DDL terminates") + start;
    let block = &source[start..end];
    assert!(
        !block.to_ascii_uppercase().contains("ALTER TABLE"),
        "the frozen v7 migration is create-only"
    );
    assert_eq!(block.matches("CREATE TABLE").count(), 4);
    assert_eq!(block.matches("CREATE INDEX").count(), 11);
}

#[test]
fn concurrent_v6_to_v7_migrations_serialize_without_corruption() {
    use std::sync::{Arc, Barrier};

    let (_scratch, db_path, _seed) = populated_v6("migration-race");
    let before_rows = snapshot(&db_path, &V6_TABLES);
    let barrier = Arc::new(Barrier::new(2));
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let db_path = &db_path;
                scope.spawn(move || {
                    barrier.wait();
                    Database::migrate_only(db_path)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("migration thread"))
            .collect()
    });
    assert!(
        results.iter().all(Result::is_ok),
        "concurrent migrations must converge cleanly: {results:?}"
    );
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Ok(outcome) if outcome.applied))
            .count(),
        1,
        "exactly one racing connection applies v7"
    );
    assert_eq!(user_version(&db_path), 7);
    assert_eq!(snapshot(&db_path, &V6_TABLES), before_rows);
    assert_eq!(integrity_check(&db_path), "ok");
    assert!(foreign_key_violations(&db_path).is_empty());
}

#[test]
fn v6_fixture_migrates_to_v7_preserving_every_legacy_row() {
    let (_scratch, db_path, _seed) = populated_v6("preserve");

    let before_rows = snapshot(&db_path, &V6_TABLES);
    let before_ddl: Vec<(String, String)> = V6_TABLES
        .iter()
        .map(|table| ((*table).to_owned(), table_sql(&db_path, table)))
        .collect();
    let before_indexes = index_names(&db_path);
    for required in [
        "repositories",
        "worktrees",
        "work_items",
        "tasks",
        "stages",
        "attempts",
        "claims",
        "evidence",
        "idempotency_keys",
    ] {
        assert!(
            count(&db_path, required) > 0,
            "fixture must populate {required}"
        );
    }

    let migrated = Database::migrate_only(&db_path).expect("migrate v6 fixture");
    assert!(migrated.applied);
    assert_eq!(migrated.from, Some(6));
    assert_eq!(migrated.to, SCHEMA_VERSION);
    assert_eq!(user_version(&db_path), 7);

    assert_eq!(
        snapshot(&db_path, &V6_TABLES),
        before_rows,
        "the v7 migration must not rewrite or add a legacy row"
    );
    let after_ddl: Vec<(String, String)> = V6_TABLES
        .iter()
        .map(|table| ((*table).to_owned(), table_sql(&db_path, table)))
        .collect();
    assert_eq!(after_ddl, before_ddl, "no legacy table DDL was rewritten");

    assert_eq!(
        table_names(&db_path),
        sorted(&OWNED_TABLES),
        "the migrated database holds the 28 owned tables"
    );
    for table in V7_TABLES {
        let exists = object_kind(&db_path, table).as_deref() == Some("table");
        assert!(exists, "missing v7 table {table}");
        assert_eq!(count(&db_path, table), 0, "{table} is created empty");
    }
    let mut after_indexes = index_names(&db_path);
    let mut expected_indexes = before_indexes;
    for name in [
        "task_policy_snapshots_config",
        "task_policy_snapshots_source",
        "verification_runs_repo_verifier",
        "verification_runs_task",
        "verification_runs_attempt",
        "verification_runs_claim_generation",
        "verification_runs_artifact_sha256",
        "verification_runs_running",
        "verification_waivers_scope",
        "verification_waivers_active_expiry",
        "verification_baselines_run",
    ] {
        expected_indexes.push(name.to_owned());
    }
    expected_indexes.sort();
    after_indexes.sort();
    assert_eq!(
        after_indexes, expected_indexes,
        "v7 adds its eleven indexes and drops none"
    );

    assert!(
        foreign_key_violations(&db_path).is_empty(),
        "a migrated database has no foreign-key violations"
    );
    assert_eq!(integrity_check(&db_path), "ok");
}

#[test]
fn populated_v1_through_v5_fixtures_migrate_to_v7_without_changing_legacy_rows() {
    for version in 1..=5 {
        let label = format!("migration-v{version}");
        let (_scratch, db_path, _seed) = populated_v6(&label);
        strip_to_version(&db_path, version);
        let legacy_tables = tables_at_version(version);
        let before_rows = snapshot(&db_path, &legacy_tables);

        let migrated = Database::migrate_only(&db_path)
            .unwrap_or_else(|error| panic!("migrate v{version} fixture: {error}"));
        assert!(migrated.applied, "v{version} migration applies");
        assert_eq!(migrated.from, Some(version));
        assert_eq!(migrated.to, SCHEMA_VERSION);
        assert_eq!(user_version(&db_path), 7);
        assert_eq!(
            snapshot(&db_path, &legacy_tables),
            before_rows,
            "the v{version} migration preserves every legacy row"
        );
        assert_eq!(table_names(&db_path), sorted(&OWNED_TABLES));
        assert!(foreign_key_violations(&db_path).is_empty());
        assert_eq!(integrity_check(&db_path), "ok");
    }
}

// ---------------------------------------------------------------------------
// STRICT tables
// ---------------------------------------------------------------------------

#[test]
fn v7_tables_are_strict_and_refuse_mis_typed_values() {
    let scratch = Scratch::new("strict");
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    let conn = enforced(&db_path);

    for table in V7_TABLES {
        let ddl = table_sql(&db_path, table);
        assert!(
            ddl.to_ascii_uppercase().contains("STRICT"),
            "{table} must be created STRICT"
        );
    }

    // A REAL in an INTEGER column is only refused by a STRICT table.
    let mut snapshot_columns = policy_snapshot(&seed);
    slot(&mut snapshot_columns, "captured_at_ms", Value::Real(1.5));
    let complaint = refusal(&conn, "task_policy_snapshots", &snapshot_columns);
    assert!(
        complaint.contains("REAL"),
        "STRICT must refuse a REAL timestamp: {complaint}"
    );

    let mut run_columns = running_run(&seed);
    slot(&mut run_columns, "started_at_ms", Value::Real(1.5));
    let complaint = refusal(&conn, "verification_runs", &run_columns);
    assert!(
        complaint.contains("REAL"),
        "STRICT must refuse a REAL timestamp: {complaint}"
    );

    let mut waiver_columns = waiver(&seed);
    slot(&mut waiver_columns, "created_at_ms", Value::Real(1.5));
    let complaint = refusal(&conn, "verification_waivers", &waiver_columns);
    assert!(
        complaint.contains("REAL"),
        "STRICT must refuse a REAL timestamp: {complaint}"
    );

    // Baselines need a real parent run, so insert one first.
    insert_row(&conn, "verification_runs", &finished_run(&seed)).expect("valid finished run");
    let mut baseline_columns = baseline(&seed, [0x11; 16]);
    slot(&mut baseline_columns, "set_at_ms", Value::Real(1.5));
    let complaint = refusal(&conn, "verification_baselines", &baseline_columns);
    assert!(
        complaint.contains("REAL"),
        "STRICT must refuse a REAL timestamp: {complaint}"
    );

    // A TEXT id is refused: STRICT storage class plus the 16-byte BLOB CHECK.
    let mut text_id = policy_snapshot(&seed);
    slot(&mut text_id, "id", text("psnap-not-a-blob"));
    let complaint = refusal(&conn, "task_policy_snapshots", &text_id);
    assert!(
        complaint.contains("BLOB") || complaint.contains("CHECK"),
        "v7 ids are 16-byte BLOBs: {complaint}"
    );
}

// ---------------------------------------------------------------------------
// Digests
// ---------------------------------------------------------------------------

#[test]
fn v7_digest_checks_refuse_malformed_sha256() {
    let scratch = Scratch::new("digests");
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    let conn = enforced(&db_path);

    let uppercase = "A".repeat(64);
    let short = "a".repeat(63);
    let non_hex = format!("{}g", "a".repeat(63));

    for (label, value) in [
        ("uppercase", uppercase.clone()),
        ("short", short.clone()),
        ("non-hex", non_hex.clone()),
    ] {
        let mut columns = running_run(&seed);
        slot(&mut columns, "definition_sha256", text(&value));
        let complaint = refusal(&conn, "verification_runs", &columns);
        assert!(
            complaint.contains("CHECK"),
            "{label} definition_sha256 must fail CHECK: {complaint}"
        );
    }

    let mut columns = running_run(&seed);
    slot(&mut columns, "pre_fingerprint", text(&uppercase));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = running_run(&seed);
    slot(&mut columns, "input_scope_digest", text(&non_hex));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(
        &mut columns,
        "artifact_uri",
        text("artifact://sha256/deadbeef"),
    );
    slot(&mut columns, "artifact_sha256", text(&uppercase));
    slot(&mut columns, "artifact_bytes", int(10));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    // The all-or-nothing artifact CHECK covers only the primary triple.
    let mut columns = finished_run(&seed);
    slot(
        &mut columns,
        "artifact_uri",
        text("artifact://sha256/deadbeef"),
    );
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("CHECK"),
        "a partial primary artifact triple is refused"
    );

    let mut columns = policy_snapshot(&seed);
    slot(&mut columns, "config_digest", text(&uppercase));
    assert!(refusal(&conn, "task_policy_snapshots", &columns).contains("CHECK"));

    let mut columns = waiver(&seed);
    slot(&mut columns, "config_rule_digest", text(&non_hex));
    assert!(refusal(&conn, "verification_waivers", &columns).contains("CHECK"));

    insert_row(&conn, "verification_runs", &finished_run(&seed)).expect("valid finished run");
    let mut columns = baseline(&seed, [0x11; 16]);
    slot(&mut columns, "definition_sha256", text(&uppercase));
    assert!(refusal(&conn, "verification_baselines", &columns).contains("CHECK"));
}

// ---------------------------------------------------------------------------
// Lifecycle and eligibility
// ---------------------------------------------------------------------------

#[test]
fn v7_lifecycle_and_eligibility_checks_refuse_inconsistent_observations() {
    let scratch = Scratch::new("lifecycle");
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    let conn = enforced(&db_path);

    // A complete failing run is a valid observation: the tool failed, the
    // observation is fresh and complete.
    insert_row(&conn, "verification_runs", &finished_run(&seed)).expect("complete failing run");

    // A complete passing scan may still carry a failing policy verdict.
    let mut scanned = finished_run(&seed);
    slot(&mut scanned, "id", blob([0x12; 16]));
    slot(&mut scanned, "outcome", text("passed"));
    slot(&mut scanned, "policy_verdict", text("fail"));
    insert_row(&conn, "verification_runs", &scanned).expect("verdict is independent of outcome");

    // `running` owns no finalization value.
    let mut columns = running_run(&seed);
    slot(&mut columns, "finished_at_ms", int(1_500));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = running_run(&seed);
    slot(&mut columns, "outcome", text("passed"));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = running_run(&seed);
    slot(&mut columns, "complete", int(1));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    // `finished` requires every finalization value.
    let mut columns = finished_run(&seed);
    slot(&mut columns, "outcome", Value::Null);
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "eligibility", Value::Null);
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "duration_ms", Value::Null);
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "finished_at_ms", int(999));
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("CHECK"),
        "finished_at_ms must not precede started_at_ms"
    );

    // `eligibility = valid` means complete, fresh, and passed/failed only.
    let mut columns = finished_run(&seed);
    slot(&mut columns, "outcome", text("execution_error"));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "scope_complete", int(0));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "complete", int(0));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "input_scope_digest", Value::Null);
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "pre_fingerprint", Value::Null);
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    let mut columns = finished_run(&seed);
    slot(&mut columns, "post_fingerprint", text(&digest('9')));
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("CHECK"),
        "pre and post fingerprints must match for a valid observation"
    );

    // Reuse needs a declared, complete scope.
    let mut columns = finished_run(&seed);
    slot(&mut columns, "scope_declared", int(0));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    assert_eq!(count(&db_path, "verification_runs"), 2);
}

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

#[test]
fn v7_enum_checks_refuse_unknown_classes_and_provenance() {
    let scratch = Scratch::new("enums");
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    let conn = enforced(&db_path);

    // Every frozen member is accepted.
    for (index, class) in [
        "command",
        "trace_match",
        "bounded_check",
        "exhaustive_model",
        "inductive_proof",
    ]
    .into_iter()
    .enumerate()
    {
        let mut columns = running_run(&seed);
        slot(&mut columns, "id", blob([0x50 + index as u8; 16]));
        slot(&mut columns, "verification_class", text(class));
        insert_row(&conn, "verification_runs", &columns)
            .unwrap_or_else(|error| panic!("class {class} must be accepted: {error}"));
    }
    for (index, provenance) in ["observed_by_olor", "imported_report", "agent_assertion"]
        .into_iter()
        .enumerate()
    {
        let mut columns = running_run(&seed);
        slot(&mut columns, "id", blob([0x60 + index as u8; 16]));
        slot(&mut columns, "provenance", text(provenance));
        insert_row(&conn, "verification_runs", &columns)
            .unwrap_or_else(|error| panic!("provenance {provenance} must be accepted: {error}"));
    }
    for (index, verdict) in ["not_evaluated", "pass", "fail", "advisory"]
        .into_iter()
        .enumerate()
    {
        let mut columns = running_run(&seed);
        slot(&mut columns, "id", blob([0x70 + index as u8; 16]));
        slot(&mut columns, "policy_verdict", text(verdict));
        insert_row(&conn, "verification_runs", &columns)
            .unwrap_or_else(|error| panic!("verdict {verdict} must be accepted: {error}"));
    }
    for (index, mode) in ["pre_post_hash", "point_in_time_import"]
        .into_iter()
        .enumerate()
    {
        let mut columns = running_run(&seed);
        slot(&mut columns, "id", blob([0x80 + index as u8; 16]));
        slot(&mut columns, "freshness_mode", text(mode));
        insert_row(&conn, "verification_runs", &columns)
            .unwrap_or_else(|error| panic!("freshness {mode} must be accepted: {error}"));
    }

    // Unknown members are refused, including a fabricated `waived` outcome or
    // a `waived` policy verdict: waivers are not run rows.
    for (field, value, label) in [
        ("provenance", "self_reported", "provenance"),
        ("freshness_mode", "snapshot", "freshness_mode"),
        (
            "verification_class",
            "static_analysis",
            "verification_class",
        ),
        ("outcome", "waived", "outcome"),
        ("policy_verdict", "waived", "policy_verdict"),
        ("eligibility", "complete", "eligibility"),
        ("lifecycle", "aborted", "lifecycle"),
    ] {
        let mut columns = running_run(&seed);
        slot(&mut columns, field, text(value));
        let complaint = refusal(&conn, "verification_runs", &columns);
        assert!(
            complaint.contains("CHECK"),
            "{label} = {value} must fail CHECK: {complaint}"
        );
    }
}

// ---------------------------------------------------------------------------
// Snapshots, waivers and baselines
// ---------------------------------------------------------------------------

#[test]
fn v7_snapshot_waiver_and_baseline_checks_refuse_inconsistent_rows() {
    let scratch = Scratch::new("side-tables");
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    let conn = enforced(&db_path);

    // A revision is 1-based and unique per task.
    let mut columns = policy_snapshot(&seed);
    slot(&mut columns, "revision", int(0));
    assert!(refusal(&conn, "task_policy_snapshots", &columns).contains("CHECK"));

    // Resolved documents are JSON objects, not arrays or scalars.
    let mut columns = policy_snapshot(&seed);
    slot(&mut columns, "resolved_graph_json", text("[]"));
    assert!(refusal(&conn, "task_policy_snapshots", &columns).contains("CHECK"));

    let mut columns = policy_snapshot(&seed);
    slot(&mut columns, "resolved_policy_json", text("not-json"));
    assert!(refusal(&conn, "task_policy_snapshots", &columns).contains("CHECK"));

    insert_row(&conn, "task_policy_snapshots", &policy_snapshot(&seed)).expect("revision 1");
    assert!(
        refusal(&conn, "task_policy_snapshots", &policy_snapshot(&seed)).contains("UNIQUE"),
        "(task_id, revision) is unique"
    );
    let mut second = policy_snapshot(&seed);
    slot(&mut second, "id", blob([0x22; 16]));
    slot(&mut second, "revision", int(2));
    insert_row(&conn, "task_policy_snapshots", &second).expect("revision 2");

    // Waivers: expiry is required unless permanent, revocation is all-or-nothing.
    let mut columns = waiver(&seed);
    slot(&mut columns, "reason", text(""));
    assert!(refusal(&conn, "verification_waivers", &columns).contains("CHECK"));

    let mut columns = waiver(&seed);
    slot(&mut columns, "permanent", int(1));
    assert!(
        refusal(&conn, "verification_waivers", &columns).contains("CHECK"),
        "a permanent waiver cannot also expire"
    );

    let mut columns = waiver(&seed);
    slot(&mut columns, "expires_at_ms", Value::Null);
    assert!(
        refusal(&conn, "verification_waivers", &columns).contains("CHECK"),
        "a non-permanent waiver must expire"
    );

    let mut columns = waiver(&seed);
    slot(&mut columns, "expires_at_ms", int(1_000));
    assert!(
        refusal(&conn, "verification_waivers", &columns).contains("CHECK"),
        "expiry must be after creation"
    );

    let mut columns = waiver(&seed);
    slot(&mut columns, "revoked_at_ms", int(1_500));
    assert!(
        refusal(&conn, "verification_waivers", &columns).contains("CHECK"),
        "a revocation names its actor and reason"
    );

    let mut columns = waiver(&seed);
    slot(&mut columns, "revoked_at_ms", int(500));
    slot(&mut columns, "revoked_by_actor", text("tester"));
    slot(&mut columns, "revoke_reason", text("obsolete"));
    assert!(
        refusal(&conn, "verification_waivers", &columns).contains("CHECK"),
        "a revocation cannot precede creation"
    );

    insert_row(&conn, "verification_waivers", &waiver(&seed)).expect("expiring waiver");
    let mut permanent = waiver(&seed);
    slot(&mut permanent, "id", blob([0x32; 16]));
    slot(&mut permanent, "permanent", int(1));
    slot(&mut permanent, "expires_at_ms", Value::Null);
    insert_row(&conn, "verification_waivers", &permanent).expect("permanent waiver");

    // Baselines are append-only revisions over an existing run.
    insert_row(&conn, "verification_runs", &finished_run(&seed)).expect("parent run");
    let mut columns = baseline(&seed, [0x11; 16]);
    slot(&mut columns, "revision", int(0));
    assert!(refusal(&conn, "verification_baselines", &columns).contains("CHECK"));

    insert_row(
        &conn,
        "verification_baselines",
        &baseline(&seed, [0x11; 16]),
    )
    .expect("baseline revision 1");
    assert!(
        refusal(
            &conn,
            "verification_baselines",
            &baseline(&seed, [0x11; 16])
        )
        .contains("UNIQUE"),
        "baseline revisions are unique per identity"
    );
    let mut second = baseline(&seed, [0x11; 16]);
    slot(&mut second, "id", blob([0x42; 16]));
    slot(&mut second, "revision", int(2));
    insert_row(&conn, "verification_baselines", &second).expect("baseline revision 2");
}

// ---------------------------------------------------------------------------
// Foreign keys
// ---------------------------------------------------------------------------

#[test]
fn v7_foreign_keys_bind_runs_snapshots_waivers_and_baselines() {
    let scratch = Scratch::new("foreign-keys");
    let db_path = scratch.db_path();
    let seed = populate(&db_path);
    let conn = enforced(&db_path);

    let orphan = [0x99_u8; 16];

    let mut columns = running_run(&seed);
    slot(&mut columns, "repository_id", blob(orphan));
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("FOREIGN KEY"),
        "a run must name a registered repository"
    );

    let mut columns = running_run(&seed);
    slot(&mut columns, "worktree_id", blob(orphan));
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("FOREIGN KEY"),
        "a run must name a registered worktree"
    );

    let mut columns = running_run(&seed);
    slot(&mut columns, "task_id", blob(seed.task_id.to_blob()));
    slot(&mut columns, "stage_id", blob(orphan));
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("FOREIGN KEY"),
        "(task_id, stage_id) is a composite FK into stages"
    );

    let mut columns = finished_run(&seed);
    slot(&mut columns, "task_id", blob(seed.task_id.to_blob()));
    slot(&mut columns, "stage_id", blob(seed.stage_id.to_blob()));
    slot(&mut columns, "attempt_id", blob(seed.attempt_id.to_blob()));
    slot(&mut columns, "claim_id", blob(orphan));
    slot(&mut columns, "generation", int(seed.generation));
    let complaint = refusal(&conn, "verification_runs", &columns);
    assert!(
        complaint.contains("FOREIGN KEY"),
        "a run fence names a real claim: {complaint}"
    );

    let mut columns = running_run(&seed);
    slot(&mut columns, "task_id", blob(seed.task_id.to_blob()));
    slot(&mut columns, "stage_id", Value::Null);
    slot(&mut columns, "policy_snapshot_revision", int(9));
    assert!(
        refusal(&conn, "verification_runs", &columns).contains("FOREIGN KEY"),
        "a pinned policy revision must exist"
    );

    let mut columns = waiver(&seed);
    slot(&mut columns, "stage_id", blob(orphan));
    assert!(
        refusal(&conn, "verification_waivers", &columns).contains("FOREIGN KEY"),
        "a waiver stage belongs to its task"
    );

    let complaint = refusal(&conn, "verification_baselines", &baseline(&seed, orphan));
    assert!(
        complaint.contains("FOREIGN KEY"),
        "a baseline names an existing run: {complaint}"
    );

    // The claim fence is all-or-nothing, whichever half is missing.
    let mut columns = finished_run(&seed);
    slot(&mut columns, "claim_id", blob(seed.claim_id.to_blob()));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));
    let mut columns = finished_run(&seed);
    slot(&mut columns, "generation", int(seed.generation));
    assert!(refusal(&conn, "verification_runs", &columns).contains("CHECK"));

    // A fully bound run, plus its snapshot, waiver and baseline, is accepted.
    let snapshot_row = policy_snapshot(&seed);
    insert_row(&conn, "task_policy_snapshots", &snapshot_row).expect("snapshot");
    let mut bound = finished_run(&seed);
    slot(&mut bound, "task_id", blob(seed.task_id.to_blob()));
    slot(&mut bound, "stage_id", blob(seed.stage_id.to_blob()));
    slot(&mut bound, "attempt_id", blob(seed.attempt_id.to_blob()));
    slot(&mut bound, "claim_id", blob(seed.claim_id.to_blob()));
    slot(&mut bound, "generation", int(seed.generation));
    slot(&mut bound, "policy_snapshot_revision", int(1));
    insert_row(&conn, "verification_runs", &bound).expect("fully bound run");
    insert_row(&conn, "verification_waivers", &waiver(&seed)).expect("waiver");
    insert_row(
        &conn,
        "verification_baselines",
        &baseline(&seed, [0x11; 16]),
    )
    .expect("baseline");

    assert!(
        foreign_key_violations(&db_path).is_empty(),
        "a fully bound v7 database has no foreign-key violations"
    );
    assert_eq!(integrity_check(&db_path), "ok");
}

// ---------------------------------------------------------------------------
// Collision refusal and rollback
// ---------------------------------------------------------------------------

#[test]
fn v6_to_v7_table_collision_refuses_without_version_or_object_changes() {
    let (_scratch, db_path, _seed) = populated_v6("collision");
    let before_rows = snapshot(&db_path, &V6_TABLES);
    raw(&db_path)
        .execute_batch(
            "CREATE TABLE verification_runs (marker TEXT NOT NULL);
             INSERT INTO verification_runs (marker) VALUES ('keep-me');",
        )
        .expect("plant colliding table");

    let error = Database::migrate_only(&db_path).expect_err("collision must refuse migration");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.details()["reason"], "schema_collision");
    assert_eq!(error.details()["kind"], "table");
    assert_eq!(error.details()["name"], "verification_runs");

    assert_eq!(user_version(&db_path), 6, "the version must not advance");
    let marker: String = raw(&db_path)
        .query_row("SELECT marker FROM verification_runs", [], |row| row.get(0))
        .expect("colliding table preserved");
    assert_eq!(marker, "keep-me");
    for name in V7_OBJECT_NAMES {
        if name == "verification_runs" {
            continue;
        }
        assert!(
            object_kind(&db_path, name).is_none(),
            "the refused migration created {name}"
        );
    }
    assert_eq!(
        snapshot(&db_path, &V6_TABLES),
        before_rows,
        "the refused migration left every legacy row untouched"
    );
}

#[test]
fn v7_ddl_failure_rolls_back_version_and_objects() {
    let (_scratch, db_path, _seed) = populated_v6("rollback");
    let before_rows = snapshot(&db_path, &V6_TABLES);
    // `refuse_collision` only refuses tables, so an index that takes a v7 name
    // fails inside the transaction, after `task_policy_snapshots` was created.
    raw(&db_path)
        .execute_batch("CREATE INDEX verification_runs_running ON evidence (created_at_ms);")
        .expect("plant colliding index name");

    let error = Database::migrate_only(&db_path).expect_err("colliding index must fail the DDL");
    assert_eq!(error.code(), ErrorCode::Storage);

    assert_eq!(user_version(&db_path), 6, "the version rolls back");
    assert_eq!(
        table_names(&db_path),
        sorted(&V6_TABLES),
        "no v7 table survives a failed migration"
    );
    assert_eq!(
        index_names(&db_path)
            .iter()
            .filter(|name| *name == "verification_runs_running")
            .count(),
        1,
        "the colliding index is untouched"
    );
    assert_eq!(
        snapshot(&db_path, &V6_TABLES),
        before_rows,
        "the rolled-back migration left every legacy row untouched"
    );
}
