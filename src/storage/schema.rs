//! Additive v2, v3 and v4 migrations of the Phase 2 work model, the Phase 3
//! execution model and the Phase 4 durable context model.
//!
//! `PRAGMA user_version` is set inside the same `BEGIN IMMEDIATE` transaction
//! that creates or extends the tables, so an interrupted or failing migration
//! leaves neither a table nor a version behind. A database that already holds
//! objects we do not own is refused instead of being adopted; an older database
//! containing a table whose name the next version needs is refused as a
//! collision.
//!
//! v1 is frozen and never rewritten: its DDL text, its four tables and every
//! stored row, receipt included, stay exactly as the Foundation left them. v2
//! is the frozen Phase 2 DDL (`docs/phase-2-contract.md` §3) and v3 is the
//! frozen Phase 3 DDL (`docs/phase-3-contract.md` §3.1); v4 is the frozen Phase
//! 4 DDL (`docs/phase-4-contract.md` §2.1). All of them are purely additive: no
//! `ALTER TABLE`, no rewritten row.

use std::cmp::Ordering;
use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::json;

use super::{SCHEMA_VERSION, SchemaState, conn};
use crate::error::OlorError;

/// The four tables of v1, in creation order.
pub(crate) const V1_TABLES: [&str; 4] = [
    "repositories",
    "repository_remotes",
    "worktrees",
    "idempotency_keys",
];

/// The ten tables of v1 + v2, in creation order.
pub(crate) const V2_TABLES: [&str; 10] = [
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
];

/// The fifteen tables of v1 + v2 + v3, in creation order.
pub(crate) const V3_TABLES: [&str; 15] = [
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
];

/// Every table of v1 + v2 + v3 + v4, in creation order.
pub(crate) const V4_TABLES: [&str; 19] = [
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
];

/// Every table of v1 + v2 + v3 + v4 + v5, in creation order.
pub(crate) const V5_TABLES: [&str; 21] = [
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
];

