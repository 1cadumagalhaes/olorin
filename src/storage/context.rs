//! Lightweight evidence, external references, and explicit worktree bindings.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{AttemptId, EvidenceId, ExternalRefId, WorktreeId};
use crate::models::*;
use crate::time::Timestamp;

use super::{Database, codec};

pub(super) const ADD_EVIDENCE_OPERATION: &str = "evidence.add";
pub(crate) const ADD_EVIDENCE_BATCH_OPERATION: &str = "evidence.add_batch";
pub(super) const ADD_EXTERNAL_REF_OPERATION: &str = "ref.add";
pub(super) const BIND_WORKTREE_OPERATION: &str = "worktree.bind";
pub(super) const UNBIND_WORKTREE_OPERATION: &str = "worktree.unbind";

impl Database {
    pub fn add_evidence(
        &mut self,
        request: &AddEvidenceRequest,
    ) -> Result<AddEvidenceOutcome, OlorError> {
        let actor = actor(&request.actor)?;
        let key = key(&request.idempotency_key)?;
        let kind = validate_evidence_kind(&request.kind)?;
        let (artifact_uri, sha256, media_type) = validate_evidence_artifact(
            &kind,
            request.artifact.as_deref(),
            request.sha256.as_deref(),
            request.media_type.as_deref(),
        )?;
        let reference = request
            .reference
            .as_deref()
            .map(|s| validate_reference("reference", s))
            .transpose()?;
        let inline = request
            .inline_text
            .as_deref()
            .map(validate_inline_evidence)
            .transpose()?;
        let description = validate_description(request.description.as_deref())?;
        let source = request.source.as_deref().map(validate_source).transpose()?;
        let reference = reference.or_else(|| artifact_uri.clone());
        if reference.is_none() && inline.is_none() {
            return Err(OlorError::usage(
                "evidence requires at least one of --ref, --inline, or --artifact",
            )
            .with_detail("field", json!("evidence")));
        }
        let bytes = if artifact_uri.is_none() && sha256.is_none() && media_type.is_none() {
            serde_json::to_vec(&(
                ADD_EVIDENCE_OPERATION,
                &actor,
                request.target,
                &kind,
                &reference,
                &inline,
                &description,
                &source,
            ))
        } else {
            serde_json::to_vec(&(
                ADD_EVIDENCE_OPERATION,
                &actor,
                request.target,
                &kind,
                &reference,
                &inline,
                &description,
                &source,
                &artifact_uri,
                &sha256,
                &media_type,
            ))
        }
        .map_err(|e| OlorError::internal(e.to_string()))?;
        let result = self.mutate_idempotent(
            ADD_EVIDENCE_OPERATION,
            key.as_str(),
            &bytes,
            |conn, path, now| {
                let (created_at_ms, late) =
                    verify_evidence_target_and_timestamp(conn, path, request.target, now)?;
                let record = EvidenceRecord {
                    id: EvidenceId::generate(),
                    target: request.target,
                    kind: kind.clone(),
                    reference: reference.clone(),
                    inline_text: inline.clone(),
                    description: description.clone(),
                    source: source.clone(),
                    created_at_ms,
                    created_by: actor.clone(),
                    artifact: artifact_uri
                        .as_ref()
                        .zip(sha256.as_ref())
                        .map(|(uri, sha256)| EvidenceArtifact {
                            uri: uri.clone(),
                            sha256: sha256.clone(),
                            media_type: media_type.clone(),
                        }),
                    late,
                };
                insert_evidence(conn, path, &record)?;
                insert_evidence_artifact(conn, path, &record)?;
                let next_actions = if record.late {
                    vec![crate::error::NextAction::new(
                        "finding-add",
                        "Record a defect discovered after closure with olor finding add",
                    )]
                } else {
                    Vec::new()
                };
                Ok(AddEvidenceOutcome {
                    evidence: record,
                    next_actions,
                    replayed: false,
                })
            },
        )?;
        let mut value = result.value;
        value.replayed = result.replayed;
        Ok(value)
    }

