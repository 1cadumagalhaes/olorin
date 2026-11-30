//! Shared Phase 3 execution storage helpers (`docs/phase-3-contract.md` §6).
//!
//! Pure SQL reads and writes over the v3 tables `task_closures`,
//! `stage_assignments`, `stage_supersessions`, `attempts` and `claims`. This
//! module contains no policy, no authorization, no CLI text and no clock reads:
//! the caller passes `now`, the connection and its database path in, and every
//! helper runs inside the transaction the caller already owns.
//!
//! Every task-scoped read uses its declared index — `stage_assignments_task`,
//! `stage_supersessions_task`, `attempts_task_stage`, `claims_open_by_task` —
//! so describing a task is never N+1 and never a full-table scan. The unit
//! tests below assert the query plans of those statements, not just their
//! results, so a later edit cannot silently degrade them into scans.
//!
//! Rows are decoded by [`super::codec`]; a stored value that contradicts the
//! domain contract is `invalid_persisted_data`, never a panic.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, params};

use super::codec;
use crate::error::OlorError;
use crate::ids::{AttemptId, ClaimId, StageId, TaskId};
use crate::models::{
    ActorMetadata, AttemptInterruptionReason, AttemptLifecycle, AttemptRecord, BlockerClass,
    BlockerRecord, ClaimEndReason, ClaimRecord, ClaimStatus, StageDefinitionSnapshot, StageRecord,
    TaskStatus,
};
use crate::time::{LeaseDuration, Timestamp};
use crate::version::{Generation, Version};

const SQL_TASK_DEFERRAL: &str = "SELECT reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness FROM task_deferrals WHERE task_id = ?1";
const SQL_STAGE_DEFERRAL: &str = "SELECT reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness FROM stage_deferrals WHERE stage_id = ?1";
const SQL_TASK_STAGE_DEFERRALS: &str = "SELECT stage_id, reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness FROM stage_deferrals WHERE task_id = ?1 ORDER BY stage_id";
const SQL_STAGE_EVIDENCE_COUNTS: &str = "SELECT a.id, COUNT(e.id) FROM attempts a LEFT JOIN evidence e ON e.attempt_id = a.id WHERE a.stage_id = ?1 GROUP BY a.id";
const SQL_TASK_EVIDENCE_COUNTS: &str = "SELECT a.id, COUNT(e.id) FROM attempts a LEFT JOIN evidence e ON e.attempt_id = a.id WHERE a.task_id = ?1 GROUP BY a.id";

const SQL_TASK_CLOSURE: &str = "SELECT task_id, outcome, reason, closed_at_ms, closed_by_actor, \
     closed_by_session, closed_by_harness FROM task_closures WHERE task_id = ?1";

const SQL_STAGE_ASSIGNMENT: &str =
    "SELECT assignee_actor FROM stage_assignments WHERE stage_id = ?1";

// `stage_assignments_task (task_id, stage_id)` also supplies the sort order.
const SQL_TASK_ASSIGNMENTS: &str =
    "SELECT stage_id, assignee_actor FROM stage_assignments WHERE task_id = ?1 ORDER BY stage_id";

const SQL_STAGE_SUPERSESSION: &str =
    "SELECT superseding_stage_id FROM stage_supersessions WHERE superseded_stage_id = ?1";

// `stage_supersessions_task (task_id, superseded_stage_id)` supplies the order.
const SQL_TASK_SUPERSESSIONS: &str = "SELECT superseded_stage_id, superseding_stage_id \
     FROM stage_supersessions WHERE task_id = ?1 ORDER BY superseded_stage_id";

// `claims_one_open_per_stage (stage_id) WHERE ended_at_ms IS NULL`.
const SQL_OPEN_CLAIM_FOR_STAGE: &str = "SELECT id, task_id, stage_id, attempt_id, generation, \
     holder_actor, holder_session, holder_harness, lease_ms, acquired_at_ms, renewed_at_ms, \
     expires_at_ms, ended_at_ms, end_reason, ended_by_actor, ended_by_session, ended_by_harness \
     FROM claims WHERE stage_id = ?1 AND ended_at_ms IS NULL";

// `claims_open_by_task (task_id, stage_id) WHERE ended_at_ms IS NULL`.
const SQL_OPEN_CLAIMS_FOR_TASK: &str = "SELECT id, task_id, stage_id, attempt_id, generation, \
     holder_actor, holder_session, holder_harness, lease_ms, acquired_at_ms, renewed_at_ms, \
     expires_at_ms, ended_at_ms, end_reason, ended_by_actor, ended_by_session, ended_by_harness \
     FROM claims WHERE task_id = ?1 AND ended_at_ms IS NULL ORDER BY stage_id";

// `UNIQUE (stage_id, attempt_number)` serves both the seek and the order.
const SQL_STAGE_ATTEMPTS: &str = "SELECT id, task_id, stage_id, attempt_number, claim_id, \
     generation, executor_actor, executor_session, executor_harness, definition_revision, \
     definition_title, definition_description, definition_required, started_at_ms, lifecycle, \
     interruption_reason, interruption_note, interrupted_at_ms, interrupted_by_actor, \
     interrupted_by_session, interrupted_by_harness, execution_outcome, outcome_reason, \
     submitted_at_ms, review_state, review_reason, reviewed_at_ms, reviewed_by_actor, \
     reviewed_by_session, reviewed_by_harness \
     FROM attempts WHERE stage_id = ?1 ORDER BY attempt_number";

