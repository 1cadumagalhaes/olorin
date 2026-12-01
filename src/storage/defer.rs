//! Idempotent task and stage deferral operations.

use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, stage, task};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{StageId, TaskId};
use crate::models::{
    ActorMetadata, AttemptInterruptionReason, ClaimEndReason, ClaimExecutionOutcome,
    DeferStageRequest, DeferTaskRequest, DeferralRecord, ResumeStageRequest, ResumeTaskRequest,
    StageDeferOutcome, StageRecord, TaskDeferOutcome, TaskRecord, validate_reason,
};
use crate::roles;
use crate::time::Timestamp;

pub(crate) const DEFER_STAGE_OPERATION: &str = "stage.defer";
pub(crate) const RESUME_STAGE_OPERATION: &str = "stage.resume";
pub(crate) const DEFER_TASK_OPERATION: &str = "task.defer";
pub(crate) const RESUME_TASK_OPERATION: &str = "task.resume";

const UPSERT_STAGE_DEFERRAL: &str = "INSERT INTO stage_deferrals \
    (stage_id, task_id, reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(stage_id) DO UPDATE SET \
    task_id=excluded.task_id, reason=excluded.reason, until_ms=excluded.until_ms, \
    deferred_at_ms=excluded.deferred_at_ms, deferred_by_actor=excluded.deferred_by_actor, \
    deferred_by_session=excluded.deferred_by_session, deferred_by_harness=excluded.deferred_by_harness";
const UPSERT_TASK_DEFERRAL: &str = "INSERT INTO task_deferrals \
    (task_id, reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(task_id) DO UPDATE SET \
    reason=excluded.reason, until_ms=excluded.until_ms, deferred_at_ms=excluded.deferred_at_ms, \
    deferred_by_actor=excluded.deferred_by_actor, deferred_by_session=excluded.deferred_by_session, \
    deferred_by_harness=excluded.deferred_by_harness";

#[derive(Serialize)]
struct CanonicalDeferStage<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: String,
    reason: &'a str,
    until_ms: Option<Timestamp>,
    snooze_ms: Option<crate::time::SnoozeDuration>,
    expected_stage_version: i64,
    claim_id: Option<String>,
    generation: Option<i64>,
}
#[derive(Serialize)]
struct CanonicalStage<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: String,
    expected_stage_version: i64,
}
#[derive(Serialize)]
struct CanonicalDeferTask<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: String,
    reason: &'a str,
    until_ms: Option<Timestamp>,
    snooze_ms: Option<crate::time::SnoozeDuration>,
    expected_version: i64,
}
#[derive(Serialize)]
struct CanonicalTask<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: String,
    expected_version: i64,
}