    pub fn add_evidence_batch(
        &mut self,
        request: &AddEvidenceBatchRequest,
    ) -> Result<AddEvidenceBatchOutcome, OlorError> {
        let actor = actor(&request.actor)?;
        let key = key(&request.idempotency_key)?;
        if request.items.is_empty() {
            return Err(
                OlorError::usage("evidence batch must contain at least one item")
                    .with_detail("field", json!("items")),
            );
        }
        let mut items = Vec::with_capacity(request.items.len());
        for item in &request.items {
            let kind = validate_evidence_kind(&item.kind)?;
            let (artifact, sha256, media_type) = validate_evidence_artifact(
                &kind,
                item.artifact.as_deref(),
                item.sha256.as_deref(),
                item.media_type.as_deref(),
            )?;
            let reference = item
                .reference
                .as_deref()
                .map(|value| validate_reference("reference", value))
                .transpose()?;
            let inline_text = item
                .inline_text
                .as_deref()
                .map(validate_inline_evidence)
                .transpose()?;
            let description = validate_description(item.description.as_deref())?;
            let source = item.source.as_deref().map(validate_source).transpose()?;
            let reference = reference.or_else(|| artifact.clone());
            if reference.is_none() && inline_text.is_none() {
                return Err(OlorError::usage(
                    "evidence requires at least one of --ref, --inline, or --artifact",
                )
                .with_detail("field", json!("evidence")));
            }
            items.push(EvidenceItemSpec {
                kind,
                reference,
                inline_text,
                description,
                source,
                artifact,
                sha256,
                media_type,
            });
        }
        let bytes =
            serde_json::to_vec(&(ADD_EVIDENCE_BATCH_OPERATION, &actor, request.target, &items))
                .map_err(|e| OlorError::internal(e.to_string()))?;
        let result = self.mutate_idempotent(
            ADD_EVIDENCE_BATCH_OPERATION,
            key.as_str(),
            &bytes,
            |conn, path, now| {
                let (created_at_ms, late) =
                    verify_evidence_target_and_timestamp(conn, path, request.target, now)?;
                let evidence = items
                    .iter()
                    .map(|item| EvidenceRecord {
                        id: EvidenceId::generate(),
                        target: request.target,
                        kind: item.kind.clone(),
                        reference: item.reference.clone(),
                        inline_text: item.inline_text.clone(),
                        description: item.description.clone(),
                        source: item.source.clone(),
                        created_at_ms,
                        created_by: actor.clone(),
                        artifact: item.artifact.as_ref().zip(item.sha256.as_ref()).map(
                            |(uri, sha256)| EvidenceArtifact {
                                uri: uri.clone(),
                                sha256: sha256.clone(),
                                media_type: item.media_type.clone(),
                            },
                        ),
                        late,
                    })
                    .collect::<Vec<_>>();
                for record in &evidence {
                    insert_evidence(conn, path, record)?;
                    insert_evidence_artifact(conn, path, record)?;
                }
                let next_actions = if evidence.iter().any(|r| r.late) {
                    vec![crate::error::NextAction::new(
                        "finding-add",
                        "Record a defect discovered after closure with olor finding add",
                    )]
                } else {
                    Vec::new()
                };
                Ok(AddEvidenceBatchOutcome {
                    evidence,
                    next_actions,
                    replayed: false,
                })
            },
        )?;
        let mut value = result.value;
        value.replayed = result.replayed;
        Ok(value)
    }

    pub fn list_evidence(&self, target: EvidenceTarget) -> Result<Vec<EvidenceRecord>, OlorError> {
        self.read_snapshot(|db| {
            match target {
                EvidenceTarget::Attempt { attempt_id } => {
                    super::execution::load_attempt_by_id(&db.conn, &db.db_path, attempt_id)?
                        .ok_or_else(|| unknown("attempt", attempt_id, "unknown_attempt"))?;
                }
                EvidenceTarget::Finding { finding_id } => ensure_exists(
                    &db.conn,
                    &db.db_path,
                    "findings",
                    "id",
                    finding_id.to_blob().as_slice(),
                    "finding",
                    finding_id,
                    "unknown_finding",
                )?,
            }
            let (column, id) = match target {
                EvidenceTarget::Attempt { attempt_id } => {
                    ("attempt_id", attempt_id.to_blob().to_vec())
                }
                EvidenceTarget::Finding { finding_id } => {
                    ("finding_id", finding_id.to_blob().to_vec())
                }
            };
            let mut records = list_rows(
                &db.conn,
                &db.db_path,
                &format!(
                    "SELECT id, target_entity, attempt_id, finding_id, kind, reference, \
                     inline_text, description, source, created_at_ms, created_by_actor, \
                     created_by_session, created_by_harness \
                     FROM evidence WHERE {column} = ?1 ORDER BY created_at_ms, id"
                ),
                id,
                codec::evidence_record,
            )?;
            enrich_evidence(&db.conn, &db.db_path, &mut records)?;
            Ok(records)
        })
    }

