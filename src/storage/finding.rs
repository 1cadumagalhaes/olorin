//! Repository-scoped durable findings (`docs/phase-4-contract.md` §5).

use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::{Database, Mutation, codec};
use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{AttemptId, FindingId, RepositoryId, StageId, TaskId, WorkItemId};
use crate::models::{
    ActorMetadata, AddFindingOutcome, AddFindingRequest, EvidenceRecord, EvidenceTarget,
    FindingDetail, FindingDisposition, FindingOrigin, FindingRecord, ListFindingsFilter,
    UpdateFindingOutcome, UpdateFindingRequest, validate_actor, validate_description,
    validate_optional_reason, validate_title,
};
use crate::version::Version;

pub(crate) const ADD_FINDING_OPERATION: &str = "finding.add";
pub(crate) const UPDATE_FINDING_OPERATION: &str = "finding.update";

const SQL_INSERT_FINDING: &str = "INSERT INTO findings (id, repository_id, title, description, disposition, disposition_reason, work_item_id, task_id, stage_id, attempt_id, version, created_at_ms, created_by_actor, created_by_session, created_by_harness, updated_at_ms, updated_by_actor, updated_by_session, updated_by_harness) VALUES (?1, ?2, ?3, ?4, 'open', NULL, ?5, ?6, ?7, ?8, 1, ?9, ?10, ?11, ?12, ?9, ?10, ?11, ?12)";
const SQL_FINDING_BY_ID: &str = "SELECT * FROM findings WHERE id = ?1";
const SQL_UPDATE_FINDING: &str = "UPDATE findings SET title = ?1, description = ?2, disposition = ?3, disposition_reason = ?4, version = ?5, updated_at_ms = ?6, updated_by_actor = ?7, updated_by_session = ?8, updated_by_harness = ?9 WHERE id = ?10";

#[derive(Serialize)]
struct CanonicalAdd<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    repository_id: RepositoryId,
    title: &'a str,
    description: &'a Option<String>,
    work_item_id: Option<WorkItemId>,
    task_id: Option<TaskId>,
    stage_id: Option<StageId>,
    attempt_id: Option<AttemptId>,
}

#[derive(Serialize)]
struct CanonicalUpdate<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    finding_id: FindingId,
    expected_version: Version,
    title: &'a Option<String>,
    description: &'a Option<String>,
    clear_description: bool,
    disposition: Option<FindingDisposition>,
    disposition_reason: &'a Option<String>,
    clear_disposition_reason: bool,
}

fn canonical_bytes<T: Serialize>(value: &T, what: &str) -> Result<Vec<u8>, OlorError> {
    serde_json::to_vec(value).map_err(|error| {
        OlorError::internal(format!(
            "canonical {what} request could not be serialized: {error}"
        ))
    })
}

fn finding_not_found(id: FindingId) -> OlorError {
    OlorError::not_found(FindingId::ENTITY, id).with_detail("reason", json!("unknown_finding"))
}

fn origin_mismatch() -> OlorError {
    OlorError::usage("finding origin ids do not match each other")
        .with_detail("reason", json!("origin_mismatch"))
}

fn unknown_repository(id: RepositoryId) -> OlorError {
    OlorError::not_found(RepositoryId::ENTITY, id)
        .with_detail("reason", json!("unknown_repository"))
}