impl Database {
    pub fn defer_stage(
        &mut self,
        request: &DeferStageRequest,
    ) -> Result<StageDeferOutcome, OlorError> {
        let actor = parse_actor(&request.actor)?;
        let key = parse_key(&request.idempotency_key)?;
        let reason = validate_reason(&request.reason)?;
        if request.until_ms.is_some() && request.snooze_ms.is_some() {
            return Err(
                OlorError::usage("--until and --snooze-ms are mutually exclusive")
                    .with_detail("field", json!("until")),
            );
        }
        if request.until_ms.is_none() && request.snooze_ms.is_none() {
            return Err(
                OlorError::usage("stage defer requires --until or --snooze-ms")
                    .with_detail("field", json!("until")),
            );
        }
        if request.claim_id.is_some() != request.generation.is_some() {
            return Err(
                OlorError::usage("--claim-id and --generation must be provided together")
                    .with_detail("field", json!("claim_id")),
            );
        }
        let bytes = serialize(&CanonicalDeferStage {
            operation: DEFER_STAGE_OPERATION,
            actor: &actor,
            stage_id: request.stage_id.to_string(),
            reason: &reason,
            until_ms: request.until_ms,
            snooze_ms: request.snooze_ms,
            expected_stage_version: request.expected_stage_version.to_db(),
            claim_id: request.claim_id.map(|id| id.to_string()),
            generation: request.generation.map(|g| g.get()),
        })?;
        let result = self.mutate_idempotent(DEFER_STAGE_OPERATION, key.as_str(), &bytes, |conn, db_path, now| {
            let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
            let open_claim = helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
            if request.claim_id.is_some() {
                require_release_authority(&actor, &owner, current.id, open_claim.as_ref())?;
            } else {
                stage::require_editor(&actor, &owner)?;
            }
            let status = helpers::load_task_closure(conn, db_path, owner.id)?;
            execution::require_task_open(&owner, &status)?;
            task::require_expected_version(StageId::ENTITY, current.id, request.expected_stage_version, current.version)?;
            let effective_until = resolve_until(request.until_ms, request.snooze_ms, now)?;
            validate_until(effective_until, now)?;
            let superseded = helpers::load_stage_supersession(conn, db_path, current.id)?;
            if let Some(by) = superseded { return Err(stage::stage_superseded_error(current.id, by)); }
            let attempts = helpers::load_stage_attempts(conn, db_path, current.id)?;
            if attempts.iter().any(crate::models::AttemptRecord::is_accepted) {
                return Err(OlorError::invalid_transition(format!("stage {} already has an accepted attempt", current.id))
                    .with_detail("reason", json!(execution::REASON_STAGE_ALREADY_ACCEPTED)).with_detail("stage_id", json!(current.id.to_string())));
            }
            if let Some(pending) = attempts.iter().find(|a| a.is_pending_review()) {
                return Err(OlorError::conflict(format!("stage {} has an attempt awaiting review", current.id))
                    .with_detail("reason", json!(execution::REASON_STAGE_PENDING_REVIEW)).with_detail("stage_id", json!(current.id.to_string())).with_detail("attempt_id", json!(pending.id.to_string())));
            }
            let released_claim = if let (Some(claim_id), Some(generation)) = (request.claim_id, request.generation) {
                let claim = execution::require_claim_fenced(current.id, open_claim.as_ref(), claim_id, generation)?.clone();
                let (claim, attempt) = helpers::end_claim_and_interrupt_attempt(conn, db_path, &claim,
                    ClaimEndReason::Released, AttemptInterruptionReason::ClaimReleased, Some(&reason), &actor, now)?;
                Some(ClaimExecutionOutcome { claim, attempt, replayed: false })
            } else {
                if open_claim.is_some() {
                    execution::require_stage_editable(current.id, None, open_claim.as_ref(), &attempts)
                        .map_err(|e| e.with_next_action("stage-defer", "provide --claim-id and --generation, or run `olor stage release` / `olor stage recover`"))?;
                }
                None
            };
            let existing = helpers::load_stage_deferral(conn, db_path, current.id)?;
            if released_claim.is_none() && existing.as_ref().is_some_and(|d| d.is_active_at(now) && d.reason == reason && d.until_ms == effective_until) {
                return Ok(StageDeferOutcome { stage: current, deferral: existing, released_claim: None, applied: false, replayed: false });
            }
            let next = stage::next_version(current.version)?;
            upsert_stage(conn, db_path, &current, &reason, effective_until, &actor, now)?;
            stage::set_stage_version(conn, db_path, current.id, next)?;
            let updated = stage::load_stage(conn, db_path, current.id)?.expect("stage exists after update");
            Ok(StageDeferOutcome { stage: updated, deferral: Some(deferral(&reason, effective_until, &actor, now)), released_claim, applied: true, replayed: false })
        })?;
        finish_stage(result)
    }