    pub fn add_external_ref(
        &mut self,
        request: &AddExternalRefRequest,
    ) -> Result<AddExternalRefOutcome, OlorError> {
        let actor = actor(&request.actor)?;
        let key = key(&request.idempotency_key)?;
        let system = validate_external_system(&request.system)?;
        let external_id = request
            .external_id
            .as_deref()
            .map(validate_external_id)
            .transpose()?;
        let url = request
            .url
            .as_deref()
            .map(|s| validate_reference("url", s))
            .transpose()?;
        let title = request.title.as_deref().map(validate_title).transpose()?;
        if external_id.is_none() && url.is_none() {
            return Err(OlorError::usage(
                "external reference requires at least one of --external-id or --url",
            )
            .with_detail("field", json!("reference")));
        }
        let bytes = serde_json::to_vec(&(
            ADD_EXTERNAL_REF_OPERATION,
            &actor,
            request.target,
            &system,
            &external_id,
            &url,
            &title,
        ))
        .map_err(|e| OlorError::internal(e.to_string()))?;
        let result = self.mutate_idempotent(
            ADD_EXTERNAL_REF_OPERATION,
            key.as_str(),
            &bytes,
            |conn, path, now| {
                verify_external_target(conn, path, request.target, true)?;
                let record = ExternalRefRecord {
                    id: ExternalRefId::generate(),
                    target: request.target,
                    system: system.clone(),
                    external_id: external_id.clone(),
                    url: url.clone(),
                    title: title.clone(),
                    created_at_ms: now,
                    created_by: actor.clone(),
                };
                insert_external_ref(conn, path, &record)?;
                Ok(AddExternalRefOutcome {
                    external_ref: record,
                    replayed: false,
                })
            },
        )?;
        let mut value = result.value;
        value.replayed = result.replayed;
        Ok(value)
    }

    pub fn list_external_refs(
        &self,
        target: ExternalRefTarget,
    ) -> Result<Vec<ExternalRefRecord>, OlorError> {
        self.read_snapshot(|db| {
            verify_external_target(&db.conn, &db.db_path, target, false)?;
            let (column, id) = external_column(target);
            list_rows(
                &db.conn,
                &db.db_path,
                &format!(
                    "SELECT id, target_entity, work_item_id, task_id, stage_id, attempt_id, \
                     finding_id, system, external_id, url, title, created_at_ms, \
                     created_by_actor, created_by_session, created_by_harness \
                     FROM external_refs WHERE {column} = ?1 ORDER BY created_at_ms, id"
                ),
                id,
                codec::external_ref_record,
            )
        })
    }