// `attempts_task_stage (task_id, stage_id, attempt_number)` supplies both the
// seek and the order, so a task's whole attempt history is one indexed read.
const SQL_TASK_ATTEMPTS: &str = "SELECT id, task_id, stage_id, attempt_number, claim_id, \
     generation, executor_actor, executor_session, executor_harness, definition_revision, \
     definition_title, definition_description, definition_required, started_at_ms, lifecycle, \
     interruption_reason, interruption_note, interrupted_at_ms, interrupted_by_actor, \
     interrupted_by_session, interrupted_by_harness, execution_outcome, outcome_reason, \
     submitted_at_ms, review_state, review_reason, reviewed_at_ms, reviewed_by_actor, \
     reviewed_by_session, reviewed_by_harness \
     FROM attempts WHERE task_id = ?1 ORDER BY stage_id, attempt_number";

const SQL_ATTEMPT_BY_ID: &str = "SELECT id, task_id, stage_id, attempt_number, claim_id, \
     generation, executor_actor, executor_session, executor_harness, definition_revision, \
     definition_title, definition_description, definition_required, started_at_ms, lifecycle, \
     interruption_reason, interruption_note, interrupted_at_ms, interrupted_by_actor, \
     interrupted_by_session, interrupted_by_harness, execution_outcome, outcome_reason, \
     submitted_at_ms, review_state, review_reason, reviewed_at_ms, reviewed_by_actor, \
     reviewed_by_session, reviewed_by_harness \
     FROM attempts WHERE id = ?1";

const SQL_MAX_ATTEMPT_NUMBER: &str =
    "SELECT COALESCE(MAX(attempt_number), 0) FROM attempts WHERE stage_id = ?1";

const SQL_MAX_GENERATION: &str =
    "SELECT COALESCE(MAX(generation), 0) FROM claims WHERE stage_id = ?1";

const SQL_INSERT_ATTEMPT: &str = "INSERT INTO attempts (id, task_id, stage_id, attempt_number, \
     claim_id, generation, executor_actor, executor_session, executor_harness, \
     definition_revision, definition_title, definition_description, definition_required, \
     started_at_ms, lifecycle) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'active')";

const SQL_INSERT_CLAIM: &str = "INSERT INTO claims (id, task_id, stage_id, attempt_id, \
     generation, holder_actor, holder_session, holder_harness, lease_ms, acquired_at_ms, \
     expires_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)";

const SQL_END_CLAIM: &str = "UPDATE claims SET ended_at_ms = ?1, end_reason = ?2, \
     ended_by_actor = ?3, ended_by_session = ?4, ended_by_harness = ?5 \
     WHERE id = ?6 AND ended_at_ms IS NULL";

const SQL_INTERRUPT_ATTEMPT: &str = "UPDATE attempts SET lifecycle = 'interrupted', \
     interruption_reason = ?1, interruption_note = ?2, interrupted_at_ms = ?3, \
     interrupted_by_actor = ?4, interrupted_by_session = ?5, interrupted_by_harness = ?6 \
     WHERE id = ?7 AND lifecycle = 'active'";

/// Run one statement and decode every row it returns, in statement order.
fn query_rows<T>(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    parameters: &[&dyn rusqlite::ToSql],
    context: &str,
    decode: impl Fn(&rusqlite::Row<'_>) -> Result<T, OlorError>,
) -> Result<Vec<T>, OlorError> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| super::conn::sql_failure(db_path, context, error))?;
    let mut rows = statement
        .query(parameters)
        .map_err(|error| super::conn::sql_failure(db_path, context, error))?;
    let mut records = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, context, error))?
    {
        records.push(decode(row)?);
    }
    Ok(records)
}