    pub fn resume_stage(
        &mut self,
        request: &ResumeStageRequest,
    ) -> Result<StageDeferOutcome, OlorError> {
        let actor = parse_actor(&request.actor)?;
        let key = parse_key(&request.idempotency_key)?;
        let bytes = serialize(&CanonicalStage {
            operation: RESUME_STAGE_OPERATION,
            actor: &actor,
            stage_id: request.stage_id.to_string(),
            expected_stage_version: request.expected_stage_version.to_db(),
        })?;
        let result = self.mutate_idempotent(
            RESUME_STAGE_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &owner)?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                task::require_expected_version(
                    StageId::ENTITY,
                    current.id,
                    request.expected_stage_version,
                    current.version,
                )?;
                if let Some(by) = helpers::load_stage_supersession(conn, db_path, current.id)? {
                    return Err(stage::stage_superseded_error(current.id, by));
                }
                let attempts = helpers::load_stage_attempts(conn, db_path, current.id)?;
                if attempts
                    .iter()
                    .any(crate::models::AttemptRecord::is_accepted)
                {
                    return Err(OlorError::invalid_transition(format!(
                        "stage {} already has an accepted attempt",
                        current.id
                    ))
                    .with_detail("reason", json!(execution::REASON_STAGE_ALREADY_ACCEPTED))
                    .with_detail("stage_id", json!(current.id.to_string())));
                }
                let existing = helpers::load_stage_deferral(conn, db_path, current.id)?;
                let active = existing.as_ref().is_some_and(|d| d.is_active_at(now));
                if existing.is_some() {
                    delete_stage_deferral(conn, db_path, current.id)?;
                }
                if active {
                    let version = stage::next_version(current.version)?;
                    stage::set_stage_version(conn, db_path, current.id, version)?;
                    let updated = stage::load_stage(conn, db_path, current.id)?
                        .expect("stage exists after update");
                    Ok(StageDeferOutcome {
                        stage: updated,
                        deferral: None,
                        released_claim: None,
                        applied: true,
                        replayed: false,
                    })
                } else {
                    Ok(StageDeferOutcome {
                        stage: current,
                        deferral: None,
                        released_claim: None,
                        applied: false,
                        replayed: false,
                    })
                }
            },
        )?;
        finish_stage(result)
    }

    pub fn defer_task(
        &mut self,
        request: &DeferTaskRequest,
    ) -> Result<TaskDeferOutcome, OlorError> {
        let actor = parse_actor(&request.actor)?;
        let key = parse_key(&request.idempotency_key)?;
        let reason = validate_reason(&request.reason)?;
        if request.until_ms.is_some() && request.snooze_ms.is_some() {
            return Err(
                OlorError::usage("--until and --snooze-ms are mutually exclusive")
                    .with_detail("field", json!("until")),
            );
        }
        if request.until_ms.is_none() && request.snooze_ms.is_none() {
            return Err(
                OlorError::usage("task defer requires --until or --snooze-ms")
                    .with_detail("field", json!("until")),
            );
        }
        let bytes = serialize(&CanonicalDeferTask {
            operation: DEFER_TASK_OPERATION,
            actor: &actor,
            task_id: request.task_id.to_string(),
            reason: &reason,
            until_ms: request.until_ms,
            snooze_ms: request.snooze_ms,
            expected_version: request.expected_version.to_db(),
        })?;
        let result = self.mutate_idempotent(
            DEFER_TASK_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let current = task::load_task(conn, db_path, request.task_id)?
                    .ok_or_else(|| stage::task_not_found(request.task_id))?;
                stage::require_editor(&actor, &current)?;
                let status = helpers::load_task_closure(conn, db_path, current.id)?;
                execution::require_task_open(&current, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    current.id,
                    request.expected_version,
                    current.version,
                )?;
                let until = resolve_until(request.until_ms, request.snooze_ms, now)?;
                validate_until(until, now)?;
                let open = helpers::load_open_claims_for_task(conn, db_path, current.id, now)?;
                if !open.is_empty() {
                    let mut ids: Vec<_> = open.keys().copied().collect();
                    ids.sort();
                    return Err(OlorError::invalid_transition(format!(
                        "task {} has open claims",
                        current.id
                    ))
                    .with_detail("reason", json!(execution::REASON_TASK_HAS_OPEN_CLAIMS))
                    .with_detail("task_id", json!(current.id.to_string()))
                    .with_detail("open_claim_stage_ids", json!(ids)));
                }
                let existing = helpers::load_task_deferral(conn, db_path, current.id)?;
                if existing.as_ref().is_some_and(|d| {
                    d.is_active_at(now) && d.reason == reason && d.until_ms == until
                }) {
                    return Ok(TaskDeferOutcome {
                        task: current,
                        deferral: existing,
                        applied: false,
                        replayed: false,
                    });
                }
                let version = task::next_version(current.version)?;
                upsert_task(conn, db_path, current.id, &reason, until, &actor, now)?;
                task::set_task_version(conn, db_path, current.id, version)?;
                let updated =
                    task::load_task(conn, db_path, current.id)?.expect("task exists after update");
                Ok(TaskDeferOutcome {
                    task: updated,
                    deferral: Some(deferral(&reason, until, &actor, now)),
                    applied: true,
                    replayed: false,
                })
            },
        )?;
        finish_task(result)
    }

    pub fn resume_task(
        &mut self,
        request: &ResumeTaskRequest,
    ) -> Result<TaskDeferOutcome, OlorError> {
        let actor = parse_actor(&request.actor)?;
        let key = parse_key(&request.idempotency_key)?;
        let bytes = serialize(&CanonicalTask {
            operation: RESUME_TASK_OPERATION,
            actor: &actor,
            task_id: request.task_id.to_string(),
            expected_version: request.expected_version.to_db(),
        })?;
        let result = self.mutate_idempotent(
            RESUME_TASK_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let current = task::load_task(conn, db_path, request.task_id)?
                    .ok_or_else(|| stage::task_not_found(request.task_id))?;
                stage::require_editor(&actor, &current)?;
                let status = helpers::load_task_closure(conn, db_path, current.id)?;
                execution::require_task_open(&current, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    current.id,
                    request.expected_version,
                    current.version,
                )?;
                let existing = helpers::load_task_deferral(conn, db_path, current.id)?;
                let active = existing.as_ref().is_some_and(|d| d.is_active_at(now));
                if existing.is_some() {
                    delete_task_deferral(conn, db_path, current.id)?;
                }
                if active {
                    let version = task::next_version(current.version)?;
                    task::set_task_version(conn, db_path, current.id, version)?;
                    let updated = task::load_task(conn, db_path, current.id)?
                        .expect("task exists after update");
                    Ok(TaskDeferOutcome {
                        task: updated,
                        deferral: None,
                        applied: true,
                        replayed: false,
                    })
                } else {
                    Ok(TaskDeferOutcome {
                        task: current,
                        deferral: None,
                        applied: false,
                        replayed: false,
                    })
                }
            },
        )?;
        finish_task(result)
    }
}