    pub fn bind_worktree(
        &mut self,
        request: &BindWorktreeRequest,
    ) -> Result<BindWorktreeOutcome, OlorError> {
        let actor = actor(&request.actor)?;
        let key = key(&request.idempotency_key)?;
        let bytes = serde_json::to_vec(&(
            BIND_WORKTREE_OPERATION,
            &actor,
            request.worktree_id,
            request.work_item_id,
        ))
        .map_err(|e| OlorError::internal(e.to_string()))?;
        let result=self.mutate_idempotent(BIND_WORKTREE_OPERATION,key.as_str(),&bytes,|conn,path,now| {
            super::worktree_by_id(conn,path,request.worktree_id)?.ok_or_else(|| unknown("worktree",request.worktree_id,"unknown_worktree"))?;
            super::work::work_item_by_id(conn,path,request.work_item_id)?.ok_or_else(|| unknown("work item",request.work_item_id,"unknown_work_item"))?;
            if let Some(existing)=binding_by_worktree(conn,path,request.worktree_id)? {
                if existing.work_item_id != request.work_item_id { return Err(OlorError::conflict("worktree is already bound to a different work item").with_detail("reason",json!("worktree_already_bound")).with_detail("worktree_id",json!(request.worktree_id.to_string())).with_detail("current_work_item_id",json!(existing.work_item_id.to_string()))); }
                return Ok(BindWorktreeOutcome { binding:existing, applied:false,replayed:false });
            }
            let binding=WorktreeBindingRecord { worktree_id:request.worktree_id,work_item_id:request.work_item_id,bound_at_ms:now,bound_by:actor.clone() };
            conn.execute("INSERT INTO worktree_work_item_bindings (worktree_id,work_item_id,bound_at_ms,bound_by_actor,bound_by_session,bound_by_harness) VALUES (?1,?2,?3,?4,?5,?6)",params![binding.worktree_id.to_blob().to_vec(),binding.work_item_id.to_blob().to_vec(),now.unix_millis(),actor.actor,actor.session,actor.harness]).map_err(|e| super::conn::sql_failure(path,"bind a worktree",e))?;
            Ok(BindWorktreeOutcome {binding,applied:true,replayed:false})
        })?;
        let mut value = result.value;
        value.replayed = result.replayed;
        Ok(value)
    }

    pub fn unbind_worktree(
        &mut self,
        request: &UnbindWorktreeRequest,
    ) -> Result<UnbindWorktreeOutcome, OlorError> {
        let actor = actor(&request.actor)?;
        let key = key(&request.idempotency_key)?;
        let bytes = serde_json::to_vec(&(UNBIND_WORKTREE_OPERATION, &actor, request.worktree_id))
            .map_err(|e| OlorError::internal(e.to_string()))?;
        let result = self.mutate_idempotent(
            UNBIND_WORKTREE_OPERATION,
            key.as_str(),
            &bytes,
            |conn, path, _now| {
                super::worktree_by_id(conn, path, request.worktree_id)?
                    .ok_or_else(|| unknown("worktree", request.worktree_id, "unknown_worktree"))?;
                let existing =
                    binding_by_worktree(conn, path, request.worktree_id)?.ok_or_else(|| {
                        OlorError::not_found("worktree binding", request.worktree_id)
                            .with_detail("reason", json!("worktree_not_bound"))
                            .with_detail("worktree_id", json!(request.worktree_id.to_string()))
                    })?;
                conn.execute(
                    "DELETE FROM worktree_work_item_bindings WHERE worktree_id=?1",
                    params![request.worktree_id.to_blob().to_vec()],
                )
                .map_err(|e| super::conn::sql_failure(path, "unbind a worktree", e))?;
                Ok(UnbindWorktreeOutcome {
                    worktree_id: request.worktree_id,
                    previous_work_item_id: existing.work_item_id,
                    replayed: false,
                })
            },
        )?;
        let mut value = result.value;
        value.replayed = result.replayed;
        Ok(value)
    }
}