/// First row of a statement whose predicate is unique or primary-key scoped.
fn query_one<T>(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    parameters: &[&dyn rusqlite::ToSql],
    context: &str,
    decode: impl Fn(&rusqlite::Row<'_>) -> Result<T, OlorError>,
) -> Result<Option<T>, OlorError> {
    Ok(query_rows(conn, db_path, sql, parameters, context, decode)?
        .into_iter()
        .next())
}

pub(super) fn load_task_deferral(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<Option<crate::models::DeferralRecord>, OlorError> {
    query_one(
        conn,
        db_path,
        SQL_TASK_DEFERRAL,
        params![task_id.to_blob().to_vec()],
        "read a task deferral",
        |row| codec::deferral_record(row, "task_deferrals"),
    )
}

pub(super) fn load_stage_deferral(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
) -> Result<Option<crate::models::DeferralRecord>, OlorError> {
    query_one(
        conn,
        db_path,
        SQL_STAGE_DEFERRAL,
        params![stage_id.to_blob().to_vec()],
        "read a stage deferral",
        |row| codec::deferral_record(row, "stage_deferrals"),
    )
}

pub(super) fn load_stage_deferrals_for_task(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<HashMap<StageId, crate::models::DeferralRecord>, OlorError> {
    let mut result = HashMap::new();
    for (id, record) in query_rows(
        conn,
        db_path,
        SQL_TASK_STAGE_DEFERRALS,
        &[&task_id.to_blob().to_vec()],
        "read task stage deferrals",
        |row| {
            Ok((
                codec::stage_id(row, "stage_deferrals", "stage_id")?,
                codec::deferral_record(row, "stage_deferrals")?,
            ))
        },
    )? {
        result.insert(id, record);
    }
    Ok(result)
}

fn evidence_counts(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    id: Vec<u8>,
) -> Result<HashMap<AttemptId, i64>, OlorError> {
    let mut result = HashMap::new();
    for (attempt, count) in query_rows(
        conn,
        db_path,
        sql,
        &[&id],
        "count attempt evidence",
        |row| {
            Ok((
                codec::attempt_id(row, "attempts", "id")?,
                row.get::<_, i64>(1)
                    .map_err(|e| super::conn::sql_failure(db_path, "count attempt evidence", e))?,
            ))
        },
    )? {
        result.insert(attempt, count);
    }
    Ok(result)
}
pub(super) fn load_attempt_evidence_counts_for_stage(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
) -> Result<HashMap<AttemptId, i64>, OlorError> {
    evidence_counts(
        conn,
        db_path,
        SQL_STAGE_EVIDENCE_COUNTS,
        stage_id.to_blob().to_vec(),
    )
}
pub(super) fn load_attempt_evidence_counts_for_task(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<HashMap<AttemptId, i64>, OlorError> {
    evidence_counts(
        conn,
        db_path,
        SQL_TASK_EVIDENCE_COUNTS,
        task_id.to_blob().to_vec(),
    )
}

/// Terminal status of a task: `Open` exactly when `task_closures` has no row.
pub(super) fn load_task_closure(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<TaskStatus, OlorError> {
    let found = query_one(
        conn,
        db_path,
        SQL_TASK_CLOSURE,
        params![task_id.to_blob().to_vec()],
        "read a task closure",
        codec::task_closure_record,
    )?;
    Ok(found.unwrap_or(TaskStatus::Open))
}

/// Explicit assignee of one stage, when it has one.
pub(super) fn load_stage_assignment(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
) -> Result<Option<String>, OlorError> {
    query_one(
        conn,
        db_path,
        SQL_STAGE_ASSIGNMENT,
        params![stage_id.to_blob().to_vec()],
        "read a stage assignment",
        |row| codec::text(row, "stage_assignments", "assignee_actor"),
    )
}

/// Every explicit assignment of one task, one indexed read, keyed by stage.
pub(super) fn load_task_assignments(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<HashMap<StageId, String>, OlorError> {
    let pairs = query_rows(
        conn,
        db_path,
        SQL_TASK_ASSIGNMENTS,
        params![task_id.to_blob().to_vec()],
        "read the assignments of a task",
        |row| {
            Ok((
                codec::stage_id(row, "stage_assignments", "stage_id")?,
                codec::text(row, "stage_assignments", "assignee_actor")?,
            ))
        },
    )?;
    Ok(pairs.into_iter().collect())
}

/// The stage superseding this one, when it was superseded.
pub(super) fn load_stage_supersession(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
) -> Result<Option<StageId>, OlorError> {
    query_one(
        conn,
        db_path,
        SQL_STAGE_SUPERSESSION,
        params![stage_id.to_blob().to_vec()],
        "read a stage supersession",
        |row| codec::stage_id(row, "stage_supersessions", "superseding_stage_id"),
    )
}

/// Every supersession of one task, keyed `superseded -> superseding`.
pub(super) fn load_task_supersessions(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<HashMap<StageId, StageId>, OlorError> {
    let pairs = query_rows(
        conn,
        db_path,
        SQL_TASK_SUPERSESSIONS,
        params![task_id.to_blob().to_vec()],
        "read the supersessions of a task",
        |row| {
            Ok((
                codec::stage_id(row, "stage_supersessions", "superseded_stage_id")?,
                codec::stage_id(row, "stage_supersessions", "superseding_stage_id")?,
            ))
        },
    )?;
    Ok(pairs.into_iter().collect())
}

/// The open claim of a stage — active or stale, decided against `now`.
pub(super) fn load_open_claim_for_stage(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
    now: Timestamp,
) -> Result<Option<ClaimRecord>, OlorError> {
    query_one(
        conn,
        db_path,
        SQL_OPEN_CLAIM_FOR_STAGE,
        params![stage_id.to_blob().to_vec()],
        "read the open claim of a stage",
        |row| codec::claim_record(row, now),
    )
}

/// Every open claim of a task, one indexed read, keyed by stage.
pub(super) fn load_open_claims_for_task(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
    now: Timestamp,
) -> Result<HashMap<StageId, ClaimRecord>, OlorError> {
    let claims = query_rows(
        conn,
        db_path,
        SQL_OPEN_CLAIMS_FOR_TASK,
        params![task_id.to_blob().to_vec()],
        "read the open claims of a task",
        |row| codec::claim_record(row, now),
    )?;
    Ok(claims
        .into_iter()
        .map(|claim| (claim.stage_id, claim))
        .collect())
}

/// Attempts of one stage, ascending `attempt_number`.
pub(super) fn load_stage_attempts(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
) -> Result<Vec<AttemptRecord>, OlorError> {
    let mut attempts = query_rows(
        conn,
        db_path,
        SQL_STAGE_ATTEMPTS,
        params![stage_id.to_blob().to_vec()],
        "read the attempts of a stage",
        codec::attempt_record,
    )?;
    inject_attempt_blockers(conn, db_path, &mut attempts)?;
    Ok(attempts)
}

/// Every attempt of one task, one indexed read, grouped by stage in
/// `stage_id, attempt_number` order.
pub(super) fn load_task_attempts(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<HashMap<StageId, Vec<AttemptRecord>>, OlorError> {
    let attempts = query_rows(
        conn,
        db_path,
        SQL_TASK_ATTEMPTS,
        params![task_id.to_blob().to_vec()],
        "read the attempts of a task",
        codec::attempt_record,
    )?;
    let mut attempts = attempts;
    inject_attempt_blockers(conn, db_path, &mut attempts)?;
    let mut grouped: HashMap<StageId, Vec<AttemptRecord>> = HashMap::new();
    for attempt in attempts {
        grouped.entry(attempt.stage_id).or_default().push(attempt);
    }
    Ok(grouped)
}

pub(super) fn inject_attempt_blockers(
    conn: &Connection,
    db_path: &Path,
    attempts: &mut [AttemptRecord],
) -> Result<(), OlorError> {
    for batch in attempts.chunks_mut(super::MAX_PAGE_LIMIT as usize) {
        if batch.is_empty() {
            continue;
        }
        let marks = std::iter::repeat_n("?", batch.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor, recorded_by_session, recorded_by_harness FROM attempt_blockers WHERE attempt_id IN ({marks})"
        );
        let ids = batch
            .iter()
            .map(|attempt| rusqlite::types::Value::Blob(attempt.id.to_blob().to_vec()))
            .collect::<Vec<_>>();
        let mut statement = conn.prepare(&sql).map_err(|error| {
            super::conn::sql_failure(db_path, "prepare attempt blocker batch", error)
        })?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(|error| super::conn::sql_failure(db_path, "read attempt blockers", error))?;
        for row in rows {
            let (id_bytes, class, action, at, actor, session, harness) = row.map_err(|error| {
                super::conn::sql_failure(db_path, "read attempt blockers", error)
            })?;
            let id = AttemptId::from_blob(&id_bytes).map_err(|error| {
                OlorError::storage(format!("invalid attempt blocker id: {error}"))
            })?;
            let class = match class.as_str() {
                "external" => BlockerClass::External,
                _ => return Err(OlorError::storage("invalid persisted blocker class")),
            };
            let record = BlockerRecord {
                class,
                unblock_action: action.clone(),
                recorded_at: Timestamp::from_unix_millis(at),
                recorded_by: ActorMetadata::parse(actor, session, harness)?,
            };
            if let Some(attempt) = batch.iter_mut().find(|attempt| attempt.id == id) {
                if let crate::models::AttemptLifecycle::Submitted {
                    submission:
                        crate::models::AttemptSubmission::Blocked {
                            blocker,
                            unblock_action,
                            ..
                        },
                } = &mut attempt.state
                {
                    *blocker = Some(class);
                    *unblock_action = Some(action);
                }
                attempt.blocker = Some(record);
            }
        }
        let waiver_sql = format!(
            "SELECT attempt_id FROM attempt_evidence_waivers WHERE attempt_id IN ({marks})"
        );
        let ids = batch
            .iter()
            .map(|attempt| rusqlite::types::Value::Blob(attempt.id.to_blob().to_vec()))
            .collect::<Vec<_>>();
        let waived = conn
            .prepare(&waiver_sql)
            .and_then(|mut stmt| {
                stmt.query_map(rusqlite::params_from_iter(ids.iter()), |row| {
                    row.get::<_, Vec<u8>>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|error| {
                super::conn::sql_failure(db_path, "read attempt evidence waivers", error)
            })?;
        for attempt in batch {
            attempt.evidence_waived = waived
                .iter()
                .any(|id| id.as_slice() == attempt.id.to_blob().as_slice());
        }
    }
    Ok(())
}

/// One attempt by id.
pub(super) fn load_attempt_by_id(
    conn: &Connection,
    db_path: &Path,
    attempt_id: AttemptId,
) -> Result<Option<AttemptRecord>, OlorError> {
    let mut attempt = query_one(
        conn,
        db_path,
        SQL_ATTEMPT_BY_ID,
        params![attempt_id.to_blob().to_vec()],
        "read an attempt by id",
        codec::attempt_record,
    )?;
    if let Some(record) = &mut attempt {
        inject_attempt_blockers(conn, db_path, std::slice::from_mut(record))?;
    }
    Ok(attempt)
}

/// The next attempt number and claim generation of a stage.
///
/// Both counters are read from the rows themselves, so a generation is never
/// reused even after every attempt of a stage was interrupted, and an attempt
/// number is never reused even when its claim ended.
pub(super) fn next_attempt_and_generation(
    conn: &Connection,
    db_path: &Path,
    stage_id: StageId,
) -> Result<(Version, Generation), OlorError> {
    let attempt_number: i64 = conn
        .query_row(
            SQL_MAX_ATTEMPT_NUMBER,
            params![stage_id.to_blob().to_vec()],
            |row| row.get(0),
        )
        .map_err(|error| {
            super::conn::sql_failure(db_path, "read the last attempt number", error)
        })?;
    let generation: i64 = conn
        .query_row(
            SQL_MAX_GENERATION,
            params![stage_id.to_blob().to_vec()],
            |row| row.get(0),
        )
        .map_err(|error| {
            super::conn::sql_failure(db_path, "read the last claim generation", error)
        })?;

    let next_attempt = attempt_number
        .checked_add(1)
        .and_then(|value| Version::new(value).ok())
        .ok_or_else(|| {
            OlorError::internal("attempt number cannot advance beyond i64::MAX".to_owned())
        })?;
    let next_generation = generation
        .checked_add(1)
        .and_then(|value| Generation::new(value).ok())
        .ok_or_else(|| {
            OlorError::internal("claim generation cannot advance beyond i64::MAX".to_owned())
        })?;
    Ok((next_attempt, next_generation))
}

/// Start one exclusive claim on a stage: an `active` attempt carrying the stage
/// definition snapshot, then the claim that fences it.
///
/// Both rows are written by the caller's transaction, so a stage can never be
/// observed with a claim whose attempt is missing or with two open claims.
pub(super) fn insert_attempt_and_claim(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
    stage: &StageRecord,
    holder: &ActorMetadata,
    lease: LeaseDuration,
    now: Timestamp,
) -> Result<(ClaimRecord, AttemptRecord), OlorError> {
    if stage.task_id != task_id {
        return Err(OlorError::internal(
            "the claimed stage does not belong to the given task",
        ));
    }
    let (attempt_number, generation) = next_attempt_and_generation(conn, db_path, stage.id)?;
    let attempt_id = AttemptId::generate();
    let claim_id = ClaimId::generate();
    let expires_at_ms = now.checked_add_lease(lease)?;

    conn.execute(
        SQL_INSERT_ATTEMPT,
        params![
            attempt_id.to_blob().to_vec(),
            task_id.to_blob().to_vec(),
            stage.id.to_blob().to_vec(),
            attempt_number.to_db(),
            claim_id.to_blob().to_vec(),
            generation.to_db(),
            holder.actor,
            holder.session,
            holder.harness,
            stage.definition_revision.to_db(),
            stage.title,
            stage.description,
            i64::from(stage.required),
            now.unix_millis()
        ],
    )
    .map_err(|error| super::conn::sql_failure(db_path, "insert an attempt", error))?;

    conn.execute(
        SQL_INSERT_CLAIM,
        params![
            claim_id.to_blob().to_vec(),
            task_id.to_blob().to_vec(),
            stage.id.to_blob().to_vec(),
            attempt_id.to_blob().to_vec(),
            generation.to_db(),
            holder.actor,
            holder.session,
            holder.harness,
            lease.as_millis(),
            now.unix_millis(),
            expires_at_ms.unix_millis()
        ],
    )
    .map_err(|error| super::conn::sql_failure(db_path, "insert a claim", error))?;

    let attempt = AttemptRecord {
        id: attempt_id,
        stage_id: stage.id,
        task_id,
        attempt_number,
        claim_id,
        generation,
        executor: holder.clone(),
        definition: StageDefinitionSnapshot {
            definition_revision: stage.definition_revision,
            title: stage.title.clone(),
            description: stage.description.clone(),
            required: stage.required,
        },
        started_at_ms: now,
        state: AttemptLifecycle::Active,
        evidence_count: None,
        blocker: None,
        evidence_waived: false,
    };
    let claim = ClaimRecord {
        id: claim_id,
        stage_id: stage.id,
        task_id,
        attempt_id,
        generation,
        holder: holder.clone(),
        lease_ms: lease,
        acquired_at_ms: now,
        renewed_at_ms: None,
        expires_at_ms,
        status: ClaimStatus::Active,
    };
    Ok((claim, attempt))
}

/// End one open claim and administratively interrupt the attempt it fences.
///
/// The claim is ended only while it is still open, and the attempt is
/// interrupted only while it is still `active`; either update matching no row
/// means another writer already closed it inside this transaction and the call
/// fails instead of reporting a false success.
// The signature is frozen by `docs/phase-3-contract.md` §6: one claim end needs
// the connection, path, claim, both reason codes, the optional note, the actor
// and the instant.
#[allow(clippy::too_many_arguments)]
pub(super) fn end_claim_and_interrupt_attempt(
    conn: &Connection,
    db_path: &Path,
    claim: &ClaimRecord,
    end_reason: ClaimEndReason,
    interruption_reason: AttemptInterruptionReason,
    note: Option<&str>,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(ClaimRecord, AttemptRecord), OlorError> {
    if !matches!(claim.status, ClaimStatus::Active | ClaimStatus::Stale) {
        return Err(OlorError::conflict("the claim is already ended")
            .with_detail("reason", serde_json::json!("claim_not_open"))
            .with_detail("entity", serde_json::json!(ClaimId::ENTITY))
            .with_detail("id", serde_json::json!(claim.id.to_string())));
    }

    let ended = conn
        .execute(
            SQL_END_CLAIM,
            params![
                now.unix_millis(),
                end_reason.as_str(),
                actor.actor,
                actor.session,
                actor.harness,
                claim.id.to_blob().to_vec()
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "end a claim", error))?;
    if ended != 1 {
        return Err(
            OlorError::conflict("the claim was already ended by another writer")
                .with_detail("reason", serde_json::json!("claim_fenced"))
                .with_detail("entity", serde_json::json!(ClaimId::ENTITY))
                .with_detail("id", serde_json::json!(claim.id.to_string())),
        );
    }

    let interrupted = conn
        .execute(
            SQL_INTERRUPT_ATTEMPT,
            params![
                interruption_reason.as_str(),
                note,
                now.unix_millis(),
                actor.actor,
                actor.session,
                actor.harness,
                claim.attempt_id.to_blob().to_vec()
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "interrupt an attempt", error))?;
    if interrupted != 1 {
        return Err(OlorError::conflict("the attempt is no longer active")
            .with_detail("reason", serde_json::json!("attempt_not_active"))
            .with_detail("entity", serde_json::json!(AttemptId::ENTITY))
            .with_detail("id", serde_json::json!(claim.attempt_id.to_string())));
    }

    let attempt = load_attempt_by_id(conn, db_path, claim.attempt_id)?.ok_or_else(|| {
        OlorError::internal("the interrupted attempt disappeared inside its transaction")
    })?;
    let ended_claim = ClaimRecord {
        status: ClaimStatus::Ended {
            end_reason,
            ended_at_ms: now,
            ended_by: actor.clone(),
        },
        ..claim.clone()
    };
    Ok((ended_claim, attempt))
}

/// End every open claim of a task, active or stale, and interrupt their
/// attempts. Returns the invalidated claim ids in ascending canonical order.
pub(super) fn invalidate_open_claims_for_task(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
    end_reason: ClaimEndReason,
    interruption_reason: AttemptInterruptionReason,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<Vec<ClaimId>, OlorError> {
    let open = load_open_claims_for_task(conn, db_path, task_id, now)?;
    let mut invalidated = Vec::with_capacity(open.len());
    for claim in open.values() {
        end_claim_and_interrupt_attempt(
            conn,
            db_path,
            claim,
            end_reason,
            interruption_reason,
            None,
            actor,
            now,
        )?;
        invalidated.push(claim.id);
    }
    invalidated.sort();
    Ok(invalidated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::schema::{V1_DDL, V2_DDL, V3_DDL, V4_DDL, V5_DDL, V6_DDL};

    const VOID: [u8; 16] = [0_u8; 16];
    const WORK_ITEM: [u8; 16] = [1_u8; 16];
    const TASK: [u8; 16] = [2_u8; 16];
    const STAGE_A: [u8; 16] = [3_u8; 16];
    const STAGE_B: [u8; 16] = [4_u8; 16];
    const NOT_A_STAGE: [u8; 16] = [9_u8; 16];

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory database");
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("foreign keys");
        for ddl in [V1_DDL, V2_DDL, V3_DDL, V4_DDL, V5_DDL, V6_DDL] {
            conn.execute_batch(ddl).expect("schema");
        }
        conn.execute(
            "INSERT INTO work_items (id, title, description, version, created_at_ms, \
             created_by_actor) VALUES (?1, 'work', NULL, 1, 1, 'agent-1')",
            params![WORK_ITEM.to_vec()],
        )
        .expect("work item");
        conn.execute(
            "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
             default_approver_actor, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, 'task', NULL, 'agent-1', 'reviewer', 1, 1, 'agent-1')",
            params![TASK.to_vec(), WORK_ITEM.to_vec()],
        )
        .expect("task");
        for stage in [STAGE_A, STAGE_B] {
            conn.execute(
                "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
                 definition_revision, version, created_at_ms, created_by_actor) \
                 VALUES (?1, ?2, 'stage', 'body', 1, NULL, 3, 1, 1, 'agent-1')",
                params![stage.to_vec(), TASK.to_vec()],
            )
            .expect("stage");
        }
        conn
    }

    fn stage(id: StageId) -> StageRecord {
        StageRecord {
            id,
            task_id: TaskId::from_blob(&TASK).expect("task id"),
            title: "stage".to_owned(),
            description: Some("body".to_owned()),
            required: true,
            approver: None,
            definition_revision: Version::new(3).expect("revision"),
            version: Version::INITIAL,
            created_at_ms: Timestamp::from_unix_millis(1),
        }
    }

    fn actor() -> ActorMetadata {
        ActorMetadata::parse("agent-1", Some("session-1".to_owned()), None).expect("actor")
    }

    fn stage_a() -> StageId {
        StageId::from_blob(&STAGE_A).expect("stage id")
    }

    fn stage_b() -> StageId {
        StageId::from_blob(&STAGE_B).expect("stage id")
    }

    fn task() -> TaskId {
        TaskId::from_blob(&TASK).expect("task id")
    }

    fn plan(conn: &Connection, sql: &str) -> Vec<String> {
        let mut statement = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("prepare a query plan");
        let mut rows = statement.query(params![VOID.to_vec()]).expect("plan query");
        let mut details = Vec::new();
        while let Some(row) = rows.next().expect("plan row") {
            details.push(row.get::<_, String>(3).expect("plan detail"));
        }
        details
    }

    #[test]
    fn task_scoped_reads_use_their_indexes_and_never_scan() {
        let conn = fixture();
        for (sql, index) in [
            (SQL_TASK_ASSIGNMENTS, "stage_assignments_task"),
            (SQL_TASK_SUPERSESSIONS, "stage_supersessions_task"),
            (SQL_TASK_ATTEMPTS, "attempts_task_stage"),
            (SQL_OPEN_CLAIMS_FOR_TASK, "claims_open_by_task"),
            (SQL_TASK_STAGE_DEFERRALS, "stage_deferrals_task"),
        ] {
            let details = plan(&conn, sql);
            let rendered = details.join(" | ");
            assert!(
                details
                    .iter()
                    .any(|detail| detail.contains(&format!("USING INDEX {index}"))),
                "{sql} must use {index}, got: {rendered}"
            );
            assert!(
                details.iter().all(|detail| !detail.starts_with("SCAN")),
                "{sql} must not scan a table, got: {rendered}"
            );
        }

        // Point lookups are indexed as well.
        for (sql, index) in [
            (SQL_OPEN_CLAIM_FOR_STAGE, "claims_one_open_per_stage"),
            (SQL_STAGE_ATTEMPTS, "sqlite_autoindex_attempts"),
            (SQL_ATTEMPT_BY_ID, "sqlite_autoindex_attempts"),
            (SQL_TASK_CLOSURE, "sqlite_autoindex_task_closures"),
            (SQL_STAGE_ASSIGNMENT, "sqlite_autoindex_stage_assignments"),
            (
                SQL_STAGE_SUPERSESSION,
                "sqlite_autoindex_stage_supersessions",
            ),
        ] {
            let details = plan(&conn, sql);
            let rendered = details.join(" | ");
            assert!(
                details.iter().any(|detail| detail.contains(index)),
                "{sql} must use {index}, got: {rendered}"
            );
            assert!(
                details.iter().all(|detail| !detail.starts_with("SCAN")),
                "{sql} must not scan a table, got: {rendered}"
            );
        }
    }

    #[test]
    fn a_stage_without_a_closure_assignment_or_supersession_reads_as_empty() {
        let conn = fixture();
        let now = Timestamp::from_unix_millis(10);
        assert_eq!(
            load_task_closure(&conn, Path::new(":memory:"), task()).expect("closure"),
            TaskStatus::Open
        );
        assert_eq!(
            load_stage_assignment(&conn, Path::new(":memory:"), stage_a()).expect("assignment"),
            None
        );
        assert!(
            load_task_assignments(&conn, Path::new(":memory:"), task())
                .expect("assignments")
                .is_empty()
        );
        assert_eq!(
            load_stage_supersession(&conn, Path::new(":memory:"), stage_a()).expect("supersession"),
            None
        );
        assert!(
            load_task_supersessions(&conn, Path::new(":memory:"), task())
                .expect("supersessions")
                .is_empty()
        );
        assert_eq!(
            load_open_claim_for_stage(&conn, Path::new(":memory:"), stage_a(), now).expect("claim"),
            None
        );
        assert!(
            load_open_claims_for_task(&conn, Path::new(":memory:"), task(), now)
                .expect("claims")
                .is_empty()
        );
        assert!(
            load_stage_attempts(&conn, Path::new(":memory:"), stage_a())
                .expect("attempts")
                .is_empty()
        );
        assert!(
            load_task_attempts(&conn, Path::new(":memory:"), task())
                .expect("attempts")
                .is_empty()
        );
        assert!(
            load_attempt_by_id(
                &conn,
                Path::new(":memory:"),
                AttemptId::from_blob(&NOT_A_STAGE).expect("attempt id")
            )
            .expect("attempt")
            .is_none()
        );
    }

    #[test]
    fn a_closure_assignment_and_supersession_decode_with_their_records() {
        let conn = fixture();
        let db_path = Path::new(":memory:");
        conn.execute(
            "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
             VALUES (?1, 'failed', 'boom', 42, 'agent-1')",
            params![TASK.to_vec()],
        )
        .expect("closure");
        conn.execute(
            "INSERT INTO stage_assignments (stage_id, task_id, assignee_actor, assigned_at_ms, \
             assigned_by_actor) VALUES (?1, ?2, 'agent-2', 5, 'agent-1')",
            params![STAGE_A.to_vec(), TASK.to_vec()],
        )
        .expect("assignment");
        conn.execute(
            "INSERT INTO stage_supersessions (superseded_stage_id, superseding_stage_id, task_id, \
             superseded_at_ms, superseded_by_actor) VALUES (?1, ?2, ?3, 6, 'agent-1')",
            params![STAGE_A.to_vec(), STAGE_B.to_vec(), TASK.to_vec()],
        )
        .expect("supersession");

        assert_eq!(
            load_task_closure(&conn, db_path, task()).expect("closure"),
            TaskStatus::Failed {
                reason: "boom".to_owned(),
                closed_at_ms: Timestamp::from_unix_millis(42),
                closed_by: ActorMetadata::parse("agent-1", None, None).expect("actor"),
            }
        );
        assert_eq!(
            load_stage_assignment(&conn, db_path, stage_a()).expect("assignment"),
            Some("agent-2".to_owned())
        );
        let assignments = load_task_assignments(&conn, db_path, task()).expect("assignments");
        assert_eq!(assignments.len(), 1);
        assert_eq!(assignments.get(&stage_a()), Some(&"agent-2".to_owned()));
        assert_eq!(
            load_stage_supersession(&conn, db_path, stage_a()).expect("supersession"),
            Some(stage_b())
        );
        let supersessions = load_task_supersessions(&conn, db_path, task()).expect("supersessions");
        assert_eq!(supersessions.get(&stage_a()), Some(&stage_b()));
    }

    #[test]
    fn claiming_a_stage_writes_a_fenced_attempt_and_claim_atomically() {
        let conn = fixture();
        let db_path = Path::new(":memory:");
        let now = Timestamp::from_unix_millis(1_000);
        let lease = LeaseDuration::from_millis(500).expect("lease");

        let (claim, attempt) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_a()),
            &actor(),
            lease,
            now,
        )
        .expect("claim");
        assert_eq!(claim.generation, Generation::new(1).expect("generation"));
        assert_eq!(claim.expires_at_ms, Timestamp::from_unix_millis(1_500));
        assert_eq!(claim.status, ClaimStatus::Active);
        assert_eq!(claim.attempt_id, attempt.id);
        assert_eq!(attempt.attempt_number, Version::INITIAL);
        assert_eq!(attempt.state, AttemptLifecycle::Active);
        assert_eq!(
            attempt.definition.definition_revision,
            Version::new(3).expect("rev")
        );
        assert_eq!(attempt.definition.title, "stage");

        // The stored row decodes back to the same record, and is active until
        // the lease expires, then stale while still open.
        assert_eq!(
            load_open_claim_for_stage(&conn, db_path, stage_a(), now).expect("claim"),
            Some(claim.clone())
        );
        let stale = load_open_claim_for_stage(
            &conn,
            db_path,
            stage_a(),
            Timestamp::from_unix_millis(1_500),
        )
        .expect("claim")
        .expect("still open");
        assert_eq!(stale.status, ClaimStatus::Stale);
        assert_eq!(stale.id, claim.id);

        let claims = load_open_claims_for_task(&conn, db_path, task(), now).expect("claims");
        assert_eq!(claims.get(&stage_a()), Some(&claim));
        assert_eq!(
            load_stage_attempts(&conn, db_path, stage_a()).expect("attempts"),
            vec![attempt.clone()]
        );
        let grouped = load_task_attempts(&conn, db_path, task()).expect("attempts");
        assert_eq!(grouped.get(&stage_a()), Some(&vec![attempt.clone()]));
        assert_eq!(
            load_attempt_by_id(&conn, db_path, attempt.id).expect("attempt"),
            Some(attempt)
        );

        // A second claim on another stage continues its own counters, and the
        // first stage refuses a second open claim at the SQLite level.
        let (second, _) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_b()),
            &actor(),
            lease,
            now,
        )
        .expect("claim");
        assert_eq!(second.generation, Generation::new(1).expect("generation"));
        assert!(
            insert_attempt_and_claim(
                &conn,
                db_path,
                task(),
                &stage(stage_a()),
                &actor(),
                lease,
                now
            )
            .is_err(),
            "a stage cannot hold two open claims"
        );

        // A stage of another task is refused before any row is written.
        let mut foreign = stage(stage_a());
        foreign.task_id = TaskId::from_blob(&NOT_A_STAGE).expect("task id");
        assert!(
            insert_attempt_and_claim(&conn, db_path, task(), &foreign, &actor(), lease, now)
                .is_err()
        );
    }

    #[test]
    fn ending_a_claim_interrupts_its_attempt_and_advances_the_counters() {
        let conn = fixture();
        let db_path = Path::new(":memory:");
        let now = Timestamp::from_unix_millis(1_000);
        let lease = LeaseDuration::from_millis(500).expect("lease");
        let (claim, attempt) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_a()),
            &actor(),
            lease,
            now,
        )
        .expect("claim");
        let end = Timestamp::from_unix_millis(1_200);

        let (ended_claim, interrupted) = end_claim_and_interrupt_attempt(
            &conn,
            db_path,
            &claim,
            ClaimEndReason::Released,
            AttemptInterruptionReason::ClaimReleased,
            Some("stepping away"),
            &actor(),
            end,
        )
        .expect("release");
        assert_eq!(
            ended_claim.status,
            ClaimStatus::Ended {
                end_reason: ClaimEndReason::Released,
                ended_at_ms: end,
                ended_by: actor(),
            }
        );
        assert_eq!(
            interrupted.state,
            AttemptLifecycle::Interrupted {
                interruption_reason: AttemptInterruptionReason::ClaimReleased,
                reason: Some("stepping away".to_owned()),
                interrupted_at_ms: end,
                interrupted_by: actor(),
            }
        );
        assert_eq!(interrupted.id, attempt.id);

        // The stage is free again, and the next claim advances both counters.
        assert!(
            load_open_claim_for_stage(&conn, db_path, stage_a(), end)
                .expect("claim")
                .is_none()
        );
        let (next_claim, next_attempt) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_a()),
            &actor(),
            lease,
            end,
        )
        .expect("claim again");
        assert_eq!(
            next_claim.generation,
            Generation::new(2).expect("generation")
        );
        assert_eq!(
            next_attempt.attempt_number,
            Version::new(2).expect("attempt")
        );

        // Ending an already-ended claim is refused, and the interrupted attempt
        // cannot be interrupted twice.
        assert!(
            end_claim_and_interrupt_attempt(
                &conn,
                db_path,
                &claim,
                ClaimEndReason::Recovered,
                AttemptInterruptionReason::ClaimRecovered,
                None,
                &actor(),
                end,
            )
            .is_err()
        );
        let stale_view = ClaimRecord {
            status: ClaimStatus::Stale,
            ..claim.clone()
        };
        assert!(
            end_claim_and_interrupt_attempt(
                &conn,
                db_path,
                &stale_view,
                ClaimEndReason::Recovered,
                AttemptInterruptionReason::ClaimRecovered,
                None,
                &actor(),
                end,
            )
            .is_err(),
            "an already ended row cannot be ended twice"
        );
    }

    #[test]
    fn invalidating_a_task_ends_every_open_claim_in_canonical_id_order() {
        let conn = fixture();
        let db_path = Path::new(":memory:");
        let now = Timestamp::from_unix_millis(1_000);
        let lease = LeaseDuration::from_millis(500).expect("lease");
        let (first, _) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_a()),
            &actor(),
            lease,
            now,
        )
        .expect("claim");
        let (second, _) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_b()),
            &actor(),
            lease,
            now,
        )
        .expect("claim");

        let mut expected = vec![first.id, second.id];
        expected.sort();
        let invalidated = invalidate_open_claims_for_task(
            &conn,
            db_path,
            task(),
            ClaimEndReason::TaskFailed,
            AttemptInterruptionReason::TaskFailed,
            &actor(),
            Timestamp::from_unix_millis(1_100),
        )
        .expect("invalidate");
        assert_eq!(invalidated, expected);
        assert!(
            load_open_claims_for_task(&conn, db_path, task(), now)
                .expect("claims")
                .is_empty()
        );
        for stage_id in [stage_a(), stage_b()] {
            let attempts = load_stage_attempts(&conn, db_path, stage_id).expect("attempts");
            assert_eq!(attempts.len(), 1);
            assert!(matches!(
                attempts[0].state,
                AttemptLifecycle::Interrupted {
                    interruption_reason: AttemptInterruptionReason::TaskFailed,
                    ..
                }
            ));
        }
    }

    #[test]
    fn a_corrupt_execution_row_is_invalid_persisted_data_not_a_panic() {
        let conn = fixture();
        let db_path = Path::new(":memory:");
        let now = Timestamp::from_unix_millis(1_000);
        let (_, attempt) = insert_attempt_and_claim(
            &conn,
            db_path,
            task(),
            &stage(stage_a()),
            &actor(),
            LeaseDuration::from_millis(500).expect("lease"),
            now,
        )
        .expect("claim");

        // A stored lifecycle outside the contract is refused by decoding.
        conn.execute(
            "UPDATE attempts SET lifecycle = 'unknown' WHERE id = ?1",
            params![attempt.id.to_blob().to_vec()],
        )
        .expect_err("the lifecycle CHECK rejects an unknown state");

        conn.execute(
            "UPDATE attempts SET lifecycle = 'interrupted', interruption_reason = 'claim_released', \
             interrupted_at_ms = 5, interrupted_by_actor = 'agent-1' WHERE id = ?1",
            params![attempt.id.to_blob().to_vec()],
        )
        .expect("a consistent interruption");
        let interrupted = load_attempt_by_id(&conn, db_path, attempt.id)
            .expect("attempt")
            .expect("present");
        assert!(matches!(
            interrupted.state,
            AttemptLifecycle::Interrupted { .. }
        ));

        // An empty stored actor is refused rather than accepted verbatim.
        conn.execute(
            "UPDATE attempts SET executor_actor = '' WHERE id = ?1",
            params![attempt.id.to_blob().to_vec()],
        )
        .expect_err("the actor CHECK rejects an empty identity");
    }
}