/// Every table in the frozen v6 schema, in creation order.
pub(crate) const V6_TABLES: [&str; 24] = [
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

/// Every table this binary owns, in creation order.
pub(crate) const OWNED_TABLES: [&str; 28] = [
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

/// Every v2 object name (tables and indexes) that a v1 database must not use.
const V2_OBJECT_NAMES: [&str; 11] = [
    "work_items",
    "work_items_created",
    "work_item_repositories",
    "work_item_repositories_repository",
    "tasks",
    "tasks_work_item",
    "task_editors",
    "stages",
    "stages_task",
    "stage_dependencies",
    "stage_dependencies_predecessor",
];

/// Every v3 object name (tables and indexes) that a v2 database must not use.
const V3_OBJECT_NAMES: [&str; 12] = [
    "task_closures",
    "stage_assignments",
    "stage_assignments_task",
    "stage_supersessions",
    "stage_supersessions_task",
    "attempts",
    "attempts_task_stage",
    "attempts_one_accepted_per_stage",
    "attempts_one_pending_review_per_stage",
    "claims",
    "claims_one_open_per_stage",
    "claims_open_by_task",
];

/// Every v4 object name (tables and indexes) that a v3 database must not use.
const V4_OBJECT_NAMES: [&str; 14] = [
    "findings",
    "findings_created",
    "findings_repository_disposition",
    "evidence",
    "evidence_attempt",
    "evidence_finding",
    "external_refs",
    "external_refs_work_item",
    "external_refs_task",
    "external_refs_stage",
    "external_refs_attempt",
    "external_refs_finding",
    "worktree_work_item_bindings",
    "worktree_bindings_work_item",
];

/// Every v5 object name (tables and index) that a v1..v4 database must not use.
const V5_OBJECT_NAMES: [&str; 3] = ["stage_deferrals", "stage_deferrals_task", "task_deferrals"];

/// Schema v1, verbatim from `docs/implementation-contract.md` §10.3.
///
/// Do not edit this text. It is the historical schema of every database that
/// still declares `user_version = 1`, including the fixtures that prove a v1
/// database migrates without losing a row.
pub(crate) const V1_DDL: &str = r#"
CREATE TABLE repositories (
    id                       BLOB    NOT NULL PRIMARY KEY
                                     CHECK (typeof(id) = 'blob' AND length(id) = 16),
    canonical_git_common_dir TEXT    NOT NULL UNIQUE
                                     CHECK (length(canonical_git_common_dir) > 0),
    created_at_ms            INTEGER NOT NULL,
    registered_by_actor      TEXT    NOT NULL,
    registered_by_session    TEXT,
    registered_by_harness    TEXT
) STRICT;

CREATE TABLE repository_remotes (
    repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                       CHECK (length(repository_id) = 16),
    name          TEXT NOT NULL CHECK (length(name) > 0),
    url           TEXT NOT NULL CHECK (length(url) > 0),
    PRIMARY KEY (repository_id, name)
) STRICT;

CREATE INDEX repository_remotes_url ON repository_remotes (url);

CREATE TABLE worktrees (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    repository_id    BLOB    NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                             CHECK (length(repository_id) = 16),
    canonical_path   TEXT    NOT NULL CHECK (length(canonical_path) > 0),
    git_dir          TEXT    NOT NULL CHECK (length(git_dir) > 0),
    linked           INTEGER NOT NULL CHECK (linked IN (0, 1)),
    branch           TEXT,
    head_commit      TEXT,
    registered_at_ms INTEGER NOT NULL,
    UNIQUE (repository_id, canonical_path)
) STRICT;

CREATE TABLE idempotency_keys (
    key           TEXT    NOT NULL PRIMARY KEY CHECK (length(key) > 0),
    operation     TEXT    NOT NULL CHECK (length(operation) > 0),
    request_bytes BLOB    NOT NULL,
    response_json BLOB    NOT NULL,
    created_at_ms INTEGER NOT NULL
) STRICT;
"#;

/// Schema v2, verbatim from `docs/phase-2-contract.md` §3.1.
///
/// Additive throughout: it creates new tables and indexes and touches no v1
/// object. Only the work item tables are written in this slice; the task, stage
/// and dependency tables are frozen here so later slices cannot change DDL.
pub(crate) const V2_DDL: &str = r#"
CREATE TABLE work_items (
    id                 BLOB    NOT NULL PRIMARY KEY
                               CHECK (typeof(id) = 'blob' AND length(id) = 16),
    title              TEXT    NOT NULL CHECK (length(title) > 0),
    description        TEXT,
    version            INTEGER NOT NULL CHECK (version > 0),
    created_at_ms      INTEGER NOT NULL,
    created_by_actor   TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session TEXT,
    created_by_harness TEXT
) STRICT;

CREATE INDEX work_items_created ON work_items (created_at_ms, id);

CREATE TABLE work_item_repositories (
    work_item_id  BLOB NOT NULL REFERENCES work_items(id) ON DELETE RESTRICT
                       CHECK (length(work_item_id) = 16),
    repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                       CHECK (length(repository_id) = 16),
    PRIMARY KEY (work_item_id, repository_id)
) STRICT;

CREATE INDEX work_item_repositories_repository
    ON work_item_repositories (repository_id, work_item_id);

CREATE TABLE tasks (
    id                      BLOB    NOT NULL PRIMARY KEY
                                    CHECK (typeof(id) = 'blob' AND length(id) = 16),
    work_item_id            BLOB    NOT NULL REFERENCES work_items(id) ON DELETE RESTRICT
                                    CHECK (length(work_item_id) = 16),
    title                   TEXT    NOT NULL CHECK (length(title) > 0),
    description             TEXT,
    owner_actor             TEXT    NOT NULL CHECK (length(owner_actor) > 0),
    default_approver_actor  TEXT,
    version                 INTEGER NOT NULL CHECK (version > 0),
    created_at_ms           INTEGER NOT NULL,
    created_by_actor        TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session      TEXT,
    created_by_harness      TEXT
) STRICT;

CREATE INDEX tasks_work_item ON tasks (work_item_id, created_at_ms, id);

CREATE TABLE task_editors (
    task_id BLOB NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT
                 CHECK (length(task_id) = 16),
    actor   TEXT NOT NULL CHECK (length(actor) > 0),
    PRIMARY KEY (task_id, actor)
) STRICT;

CREATE TABLE stages (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id             BLOB    NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (length(task_id) = 16),
    title               TEXT    NOT NULL CHECK (length(title) > 0),
    description         TEXT,
    required            INTEGER NOT NULL CHECK (required IN (0, 1)),
    approver_actor      TEXT,
    definition_revision INTEGER NOT NULL CHECK (definition_revision > 0),
    version             INTEGER NOT NULL CHECK (version > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    UNIQUE (task_id, id)
) STRICT;

CREATE INDEX stages_task ON stages (task_id, created_at_ms, id);

CREATE TABLE stage_dependencies (
    task_id             BLOB    NOT NULL CHECK (length(task_id) = 16),
    stage_id            BLOB    NOT NULL CHECK (length(stage_id) = 16),
    depends_on_stage_id BLOB    NOT NULL CHECK (length(depends_on_stage_id) = 16),
    created_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (stage_id, depends_on_stage_id),
    CHECK (stage_id <> depends_on_stage_id),
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, depends_on_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_dependencies_predecessor
    ON stage_dependencies (task_id, depends_on_stage_id);
"#;

/// Schema v3, verbatim from `docs/phase-3-contract.md` §3.1.
///
/// Additive throughout: five new tables and seven new indexes, no `ALTER
/// TABLE`, and no v1 or v2 object or row is touched. The `CHECK` constraints
/// encode the execution lifecycle, so a row that contradicts itself cannot be
/// stored even by hand.
pub(crate) const V3_DDL: &str = r#"
CREATE TABLE task_closures (
    task_id           BLOB    NOT NULL PRIMARY KEY
                              REFERENCES tasks(id) ON DELETE RESTRICT
                              CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    outcome           TEXT    NOT NULL
                              CHECK (outcome IN ('completed', 'failed', 'cancelled')),
    reason            TEXT,
    closed_at_ms      INTEGER NOT NULL,
    closed_by_actor   TEXT    NOT NULL CHECK (length(closed_by_actor) > 0),
    closed_by_session TEXT,
    closed_by_harness TEXT,
    CHECK (
        (outcome = 'completed' AND (reason IS NULL OR length(reason) > 0))
        OR (outcome IN ('failed', 'cancelled') AND reason IS NOT NULL AND length(reason) > 0)
    )
) STRICT;

CREATE TABLE stage_assignments (
    stage_id            BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    task_id             BLOB    NOT NULL
                                CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    assignee_actor      TEXT    NOT NULL CHECK (length(assignee_actor) > 0),
    assigned_at_ms      INTEGER NOT NULL,
    assigned_by_actor   TEXT    NOT NULL CHECK (length(assigned_by_actor) > 0),
    assigned_by_session TEXT,
    assigned_by_harness TEXT,
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_assignments_task
    ON stage_assignments (task_id, stage_id);

CREATE TABLE stage_supersessions (
    superseded_stage_id   BLOB    NOT NULL PRIMARY KEY
                                  CHECK (typeof(superseded_stage_id) = 'blob' AND length(superseded_stage_id) = 16),
    superseding_stage_id  BLOB    NOT NULL UNIQUE
                                  CHECK (typeof(superseding_stage_id) = 'blob' AND length(superseding_stage_id) = 16),
    task_id               BLOB    NOT NULL
                                  CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    superseded_at_ms      INTEGER NOT NULL,
    superseded_by_actor   TEXT    NOT NULL CHECK (length(superseded_by_actor) > 0),
    superseded_by_session TEXT,
    superseded_by_harness TEXT,
    CHECK (superseded_stage_id <> superseding_stage_id),
    FOREIGN KEY (task_id, superseded_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, superseding_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_supersessions_task
    ON stage_supersessions (task_id, superseded_stage_id);

CREATE TABLE attempts (
    id                      BLOB    NOT NULL PRIMARY KEY
                                    CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id                 BLOB    NOT NULL
                                    CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    stage_id                BLOB    NOT NULL
                                    CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    attempt_number          INTEGER NOT NULL CHECK (attempt_number > 0),
    claim_id                BLOB    NOT NULL UNIQUE
                                    CHECK (typeof(claim_id) = 'blob' AND length(claim_id) = 16),
    generation              INTEGER NOT NULL CHECK (generation > 0),
    executor_actor          TEXT    NOT NULL CHECK (length(executor_actor) > 0),
    executor_session        TEXT,
    executor_harness        TEXT,
    definition_revision     INTEGER NOT NULL CHECK (definition_revision > 0),
    definition_title        TEXT    NOT NULL CHECK (length(definition_title) > 0),
    definition_description  TEXT,
    definition_required     INTEGER NOT NULL CHECK (definition_required IN (0, 1)),
    started_at_ms           INTEGER NOT NULL,
    lifecycle               TEXT    NOT NULL
                                    CHECK (lifecycle IN ('active', 'interrupted', 'submitted')),
    interruption_reason     TEXT
                                    CHECK (interruption_reason IS NULL OR interruption_reason IN (
                                        'claim_released', 'claim_recovered', 'claim_transferred',
                                        'task_completed', 'task_failed', 'task_cancelled'
                                    )),
    interruption_note       TEXT    CHECK (interruption_note IS NULL OR length(interruption_note) > 0),
    interrupted_at_ms       INTEGER,
    interrupted_by_actor    TEXT    CHECK (interrupted_by_actor IS NULL OR length(interrupted_by_actor) > 0),
    interrupted_by_session  TEXT,
    interrupted_by_harness  TEXT,
    execution_outcome       TEXT
                                    CHECK (execution_outcome IS NULL OR execution_outcome IN ('succeeded', 'failed', 'blocked')),
    outcome_reason          TEXT    CHECK (outcome_reason IS NULL OR length(outcome_reason) > 0),
    submitted_at_ms         INTEGER,
    review_state            TEXT
                                    CHECK (review_state IS NULL OR review_state IN ('pending_review', 'accepted', 'rejected')),
    review_reason           TEXT    CHECK (review_reason IS NULL OR length(review_reason) > 0),
    reviewed_at_ms          INTEGER,
    reviewed_by_actor       TEXT    CHECK (reviewed_by_actor IS NULL OR length(reviewed_by_actor) > 0),
    reviewed_by_session     TEXT,
    reviewed_by_harness     TEXT,
    UNIQUE (stage_id, attempt_number),
    UNIQUE (stage_id, generation),
    UNIQUE (task_id, stage_id, id),
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    CHECK (
        (lifecycle = 'active'
            AND interruption_reason IS NULL AND interruption_note IS NULL
            AND interrupted_at_ms IS NULL AND interrupted_by_actor IS NULL
            AND interrupted_by_session IS NULL AND interrupted_by_harness IS NULL
            AND execution_outcome IS NULL AND outcome_reason IS NULL AND submitted_at_ms IS NULL
            AND review_state IS NULL AND review_reason IS NULL AND reviewed_at_ms IS NULL
            AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
        OR
        (lifecycle = 'interrupted'
            AND interruption_reason IS NOT NULL AND interrupted_at_ms IS NOT NULL
            AND interrupted_by_actor IS NOT NULL
            AND execution_outcome IS NULL AND outcome_reason IS NULL AND submitted_at_ms IS NULL
            AND review_state IS NULL AND review_reason IS NULL AND reviewed_at_ms IS NULL
            AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
        OR
        (lifecycle = 'submitted'
            AND interruption_reason IS NULL AND interruption_note IS NULL
            AND interrupted_at_ms IS NULL AND interrupted_by_actor IS NULL
            AND interrupted_by_session IS NULL AND interrupted_by_harness IS NULL
            AND execution_outcome IS NOT NULL AND submitted_at_ms IS NOT NULL
            AND (
                (execution_outcome IN ('failed', 'blocked')
                    AND outcome_reason IS NOT NULL
                    AND review_state IS NULL AND review_reason IS NULL AND reviewed_at_ms IS NULL
                    AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
                OR
                (execution_outcome = 'succeeded'
                    AND review_state IS NOT NULL
                    AND (
                        (review_state = 'pending_review'
                            AND review_reason IS NULL AND reviewed_at_ms IS NULL
                            AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
                        OR
                        (review_state = 'accepted'
                            AND reviewed_at_ms IS NOT NULL AND reviewed_by_actor IS NOT NULL)
                        OR
                        (review_state = 'rejected'
                            AND review_reason IS NOT NULL
                            AND reviewed_at_ms IS NOT NULL AND reviewed_by_actor IS NOT NULL)
                    ))
            ))
    )
) STRICT;

CREATE INDEX attempts_task_stage
    ON attempts (task_id, stage_id, attempt_number);

CREATE UNIQUE INDEX attempts_one_accepted_per_stage
    ON attempts (stage_id)
    WHERE review_state = 'accepted';

CREATE UNIQUE INDEX attempts_one_pending_review_per_stage
    ON attempts (stage_id)
    WHERE review_state = 'pending_review';

CREATE TABLE claims (
    id               BLOB    NOT NULL PRIMARY KEY
                             CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id          BLOB    NOT NULL
                             CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    stage_id         BLOB    NOT NULL
                             CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    attempt_id       BLOB    NOT NULL UNIQUE
                             CHECK (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16),
    generation       INTEGER NOT NULL CHECK (generation > 0),
    holder_actor     TEXT    NOT NULL CHECK (length(holder_actor) > 0),
    holder_session   TEXT,
    holder_harness   TEXT,
    lease_ms         INTEGER NOT NULL CHECK (lease_ms > 0),
    acquired_at_ms   INTEGER NOT NULL,
    renewed_at_ms    INTEGER,
    expires_at_ms    INTEGER NOT NULL CHECK (expires_at_ms > acquired_at_ms),
    ended_at_ms      INTEGER,
    end_reason       TEXT    CHECK (end_reason IS NULL OR end_reason IN (
                                'submitted', 'released', 'recovered', 'transferred',
                                'task_completed', 'task_failed', 'task_cancelled'
                            )),
    ended_by_actor   TEXT    CHECK (ended_by_actor IS NULL OR length(ended_by_actor) > 0),
    ended_by_session TEXT,
    ended_by_harness TEXT,
    UNIQUE (stage_id, generation),
    FOREIGN KEY (task_id, stage_id, attempt_id)
        REFERENCES attempts (task_id, stage_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (id)
        REFERENCES attempts (claim_id) ON DELETE RESTRICT,
    CHECK (
        (ended_at_ms IS NULL AND end_reason IS NULL AND ended_by_actor IS NULL
            AND ended_by_session IS NULL AND ended_by_harness IS NULL)
        OR
        (ended_at_ms IS NOT NULL AND end_reason IS NOT NULL AND ended_by_actor IS NOT NULL)
    )
) STRICT;

CREATE UNIQUE INDEX claims_one_open_per_stage
    ON claims (stage_id)
    WHERE ended_at_ms IS NULL;

CREATE INDEX claims_open_by_task
    ON claims (task_id, stage_id)
    WHERE ended_at_ms IS NULL;
"#;

/// Schema v4, verbatim from `docs/phase-4-contract.md` §2.1.
///
/// Additive throughout: four new `STRICT` tables and ten new indexes, no `ALTER
/// TABLE`, and no v1, v2 or v3 object or row is touched. The `CHECK` constraints
/// encode the finding disposition, the one-target rule of evidence and external
/// references, and the explicit worktree binding, so a row that contradicts
/// itself cannot be stored even by hand.
pub(crate) const V4_DDL: &str = r#"
CREATE TABLE findings (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    repository_id       BLOB    NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                                CHECK (typeof(repository_id) = 'blob' AND length(repository_id) = 16),
    title               TEXT    NOT NULL CHECK (length(title) > 0),
    description         TEXT    CHECK (description IS NULL OR length(description) > 0),
    disposition         TEXT    NOT NULL
                                CHECK (disposition IN ('open', 'resolved', 'dismissed', 'deferred')),
    disposition_reason  TEXT    CHECK (disposition_reason IS NULL OR length(disposition_reason) > 0),
    work_item_id        BLOB    REFERENCES work_items(id) ON DELETE RESTRICT
                                CHECK (work_item_id IS NULL OR (typeof(work_item_id) = 'blob' AND length(work_item_id) = 16)),
    task_id             BLOB    REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (task_id IS NULL OR (typeof(task_id) = 'blob' AND length(task_id) = 16)),
    stage_id            BLOB    REFERENCES stages(id) ON DELETE RESTRICT
                                CHECK (stage_id IS NULL OR (typeof(stage_id) = 'blob' AND length(stage_id) = 16)),
    attempt_id          BLOB    REFERENCES attempts(id) ON DELETE RESTRICT
                                CHECK (attempt_id IS NULL OR (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16)),
    version             INTEGER NOT NULL CHECK (version > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    updated_at_ms       INTEGER NOT NULL,
    updated_by_actor    TEXT    NOT NULL CHECK (length(updated_by_actor) > 0),
    updated_by_session  TEXT,
    updated_by_harness  TEXT,
    CHECK (
        (disposition = 'open' AND disposition_reason IS NULL)
        OR (disposition = 'resolved')
        OR (disposition IN ('dismissed', 'deferred') AND disposition_reason IS NOT NULL)
    )
) STRICT;

CREATE INDEX findings_created ON findings (created_at_ms, id);
CREATE INDEX findings_repository_disposition
    ON findings (repository_id, disposition, created_at_ms, id);

CREATE TABLE evidence (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    target_entity       TEXT    NOT NULL CHECK (target_entity IN ('attempt', 'finding')),
    attempt_id          BLOB    REFERENCES attempts(id) ON DELETE RESTRICT
                                CHECK (attempt_id IS NULL OR (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16)),
    finding_id          BLOB    REFERENCES findings(id) ON DELETE RESTRICT
                                CHECK (finding_id IS NULL OR (typeof(finding_id) = 'blob' AND length(finding_id) = 16)),
    kind                TEXT    NOT NULL CHECK (length(kind) > 0),
    reference           TEXT    CHECK (reference IS NULL OR length(reference) > 0),
    inline_text         TEXT    CHECK (inline_text IS NULL OR length(inline_text) > 0),
    description         TEXT    CHECK (description IS NULL OR length(description) > 0),
    source              TEXT    CHECK (source IS NULL OR length(source) > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    CHECK (
        (target_entity = 'attempt' AND attempt_id IS NOT NULL AND finding_id IS NULL)
        OR (target_entity = 'finding' AND finding_id IS NOT NULL AND attempt_id IS NULL)
    ),
    CHECK (reference IS NOT NULL OR inline_text IS NOT NULL)
) STRICT;

CREATE INDEX evidence_attempt
    ON evidence (attempt_id, created_at_ms, id)
    WHERE attempt_id IS NOT NULL;

CREATE INDEX evidence_finding
    ON evidence (finding_id, created_at_ms, id)
    WHERE finding_id IS NOT NULL;

CREATE TABLE external_refs (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    target_entity       TEXT    NOT NULL
                                CHECK (target_entity IN ('work_item', 'task', 'stage', 'attempt', 'finding')),
    work_item_id        BLOB    REFERENCES work_items(id) ON DELETE RESTRICT
                                CHECK (work_item_id IS NULL OR (typeof(work_item_id) = 'blob' AND length(work_item_id) = 16)),
    task_id             BLOB    REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (task_id IS NULL OR (typeof(task_id) = 'blob' AND length(task_id) = 16)),
    stage_id            BLOB    REFERENCES stages(id) ON DELETE RESTRICT
                                CHECK (stage_id IS NULL OR (typeof(stage_id) = 'blob' AND length(stage_id) = 16)),
    attempt_id          BLOB    REFERENCES attempts(id) ON DELETE RESTRICT
                                CHECK (attempt_id IS NULL OR (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16)),
    finding_id          BLOB    REFERENCES findings(id) ON DELETE RESTRICT
                                CHECK (finding_id IS NULL OR (typeof(finding_id) = 'blob' AND length(finding_id) = 16)),
    system              TEXT    NOT NULL CHECK (length(system) > 0),
    external_id         TEXT    CHECK (external_id IS NULL OR length(external_id) > 0),
    url                 TEXT    CHECK (url IS NULL OR length(url) > 0),
    title               TEXT    CHECK (title IS NULL OR length(title) > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    CHECK (
        (target_entity = 'work_item' AND work_item_id IS NOT NULL AND task_id IS NULL AND stage_id IS NULL AND attempt_id IS NULL AND finding_id IS NULL)
        OR (target_entity = 'task' AND work_item_id IS NULL AND task_id IS NOT NULL AND stage_id IS NULL AND attempt_id IS NULL AND finding_id IS NULL)
        OR (target_entity = 'stage' AND work_item_id IS NULL AND task_id IS NULL AND stage_id IS NOT NULL AND attempt_id IS NULL AND finding_id IS NULL)
        OR (target_entity = 'attempt' AND work_item_id IS NULL AND task_id IS NULL AND stage_id IS NULL AND attempt_id IS NOT NULL AND finding_id IS NULL)
        OR (target_entity = 'finding' AND work_item_id IS NULL AND task_id IS NULL AND stage_id IS NULL AND attempt_id IS NULL AND finding_id IS NOT NULL)
    ),
    CHECK (external_id IS NOT NULL OR url IS NOT NULL)
) STRICT;

CREATE INDEX external_refs_work_item
    ON external_refs (work_item_id, created_at_ms, id)
    WHERE work_item_id IS NOT NULL;
CREATE INDEX external_refs_task
    ON external_refs (task_id, created_at_ms, id)
    WHERE task_id IS NOT NULL;
CREATE INDEX external_refs_stage
    ON external_refs (stage_id, created_at_ms, id)
    WHERE stage_id IS NOT NULL;
CREATE INDEX external_refs_attempt
    ON external_refs (attempt_id, created_at_ms, id)
    WHERE attempt_id IS NOT NULL;
CREATE INDEX external_refs_finding
    ON external_refs (finding_id, created_at_ms, id)
    WHERE finding_id IS NOT NULL;

CREATE TABLE worktree_work_item_bindings (
    worktree_id      BLOB    NOT NULL PRIMARY KEY
                             REFERENCES worktrees(id) ON DELETE RESTRICT
                             CHECK (typeof(worktree_id) = 'blob' AND length(worktree_id) = 16),
    work_item_id     BLOB    NOT NULL
                             REFERENCES work_items(id) ON DELETE RESTRICT
                             CHECK (typeof(work_item_id) = 'blob' AND length(work_item_id) = 16),
    bound_at_ms      INTEGER NOT NULL,
    bound_by_actor   TEXT    NOT NULL CHECK (length(bound_by_actor) > 0),
    bound_by_session TEXT,
    bound_by_harness TEXT
) STRICT;

CREATE INDEX worktree_bindings_work_item
    ON worktree_work_item_bindings (work_item_id, worktree_id);
"#;

/// Schema v5 adds deferral state without altering any existing table.
pub(crate) const V5_DDL: &str = r#"
CREATE TABLE stage_deferrals (
    stage_id BLOB NOT NULL PRIMARY KEY CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    task_id BLOB NOT NULL CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    reason TEXT NOT NULL CHECK (length(reason) > 0),
    until_ms INTEGER CHECK (until_ms IS NULL OR until_ms > 0),
    deferred_at_ms INTEGER NOT NULL,
    deferred_by_actor TEXT NOT NULL CHECK (length(deferred_by_actor) > 0),
    deferred_by_session TEXT,
    deferred_by_harness TEXT,
    FOREIGN KEY (task_id, stage_id) REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_deferrals_task ON stage_deferrals (task_id, stage_id);

CREATE TABLE task_deferrals (
    task_id BLOB NOT NULL PRIMARY KEY REFERENCES tasks(id) ON DELETE RESTRICT CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    reason TEXT NOT NULL CHECK (length(reason) > 0),
    until_ms INTEGER CHECK (until_ms IS NULL OR until_ms > 0),
    deferred_at_ms INTEGER NOT NULL,
    deferred_by_actor TEXT NOT NULL CHECK (length(deferred_by_actor) > 0),
    deferred_by_session TEXT,
    deferred_by_harness TEXT
) STRICT;
"#;

pub(crate) const V6_OBJECT_NAMES: [&str; 4] = [
    "attempt_blockers",
    "attempt_evidence_waivers",
    "evidence_artifacts",
    "evidence_artifacts_sha256",
];

/// Schema v6 adds typed blocker and evidence metadata side tables.
pub(crate) const V6_DDL: &str = r#"
CREATE TABLE attempt_blockers (
    attempt_id BLOB NOT NULL PRIMARY KEY
        CHECK (typeof(attempt_id)='blob' AND length(attempt_id)=16)
        REFERENCES attempts(id) ON DELETE RESTRICT,
    class TEXT NOT NULL CHECK (class = 'external'),
    unblock_action TEXT NOT NULL CHECK (length(unblock_action) > 0),
    recorded_at_ms INTEGER NOT NULL,
    recorded_by_actor TEXT NOT NULL CHECK (length(recorded_by_actor) > 0),
    recorded_by_session TEXT,
    recorded_by_harness TEXT
) STRICT;

CREATE TABLE attempt_evidence_waivers (
    attempt_id BLOB NOT NULL PRIMARY KEY
        CHECK (typeof(attempt_id)='blob' AND length(attempt_id)=16)
        REFERENCES attempts(id) ON DELETE RESTRICT,
    reason TEXT NOT NULL CHECK (length(reason) > 0),
    waived_at_ms INTEGER NOT NULL,
    waived_by_actor TEXT NOT NULL CHECK (length(waived_by_actor) > 0),
    waived_by_session TEXT,
    waived_by_harness TEXT
) STRICT;

CREATE TABLE evidence_artifacts (
    evidence_id BLOB NOT NULL PRIMARY KEY
        CHECK (typeof(evidence_id)='blob' AND length(evidence_id)=16)
        REFERENCES evidence(id) ON DELETE RESTRICT,
    uri TEXT NOT NULL CHECK (length(uri) > 0),
    sha256 TEXT NOT NULL
        CHECK (length(sha256)=64 AND sha256=lower(sha256) AND sha256 NOT GLOB '*[^0-9a-f]*'),
    media_type TEXT CHECK (media_type IS NULL OR length(media_type) > 0),
    recorded_at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX evidence_artifacts_sha256 ON evidence_artifacts (sha256);
"#;

/// Every object introduced by the additive v7 migration, in DDL order.
pub(crate) const V7_OBJECT_NAMES: [&str; 15] = [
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

/// Schema v7 adds policy snapshots and verification observation tables: four
/// tables and eleven indexes. It is create-only; no legacy table is altered.
pub(crate) const V7_DDL: &str = r#"
CREATE TABLE task_policy_snapshots (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    task_id BLOB NOT NULL CHECK (typeof(task_id)='blob' AND length(task_id)=16) REFERENCES tasks(id) ON DELETE RESTRICT,
    revision INTEGER NOT NULL CHECK (revision > 0),
    config_digest TEXT NOT NULL CHECK (length(config_digest)=64 AND config_digest=lower(config_digest) AND config_digest NOT GLOB '*[^0-9a-f]*'),
    previous_config_digest TEXT CHECK (previous_config_digest IS NULL OR (length(previous_config_digest)=64 AND previous_config_digest=lower(previous_config_digest) AND previous_config_digest NOT GLOB '*[^0-9a-f]*')),
    source_path TEXT NOT NULL CHECK (length(source_path)>0),
    source_revision TEXT CHECK (source_revision IS NULL OR length(source_revision)>0),
    selected_template TEXT CHECK (selected_template IS NULL OR length(selected_template)>0),
    resolved_graph_json TEXT NOT NULL CHECK (json_valid(resolved_graph_json) AND json_type(resolved_graph_json)='object'),
    resolved_policy_json TEXT NOT NULL CHECK (json_valid(resolved_policy_json) AND json_type(resolved_policy_json)='object'),
    captured_at_ms INTEGER NOT NULL,
    captured_by_actor TEXT NOT NULL CHECK (length(captured_by_actor)>0),
    captured_by_session TEXT,
    captured_by_harness TEXT,
    refresh_reason TEXT CHECK (refresh_reason IS NULL OR length(refresh_reason)>0),
    UNIQUE (task_id, revision)
) STRICT;
CREATE INDEX task_policy_snapshots_config ON task_policy_snapshots (config_digest, captured_at_ms);
CREATE INDEX task_policy_snapshots_source ON task_policy_snapshots (source_path, captured_at_ms);

CREATE TABLE verification_runs (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    repository_id BLOB NOT NULL CHECK (typeof(repository_id)='blob' AND length(repository_id)=16) REFERENCES repositories(id) ON DELETE RESTRICT,
    worktree_id BLOB CHECK (worktree_id IS NULL OR (typeof(worktree_id)='blob' AND length(worktree_id)=16)) REFERENCES worktrees(id) ON DELETE RESTRICT,
    verifier_key TEXT NOT NULL CHECK (length(verifier_key)>0),
    verifier_revision INTEGER NOT NULL CHECK (verifier_revision>0),
    definition_sha256 TEXT NOT NULL CHECK (length(definition_sha256)=64 AND definition_sha256=lower(definition_sha256) AND definition_sha256 NOT GLOB '*[^0-9a-f]*'),
    tool_version TEXT CHECK (tool_version IS NULL OR length(tool_version)>0),
    adapter_version TEXT NOT NULL CHECK (length(adapter_version)>0),
    task_id BLOB CHECK (task_id IS NULL OR (typeof(task_id)='blob' AND length(task_id)=16)) REFERENCES tasks(id) ON DELETE RESTRICT,
    stage_id BLOB CHECK (stage_id IS NULL OR (typeof(stage_id)='blob' AND length(stage_id)=16)),
    attempt_id BLOB CHECK (attempt_id IS NULL OR (typeof(attempt_id)='blob' AND length(attempt_id)=16)),
    claim_id BLOB CHECK (claim_id IS NULL OR (typeof(claim_id)='blob' AND length(claim_id)=16)) REFERENCES claims(id) ON DELETE RESTRICT,
    generation INTEGER CHECK (generation IS NULL OR generation>0),
    policy_snapshot_revision INTEGER CHECK (policy_snapshot_revision IS NULL OR policy_snapshot_revision>0),
    provenance TEXT NOT NULL CHECK (provenance IN ('observed_by_olor','imported_report','agent_assertion')),
    freshness_mode TEXT NOT NULL CHECK (freshness_mode IN ('pre_post_hash','point_in_time_import')),
    verification_class TEXT NOT NULL CHECK (verification_class IN ('command','trace_match','bounded_check','exhaustive_model','inductive_proof')),
    exploration_complete INTEGER CHECK (exploration_complete IS NULL OR exploration_complete IN (0,1)),
    lifecycle TEXT NOT NULL CHECK (lifecycle IN ('running','finished')),
    outcome TEXT CHECK (outcome IS NULL OR outcome IN ('passed','failed','execution_error','timeout','unsupported','skipped')),
    eligibility TEXT CHECK (eligibility IS NULL OR eligibility IN ('valid','stale','stale_fence','ineligible')),
    complete INTEGER NOT NULL DEFAULT 0 CHECK (complete IN (0,1)),
    scope_declared INTEGER NOT NULL DEFAULT 0 CHECK (scope_declared IN (0,1)),
    scope_complete INTEGER NOT NULL DEFAULT 0 CHECK (scope_complete IN (0,1)),
    reusable INTEGER NOT NULL DEFAULT 0 CHECK (reusable IN (0,1)),
    started_at_ms INTEGER NOT NULL,
    finished_at_ms INTEGER,
    duration_ms INTEGER CHECK (duration_ms IS NULL OR duration_ms>=0),
    pre_fingerprint TEXT CHECK (pre_fingerprint IS NULL OR (length(pre_fingerprint)=64 AND pre_fingerprint=lower(pre_fingerprint) AND pre_fingerprint NOT GLOB '*[^0-9a-f]*')),
    post_fingerprint TEXT CHECK (post_fingerprint IS NULL OR (length(post_fingerprint)=64 AND post_fingerprint=lower(post_fingerprint) AND post_fingerprint NOT GLOB '*[^0-9a-f]*')),
    input_scope_digest TEXT CHECK (input_scope_digest IS NULL OR (length(input_scope_digest)=64 AND input_scope_digest=lower(input_scope_digest) AND input_scope_digest NOT GLOB '*[^0-9a-f]*')),
    errors INTEGER NOT NULL DEFAULT 0 CHECK (errors>=0),
    warnings INTEGER NOT NULL DEFAULT 0 CHECK (warnings>=0),
    notes INTEGER NOT NULL DEFAULT 0 CHECK (notes>=0),
    policy_verdict TEXT NOT NULL DEFAULT 'not_evaluated' CHECK (policy_verdict IN ('not_evaluated','pass','fail','advisory')),
    reason TEXT CHECK (reason IS NULL OR length(reason)>0),
    artifact_uri TEXT CHECK (artifact_uri IS NULL OR length(artifact_uri)>0),
    artifact_sha256 TEXT CHECK (artifact_sha256 IS NULL OR (length(artifact_sha256)=64 AND artifact_sha256=lower(artifact_sha256) AND artifact_sha256 NOT GLOB '*[^0-9a-f]*')),
    artifact_bytes INTEGER CHECK (artifact_bytes IS NULL OR artifact_bytes>=0),
    artifact_refs_json TEXT CHECK (artifact_refs_json IS NULL OR (json_valid(artifact_refs_json) AND json_type(artifact_refs_json)='array')),
    bounds_json TEXT CHECK (bounds_json IS NULL OR json_valid(bounds_json)),
    assumptions_json TEXT CHECK (assumptions_json IS NULL OR json_valid(assumptions_json)),
    counterexamples_json TEXT CHECK (counterexamples_json IS NULL OR json_valid(counterexamples_json)),
    runner_pid INTEGER CHECK (runner_pid IS NULL OR runner_pid>0),
    runner_start_token TEXT CHECK (runner_start_token IS NULL OR length(runner_start_token)>0),
    exit_code INTEGER,
    signal INTEGER CHECK (signal IS NULL OR signal>0),
    FOREIGN KEY (task_id, stage_id) REFERENCES stages(task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, stage_id, attempt_id) REFERENCES attempts(task_id, stage_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, policy_snapshot_revision) REFERENCES task_policy_snapshots(task_id, revision) ON DELETE RESTRICT,
    CHECK ((stage_id IS NULL) OR task_id IS NOT NULL),
    CHECK ((attempt_id IS NULL) OR (task_id IS NOT NULL AND stage_id IS NOT NULL)),
    CHECK ((claim_id IS NULL AND generation IS NULL) OR (claim_id IS NOT NULL AND generation IS NOT NULL AND task_id IS NOT NULL AND stage_id IS NOT NULL AND attempt_id IS NOT NULL)),
    CHECK (policy_snapshot_revision IS NULL OR task_id IS NOT NULL),
    CHECK ((artifact_uri IS NULL AND artifact_sha256 IS NULL AND artifact_bytes IS NULL) OR (artifact_uri IS NOT NULL AND artifact_sha256 IS NOT NULL AND artifact_bytes IS NOT NULL)),
    CHECK ((lifecycle='running' AND finished_at_ms IS NULL AND duration_ms IS NULL AND outcome IS NULL AND eligibility IS NULL AND complete=0)
        OR (lifecycle='finished' AND finished_at_ms IS NOT NULL AND duration_ms IS NOT NULL AND outcome IS NOT NULL AND eligibility IS NOT NULL AND finished_at_ms>=started_at_ms)),
    CHECK (eligibility IS NOT 'valid' OR (lifecycle='finished' AND complete=1 AND scope_complete=1 AND outcome IN ('passed','failed') AND input_scope_digest IS NOT NULL AND pre_fingerprint IS NOT NULL AND post_fingerprint IS NOT NULL AND pre_fingerprint=post_fingerprint)),
    CHECK (reusable=0 OR (scope_declared=1 AND scope_complete=1 AND complete=1 AND eligibility='valid'))
) STRICT;
CREATE INDEX verification_runs_repo_verifier ON verification_runs (repository_id, verifier_key, started_at_ms DESC, id);
CREATE INDEX verification_runs_task ON verification_runs (task_id, stage_id, started_at_ms DESC) WHERE task_id IS NOT NULL;
CREATE INDEX verification_runs_attempt ON verification_runs (attempt_id, started_at_ms DESC) WHERE attempt_id IS NOT NULL;
CREATE INDEX verification_runs_claim_generation ON verification_runs (claim_id, generation) WHERE claim_id IS NOT NULL;
CREATE INDEX verification_runs_artifact_sha256 ON verification_runs (artifact_sha256) WHERE artifact_sha256 IS NOT NULL;
CREATE INDEX verification_runs_running ON verification_runs (started_at_ms) WHERE lifecycle='running';

CREATE TABLE verification_waivers (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    repository_id BLOB NOT NULL CHECK (typeof(repository_id)='blob' AND length(repository_id)=16) REFERENCES repositories(id) ON DELETE RESTRICT,
    task_id BLOB NOT NULL CHECK (typeof(task_id)='blob' AND length(task_id)=16) REFERENCES tasks(id) ON DELETE RESTRICT,
    stage_id BLOB CHECK (stage_id IS NULL OR (typeof(stage_id)='blob' AND length(stage_id)=16)),
    verifier_key TEXT NOT NULL CHECK (length(verifier_key)>0),
    scope_key TEXT NOT NULL CHECK (length(scope_key)>0),
    diagnostic_identity TEXT CHECK (diagnostic_identity IS NULL OR length(diagnostic_identity)>0),
    config_rule_digest TEXT NOT NULL CHECK (length(config_rule_digest)=64 AND config_rule_digest=lower(config_rule_digest) AND config_rule_digest NOT GLOB '*[^0-9a-f]*'),
    reason TEXT NOT NULL CHECK (length(reason)>0),
    granted_by_actor TEXT NOT NULL CHECK (length(granted_by_actor)>0),
    granted_by_session TEXT,
    granted_by_harness TEXT,
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER,
    permanent INTEGER NOT NULL CHECK (permanent IN (0,1)),
    revoked_at_ms INTEGER,
    revoked_by_actor TEXT CHECK (revoked_by_actor IS NULL OR length(revoked_by_actor)>0),
    revoked_by_session TEXT,
    revoked_by_harness TEXT,
    revoke_reason TEXT CHECK (revoke_reason IS NULL OR length(revoke_reason)>0),
    FOREIGN KEY (task_id, stage_id) REFERENCES stages(task_id, id) ON DELETE RESTRICT,
    CHECK ((permanent=1 AND expires_at_ms IS NULL) OR (permanent=0 AND expires_at_ms IS NOT NULL AND expires_at_ms>created_at_ms)),
    CHECK ((revoked_at_ms IS NULL AND revoked_by_actor IS NULL AND revoked_by_session IS NULL AND revoked_by_harness IS NULL AND revoke_reason IS NULL)
        OR (revoked_at_ms IS NOT NULL AND revoked_at_ms>=created_at_ms AND revoked_by_actor IS NOT NULL AND revoke_reason IS NOT NULL AND length(revoke_reason)>0))
) STRICT;
CREATE INDEX verification_waivers_scope ON verification_waivers (repository_id, verifier_key, task_id, stage_id, diagnostic_identity, expires_at_ms);
CREATE INDEX verification_waivers_active_expiry ON verification_waivers (expires_at_ms) WHERE revoked_at_ms IS NULL AND permanent=0;

CREATE TABLE verification_baselines (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    repository_id BLOB NOT NULL CHECK (typeof(repository_id)='blob' AND length(repository_id)=16) REFERENCES repositories(id) ON DELETE RESTRICT,
    verifier_key TEXT NOT NULL CHECK (length(verifier_key)>0),
    definition_sha256 TEXT NOT NULL CHECK (length(definition_sha256)=64 AND definition_sha256=lower(definition_sha256) AND definition_sha256 NOT GLOB '*[^0-9a-f]*'),
    input_scope_digest TEXT NOT NULL CHECK (length(input_scope_digest)=64 AND input_scope_digest=lower(input_scope_digest) AND input_scope_digest NOT GLOB '*[^0-9a-f]*'),
    revision INTEGER NOT NULL CHECK (revision > 0),
    run_id BLOB NOT NULL CHECK (typeof(run_id)='blob' AND length(run_id)=16) REFERENCES verification_runs(id) ON DELETE RESTRICT,
    reason TEXT NOT NULL CHECK (length(reason)>0),
    set_at_ms INTEGER NOT NULL,
    set_by_actor TEXT NOT NULL CHECK (length(set_by_actor)>0),
    set_by_session TEXT,
    set_by_harness TEXT,
    UNIQUE (repository_id, verifier_key, definition_sha256, input_scope_digest, revision)
) STRICT;
CREATE INDEX verification_baselines_run ON verification_baselines (run_id);
"#;

/// Read `PRAGMA user_version`; `0` means no schema has ever been applied.
pub(crate) fn user_version(conn: &Connection, db_path: &Path) -> Result<i64, OlorError> {
    conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map_err(|error| conn::sql_failure(db_path, "read the database schema version", error))
}

/// Classify the database schema without modifying it.
pub(crate) fn state(conn: &Connection, db_path: &Path) -> Result<SchemaState, OlorError> {
    let found = user_version(conn, db_path)?;
    Ok(match found.cmp(&SCHEMA_VERSION) {
        Ordering::Equal => SchemaState::Current,
        Ordering::Greater => SchemaState::Future {
            found,
            supported: SCHEMA_VERSION,
        },
        Ordering::Less => SchemaState::Older {
            found,
            required: SCHEMA_VERSION,
        },
    })
}

/// Create or extend the schema when needed; refuse anything unsupported.
///
/// The version, the ownership check and any needed DDL run inside one
/// `BEGIN IMMEDIATE` transaction. Reading the version beforehand would let a
/// second process that queues behind a first, concurrent initialiser take a
/// stale branch and either replay the DDL or misclassify the now-current tables
/// as partial. With the check inside the write lock, the second initialiser
/// always observes the completed schema and takes the no-op path.
pub(crate) fn ensure_schema(db_path: &Path, conn: &mut Connection) -> Result<i64, OlorError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| conn::sql_failure(db_path, "begin the schema check", error))?;
    let found = user_version(&tx, db_path)?;
    if found > SCHEMA_VERSION {
        return Err(OlorError::schema_too_new(db_path, found, SCHEMA_VERSION));
    }
    if found == SCHEMA_VERSION {
        ensure_tables_present(&tx, db_path, found, &OWNED_TABLES)?;
        tx.commit()
            .map_err(|error| conn::sql_failure(db_path, "close the schema check", error))?;
        return Ok(found);
    }
    match found {
        0 => {
            let existing = existing_objects(&tx, db_path)?;
            if !existing.is_empty() {
                // Dropping the transaction rolls back; the file is untouched.
                return Err(refuse_foreign_schema(db_path, &existing));
            }
            apply_ddl(&tx, db_path, V1_DDL, "apply schema v1")?;
            apply_ddl(&tx, db_path, V2_DDL, "apply schema v2")?;
            apply_ddl(&tx, db_path, V3_DDL, "apply schema v3")?;
            apply_ddl(&tx, db_path, V4_DDL, "apply schema v4")?;
            apply_ddl(&tx, db_path, V5_DDL, "apply schema v5")?;
            apply_ddl(&tx, db_path, V6_DDL, "apply schema v6")?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        1 => {
            ensure_tables_present(&tx, db_path, found, &V1_TABLES)?;
            refuse_collision(&tx, db_path, &V2_OBJECT_NAMES, 2)?;
            refuse_collision(&tx, db_path, &V3_OBJECT_NAMES, 3)?;
            refuse_collision(&tx, db_path, &V4_OBJECT_NAMES, 4)?;
            refuse_collision(&tx, db_path, &V5_OBJECT_NAMES, 5)?;
            refuse_collision(&tx, db_path, &V6_OBJECT_NAMES, 6)?;
            refuse_collision(&tx, db_path, &V7_OBJECT_NAMES, 7)?;
            apply_ddl(&tx, db_path, V2_DDL, "apply schema v2")?;
            apply_ddl(&tx, db_path, V3_DDL, "apply schema v3")?;
            apply_ddl(&tx, db_path, V4_DDL, "apply schema v4")?;
            apply_ddl(&tx, db_path, V5_DDL, "apply schema v5")?;
            apply_ddl(&tx, db_path, V6_DDL, "apply schema v6")?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        2 => {
            ensure_tables_present(&tx, db_path, found, &V2_TABLES)?;
            refuse_collision(&tx, db_path, &V3_OBJECT_NAMES, 3)?;
            refuse_collision(&tx, db_path, &V4_OBJECT_NAMES, 4)?;
            refuse_collision(&tx, db_path, &V5_OBJECT_NAMES, 5)?;
            refuse_collision(&tx, db_path, &V6_OBJECT_NAMES, 6)?;
            refuse_collision(&tx, db_path, &V7_OBJECT_NAMES, 7)?;
            apply_ddl(&tx, db_path, V3_DDL, "apply schema v3")?;
            apply_ddl(&tx, db_path, V4_DDL, "apply schema v4")?;
            apply_ddl(&tx, db_path, V5_DDL, "apply schema v5")?;
            apply_ddl(&tx, db_path, V6_DDL, "apply schema v6")?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        3 => {
            ensure_tables_present(&tx, db_path, found, &V3_TABLES)?;
            refuse_collision(&tx, db_path, &V4_OBJECT_NAMES, 4)?;
            refuse_collision(&tx, db_path, &V5_OBJECT_NAMES, 5)?;
            refuse_collision(&tx, db_path, &V6_OBJECT_NAMES, 6)?;
            refuse_collision(&tx, db_path, &V7_OBJECT_NAMES, 7)?;
            apply_ddl(&tx, db_path, V4_DDL, "apply schema v4")?;
            apply_ddl(&tx, db_path, V5_DDL, "apply schema v5")?;
            apply_ddl(&tx, db_path, V6_DDL, "apply schema v6")?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        4 => {
            ensure_tables_present(&tx, db_path, found, &V4_TABLES)?;
            refuse_collision(&tx, db_path, &V5_OBJECT_NAMES, 5)?;
            refuse_collision(&tx, db_path, &V6_OBJECT_NAMES, 6)?;
            refuse_collision(&tx, db_path, &V7_OBJECT_NAMES, 7)?;
            apply_ddl(&tx, db_path, V5_DDL, "apply schema v5")?;
            apply_ddl(&tx, db_path, V6_DDL, "apply schema v6")?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        5 => {
            ensure_tables_present(&tx, db_path, found, &V5_TABLES)?;
            refuse_collision(&tx, db_path, &V6_OBJECT_NAMES, 6)?;
            refuse_collision(&tx, db_path, &V7_OBJECT_NAMES, 7)?;
            apply_ddl(&tx, db_path, V6_DDL, "apply schema v6")?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        6 => {
            ensure_tables_present(&tx, db_path, found, &V6_TABLES)?;
            refuse_collision(&tx, db_path, &V7_OBJECT_NAMES, 7)?;
            apply_ddl(&tx, db_path, V7_DDL, "apply schema v7")?;
        }
        other => return Err(unsupported_version(db_path, other)),
    }

    tx.pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(|error| conn::sql_failure(db_path, "record the schema version", error))?;
    tx.commit()
        .map_err(|error| conn::sql_failure(db_path, "commit the schema migration", error))?;
    Ok(found)
}

fn unsupported_version(db_path: &Path, found: i64) -> OlorError {
    OlorError::storage(format!(
        "database schema version {found} cannot be migrated by this binary"
    ))
    .with_detail("db_path", conn::path_detail(db_path))
    .with_detail("reason", json!("unsupported_version"))
    .with_detail("found_version", json!(found))
    .with_detail("required_version", json!(SCHEMA_VERSION))
}

fn apply_ddl(conn: &Connection, db_path: &Path, ddl: &str, context: &str) -> Result<(), OlorError> {
    conn.execute_batch(ddl)
        .map_err(|error| conn::sql_failure(db_path, context, error))
}

fn ensure_tables_present(
    conn: &Connection,
    db_path: &Path,
    found: i64,
    expected: &[&str],
) -> Result<(), OlorError> {
    let existing = existing_objects(conn, db_path)?;
    let missing = expected.iter().find(|table| {
        !existing
            .iter()
            .any(|(kind, name)| kind == "table" && name == *table)
    });
    match missing {
        None => Ok(()),
        Some(table) => Err(OlorError::storage(format!(
            "the database declares schema v{found} but a table is missing"
        ))
        .with_detail("db_path", conn::path_detail(db_path))
        .with_detail("reason", json!("schema_incomplete"))
        .with_detail("found_version", json!(found))
        .with_detail("table", json!(table))
        .with_next_action(
            "recreate",
            "move the damaged database aside and register again",
        )),
    }
}

/// An older database may not already hold a **table** whose name the next
/// version needs: the migration is add-only, so adopting that name would
/// silently take over a foreign or partial object.
///
/// Only tables are refused here, exactly like the v0 ownership check. A view or
/// index that happens to use a needed name is left to SQLite: the `CREATE`
/// statement fails inside the migration transaction and the whole migration
/// rolls back, version included (see the rollback tests).
fn refuse_collision(
    conn: &Connection,
    db_path: &Path,
    names: &[&str],
    target_version: i64,
) -> Result<(), OlorError> {
    let existing = existing_objects(conn, db_path)?;
    // SQLite compares identifiers case-insensitively for ASCII, so `STAGE_DEFERRALS`
    // collides with `stage_deferrals` even though the bytes differ.
    let collided = existing.iter().find(|(kind, name)| {
        kind == "table" && names.iter().any(|needed| name.eq_ignore_ascii_case(needed))
    });
    match collided {
        None => Ok(()),
        Some((kind, name)) => Err(OlorError::storage(format!(
            "refusing to migrate to schema v{target_version}: the database already contains a \
             table that v{target_version} needs"
        ))
        .with_detail("db_path", conn::path_detail(db_path))
        .with_detail("reason", json!("schema_collision"))
        .with_detail("kind", json!(kind))
        .with_detail("name", json!(name))
        .with_next_action(
            "use-another-database",
            "pass a --db-path that holds no colliding table, or move that file aside",
        )),
    }
}

/// Objects are the unit of ownership when a database declares no schema
/// version: we refuse to add ours beside anyone else's, so a version-0 database
/// holding any table, view or index is never migrated.
fn refuse_foreign_schema(db_path: &Path, existing: &[(String, String)]) -> OlorError {
    let owned = existing
        .iter()
        .find(|(_, name)| OWNED_TABLES.contains(&name.as_str()));
    let reason = if owned.is_some() {
        "partial_schema"
    } else {
        "foreign_schema"
    };
    let object = owned.unwrap_or(&existing[0]);
    OlorError::storage(
        "refusing to create the schema: the database already contains objects that this \
         binary does not own",
    )
    .with_detail("db_path", conn::path_detail(db_path))
    .with_detail("reason", json!(reason))
    .with_detail("kind", json!(object.0))
    .with_detail("name", json!(object.1))
    // Kept for the Foundation-shaped detail: the first owned or foreign table.
    .with_detail("table", json!(object.1))
    .with_detail(
        "tables",
        json!(
            existing
                .iter()
                .map(|(_, name)| name.clone())
                .collect::<Vec<_>>()
        ),
    )
    .with_next_action(
        "use-another-database",
        "pass a --db-path that holds no other schema, or move that file aside",
    )
}

/// Every table, view and index this connection can see, ordered by name.
///
/// Tables are the ownership unit and the v1 → v2 pre-checked collision unit.
/// Views and indexes are listed as well, so a same-named view in an unversioned
/// database is refused by the ownership check instead of surfacing later as an
/// opaque SQLite failure.
fn existing_objects(conn: &Connection, db_path: &Path) -> Result<Vec<(String, String)>, OlorError> {
    let mut statement = conn
        .prepare(
            "SELECT type, name FROM sqlite_master \
             WHERE type IN ('table', 'view', 'index') AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
    let mut objects = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?
    {
        let kind: String = row
            .get(0)
            .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
        let name: String = row
            .get(1)
            .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
        objects.push((kind, name));
    }
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_memory() -> Connection {
        Connection::open_in_memory().expect("in-memory database")
    }

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .expect("prepare");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect")
    }

    fn index_names(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%' \
                 ORDER BY name",
            )
            .expect("prepare");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect")
    }

    #[test]
    fn v1_and_v2_ddl_create_exactly_the_frozen_tables() {
        let conn = in_memory();
        apply_ddl(&conn, Path::new(":memory:"), V1_DDL, "apply v1").expect("v1 applies");
        assert_eq!(table_names(&conn), {
            let mut expected: Vec<String> =
                V1_TABLES.iter().map(|name| (*name).to_owned()).collect();
            expected.sort();
            expected
        });

        apply_ddl(&conn, Path::new(":memory:"), V2_DDL, "apply v2").expect("v2 applies");
        let mut expected: Vec<String> = V2_TABLES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        assert_eq!(table_names(&conn), expected);
    }

    #[test]
    fn the_v3_ddl_is_additive_and_creates_the_execution_tables() {
        let conn = in_memory();
        for (ddl, context) in [
            (V1_DDL, "apply v1"),
            (V2_DDL, "apply v2"),
            (V3_DDL, "apply v3"),
        ] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, context).expect(context);
        }

        let mut expected: Vec<String> = V3_TABLES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        assert_eq!(
            table_names(&conn),
            expected,
            "v3 adds no table we do not own"
        );
        assert_eq!(V3_TABLES.len(), 15);

        // The v3 indexes are exactly the four plain ones and the three partial
        // unique constraints the execution state machine relies on.
        let indexes = index_names(&conn);
        for index in [
            "stage_assignments_task",
            "stage_supersessions_task",
            "attempts_task_stage",
            "attempts_one_accepted_per_stage",
            "attempts_one_pending_review_per_stage",
            "claims_one_open_per_stage",
            "claims_open_by_task",
        ] {
            assert!(indexes.iter().any(|name| name == index), "missing {index}");
        }
        assert!(
            V3_OBJECT_NAMES
                .iter()
                .all(|name| table_names(&conn).iter().any(|table| table == name)
                    || indexes.iter().any(|index| index == name)),
            "every reserved v3 name must exist after the v3 DDL"
        );
    }

    #[test]
    fn the_v4_ddl_is_additive_and_creates_the_durable_context_tables() {
        let conn = in_memory();
        for (ddl, context) in [
            (V1_DDL, "apply v1"),
            (V2_DDL, "apply v2"),
            (V3_DDL, "apply v3"),
            (V4_DDL, "apply v4"),
        ] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, context).expect(context);
        }

        let mut expected: Vec<String> = V4_TABLES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        let tables = table_names(&conn);
        assert_eq!(tables, expected, "v4 adds no table we do not own");
        assert_eq!(V4_TABLES.len(), 19);

        // Every v3 table survives the additive v4 DDL untouched.
        for table in V3_TABLES {
            assert!(tables.iter().any(|name| name == table), "missing {table}");
        }

        let indexes = index_names(&conn);
        for index in [
            "findings_created",
            "findings_repository_disposition",
            "evidence_attempt",
            "evidence_finding",
            "external_refs_work_item",
            "external_refs_task",
            "external_refs_stage",
            "external_refs_attempt",
            "external_refs_finding",
            "worktree_bindings_work_item",
        ] {
            assert!(indexes.iter().any(|name| name == index), "missing {index}");
        }
        assert!(
            V4_OBJECT_NAMES
                .iter()
                .all(|name| tables.iter().any(|table| table == name)
                    || indexes.iter().any(|index| index == name)),
            "every reserved v4 name must exist after the v4 DDL"
        );
    }

    #[test]
    fn the_v5_ddl_is_additive_and_creates_the_deferral_tables() {
        let conn = in_memory();
        for (ddl, context) in [
            (V1_DDL, "v1"),
            (V2_DDL, "v2"),
            (V3_DDL, "v3"),
            (V4_DDL, "v4"),
            (V5_DDL, "v5"),
        ] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, context).expect(context);
        }
        let tables = table_names(&conn);
        assert_eq!(tables.len(), 21);
        assert!(tables.contains(&"stage_deferrals".to_owned()));
        assert!(tables.contains(&"task_deferrals".to_owned()));
        assert_eq!(V4_TABLES.len(), 19);
        assert!(index_names(&conn).contains(&"stage_deferrals_task".to_owned()));
        assert!(!V5_DDL.to_ascii_uppercase().contains("ALTER TABLE"));
        assert!(
            V5_OBJECT_NAMES
                .iter()
                .all(|name| tables.iter().any(|t| t == name)
                    || index_names(&conn).iter().any(|i| i == name))
        );
    }

    #[test]
    fn v6_ddl_is_additive_and_creates_three_tables() {
        let conn = in_memory();
        for ddl in [V1_DDL, V2_DDL, V3_DDL, V4_DDL, V5_DDL, V6_DDL] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, "apply schema").expect("schema applies");
        }
        assert_eq!(V5_TABLES.len(), 21);
        assert_eq!(V6_TABLES.len(), 24);
        assert!(!V6_DDL.to_ascii_uppercase().contains("ALTER TABLE"));
        let tables = table_names(&conn);
        assert_eq!(tables.len(), 24);
        for table in [
            "attempt_blockers",
            "attempt_evidence_waivers",
            "evidence_artifacts",
        ] {
            assert!(tables.iter().any(|name| name == table), "missing {table}");
        }
        assert!(
            index_names(&conn)
                .iter()
                .any(|name| name == "evidence_artifacts_sha256")
        );
        assert_eq!(V6_OBJECT_NAMES.len(), 4);
    }

    #[test]
    fn attempt_blockers_rejects_a_non_external_class_at_the_storage_layer() {
        let conn = in_memory();
        for ddl in [V1_DDL, V2_DDL, V3_DDL, V4_DDL, V5_DDL, V6_DDL] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, "apply schema").expect("schema applies");
        }
        let result = conn.execute(
            "INSERT INTO attempt_blockers (attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor) VALUES (?1, 'deprioritized', 'resume later', 1, 'actor')",
            rusqlite::params![vec![1_u8; 16]],
        );
        assert!(
            result.is_err(),
            "non-external class must violate the table CHECK"
        );
    }

    #[test]
    fn the_v5_check_constraints_reject_contradictory_deferral_rows() {
        let conn = in_memory();
        for ddl in [V1_DDL, V2_DDL, V3_DDL, V4_DDL, V5_DDL] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, "apply schema").expect("schema applies");
        }
        for sql in [
            "INSERT INTO task_deferrals(task_id,reason,deferred_at_ms,deferred_by_actor) VALUES (x'00','',0,'actor')",
            "INSERT INTO task_deferrals(task_id,reason,until_ms,deferred_at_ms,deferred_by_actor) VALUES (x'00','reason',0,0,'actor')",
            "INSERT INTO stage_deferrals(stage_id,task_id,reason,deferred_at_ms,deferred_by_actor) VALUES (x'00',x'00','reason',0,'actor')",
        ] {
            assert!(conn.execute(sql, []).is_err(), "constraint accepted: {sql}");
        }
    }

    #[test]
    fn the_v4_check_constraints_reject_contradictory_context_rows() {
        let conn = in_memory();
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("pragma");
        for (ddl, context) in [
            (V1_DDL, "apply v1"),
            (V2_DDL, "apply v2"),
            (V3_DDL, "apply v3"),
            (V4_DDL, "apply v4"),
        ] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, context).expect(context);
        }

        let repository = vec![0xc1_u8; 16];
        let work_item = vec![0xc2_u8; 16];
        let other_work_item = vec![0xc4_u8; 16];
        let worktree = vec![0xc3_u8; 16];
        let task = vec![0xc5_u8; 16];
        conn.execute(
            "INSERT INTO repositories (id, canonical_git_common_dir, created_at_ms, \
             registered_by_actor) VALUES (?1, '/src/repo', 1, 'agent-1')",
            rusqlite::params![repository.clone()],
        )
        .expect("repository");
        for (id, title) in [(&work_item, "work"), (&other_work_item, "other work")] {
            conn.execute(
                "INSERT INTO work_items (id, title, description, version, created_at_ms, \
                 created_by_actor) VALUES (?1, ?2, NULL, 1, 1, 'agent-1')",
                rusqlite::params![id.clone(), title],
            )
            .expect("work item");
        }
        conn.execute(
            "INSERT INTO worktrees (id, repository_id, canonical_path, git_dir, linked, \
             registered_at_ms) VALUES (?1, ?2, '/src/repo', '/src/repo/.git', 0, 1)",
            rusqlite::params![worktree.clone(), repository.clone()],
        )
        .expect("worktree");
        conn.execute(
            "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
             version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, 'task', NULL, 'agent-1', 1, 1, 'agent-1')",
            rusqlite::params![task.clone(), work_item.clone()],
        )
        .expect("task");

        let finding = |id: u8,
                       disposition: &str,
                       reason: Option<&str>,
                       title: &str,
                       description: Option<&str>| {
            conn.execute(
                "INSERT INTO findings (id, repository_id, title, description, disposition, \
                 disposition_reason, version, created_at_ms, created_by_actor, updated_at_ms, \
                 updated_by_actor) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 100, 'agent-1', 100, 'agent-1')",
                rusqlite::params![
                    vec![id; 16],
                    repository.clone(),
                    title,
                    description,
                    disposition,
                    reason
                ],
            )
        };
        finding(0xd1, "open", None, "finding", None).expect("open finding");
        finding(0xd2, "open", Some("why"), "finding", None)
            .expect_err("an open finding cannot carry a reason");
        finding(0xd3, "dismissed", None, "finding", None)
            .expect_err("a dismissed finding owes a reason");
        finding(0xd4, "deferred", None, "finding", None)
            .expect_err("a deferred finding owes a reason");
        finding(0xd5, "shelved", None, "finding", None)
            .expect_err("an unknown disposition is refused");
        finding(0xd6, "open", None, "", None).expect_err("an empty title is refused");
        finding(0xd7, "open", None, "finding", Some(""))
            .expect_err("an empty description is refused");
        conn.execute(
            "INSERT INTO findings (id, repository_id, title, disposition, version, \
             created_at_ms, created_by_actor, updated_at_ms, updated_by_actor) \
             VALUES (?1, ?2, 'finding', 'open', 1, 100, 'agent-1', 100, 'agent-1')",
            rusqlite::params![vec![0xd8_u8; 16], vec![0xff_u8; 16]],
        )
        .expect_err("an unknown repository is refused");

        let evidence = |id: u8,
                        target: &str,
                        attempt: Option<Vec<u8>>,
                        finding: Option<Vec<u8>>,
                        reference: Option<&str>,
                        inline_text: Option<&str>| {
            conn.execute(
                "INSERT INTO evidence (id, target_entity, attempt_id, finding_id, kind, \
                 reference, inline_text, created_at_ms, created_by_actor) \
                 VALUES (?1, ?2, ?3, ?4, 'test', ?5, ?6, 100, 'agent-1')",
                rusqlite::params![
                    vec![id; 16],
                    target,
                    attempt,
                    finding,
                    reference,
                    inline_text
                ],
            )
        };
        let known_finding = vec![0xd1_u8; 16];
        evidence(
            0xe1,
            "finding",
            None,
            Some(known_finding.clone()),
            Some("artifacts/log.txt"),
            None,
        )
        .expect("finding evidence");
        evidence(
            0xe2,
            "finding",
            None,
            Some(known_finding.clone()),
            None,
            None,
        )
        .expect_err("evidence owes a reference or inline text");
        evidence(0xe3, "finding", None, None, Some("ref"), None)
            .expect_err("a finding target owes a finding id");
        evidence(
            0xe4,
            "attempt",
            None,
            Some(known_finding.clone()),
            Some("ref"),
            None,
        )
        .expect_err("an attempt target cannot carry a finding id");

        let external = |id: u8,
                        target: &str,
                        work_item: Option<Vec<u8>>,
                        task: Option<Vec<u8>>,
                        external_id: Option<&str>,
                        url: Option<&str>| {
            conn.execute(
                "INSERT INTO external_refs (id, target_entity, work_item_id, task_id, system, \
                 external_id, url, created_at_ms, created_by_actor) \
                 VALUES (?1, ?2, ?3, ?4, 'github', ?5, ?6, 100, 'agent-1')",
                rusqlite::params![vec![id; 16], target, work_item, task, external_id, url],
            )
        };
        external(
            0xf1,
            "work_item",
            Some(work_item.clone()),
            None,
            None,
            Some("https://example.com/1"),
        )
        .expect("work item ref");
        external(0xf2, "work_item", Some(work_item.clone()), None, None, None)
            .expect_err("a ref owes an external id or a url");
        external(0xf3, "work_item", None, None, Some("1"), None)
            .expect_err("a work item target owes a work item id");
        external(
            0xf4,
            "work_item",
            Some(work_item.clone()),
            Some(task.clone()),
            Some("1"),
            None,
        )
        .expect_err("a work item target cannot carry a task id");
        external(
            0xf5,
            "task",
            Some(work_item.clone()),
            Some(task.clone()),
            Some("1"),
            None,
        )
        .expect_err("a task target cannot carry a work item id");

        let bind = |worktree: &[u8], work_item: &[u8]| {
            conn.execute(
                "INSERT INTO worktree_work_item_bindings (worktree_id, work_item_id, \
                 bound_at_ms, bound_by_actor) VALUES (?1, ?2, 100, 'agent-1')",
                rusqlite::params![worktree.to_vec(), work_item.to_vec()],
            )
        };
        bind(&worktree, &work_item).expect("explicit binding");
        bind(&worktree, &other_work_item).expect_err("one work item per worktree");
        bind(&[0xfe_u8; 16], &work_item).expect_err("an unknown worktree is refused");
        bind(&[0xfd_u8; 16], &[0xfc_u8; 16]).expect_err("an unknown work item is refused");
    }

    #[test]
    fn the_v3_partial_indexes_and_lifecycle_check_reject_contradictory_rows() {
        let conn = in_memory();
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("pragma");
        for (ddl, context) in [
            (V1_DDL, "apply v1"),
            (V2_DDL, "apply v2"),
            (V3_DDL, "apply v3"),
        ] {
            apply_ddl(&conn, Path::new(":memory:"), ddl, context).expect(context);
        }

        conn.execute(
            "INSERT INTO work_items (id, title, description, version, created_at_ms, \
             created_by_actor) VALUES (?1, 'work', NULL, 1, 1, 'agent-1')",
            rusqlite::params![vec![1_u8; 16]],
        )
        .expect("work item");
        conn.execute(
            "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
             default_approver_actor, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, 'task', NULL, 'agent-1', NULL, 1, 1, 'agent-1')",
            rusqlite::params![vec![2_u8; 16], vec![1_u8; 16]],
        )
        .expect("task");
        conn.execute(
            "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
             definition_revision, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, 'stage', NULL, 1, NULL, 1, 1, 1, 'agent-1')",
            rusqlite::params![vec![3_u8; 16], vec![2_u8; 16]],
        )
        .expect("stage");

        // One open claim per stage, even when the open claim has expired.
        let claim = |id: u8, attempt: u8| {
            conn.execute(
                "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, \
                 generation, executor_actor, definition_revision, definition_title, \
                 definition_required, started_at_ms, lifecycle) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?4, 'agent-1', 1, 'stage', 1, 1, 'active')",
                rusqlite::params![
                    vec![attempt; 16],
                    vec![2_u8; 16],
                    vec![3_u8; 16],
                    i64::from(attempt),
                    vec![id; 16]
                ],
            )
        };
        claim(10, 20).expect("first attempt");
        conn.execute(
            "INSERT INTO claims (id, task_id, stage_id, attempt_id, generation, holder_actor, \
             lease_ms, acquired_at_ms, expires_at_ms) \
             VALUES (?1, ?2, ?3, ?4, 20, 'agent-1', 1, 1_000, 1_001)",
            rusqlite::params![
                vec![10_u8; 16],
                vec![2_u8; 16],
                vec![3_u8; 16],
                vec![20_u8; 16]
            ],
        )
        .expect("first open claim");

        claim(11, 21).expect("second attempt");
        conn.execute(
            "INSERT INTO claims (id, task_id, stage_id, attempt_id, generation, holder_actor, \
             lease_ms, acquired_at_ms, expires_at_ms) \
             VALUES (?1, ?2, ?3, ?4, 21, 'agent-1', 1, 5_000, 5_001)",
            rusqlite::params![
                vec![11_u8; 16],
                vec![2_u8; 16],
                vec![3_u8; 16],
                vec![21_u8; 16]
            ],
        )
        .expect_err("an expired open claim still occupies the stage");

        // `failed` + `accepted` is unrepresentable, and a submitted failure owes
        // a reason.
        conn.execute(
            "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'failed', \
             outcome_reason = 'boom', submitted_at_ms = 2, review_state = 'accepted', \
             reviewed_at_ms = 3, reviewed_by_actor = 'agent-1' WHERE id = ?1",
            rusqlite::params![vec![20_u8; 16]],
        )
        .expect_err("failed + accepted must be rejected");
        conn.execute(
            "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'failed', \
             submitted_at_ms = 2 WHERE id = ?1",
            rusqlite::params![vec![20_u8; 16]],
        )
        .expect_err("a failed outcome owes a reason");
    }

    #[test]
    fn the_v2_composite_foreign_keys_reject_cross_task_and_orphan_edges() {
        let conn = in_memory();
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("pragma");
        apply_ddl(&conn, Path::new(":memory:"), V1_DDL, "apply v1").expect("v1 applies");
        apply_ddl(&conn, Path::new(":memory:"), V2_DDL, "apply v2").expect("v2 applies");

        let repository = vec![7_u8; 16];
        conn.execute(
            "INSERT INTO repositories (id, canonical_git_common_dir, created_at_ms, \
             registered_by_actor) VALUES (?1, '/src/repo', 1, 'agent-1')",
            rusqlite::params![repository.clone()],
        )
        .expect("repository");
        let work_item = vec![1_u8; 16];
        conn.execute(
            "INSERT INTO work_items (id, title, description, version, created_at_ms, \
             created_by_actor) VALUES (?1, 'work', NULL, 1, 1, 'agent-1')",
            rusqlite::params![work_item.clone()],
        )
        .expect("work item");

        for (task, stage) in [
            (vec![2_u8; 16], vec![3_u8; 16]),
            (vec![4_u8; 16], vec![5_u8; 16]),
        ] {
            conn.execute(
                "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
                 default_approver_actor, version, created_at_ms, created_by_actor) \
                 VALUES (?1, ?2, 'task', NULL, 'agent-1', NULL, 1, 1, 'agent-1')",
                rusqlite::params![task.clone(), work_item.clone()],
            )
            .expect("task");
            conn.execute(
                "INSERT INTO stages (id, task_id, title, description, required, \
                 approver_actor, definition_revision, version, created_at_ms, \
                 created_by_actor) VALUES (?1, ?2, 'stage', NULL, 1, NULL, 1, 1, 1, 'agent-1')",
                rusqlite::params![stage, task],
            )
            .expect("stage");
        }

        // A cross-task edge is rejected by the composite foreign keys.
        let cross_task = conn.execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
             created_at_ms) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![vec![2_u8; 16], vec![3_u8; 16], vec![5_u8; 16]],
        );
        assert!(cross_task.is_err(), "a cross-task edge must be rejected");

        // Same-task edges are accepted, but duplicates and self-edges are not.
        conn.execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
             created_at_ms) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![vec![2_u8; 16], vec![3_u8; 16], vec![3_u8; 16]],
        )
        .expect_err("a self-edge must be rejected");

        let first = conn.execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
             created_at_ms) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![vec![2_u8; 16], vec![3_u8; 16], vec![2_u8; 16]],
        );
        assert!(first.is_err(), "stage 3 is not in task 2");
    }
}