fn actor(value: &ActorMetadata) -> Result<ActorMetadata, OlorError> {
    ActorMetadata::parse(
        value.actor.clone(),
        value.session.clone(),
        value.harness.clone(),
    )
}
fn key(value: &IdempotencyKey) -> Result<IdempotencyKey, OlorError> {
    IdempotencyKey::parse(value.as_str()).map_err(|e| OlorError::usage(e.message().to_owned()))
}
fn unknown<T: std::fmt::Display>(entity: &str, id: T, reason: &str) -> OlorError {
    OlorError::not_found(entity, id).with_detail("reason", json!(reason))
}
#[allow(clippy::too_many_arguments)]
fn ensure_exists<T: std::fmt::Display>(
    conn: &Connection,
    path: &Path,
    table: &str,
    column: &str,
    id: &[u8],
    entity: &str,
    display: T,
    reason: &str,
) -> Result<(), OlorError> {
    let sql = format!("SELECT 1 FROM {table} WHERE {column}=?1");
    let found: Option<i64> = conn
        .query_row(&sql, params![id], |r| r.get(0))
        .optional()
        .map_err(|e| super::conn::sql_failure(path, "verify context target", e))?;
    if found.is_none() {
        return Err(unknown(entity, display, reason));
    }
    Ok(())
}
fn verify_external_target(
    conn: &Connection,
    path: &Path,
    target: ExternalRefTarget,
    require_open: bool,
) -> Result<(), OlorError> {
    match target {
        ExternalRefTarget::WorkItem { work_item_id } => {
            super::work::work_item_by_id(conn, path, work_item_id)?
                .ok_or_else(|| unknown("work item", work_item_id, "unknown_work_item"))?;
        }
        ExternalRefTarget::Finding { finding_id } => ensure_exists(
            conn,
            path,
            "findings",
            "id",
            finding_id.to_blob().as_slice(),
            "finding",
            finding_id,
            "unknown_finding",
        )?,
        ExternalRefTarget::Task { task_id } => {
            let task = super::task::load_task(conn, path, task_id)?
                .ok_or_else(|| unknown("task", task_id, "unknown_task"))?;
            if require_open {
                let status = super::execution::load_task_closure(conn, path, task_id)?;
                crate::execution::require_task_open(&task, &status)?;
            }
        }
        ExternalRefTarget::Stage { stage_id } => {
            let stage = super::stage::load_stage(conn, path, stage_id)?
                .ok_or_else(|| unknown("stage", stage_id, "unknown_stage"))?;
            if require_open {
                let task = super::task::load_task(conn, path, stage.task_id)?
                    .ok_or_else(|| unknown("task", stage.task_id, "unknown_task"))?;
                let status = super::execution::load_task_closure(conn, path, task.id)?;
                crate::execution::require_task_open(&task, &status)?;
            }
        }
        ExternalRefTarget::Attempt { attempt_id } => {
            let attempt = super::execution::load_attempt_by_id(conn, path, attempt_id)?
                .ok_or_else(|| unknown("attempt", attempt_id, "unknown_attempt"))?;
            if require_open {
                let task = super::task::load_task(conn, path, attempt.task_id)?
                    .ok_or_else(|| unknown("task", attempt.task_id, "unknown_task"))?;
                let status = super::execution::load_task_closure(conn, path, task.id)?;
                crate::execution::require_task_open(&task, &status)?;
            }
        }
    }
    Ok(())
}
fn external_column(target: ExternalRefTarget) -> (&'static str, Vec<u8>) {
    match target {
        ExternalRefTarget::WorkItem { work_item_id } => {
            ("work_item_id", work_item_id.to_blob().to_vec())
        }
        ExternalRefTarget::Task { task_id } => ("task_id", task_id.to_blob().to_vec()),
        ExternalRefTarget::Stage { stage_id } => ("stage_id", stage_id.to_blob().to_vec()),
        ExternalRefTarget::Attempt { attempt_id } => ("attempt_id", attempt_id.to_blob().to_vec()),
        ExternalRefTarget::Finding { finding_id } => ("finding_id", finding_id.to_blob().to_vec()),
    }
}
fn insert_evidence_artifact(
    conn: &Connection,
    path: &Path,
    r: &EvidenceRecord,
) -> Result<(), OlorError> {
    if let Some(artifact) = &r.artifact {
        conn.execute("INSERT INTO evidence_artifacts(evidence_id,uri,sha256,media_type,recorded_at_ms) VALUES(?1,?2,?3,?4,?5)", params![r.id.to_blob().to_vec(), artifact.uri, artifact.sha256, artifact.media_type, r.created_at_ms.unix_millis()])
            .map_err(|e| super::conn::sql_failure(path, "insert evidence artifact", e))?;
    }
    Ok(())
}

