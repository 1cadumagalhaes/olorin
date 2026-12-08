//! Atomic batch insertion and editing of task stage graphs.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, task};
use crate::dag::{self, DagError};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{StageId, TaskId};
use crate::models::{
    ActorMetadata, ApplyStageGraphOutcome, ApplyStageGraphRequest, StageDependency, StageGraphSpec,
    StageRecord, TaskRecord, validate_actor, validate_description, validate_title,
};
use crate::roles;
use crate::time::Timestamp;
use crate::version::Version;

pub(crate) const APPLY_STAGE_GRAPH_OPERATION: &str = "stage.graph.apply";

#[derive(Serialize)]
struct CanonicalApplyGraph<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: String,
    expected_task_version: i64,
    graph: &'a StageGraphSpec,
}

pub(crate) fn validate_stage_graph_spec(spec: &StageGraphSpec) -> Result<(), OlorError> {
    if spec.stages.is_empty() && spec.dependencies.is_empty() {
        return Err(
            OlorError::usage("stage graph must contain at least one stage or dependency")
                .with_detail("field", json!("graph")),
        );
    }
    let mut keys = HashSet::new();
    for node in &spec.stages {
        let key = node.key.as_str();
        if key.is_empty()
            || key.len() > 100
            || key.chars().any(char::is_control)
            || key.trim() != key
            || key.starts_with("stage_")
            || !keys.insert(key.to_owned())
        {
            return Err(OlorError::usage("stage graph key is invalid or duplicated")
                .with_detail("field", json!("key")));
        }
        validate_title(&node.title)?;
        validate_description(node.description.as_deref())?;
        if let Some(value) = &node.assignee {
            validate_actor(value)?;
        }
        if let Some(value) = &node.approver {
            validate_actor(value)?;
        }
    }
    for node in &spec.stages {
        for dep in &node.depends_on {
            if dep == &node.key {
                return Err(OlorError::usage("a stage cannot depend on itself")
                    .with_detail("reason", json!("self_dependency"))
                    .with_detail("field", json!("depends_on")));
            }
            validate_reference(dep, &keys, "depends_on")?;
        }
    }
    for edge in &spec.dependencies {
        if edge.stage == edge.depends_on {
            return Err(OlorError::usage("a stage cannot depend on itself")
                .with_detail("reason", json!("self_dependency"))
                .with_detail("field", json!("depends_on")));
        }
        validate_reference(&edge.stage, &keys, "stage")?;
        validate_reference(&edge.depends_on, &keys, "depends_on")?;
    }
    validate_payload_dag(spec, &keys)
}

/// Reject duplicate edges and cycles that are fully described by the payload.
///
/// Everything here is decidable without storage, so it must run before the
/// database is opened: a malformed graph must never create or migrate a state
/// file. Edges pointing at stages that already exist (`stage_…` ids) are only
/// checkable inside the transaction and stay there.
fn validate_payload_dag(spec: &StageGraphSpec, keys: &HashSet<String>) -> Result<(), OlorError> {
    let mut edges: HashSet<(&str, &str)> = HashSet::new();
    let mut payload_edges: Vec<(&str, &str)> = Vec::new();
    for node in &spec.stages {
        for dep in &node.depends_on {
            push_payload_edge(&mut edges, &mut payload_edges, &node.key, dep, keys)?;
        }
    }
    for edge in &spec.dependencies {
        push_payload_edge(
            &mut edges,
            &mut payload_edges,
            &edge.stage,
            &edge.depends_on,
            keys,
        )?;
    }

    // Kahn over the payload alone: a node whose predecessor is an existing
    // stage id has an unknown in-degree here, so it starts as resolved and the
    // transaction re-checks the combined graph.
    let mut indegree: HashMap<&str, usize> = keys.iter().map(|key| (key.as_str(), 0)).collect();
    let mut successors: HashMap<&str, Vec<&str>> = HashMap::new();
    for (stage, depends_on) in &payload_edges {
        if let Some(value) = indegree.get_mut(stage) {
            *value += 1;
        }
        successors.entry(*depends_on).or_default().push(*stage);
    }
    let mut ready: Vec<&str> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(key, _)| *key)
        .collect();
    ready.sort_unstable();
    let mut resolved = 0_usize;
    while let Some(key) = ready.pop() {
        resolved += 1;
        for successor in successors.get(key).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(successor) {
                *degree -= 1;
                if *degree == 0 {
                    ready.push(successor);
                }
            }
        }
    }
    if resolved == indegree.len() {
        return Ok(());
    }
    let mut cycle: Vec<String> = indegree
        .into_iter()
        .filter(|(_, degree)| *degree > 0)
        .map(|(key, _)| key.to_owned())
        .collect();
    cycle.sort_unstable();
    Err(
        OlorError::invalid_transition("this dependency graph closes a cycle")
            .with_detail("reason", json!("dependency_cycle"))
            .with_detail("cycle", json!(cycle)),
    )
}