fn verify_origin(
    conn: &Connection,
    db_path: &Path,
    origin: &FindingOrigin,
) -> Result<(), OlorError> {
    let work = if let Some(id) = origin.work_item_id {
        Some(
            super::work::work_item_by_id(conn, db_path, id)?.ok_or_else(|| {
                OlorError::not_found(WorkItemId::ENTITY, id)
                    .with_detail("reason", json!("unknown_work_item"))
            })?,
        )
    } else {
        None
    };
    let task = if let Some(id) = origin.task_id {
        Some(super::task::load_task(conn, db_path, id)?.ok_or_else(|| {
            OlorError::not_found(TaskId::ENTITY, id).with_detail("reason", json!("unknown_task"))
        })?)
    } else {
        None
    };
    if let (Some(work), Some(task)) = (&work, &task)
        && task.work_item_id != work.id
    {
        return Err(origin_mismatch());
    }
    let stage = if let Some(id) = origin.stage_id {
        Some(super::stage::load_stage(conn, db_path, id)?.ok_or_else(|| {
            OlorError::not_found(StageId::ENTITY, id).with_detail("reason", json!("unknown_stage"))
        })?)
    } else {
        None
    };
    if let Some(stage) = &stage {
        if let Some(task) = &task {
            if stage.task_id != task.id {
                return Err(origin_mismatch());
            }
        } else if let Some(work) = &work {
            let stage_task =
                super::task::load_task(conn, db_path, stage.task_id)?.ok_or_else(|| {
                    OlorError::not_found(TaskId::ENTITY, stage.task_id)
                        .with_detail("reason", json!("unknown_task"))
                })?;
            if stage_task.work_item_id != work.id {
                return Err(origin_mismatch());
            }
        }
    }
    if let Some(id) = origin.attempt_id {
        let attempt =
            super::execution::load_attempt_by_id(conn, db_path, id)?.ok_or_else(|| {
                OlorError::not_found(AttemptId::ENTITY, id)
                    .with_detail("reason", json!("unknown_attempt"))
            })?;
        if origin
            .stage_id
            .is_some_and(|stage| attempt.stage_id != stage)
            || origin.task_id.is_some_and(|task| attempt.task_id != task)
        {
            return Err(origin_mismatch());
        }
        if let Some(work) = origin.work_item_id {
            let attempt_task =
                super::task::load_task(conn, db_path, attempt.task_id)?.ok_or_else(|| {
                    OlorError::not_found(TaskId::ENTITY, attempt.task_id)
                        .with_detail("reason", json!("unknown_task"))
                })?;
            if attempt_task.work_item_id != work {
                return Err(origin_mismatch());
            }
        }
    }
    Ok(())
}

fn load_finding(
    conn: &Connection,
    db_path: &Path,
    id: FindingId,
) -> Result<Option<FindingRecord>, OlorError> {
    let mut stmt = conn
        .prepare(SQL_FINDING_BY_ID)
        .map_err(|e| super::conn::sql_failure(db_path, "prepare a finding lookup", e))?;
    let mut rows = stmt
        .query(params![id.to_blob().to_vec()])
        .map_err(|e| super::conn::sql_failure(db_path, "read a finding", e))?;
    match rows
        .next()
        .map_err(|e| super::conn::sql_failure(db_path, "read a finding", e))?
    {
        Some(row) => Ok(Some(codec::finding_record(row)?)),
        None => Ok(None),
    }
}