fn verify_evidence_target_and_timestamp(
    conn: &Connection,
    path: &Path,
    target: EvidenceTarget,
    now: Timestamp,
) -> Result<(Timestamp, bool), OlorError> {
    match target {
        EvidenceTarget::Attempt { attempt_id } => {
            let attempt = super::execution::load_attempt_by_id(conn, path, attempt_id)?
                .ok_or_else(|| unknown("attempt", attempt_id, "unknown_attempt"))?;
            let _task = super::task::load_task(conn, path, attempt.task_id)?
                .ok_or_else(|| unknown("task", attempt.task_id, "unknown_task"))?;
            let closed_at: Option<i64> = conn
                .query_row(
                    "SELECT closed_at_ms FROM task_closures WHERE task_id = ?1",
                    [attempt.task_id.to_blob().to_vec()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| super::conn::sql_failure(path, "read task closure for evidence", e))?;
            match closed_at {
                Some(at) => {
                    let created_at_ms = if now.unix_millis() <= at {
                        Timestamp::from_unix_millis(
                            at.checked_add(1)
                                .ok_or_else(|| OlorError::internal("closed_at_ms overflow"))?,
                        )
                    } else {
                        now
                    };
                    Ok((created_at_ms, true))
                }
                None => Ok((now, false)),
            }
        }
        EvidenceTarget::Finding { finding_id } => {
            ensure_exists(
                conn,
                path,
                "findings",
                "id",
                finding_id.to_blob().as_slice(),
                "finding",
                finding_id,
                "unknown_finding",
            )?;
            Ok((now, false))
        }
    }
}

pub(super) fn enrich_evidence(
    conn: &Connection,
    path: &Path,
    records: &mut [EvidenceRecord],
) -> Result<(), OlorError> {
    if records.is_empty() {
        return Ok(());
    }
    let chunk_size = super::MAX_PAGE_LIMIT as usize;

    let mut artifacts = HashMap::new();
    for chunk in records.chunks(chunk_size) {
        let marks = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT evidence_id, uri, sha256, media_type FROM evidence_artifacts WHERE evidence_id IN ({marks})"
        );
        let ids: Vec<rusqlite::types::Value> = chunk
            .iter()
            .map(|record| rusqlite::types::Value::Blob(record.id.to_blob().to_vec()))
            .collect();
        let mut statement = conn
            .prepare(&sql)
            .map_err(|e| super::conn::sql_failure(path, "prepare evidence artifact batch", e))?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(ids.iter()))
            .map_err(|e| super::conn::sql_failure(path, "read evidence artifacts", e))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| super::conn::sql_failure(path, "read evidence artifacts", e))?
        {
            let (id, artifact) = codec::evidence_artifact_row(row)?;
            artifacts.insert(id, artifact);
        }
    }
    for record in records.iter_mut() {
        record.artifact = artifacts.get(&record.id).cloned();
    }

    let attempt_ids: Vec<AttemptId> = records
        .iter()
        .filter_map(|record| match record.target {
            EvidenceTarget::Attempt { attempt_id } => Some(attempt_id),
            EvidenceTarget::Finding { .. } => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut closed_at_by_attempt = HashMap::new();
    for chunk in attempt_ids.chunks(chunk_size) {
        let marks = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT a.id, c.closed_at_ms FROM attempts a JOIN task_closures c ON c.task_id = a.task_id WHERE a.id IN ({marks})"
        );
        let ids: Vec<rusqlite::types::Value> = chunk
            .iter()
            .map(|id| rusqlite::types::Value::Blob(id.to_blob().to_vec()))
            .collect();
        let mut statement = conn.prepare(&sql).map_err(|e| {
            super::conn::sql_failure(path, "prepare task closure batch for evidence", e)
        })?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(ids.iter()))
            .map_err(|e| super::conn::sql_failure(path, "read task closures for evidence", e))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| super::conn::sql_failure(path, "read task closures for evidence", e))?
        {
            let id = codec::attempt_id(row, "attempts", "id")?;
            let closed_at = codec::integer(row, "task_closures", "closed_at_ms")?;
            closed_at_by_attempt.insert(id, closed_at);
        }
    }
    for record in records.iter_mut() {
        record.late = match record.target {
            EvidenceTarget::Attempt { attempt_id } => closed_at_by_attempt
                .get(&attempt_id)
                .copied()
                .is_some_and(|at| record.created_at_ms.unix_millis() > at),
            EvidenceTarget::Finding { .. } => false,
        };
    }
    Ok(())
}