fn push_payload_edge<'a>(
    edges: &mut HashSet<(&'a str, &'a str)>,
    payload_edges: &mut Vec<(&'a str, &'a str)>,
    stage: &'a str,
    depends_on: &'a str,
    keys: &HashSet<String>,
) -> Result<(), OlorError> {
    if !keys.contains(stage) || !keys.contains(depends_on) {
        return Ok(());
    }
    if !edges.insert((stage, depends_on)) {
        return Err(
            OlorError::conflict("this dependency edge is declared more than once")
                .with_detail("reason", json!("duplicate_dependency"))
                .with_detail("stage", json!(stage))
                .with_detail("depends_on", json!(depends_on)),
        );
    }
    payload_edges.push((stage, depends_on));
    Ok(())
}

fn validate_reference(value: &str, keys: &HashSet<String>, field: &str) -> Result<(), OlorError> {
    let invalid =
        || OlorError::usage("stage graph reference is invalid").with_detail("field", json!(field));
    if value.is_empty() || value.chars().any(char::is_control) || value.trim() != value {
        return Err(invalid());
    }
    if !keys.contains(value) && StageId::parse(value).is_err() {
        return Err(invalid());
    }
    Ok(())
}

pub(super) struct GraphInsertResult {
    pub key_to_stage_id: BTreeMap<String, StageId>,
    pub stages: Vec<StageRecord>,
    pub dependencies: Vec<StageDependency>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_stage_graph_in_tx(
    conn: &Connection,
    db_path: &Path,
    task: &TaskRecord,
    spec: &StageGraphSpec,
    actor: &ActorMetadata,
    now: Timestamp,
    existing_stages: &[StageRecord],
    existing_edges: &[StageDependency],
) -> Result<GraphInsertResult, OlorError> {
    let mut key_to_stage_id = BTreeMap::new();
    let mut stages = Vec::with_capacity(spec.stages.len());
    for node in &spec.stages {
        let id = StageId::generate();
        key_to_stage_id.insert(node.key.clone(), id);
        stages.push(StageRecord {
            id,
            task_id: task.id,
            title: validate_title(&node.title)?,
            description: validate_description(node.description.as_deref())?,
            required: node.required,
            approver: node.approver.as_deref().map(validate_actor).transpose()?,
            definition_revision: Version::INITIAL,
            version: Version::INITIAL,
            created_at_ms: now,
        });
    }
    let resolve = |reference: &str| -> Result<StageId, OlorError> {
        if let Some(id) = key_to_stage_id.get(reference) {
            return Ok(*id);
        }
        let id = StageId::parse(reference).map_err(|_| {
            OlorError::usage("invalid stage reference").with_detail("field", json!("depends_on"))
        })?;
        let record = super::stage::load_stage(conn, db_path, id)?
            .ok_or_else(|| super::stage::stage_not_found(id))?;
        if record.task_id != task.id {
            return Err(OlorError::not_found(StageId::ENTITY, id)
                .with_detail("reason", json!("stage_not_in_task"))
                .with_detail("stage_id", json!(id.to_string()))
                .with_detail("task_id", json!(task.id.to_string())));
        }
        Ok(id)
    };
    let mut resolved = Vec::new();
    for node in &spec.stages {
        let dependent = key_to_stage_id[&node.key];
        for predecessor in &node.depends_on {
            resolved.push((dependent, resolve(predecessor)?));
        }
    }
    for edge in &spec.dependencies {
        resolved.push((resolve(&edge.stage)?, resolve(&edge.depends_on)?));
    }
    // Deduplicate dependent-side execution guard reads by stage id.
    let mut guarded = HashSet::new();
    for (dependent, _) in &resolved {
        if key_to_stage_id.values().any(|id| id == dependent) || !guarded.insert(*dependent) {
            continue;
        }
        let record = existing_stages
            .iter()
            .find(|stage| stage.id == *dependent)
            .ok_or_else(|| super::stage::stage_not_found(*dependent))?;
        let superseded_by = helpers::load_stage_supersession(conn, db_path, *dependent)?;
        let open_claim = helpers::load_open_claim_for_stage(conn, db_path, *dependent, now)?;
        let attempts = helpers::load_stage_attempts(conn, db_path, *dependent)?;
        execution::require_stage_editable(
            *dependent,
            superseded_by,
            open_claim.as_ref(),
            &attempts,
        )?;
        let _ = record;
    }
    let mut all_stage_ids: Vec<_> = existing_stages
        .iter()
        .map(|s| s.id)
        .chain(stages.iter().map(|s| s.id))
        .collect();
    all_stage_ids.sort();
    let all_edges: Vec<_> = existing_edges
        .iter()
        .map(|e| (e.stage_id, e.depends_on_stage_id))
        .chain(resolved.iter().copied())
        .collect();
    dag::validate(&all_stage_ids, &all_edges).map_err(|error| dag_error(&error))?;

    for stage in &stages {
        conn.execute("INSERT INTO stages (id, task_id, title, description, required, approver_actor, definition_revision, version, created_at_ms, created_by_actor, created_by_session, created_by_harness) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)", params![stage.id.to_blob().to_vec(), task.id.to_blob().to_vec(), stage.title, stage.description, stage.required, stage.approver, stage.definition_revision.to_db(), stage.version.to_db(), now.unix_millis(), actor.actor, actor.session, actor.harness]).map_err(|e| super::conn::sql_failure(db_path, "insert a graph stage", e))?;
        if let Some(assignee) = spec
            .stages
            .iter()
            .find(|node| key_to_stage_id.get(&node.key) == Some(&stage.id))
            .and_then(|node| node.assignee.as_deref())
        {
            conn.execute("INSERT INTO stage_assignments (stage_id, task_id, assignee_actor, assigned_at_ms, assigned_by_actor, assigned_by_session, assigned_by_harness) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![stage.id.to_blob().to_vec(), task.id.to_blob().to_vec(), assignee, now.unix_millis(), actor.actor, actor.session, actor.harness]).map_err(|e| super::conn::sql_failure(db_path, "assign a graph stage", e))?;
        }
    }
    let mut dependencies = Vec::with_capacity(resolved.len());
    for (stage_id, depends_on_stage_id) in resolved {
        conn.execute("INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, created_at_ms) VALUES (?1, ?2, ?3, ?4)", params![task.id.to_blob().to_vec(), stage_id.to_blob().to_vec(), depends_on_stage_id.to_blob().to_vec(), now.unix_millis()]).map_err(|e| super::conn::sql_failure(db_path, "insert a graph dependency", e))?;
        dependencies.push(StageDependency {
            stage_id,
            depends_on_stage_id,
            created_at_ms: now,
        });
    }
    dependencies.sort_by_key(|edge| (edge.stage_id, edge.depends_on_stage_id));
    Ok(GraphInsertResult {
        key_to_stage_id,
        stages,
        dependencies,
    })
}

fn dag_error(error: &DagError) -> OlorError {
    match error {
        DagError::SelfDependency { stage } => OlorError::usage("a stage cannot depend on itself")
            .with_detail("reason", json!("self_dependency"))
            .with_detail("stage_id", json!(stage.to_string())),
        DagError::DuplicateDependency { stage, depends_on } => {
            OlorError::conflict("this dependency edge is already stored")
                .with_detail("reason", json!("duplicate_dependency"))
                .with_detail("stage_id", json!(stage.to_string()))
                .with_detail("depends_on_stage_id", json!(depends_on.to_string()))
        }
        DagError::UnknownStage { stage } => super::stage::stage_not_found(*stage),
        DagError::Cycle { path } => {
            OlorError::invalid_transition("this dependency edge would close a cycle")
                .with_detail("reason", json!("dependency_cycle"))
                .with_detail(
                    "cycle",
                    json!(path.iter().map(ToString::to_string).collect::<Vec<_>>()),
                )
        }
    }
}

impl Database {
    pub fn apply_stage_graph(
        &mut self,
        request: &ApplyStageGraphRequest,
    ) -> Result<ApplyStageGraphOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|e| OlorError::usage(e.message().to_owned()))?;
        validate_stage_graph_spec(&request.graph)?;
        let bytes = serde_json::to_vec(&CanonicalApplyGraph {
            operation: APPLY_STAGE_GRAPH_OPERATION,
            actor: &actor,
            task_id: request.task_id.to_string(),
            expected_task_version: request.expected_task_version.get(),
            graph: &request.graph,
        })
        .map_err(|e| OlorError::internal(e.to_string()))?;
        let result = self.mutate_idempotent(
            APPLY_STAGE_GRAPH_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let current =
                    task::load_task(conn, db_path, request.task_id)?.ok_or_else(|| {
                        OlorError::not_found(TaskId::ENTITY, request.task_id)
                            .with_detail("reason", json!("unknown_task"))
                    })?;
                super::stage::require_editor(&actor, &current)?;
                if request
                    .graph
                    .stages
                    .iter()
                    .any(|node| node.approver.is_some())
                    && !roles::may_manage_roles(roles::task_role(
                        &actor.actor,
                        &current.owner,
                        &current.editors,
                    ))
                {
                    return Err(OlorError::invalid_transition(
                        "only the task owner may set stage approvers",
                    )
                    .with_detail("reason", json!(roles::REASON_ACTOR_NOT_OWNER))
                    .with_detail("task_id", json!(current.id.to_string())));
                }
                let status = helpers::load_task_closure(conn, db_path, current.id)?;
                execution::require_task_open(&current, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    current.id,
                    request.expected_task_version,
                    current.version,
                )?;
                let existing_stages = task::stages_of(conn, db_path, current.id)?;
                let existing_edges = task::dependencies_of(conn, db_path, current.id)?;
                let inserted = insert_stage_graph_in_tx(
                    conn,
                    db_path,
                    &current,
                    &request.graph,
                    &actor,
                    now,
                    &existing_stages,
                    &existing_edges,
                )?;
                let version = task::next_version(current.version)?;
                task::set_task_version(conn, db_path, current.id, version)?;
                Ok(ApplyStageGraphOutcome {
                    task_version: version,
                    key_to_stage_id: inserted.key_to_stage_id,
                    stages: inserted.stages,
                    dependencies: inserted.dependencies,
                    applied: true,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = result;
        value.replayed = replayed;
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::idempotency::IdempotencyKey;
    use crate::models::{
        CreateGraphTaskRequest, CreateWorkItemRequest, ListTasksFilter, StageGraphNodeSpec,
        StageGraphSpec,
    };

    fn actor() -> ActorMetadata {
        ActorMetadata::parse("graph-owner", None, None).expect("actor")
    }

    #[test]
    fn graph_task_apply_and_list_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "olorin-graph-{}-{}",
            std::process::id(),
            Timestamp::now().expect("time").unix_millis()
        ));
        fs::create_dir_all(&dir).expect("create test dir");
        let path = dir.join("db.sqlite3");
        let mut db = Database::open_read_write(&path).expect("open db");
        let work = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: IdempotencyKey::parse("graph-work").unwrap(),
                actor: actor(),
                title: "Graph work".into(),
                description: None,
                repository_ids: Vec::new(),
            })
            .expect("work")
            .work_item
            .id;
        let created = db
            .create_graph_task(&CreateGraphTaskRequest {
                idempotency_key: IdempotencyKey::parse("graph-task").unwrap(),
                actor: actor(),
                work_item_id: work,
                title: "Graph task".into(),
                description: None,
                default_approver: None,
                policy_snapshot: None,
                graph: StageGraphSpec {
                    stages: vec![StageGraphNodeSpec {
                        key: "first".into(),
                        title: "First".into(),
                        description: None,
                        required: true,
                        assignee: Some("worker".into()),
                        approver: None,
                        depends_on: Vec::new(),
                    }],
                    dependencies: Vec::new(),
                },
            })
            .expect("create graph task");
        assert_eq!(created.stages.len(), 1);
        assert_eq!(created.key_to_stage_id.len(), 1);
        let predecessor = created.stages[0].id.to_string();
        let applied = db
            .apply_stage_graph(&ApplyStageGraphRequest {
                idempotency_key: IdempotencyKey::parse("graph-apply").unwrap(),
                actor: actor(),
                task_id: created.task.id,
                expected_task_version: created.task.version,
                graph: StageGraphSpec {
                    stages: vec![StageGraphNodeSpec {
                        key: "second".into(),
                        title: "Second".into(),
                        description: None,
                        required: true,
                        assignee: None,
                        approver: None,
                        depends_on: vec![predecessor],
                    }],
                    dependencies: Vec::new(),
                },
            })
            .expect("apply graph");
        assert_eq!(applied.stages.len(), 1);
        assert_eq!(applied.dependencies.len(), 1);
        let listed = db
            .list_tasks(
                &ListTasksFilter {
                    work_item_id: Some(work),
                    ..ListTasksFilter::default()
                },
                Timestamp::now().expect("time"),
            )
            .expect("list tasks");
        assert_eq!(listed.tasks.len(), 1);
        assert_eq!(listed.tasks[0].required_total, 2);
        drop(db);
        let _ = fs::remove_dir_all(dir);
    }
}