fn parse_actor(actor: &ActorMetadata) -> Result<ActorMetadata, OlorError> {
    ActorMetadata::parse(
        actor.actor.clone(),
        actor.session.clone(),
        actor.harness.clone(),
    )
}
fn parse_key(key: &IdempotencyKey) -> Result<IdempotencyKey, OlorError> {
    IdempotencyKey::parse(key.as_str()).map_err(|e| OlorError::usage(e.message().to_owned()))
}
fn serialize<T: Serialize>(value: &T) -> Result<Vec<u8>, OlorError> {
    serde_json::to_vec(value).map_err(|e| {
        OlorError::internal(format!(
            "canonical deferral request could not be serialized: {e}"
        ))
    })
}
fn resolve_until(
    until: Option<Timestamp>,
    snooze: Option<crate::time::SnoozeDuration>,
    now: Timestamp,
) -> Result<Option<Timestamp>, OlorError> {
    match (until, snooze) {
        (Some(u), None) => Ok(Some(u)),
        (None, Some(s)) => Ok(Some(now.checked_add_snooze(s)?)),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => unreachable!("validated mutual exclusion"),
    }
}
fn validate_until(until: Option<Timestamp>, now: Timestamp) -> Result<(), OlorError> {
    if until.is_some_and(|u| u <= now) {
        return Err(OlorError::invalid_transition(
            "deferral until timestamp must be in the future",
        )
        .with_detail("reason", json!(execution::REASON_DEFER_UNTIL_IN_PAST)));
    }
    Ok(())
}
fn deferral(
    reason: &str,
    until_ms: Option<Timestamp>,
    actor: &ActorMetadata,
    now: Timestamp,
) -> DeferralRecord {
    DeferralRecord {
        reason: reason.to_owned(),
        until_ms,
        deferred_at_ms: now,
        deferred_by: actor.clone(),
    }
}
fn upsert_stage(
    conn: &Connection,
    path: &Path,
    stage: &StageRecord,
    reason: &str,
    until: Option<Timestamp>,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(), OlorError> {
    conn.execute(
        UPSERT_STAGE_DEFERRAL,
        params![
            stage.id.to_blob().to_vec(),
            stage.task_id.to_blob().to_vec(),
            reason,
            until.map(Timestamp::unix_millis),
            now.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|e| super::conn::sql_failure(path, "write a stage deferral", e))
}
fn upsert_task(
    conn: &Connection,
    path: &Path,
    task: TaskId,
    reason: &str,
    until: Option<Timestamp>,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(), OlorError> {
    conn.execute(
        UPSERT_TASK_DEFERRAL,
        params![
            task.to_blob().to_vec(),
            reason,
            until.map(Timestamp::unix_millis),
            now.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|e| super::conn::sql_failure(path, "write a task deferral", e))
}
fn delete_stage_deferral(conn: &Connection, path: &Path, stage: StageId) -> Result<(), OlorError> {
    conn.execute(
        "DELETE FROM stage_deferrals WHERE stage_id=?1",
        params![stage.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|e| super::conn::sql_failure(path, "delete a stage deferral", e))
}
fn delete_task_deferral(conn: &Connection, path: &Path, task: TaskId) -> Result<(), OlorError> {
    conn.execute(
        "DELETE FROM task_deferrals WHERE task_id=?1",
        params![task.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|e| super::conn::sql_failure(path, "delete a task deferral", e))
}
fn require_release_authority(
    actor: &ActorMetadata,
    owner: &TaskRecord,
    stage: StageId,
    claim: Option<&crate::models::ClaimRecord>,
) -> Result<(), OlorError> {
    let role = roles::task_role(&actor.actor, &owner.owner, &owner.editors);
    if roles::may_edit(role) || claim.is_some_and(|claim| claim.holder.actor == actor.actor) {
        return Ok(());
    }
    Err(OlorError::invalid_transition(
        "only the current claim holder, the task owner, or an editor may defer a claimed stage",
    )
    .with_detail("reason", json!(roles::REASON_ACTOR_NOT_HOLDER_OR_EDITOR))
    .with_detail("stage_id", json!(stage.to_string())))
}
fn finish_stage(result: Mutation<StageDeferOutcome>) -> Result<StageDeferOutcome, OlorError> {
    let Mutation {
        mut value,
        replayed,
    } = result;
    value.replayed = replayed;
    Ok(value)
}
fn finish_task(result: Mutation<TaskDeferOutcome>) -> Result<TaskDeferOutcome, OlorError> {
    let Mutation {
        mut value,
        replayed,
    } = result;
    value.replayed = replayed;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::idempotency::IdempotencyKey;
    use crate::ids::{ClaimId, StageId, TaskId, WorkItemId};
    use crate::models::{
        ClaimStageRequest, DeferStageRequest, DeferTaskRequest, ResumeStageRequest,
        ResumeTaskRequest,
    };
    use crate::time::{SnoozeDuration, Timestamp};
    use crate::version::Version;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture {
        _dir: PathBuf,
        db: Database,
        task: TaskId,
        stage: StageId,
    }
    impl Fixture {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "olorin-defer-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            let db = Database::open_read_write(&path.join("db.sqlite")).unwrap();
            let work = WorkItemId::generate();
            let task = TaskId::generate();
            let stage = StageId::generate();
            db.conn.execute("INSERT INTO work_items(id,title,version,created_at_ms,created_by_actor) VALUES (?1,'work',1,1,'owner')", params![work.to_blob().to_vec()]).unwrap();
            db.conn.execute("INSERT INTO tasks(id,work_item_id,title,owner_actor,version,created_at_ms,created_by_actor) VALUES (?1,?2,'task','owner',1,1,'owner')", params![task.to_blob().to_vec(),work.to_blob().to_vec()]).unwrap();
            db.conn.execute("INSERT INTO stages(id,task_id,title,required,definition_revision,version,created_at_ms,created_by_actor) VALUES (?1,?2,'stage',1,1,1,1,'owner')", params![stage.to_blob().to_vec(),task.to_blob().to_vec()]).unwrap();
            Self {
                _dir: path,
                db,
                task,
                stage,
            }
        }
        fn actor() -> ActorMetadata {
            ActorMetadata::parse("owner", None, None).unwrap()
        }
        fn key(tag: &str) -> IdempotencyKey {
            let raw = format!("defer-{tag}-{}", ClaimId::generate());
            IdempotencyKey::parse(&raw).unwrap()
        }
    }

    #[test]
    fn stage_defer_resume_noop_and_expiry() {
        let mut f = Fixture::new();
        let defer = DeferStageRequest {
            idempotency_key: Fixture::key("stage"),
            actor: Fixture::actor(),
            stage_id: f.stage,
            reason: "later".into(),
            until_ms: Some(Timestamp::from_unix_millis(
                Timestamp::now().unwrap().unix_millis() + 60_000,
            )),
            snooze_ms: None,
            expected_stage_version: Version::new(1).unwrap(),
            claim_id: None,
            generation: None,
        };
        let first = f.db.defer_stage(&defer).unwrap();
        assert!(first.applied);
        assert_eq!(first.stage.version, Version::new(2).unwrap());
        let mut same = defer.clone();
        same.idempotency_key = Fixture::key("noop");
        same.expected_stage_version = first.stage.version;
        assert!(!f.db.defer_stage(&same).unwrap().applied);
        let resume = ResumeStageRequest {
            idempotency_key: Fixture::key("resume"),
            actor: Fixture::actor(),
            stage_id: f.stage,
            expected_stage_version: first.stage.version,
        };
        let resumed = f.db.resume_stage(&resume).unwrap();
        assert!(resumed.applied);
        assert!(resumed.deferral.is_none());
        let expiry = DeferStageRequest {
            idempotency_key: Fixture::key("expired"),
            actor: Fixture::actor(),
            stage_id: f.stage,
            reason: "expired".into(),
            until_ms: None,
            snooze_ms: Some(SnoozeDuration::from_millis(60_000).unwrap()),
            expected_stage_version: resumed.stage.version,
            claim_id: None,
            generation: None,
        };
        let deferred = f.db.defer_stage(&expiry).unwrap();
        f.db.conn
            .execute(
                "UPDATE stage_deferrals SET until_ms=1 WHERE stage_id=?1",
                params![f.stage.to_blob().to_vec()],
            )
            .unwrap();
        let ended =
            f.db.resume_stage(&ResumeStageRequest {
                idempotency_key: Fixture::key("expired-resume"),
                actor: Fixture::actor(),
                stage_id: f.stage,
                expected_stage_version: deferred.stage.version,
            })
            .unwrap();
        assert!(!ended.applied);
        assert_eq!(ended.stage.version, deferred.stage.version);
    }

    #[test]
    fn stage_defer_atomically_releases_claim() {
        let mut f = Fixture::new();
        let claimed =
            f.db.claim_stage(&ClaimStageRequest {
                idempotency_key: Fixture::key("claim"),
                actor: Fixture::actor(),
                stage_id: f.stage,
                lease_ms: None,
                resume_blocked: false,
                resume_deferred: false,
            })
            .unwrap();
        let out =
            f.db.defer_stage(&DeferStageRequest {
                idempotency_key: Fixture::key("release"),
                actor: Fixture::actor(),
                stage_id: f.stage,
                reason: "pause".into(),
                until_ms: Some(Timestamp::from_unix_millis(9_999_999_999_999)),
                snooze_ms: None,
                expected_stage_version: Version::new(1).unwrap(),
                claim_id: Some(claimed.claim.id),
                generation: Some(claimed.claim.generation),
            })
            .unwrap();
        assert!(out.applied);
        assert!(out.released_claim.is_some());
        assert!(matches!(
            out.released_claim.unwrap().attempt.state,
            crate::models::AttemptLifecycle::Interrupted { .. }
        ));
    }

    #[test]
    fn task_defer_refuses_open_claims_and_resumes() {
        let mut f = Fixture::new();
        let _claim =
            f.db.claim_stage(&ClaimStageRequest {
                idempotency_key: Fixture::key("claim-task"),
                actor: Fixture::actor(),
                stage_id: f.stage,
                lease_ms: None,
                resume_blocked: false,
                resume_deferred: false,
            })
            .unwrap();
        let err =
            f.db.defer_task(&DeferTaskRequest {
                idempotency_key: Fixture::key("task-open"),
                actor: Fixture::actor(),
                task_id: f.task,
                reason: "pause".into(),
                until_ms: Some(Timestamp::from_unix_millis(9_999_999_999_999)),
                snooze_ms: None,
                expected_version: Version::new(1).unwrap(),
            })
            .unwrap_err();
        assert_eq!(
            err.details().get("reason"),
            Some(&json!(execution::REASON_TASK_HAS_OPEN_CLAIMS))
        );
        // Ending the claim allows the task-level deferral and subsequent resume.
        let claim: crate::models::ClaimRecord = helpers::load_open_claim_for_stage(
            &f.db.conn,
            &f.db.db_path,
            f.stage,
            Timestamp::now().unwrap(),
        )
        .unwrap()
        .unwrap();
        f.db.release_claim(&crate::models::ReleaseClaimRequest {
            idempotency_key: Fixture::key("release-task"),
            actor: Fixture::actor(),
            stage_id: f.stage,
            claim_id: claim.id,
            generation: claim.generation,
            reason: None,
        })
        .unwrap();
        let deferred =
            f.db.defer_task(&DeferTaskRequest {
                idempotency_key: Fixture::key("task-defer"),
                actor: Fixture::actor(),
                task_id: f.task,
                reason: "pause".into(),
                until_ms: Some(Timestamp::from_unix_millis(9_999_999_999_999)),
                snooze_ms: None,
                expected_version: Version::new(1).unwrap(),
            })
            .unwrap();
        let resumed =
            f.db.resume_task(&ResumeTaskRequest {
                idempotency_key: Fixture::key("task-resume"),
                actor: Fixture::actor(),
                task_id: f.task,
                expected_version: deferred.task.version,
            })
            .unwrap();
        assert!(resumed.applied);
        assert!(resumed.deferral.is_none());
    }

    #[test]
    fn task_defer_requires_deadline() {
        let mut f = Fixture::new();
        let err =
            f.db.defer_task(&DeferTaskRequest {
                idempotency_key: Fixture::key("task-no-deadline"),
                actor: Fixture::actor(),
                task_id: f.task,
                reason: "pause".into(),
                until_ms: None,
                snooze_ms: None,
                expected_version: Version::new(1).unwrap(),
            })
            .unwrap_err();
        assert_eq!(err.code(), crate::error::ErrorCode::Usage);
        assert_eq!(err.details().get("field"), Some(&json!("until")));
    }
}