fn insert_evidence(conn: &Connection, path: &Path, r: &EvidenceRecord) -> Result<(), OlorError> {
    let (entity, attempt, finding) = match r.target {
        EvidenceTarget::Attempt { attempt_id } => {
            ("attempt", Some(attempt_id.to_blob().to_vec()), None)
        }
        EvidenceTarget::Finding { finding_id } => {
            ("finding", None, Some(finding_id.to_blob().to_vec()))
        }
    };
    conn.execute("INSERT INTO evidence(id,target_entity,attempt_id,finding_id,kind,reference,inline_text,description,source,created_at_ms,created_by_actor,created_by_session,created_by_harness) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",params![r.id.to_blob().to_vec(),entity,attempt,finding,r.kind,r.reference,r.inline_text,r.description,r.source,r.created_at_ms.unix_millis(),r.created_by.actor,r.created_by.session,r.created_by.harness]).map_err(|e|super::conn::sql_failure(path,"insert evidence",e))?;
    Ok(())
}
fn insert_external_ref(
    conn: &Connection,
    path: &Path,
    r: &ExternalRefRecord,
) -> Result<(), OlorError> {
    let mut ids: Vec<Option<Vec<u8>>> = vec![None; 5];
    let entity = match r.target {
        ExternalRefTarget::WorkItem { work_item_id } => {
            ids[0] = Some(work_item_id.to_blob().to_vec());
            "work_item"
        }
        ExternalRefTarget::Task { task_id } => {
            ids[1] = Some(task_id.to_blob().to_vec());
            "task"
        }
        ExternalRefTarget::Stage { stage_id } => {
            ids[2] = Some(stage_id.to_blob().to_vec());
            "stage"
        }
        ExternalRefTarget::Attempt { attempt_id } => {
            ids[3] = Some(attempt_id.to_blob().to_vec());
            "attempt"
        }
        ExternalRefTarget::Finding { finding_id } => {
            ids[4] = Some(finding_id.to_blob().to_vec());
            "finding"
        }
    };
    conn.execute("INSERT INTO external_refs(id,target_entity,work_item_id,task_id,stage_id,attempt_id,finding_id,system,external_id,url,title,created_at_ms,created_by_actor,created_by_session,created_by_harness) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",params![r.id.to_blob().to_vec(),entity,ids[0],ids[1],ids[2],ids[3],ids[4],r.system,r.external_id,r.url,r.title,r.created_at_ms.unix_millis(),r.created_by.actor,r.created_by.session,r.created_by.harness]).map_err(|e|super::conn::sql_failure(path,"insert external reference",e))?;
    Ok(())
}
fn list_rows<T>(
    conn: &Connection,
    path: &Path,
    sql: &str,
    id: Vec<u8>,
    decode: fn(&rusqlite::Row<'_>) -> Result<T, OlorError>,
) -> Result<Vec<T>, OlorError> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|e| super::conn::sql_failure(path, "prepare context listing", e))?;
    let mut rows = statement
        .query(params![id])
        .map_err(|e| super::conn::sql_failure(path, "list context records", e))?;
    let mut values = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| super::conn::sql_failure(path, "list context records", e))?
    {
        values.push(decode(row)?);
    }
    Ok(values)
}
fn binding_by_worktree(
    conn: &Connection,
    path: &Path,
    id: WorktreeId,
) -> Result<Option<WorktreeBindingRecord>, OlorError> {
    let mut s = conn
        .prepare(
            "SELECT worktree_id, work_item_id, bound_at_ms, bound_by_actor, bound_by_session, \
             bound_by_harness FROM worktree_work_item_bindings WHERE worktree_id=?1",
        )
        .map_err(|e| super::conn::sql_failure(path, "prepare worktree binding lookup", e))?;
    let mut rows = s
        .query(params![id.to_blob().to_vec()])
        .map_err(|e| super::conn::sql_failure(path, "read worktree binding", e))?;
    match rows
        .next()
        .map_err(|e| super::conn::sql_failure(path, "read worktree binding", e))?
    {
        Some(row) => Ok(Some(codec::worktree_binding_record(row)?)),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence_batch_rejects_empty_batches_before_mutation() {
        let path = std::env::temp_dir().join(format!(
            "olorin-context-batch-{}.sqlite",
            std::process::id()
        ));
        let mut db = Database::open_read_write(&path).expect("db");
        let request = AddEvidenceBatchRequest {
            idempotency_key: IdempotencyKey::parse("empty-evidence-batch").expect("key"),
            actor: ActorMetadata::parse("evidence-owner", None, None).expect("actor"),
            target: EvidenceTarget::Finding {
                finding_id: crate::ids::FindingId::generate(),
            },
            items: Vec::new(),
        };
        let error = db
            .add_evidence_batch(&request)
            .expect_err("empty batch is invalid");
        assert_eq!(error.details()["field"], json!("items"));
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn evidence_batch_inserts_all_items_and_replays() {
        let path = std::env::temp_dir().join(format!(
            "olorin-context-batch-success-{}.sqlite",
            std::process::id()
        ));
        let mut db = Database::open_read_write(&path).expect("db");
        let repository = crate::ids::RepositoryId::generate();
        let finding = crate::ids::FindingId::generate();
        let now = crate::time::Timestamp::now().expect("time");
        db.conn.execute("INSERT INTO repositories(id, canonical_git_common_dir, created_at_ms, registered_by_actor) VALUES (?1, ?2, ?3, ?4)", params![repository.to_blob().to_vec(), "/test/repository", now.unix_millis(), "evidence-owner"]).expect("repository fixture");
        db.conn.execute("INSERT INTO findings(id, repository_id, title, disposition, version, created_at_ms, created_by_actor, updated_at_ms, updated_by_actor) VALUES (?1, ?2, ?3, 'open', 1, ?4, ?5, ?4, ?5)", params![finding.to_blob().to_vec(), repository.to_blob().to_vec(), "fixture finding", now.unix_millis(), "evidence-owner"]).expect("finding fixture");
        let request = AddEvidenceBatchRequest {
            idempotency_key: IdempotencyKey::parse("valid-evidence-batch").expect("key"),
            actor: ActorMetadata::parse("evidence-owner", None, None).expect("actor"),
            target: EvidenceTarget::Finding {
                finding_id: finding,
            },
            items: vec![
                EvidenceItemSpec {
                    kind: "note".into(),
                    reference: None,
                    inline_text: Some("first".into()),
                    description: None,
                    source: None,
                    artifact: None,
                    sha256: None,
                    media_type: None,
                },
                EvidenceItemSpec {
                    kind: "note".into(),
                    reference: None,
                    inline_text: Some("second".into()),
                    description: None,
                    source: None,
                    artifact: None,
                    sha256: None,
                    media_type: None,
                },
            ],
        };
        let added = db.add_evidence_batch(&request).expect("batch");
        assert_eq!(added.evidence.len(), 2);
        assert!(!added.replayed);
        let replay = db.add_evidence_batch(&request).expect("replay");
        assert!(replay.replayed);
        assert_eq!(replay.evidence, added.evidence);
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn query_plans_use_context_indexes() {
        let path =
            std::env::temp_dir().join(format!("olorin-context-plan-{}.sqlite", std::process::id()));
        let db = Database::open_read_write(&path).expect("db");
        for (sql, index) in [
            (
                "SELECT * FROM evidence WHERE attempt_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "evidence_attempt",
            ),
            (
                "SELECT * FROM evidence WHERE finding_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "evidence_finding",
            ),
            (
                "SELECT * FROM external_refs WHERE work_item_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "external_refs_work_item",
            ),
            (
                "SELECT * FROM external_refs WHERE task_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "external_refs_task",
            ),
            (
                "SELECT * FROM external_refs WHERE stage_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "external_refs_stage",
            ),
            (
                "SELECT * FROM external_refs WHERE attempt_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "external_refs_attempt",
            ),
            (
                "SELECT * FROM external_refs WHERE finding_id=x'00000000000000000000000000000000' ORDER BY created_at_ms,id",
                "external_refs_finding",
            ),
            (
                "SELECT * FROM worktree_work_item_bindings WHERE work_item_id=x'00000000000000000000000000000000' ORDER BY worktree_id",
                "worktree_bindings_work_item",
            ),
        ] {
            let plan: String = db
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("prepare")
                .query_map([], |r| r.get::<_, String>(3))
                .expect("query")
                .collect::<Result<Vec<_>, _>>()
                .expect("collect")
                .join(" ");
            assert!(plan.contains(index), "{plan} does not use {index}");
            assert!(
                !plan.contains("SCAN evidence")
                    && !plan.contains("SCAN external_refs")
                    && !plan.contains("SCAN worktree_work_item_bindings"),
                "{plan}"
            );
        }
        drop(db);
        let _ = std::fs::remove_file(path);
    }
}