impl Database {
    pub fn add_finding(
        &mut self,
        request: &AddFindingRequest,
    ) -> Result<AddFindingOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|e| OlorError::usage(e.message().to_owned()))?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;
        let origin = &request.origin;
        let bytes = canonical_bytes(
            &CanonicalAdd {
                operation: ADD_FINDING_OPERATION,
                actor: &actor,
                repository_id: request.repository_id,
                title: &title,
                description: &description,
                work_item_id: origin.work_item_id,
                task_id: origin.task_id,
                stage_id: origin.stage_id,
                attempt_id: origin.attempt_id,
            },
            "finding add",
        )?;
        let mutation: Mutation<AddFindingOutcome> = self.mutate_idempotent(
            ADD_FINDING_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                super::repository_by_id(conn, db_path, request.repository_id)?
                    .ok_or_else(|| unknown_repository(request.repository_id))?;
                verify_origin(conn, db_path, origin)?;
                let id = FindingId::generate();
                conn.execute(
                    SQL_INSERT_FINDING,
                    params![
                        id.to_blob().to_vec(),
                        request.repository_id.to_blob().to_vec(),
                        title,
                        description,
                        origin.work_item_id.map(|v| v.to_blob().to_vec()),
                        origin.task_id.map(|v| v.to_blob().to_vec()),
                        origin.stage_id.map(|v| v.to_blob().to_vec()),
                        origin.attempt_id.map(|v| v.to_blob().to_vec()),
                        now.unix_millis(),
                        actor.actor,
                        actor.session,
                        actor.harness
                    ],
                )
                .map_err(|e| super::conn::sql_failure(db_path, "insert a finding", e))?;
                let finding = load_finding(conn, db_path, id)?
                    .ok_or_else(|| OlorError::internal("inserted finding could not be read"))?;
                Ok(AddFindingOutcome {
                    finding,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        Ok(outcome)
    }

    pub fn update_finding(
        &mut self,
        request: &UpdateFindingRequest,
    ) -> Result<UpdateFindingOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|e| OlorError::usage(e.message().to_owned()))?;
        let title = request.title.as_deref().map(validate_title).transpose()?;
        let description = validate_description(request.description.as_deref())?;
        let reason = validate_optional_reason(request.disposition_reason.as_deref())?;
        if request.description.is_some() && request.clear_description {
            return Err(
                OlorError::usage("description cannot be set and cleared together")
                    .with_detail("field", json!("description")),
            );
        }
        if request.disposition_reason.is_some() && request.clear_disposition_reason {
            return Err(
                OlorError::usage("disposition reason cannot be set and cleared together")
                    .with_detail("field", json!("reason")),
            );
        }
        let bytes = canonical_bytes(
            &CanonicalUpdate {
                operation: UPDATE_FINDING_OPERATION,
                actor: &actor,
                finding_id: request.finding_id,
                expected_version: request.expected_version,
                title: &title,
                description: &description,
                clear_description: request.clear_description,
                disposition: request.disposition,
                disposition_reason: &reason,
                clear_disposition_reason: request.clear_disposition_reason,
            },
            "finding update",
        )?;
        let mutation: Mutation<UpdateFindingOutcome> = self.mutate_idempotent(
            UPDATE_FINDING_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let current = load_finding(conn, db_path, request.finding_id)?
                    .ok_or_else(|| finding_not_found(request.finding_id))?;
                super::task::require_expected_version(
                    FindingId::ENTITY,
                    request.finding_id,
                    request.expected_version,
                    current.version,
                )?;
                let updated_title = title.clone().unwrap_or_else(|| current.title.clone());
                let updated_description = if request.clear_description {
                    None
                } else {
                    description.clone().or_else(|| current.description.clone())
                };
                let disposition = request.disposition.unwrap_or(current.disposition);
                let updated_reason = if disposition == FindingDisposition::Open {
                    if reason.is_some() {
                        return Err(OlorError::usage(
                            "an open finding cannot carry a disposition reason",
                        )
                        .with_detail("field", json!("reason")));
                    }
                    None
                } else {
                    let next = if request.clear_disposition_reason {
                        None
                    } else {
                        reason
                            .clone()
                            .or_else(|| current.disposition_reason.clone())
                    };
                    if matches!(
                        disposition,
                        FindingDisposition::Dismissed | FindingDisposition::Deferred
                    ) && next.is_none()
                    {
                        return Err(OlorError::usage(
                            "dismissed or deferred findings require a reason",
                        )
                        .with_detail("field", json!("reason")));
                    }
                    next
                };
                if (
                    updated_title.clone(),
                    updated_description.clone(),
                    disposition,
                    updated_reason.clone(),
                ) == (
                    current.title.clone(),
                    current.description.clone(),
                    current.disposition,
                    current.disposition_reason.clone(),
                ) {
                    return Ok(UpdateFindingOutcome {
                        finding: current,
                        applied: false,
                        replayed: false,
                    });
                }
                let version = current.version.checked_next().map_err(|e| {
                    OlorError::internal(format!("finding version cannot advance: {e}"))
                })?;
                conn.execute(
                    SQL_UPDATE_FINDING,
                    params![
                        updated_title,
                        updated_description,
                        disposition.as_str(),
                        updated_reason,
                        version.get(),
                        now.unix_millis(),
                        actor.actor,
                        actor.session,
                        actor.harness,
                        request.finding_id.to_blob().to_vec()
                    ],
                )
                .map_err(|e| super::conn::sql_failure(db_path, "update a finding", e))?;
                let finding = load_finding(conn, db_path, request.finding_id)?
                    .ok_or_else(|| OlorError::internal("updated finding could not be read"))?;
                Ok(UpdateFindingOutcome {
                    finding,
                    applied: true,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        Ok(outcome)
    }

    pub fn list_findings(
        &self,
        filter: &ListFindingsFilter,
    ) -> Result<Vec<FindingRecord>, OlorError> {
        let mut page_filter = filter.clone();
        page_filter.limit = super::MAX_PAGE_LIMIT;
        Ok(self.list_findings_page(&page_filter)?.0)
    }

    pub fn list_findings_page(
        &self,
        filter: &ListFindingsFilter,
    ) -> Result<(Vec<FindingRecord>, Option<String>, bool), OlorError> {
        let limit = super::validate_page_limit(filter.limit)?;
        let cursor = filter
            .cursor
            .as_deref()
            .map(|value| super::decode_scoped_page_cursor(value, b'f', filter.repository_id, 24))
            .transpose()?;
        if filter.unresolved_only && filter.disposition.is_some() {
            return Err(
                OlorError::usage("unresolved-only cannot be combined with disposition")
                    .with_detail("field", json!("disposition")),
            );
        }
        self.read_snapshot(|db| {
            let mut clauses: Vec<String> = Vec::new();
            let mut bindings: Vec<rusqlite::types::Value> = Vec::new();
            let mut push_blob = |column: &str, blob: Vec<u8>| {
                bindings.push(rusqlite::types::Value::Blob(blob));
                clauses.push(format!("{column} = ?{}", bindings.len()));
            };

            if let Some(repository_id) = filter.repository_id {
                push_blob("repository_id", repository_id.to_blob().to_vec());
            }
            if let Some(work_item_id) = filter.work_item_id {
                push_blob("work_item_id", work_item_id.to_blob().to_vec());
            }
            if let Some(task_id) = filter.task_id {
                push_blob("task_id", task_id.to_blob().to_vec());
            }
            if let Some(stage_id) = filter.stage_id {
                push_blob("stage_id", stage_id.to_blob().to_vec());
            }
            if filter.unresolved_only {
                clauses.push("disposition = 'open'".to_owned());
            } else if let Some(disposition) = filter.disposition {
                bindings.push(rusqlite::types::Value::Text(
                    disposition.as_str().to_owned(),
                ));
                clauses.push(format!("disposition = ?{}", bindings.len()));
            }

            if let Some(key) = &cursor {
                let timestamp = i64::from_be_bytes(key[..8].try_into().expect("cursor timestamp"));
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let time_index = bindings.len();
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let same_time_index = bindings.len();
                bindings.push(rusqlite::types::Value::Blob(key[8..].to_vec()));
                let id_index = bindings.len();
                clauses.push(format!("(created_at_ms > ?{time_index} OR (created_at_ms = ?{same_time_index} AND id > ?{id_index}))"));
            }
            bindings.push(rusqlite::types::Value::Integer(limit + 1));
            let limit_index = bindings.len();
            let sql = format!("SELECT * FROM findings{} ORDER BY created_at_ms, id LIMIT ?{limit_index}", if clauses.is_empty() { String::new() } else { format!(" WHERE {}", clauses.join(" AND ")) });
            let mut stmt = db
                .conn
                .prepare(&sql)
                .map_err(|e| super::conn::sql_failure(&db.db_path, "prepare finding list", e))?;
            let mut rows = stmt
                .query(rusqlite::params_from_iter(bindings))
                .map_err(|e| super::conn::sql_failure(&db.db_path, "read finding list", e))?;
            let mut result = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| super::conn::sql_failure(&db.db_path, "read finding list", e))?
            {
                result.push(codec::finding_record(row)?);
            }
            let has_more = result.len() > limit as usize;
            if has_more { result.pop(); }
            let next_cursor = if has_more { result.last().map(|item| { let mut key = item.created_at_ms.unix_millis().to_be_bytes().to_vec(); key.extend_from_slice(&item.id.to_blob()); super::encode_scoped_page_cursor(b'f', filter.repository_id, &key) }) } else { None };
            Ok((result, next_cursor, has_more))
        })
    }

    pub fn list_evidence_page(
        &self,
        target: EvidenceTarget,
        limit: i64,
        cursor: Option<&str>,
    ) -> Result<(Vec<EvidenceRecord>, Option<String>, bool), OlorError> {
        let limit = super::validate_page_limit(limit)?;
        let cursor = cursor
            .map(|value| super::decode_page_cursor(value, b'e', 24))
            .transpose()?;
        self.read_snapshot(|db| {
            let (column, id) = match target {
                EvidenceTarget::Attempt { attempt_id } => {
                    super::execution::load_attempt_by_id(&db.conn, &db.db_path, attempt_id)?
                        .ok_or_else(|| OlorError::not_found("attempt", attempt_id).with_detail("reason", json!("unknown_attempt")))?;
                    ("attempt_id", attempt_id.to_blob().to_vec())
                }
                EvidenceTarget::Finding { finding_id } => {
                    load_finding(&db.conn, &db.db_path, finding_id)?.ok_or_else(|| finding_not_found(finding_id))?;
                    ("finding_id", finding_id.to_blob().to_vec())
                }
            };
            let mut sql = format!("SELECT id, target_entity, attempt_id, finding_id, kind, reference, inline_text, description, source, created_at_ms, created_by_actor, created_by_session, created_by_harness FROM evidence WHERE {column} = ?1");
            let mut bindings = vec![rusqlite::types::Value::Blob(id)];
            if let Some(key) = &cursor {
                let timestamp = i64::from_be_bytes(key[..8].try_into().expect("cursor timestamp"));
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let first = bindings.len();
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let second = bindings.len();
                bindings.push(rusqlite::types::Value::Blob(key[8..].to_vec()));
                let third = bindings.len();
                sql.push_str(&format!(" AND (created_at_ms > ?{first} OR (created_at_ms = ?{second} AND id > ?{third}))"));
            }
            bindings.push(rusqlite::types::Value::Integer(limit + 1));
            let limit_index = bindings.len();
            sql.push_str(&format!(" ORDER BY created_at_ms, id LIMIT ?{limit_index}"));
            let mut stmt = db.conn.prepare(&sql).map_err(|e| super::conn::sql_failure(&db.db_path, "prepare evidence listing", e))?;
            let mut rows = stmt.query(rusqlite::params_from_iter(bindings)).map_err(|e| super::conn::sql_failure(&db.db_path, "read evidence listing", e))?;
            let mut evidence = Vec::new();
            while let Some(row) = rows.next().map_err(|e| super::conn::sql_failure(&db.db_path, "read evidence listing", e))? { evidence.push(codec::evidence_record(row)?); }
            drop(rows);
            drop(stmt);
            let has_more = evidence.len() > limit as usize;
            if has_more { evidence.pop(); }
            super::context::enrich_evidence(&db.conn, &db.db_path, &mut evidence)?;
            let next_cursor = if has_more { evidence.last().map(|item| { let mut key = item.created_at_ms.unix_millis().to_be_bytes().to_vec(); key.extend_from_slice(&item.id.to_blob()); super::encode_page_cursor(b'e', &key) }) } else { None };
            Ok((evidence, next_cursor, has_more))
        })
    }

    pub fn describe_finding(&self, finding: FindingId) -> Result<FindingDetail, OlorError> {
        self.read_snapshot(|db| {
            let finding = load_finding(&db.conn, &db.db_path, finding)?
                .ok_or_else(|| finding_not_found(finding))?;
            let mut evidence = query_related(
                &db.conn,
                &db.db_path,
                "SELECT * FROM evidence WHERE finding_id = ?1 ORDER BY created_at_ms, id",
                finding.id.to_blob().to_vec(),
                "read finding evidence",
                codec::evidence_record,
            )?;
            super::context::enrich_evidence(&db.conn, &db.db_path, &mut evidence)?;
            let external_refs = query_related(
                &db.conn,
                &db.db_path,
                "SELECT * FROM external_refs WHERE finding_id = ?1 ORDER BY created_at_ms, id",
                finding.id.to_blob().to_vec(),
                "read finding external references",
                codec::external_ref_record,
            )?;
            Ok(FindingDetail {
                finding,
                evidence,
                external_refs,
            })
        })
    }
}

fn query_related<T>(
    conn: &Connection,
    path: &Path,
    sql: &str,
    id: Vec<u8>,
    action: &str,
    decode: fn(&rusqlite::Row<'_>) -> Result<T, OlorError>,
) -> Result<Vec<T>, OlorError> {
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| super::conn::sql_failure(path, action, e))?;
    let mut rows = stmt
        .query(params![id])
        .map_err(|e| super::conn::sql_failure(path, action, e))?;
    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| super::conn::sql_failure(path, action, e))?
    {
        out.push(decode(row)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Absolute bare-repository paths that satisfy the host's own rules: a
    /// literal "/tmp/..." is not absolute on Windows.
    fn bare_root(label: &str) -> (String, String) {
        let base = std::env::temp_dir().join(label);
        let root = base.to_string_lossy().into_owned();
        let git = format!("{root}.git");
        (root, git)
    }

    use std::fs;
    use std::path::PathBuf;
    use std::process;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::models::{
        AddStageRequest, CreateTaskRequest, CreateWorkItemRequest, GitLocation, PhysicalGitContext,
        RegisterRepositoryRequest,
    };
    use crate::version::Version;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("olorin-finding-unit-{}-{unique}", process::id()));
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

    fn actor(name: &str) -> ActorMetadata {
        ActorMetadata::parse(name, None, None).expect("actor")
    }

    fn key(name: &str) -> IdempotencyKey {
        IdempotencyKey::parse(name).expect("idempotency key")
    }

    #[test]
    fn list_findings_filters_by_work_item_task_and_stage() {
        let scratch = Scratch::new();
        let mut db = Database::open_read_write(&scratch.db_path()).expect("open db");

        let repo = db
            .register_repository(&RegisterRepositoryRequest {
                idempotency_key: key("find-reg"),
                actor: actor("alice"),
                context: PhysicalGitContext {
                    input_path: bare_root("olorin-finding-repo").0.to_owned(),
                    location: GitLocation::Bare {
                        git_dir: bare_root("olorin-finding-repo").1.to_owned(),
                        head_commit: None,
                    },
                    remotes: Vec::new(),
                },
            })
            .expect("register repo")
            .repository;
        let work_1 = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: key("find-w1"),
                actor: actor("alice"),
                title: "Work 1".to_owned(),
                description: None,
                repository_ids: vec![repo.id],
            })
            .expect("work 1")
            .work_item;
        let work_2 = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: key("find-w2"),
                actor: actor("alice"),
                title: "Work 2".to_owned(),
                description: None,
                repository_ids: vec![repo.id],
            })
            .expect("work 2")
            .work_item;
        let task_1 = db
            .create_task(&CreateTaskRequest {
                idempotency_key: key("find-t1"),
                actor: actor("alice"),
                work_item_id: work_1.id,
                title: "Task 1".to_owned(),
                description: None,
                simple: false,
                default_approver: None,
                policy_snapshot: None,
            })
            .expect("task 1")
            .task;
        let stage_1 = db
            .add_stage(&AddStageRequest {
                idempotency_key: key("find-s1"),
                actor: actor("alice"),
                task_id: task_1.id,
                title: "Stage 1".to_owned(),
                description: None,
                required: true,
                expected_task_version: Version::new(1).expect("v1"),
            })
            .expect("stage 1")
            .stage
            .expect("stage");
        let stage_2 = db
            .add_stage(&AddStageRequest {
                idempotency_key: key("find-s2"),
                actor: actor("alice"),
                task_id: task_1.id,
                title: "Stage 2".to_owned(),
                description: None,
                required: true,
                expected_task_version: Version::new(2).expect("v2"),
            })
            .expect("stage 2")
            .stage
            .expect("stage");

        let f1 = db
            .add_finding(&AddFindingRequest {
                idempotency_key: key("find-f1"),
                actor: actor("alice"),
                repository_id: repo.id,
                title: "F1".to_owned(),
                description: None,
                origin: FindingOrigin {
                    work_item_id: Some(work_1.id),
                    task_id: Some(task_1.id),
                    stage_id: Some(stage_1.id),
                    attempt_id: None,
                },
            })
            .expect("f1")
            .finding;
        let f2 = db
            .add_finding(&AddFindingRequest {
                idempotency_key: key("find-f2"),
                actor: actor("alice"),
                repository_id: repo.id,
                title: "F2".to_owned(),
                description: None,
                origin: FindingOrigin {
                    work_item_id: Some(work_1.id),
                    task_id: Some(task_1.id),
                    stage_id: Some(stage_2.id),
                    attempt_id: None,
                },
            })
            .expect("f2")
            .finding;
        let f3 = db
            .add_finding(&AddFindingRequest {
                idempotency_key: key("find-f3"),
                actor: actor("alice"),
                repository_id: repo.id,
                title: "F3".to_owned(),
                description: None,
                origin: FindingOrigin {
                    work_item_id: Some(work_1.id),
                    task_id: None,
                    stage_id: None,
                    attempt_id: None,
                },
            })
            .expect("f3")
            .finding;
        let f4 = db
            .add_finding(&AddFindingRequest {
                idempotency_key: key("find-f4"),
                actor: actor("alice"),
                repository_id: repo.id,
                title: "F4".to_owned(),
                description: None,
                origin: FindingOrigin {
                    work_item_id: Some(work_2.id),
                    task_id: None,
                    stage_id: None,
                    attempt_id: None,
                },
            })
            .expect("f4")
            .finding;

        db.update_finding(&UpdateFindingRequest {
            idempotency_key: key("find-resolve-f2"),
            actor: actor("alice"),
            finding_id: f2.id,
            expected_version: f2.version,
            title: None,
            description: None,
            clear_description: false,
            disposition: Some(FindingDisposition::Resolved),
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("resolve f2");

        let by_work_1 = db
            .list_findings(&ListFindingsFilter {
                work_item_id: Some(work_1.id),
                ..Default::default()
            })
            .expect("by work 1");
        assert_eq!(
            by_work_1.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![f1.id, f2.id, f3.id]
        );

        let by_task_unresolved = db
            .list_findings(&ListFindingsFilter {
                task_id: Some(task_1.id),
                unresolved_only: true,
                ..Default::default()
            })
            .expect("by task unresolved");
        assert_eq!(
            by_task_unresolved.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![f1.id]
        );

        let by_stage_2_resolved = db
            .list_findings(&ListFindingsFilter {
                stage_id: Some(stage_2.id),
                disposition: Some(FindingDisposition::Resolved),
                ..Default::default()
            })
            .expect("by stage 2 resolved");
        assert_eq!(
            by_stage_2_resolved.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![f2.id]
        );

        let by_work_2 = db
            .list_findings(&ListFindingsFilter {
                work_item_id: Some(work_2.id),
                ..Default::default()
            })
            .expect("by work 2");
        assert_eq!(
            by_work_2.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![f4.id]
        );

        let conflict = db.list_findings(&ListFindingsFilter {
            unresolved_only: true,
            disposition: Some(FindingDisposition::Open),
            ..Default::default()
        });
        assert!(conflict.is_err());
    }

    #[test]
    fn finding_queries_use_their_indexes_without_full_scans() {
        let conn = Connection::open_in_memory().expect("memory db");
        conn.execute_batch("CREATE TABLE findings (id BLOB, repository_id BLOB, disposition TEXT, created_at_ms INTEGER); CREATE INDEX findings_repository_disposition ON findings(repository_id, disposition, created_at_ms, id); CREATE TABLE evidence (id BLOB, finding_id BLOB, created_at_ms INTEGER); CREATE INDEX evidence_finding ON evidence(finding_id, created_at_ms, id) WHERE finding_id IS NOT NULL; CREATE TABLE external_refs (id BLOB, finding_id BLOB, created_at_ms INTEGER); CREATE INDEX external_refs_finding ON external_refs(finding_id, created_at_ms, id) WHERE finding_id IS NOT NULL;").expect("query plan fixture");
        for (sql, required) in [
            (
                "EXPLAIN QUERY PLAN SELECT * FROM findings WHERE repository_id = x'00' AND disposition = 'open' ORDER BY created_at_ms, id",
                "findings_repository_disposition",
            ),
            (
                "EXPLAIN QUERY PLAN SELECT * FROM evidence WHERE finding_id = x'00' ORDER BY created_at_ms, id",
                "evidence_finding",
            ),
            (
                "EXPLAIN QUERY PLAN SELECT * FROM external_refs WHERE finding_id = x'00' ORDER BY created_at_ms, id",
                "external_refs_finding",
            ),
        ] {
            let details = conn
                .prepare(sql)
                .expect("prepare")
                .query_map([], |row| row.get::<_, String>(3))
                .expect("explain")
                .collect::<Result<Vec<_>, _>>()
                .expect("rows");
            assert!(
                details.iter().any(|detail| detail.contains(required)),
                "expected {required}: {details:?}"
            );
            assert!(
                !details.iter().any(|detail| detail.contains("SCAN findings")
                    || detail.contains("SCAN evidence")
                    || detail.contains("SCAN external_refs")),
                "full scan: {details:?}"
            );
        }
    }
}
