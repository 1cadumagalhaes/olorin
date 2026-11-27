//! Work items — **OWNER: work slice (Phase 2 microcommit 1)**.
//!
//! Schema v2 tables `work_items` and `work_item_repositories`
//! (`docs/phase-2-contract.md` §3, §6). Everything here runs inside the shared
//! idempotent mutation runner or a read snapshot owned by [`super::Database`];
//! this module contains SQL and decoding only, no CLI text and no output.
//!
//! Frozen behaviour:
//!
//! * a work item is created with `version = 1`, an explicit title, an optional
//!   description and **zero or more already registered** repository ids that the
//!   caller named; nothing is registered, bound or inferred;
//! * an unknown repository id fails the whole creation (`not_found`,
//!   `reason = "unknown_repository"`) before any row is written;
//! * duplicate repository ids collapse into one association;
//! * list order is `created_at_ms`, then id; a work item's repositories are
//!   ordered by `canonical_git_common_dir`;
//! * listing is two statements (items, then their associations) grouped in
//!   memory, never one query per work item.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::{Database, Mutation, codec};
use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{RepositoryId, WorkItemId};
use crate::models::{
    ActorMetadata, CreateWorkItemOutcome, CreateWorkItemRequest, RepositoryRecord, WorkItemDetail,
    WorkItemRecord, validate_description, validate_title,
};
use crate::version::Version;

/// Frozen operation id stored with every `work create` receipt.
pub(crate) const CREATE_WORK_OPERATION: &str = "work.create";

const SQL_INSERT_WORK_ITEM: &str = "INSERT INTO work_items \
     (id, title, description, version, created_at_ms, created_by_actor, \
      created_by_session, created_by_harness) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";

const SQL_INSERT_ASSOCIATION: &str =
    "INSERT INTO work_item_repositories (work_item_id, repository_id) VALUES (?1, ?2)";

const SQL_WORK_ITEM_BY_ID: &str =
    "SELECT id, title, description, version, created_at_ms FROM work_items WHERE id = ?1";

const SQL_ALL_ASSOCIATIONS: &str = "SELECT m.work_item_id, r.id, r.canonical_git_common_dir, \
     r.created_at_ms FROM work_item_repositories m \
     JOIN repositories r ON r.id = m.repository_id \
     ORDER BY m.work_item_id, r.canonical_git_common_dir";

const SQL_ASSOCIATIONS_BY_REPOSITORY: &str = "SELECT m.work_item_id, r.id, \
     r.canonical_git_common_dir, r.created_at_ms FROM work_item_repositories m \
     JOIN repositories r ON r.id = m.repository_id \
     WHERE m.work_item_id IN \
       (SELECT f.work_item_id FROM work_item_repositories f WHERE f.repository_id = ?1) \
     ORDER BY m.work_item_id, r.canonical_git_common_dir";

const SQL_REPOSITORIES_OF_WORK_ITEM: &str = "SELECT r.id, r.canonical_git_common_dir, \
     r.created_at_ms FROM work_item_repositories m \
     JOIN repositories r ON r.id = m.repository_id \
     WHERE m.work_item_id = ?1 ORDER BY r.canonical_git_common_dir";

/// Canonical request bytes compared on idempotency replay (§6.3).
///
/// Field order is fixed, no field is skipped, and `repository_ids` is sorted and
/// deduplicated before serializing, so two equivalent requests produce
/// identical bytes.
#[derive(Serialize)]
struct CanonicalCreateWorkRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    title: &'a str,
    description: Option<&'a str>,
    repository_ids: Vec<&'a str>,
}

fn canonical_request_bytes(
    actor: &ActorMetadata,
    title: &str,
    description: Option<&str>,
    repository_ids: &[RepositoryId],
) -> Result<Vec<u8>, OlorError> {
    let ids: Vec<String> = repository_ids.iter().map(ToString::to_string).collect();
    let canonical = CanonicalCreateWorkRequest {
        operation: CREATE_WORK_OPERATION,
        actor,
        title,
        description,
        repository_ids: ids.iter().map(String::as_str).collect(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical work creation request could not be serialized: {error}"
        ))
    })
}

impl Database {
    /// Create one work item with its explicit repository associations.
    pub fn create_work_item(
        &mut self,
        request: &CreateWorkItemRequest,
    ) -> Result<CreateWorkItemOutcome, OlorError> {
        // Revalidate the public DTO at the storage boundary.
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;

        // Order and duplicates carry no meaning in the request.
        let mut repository_ids = request.repository_ids.clone();
        repository_ids.sort();
        repository_ids.dedup();

        let request_bytes =
            canonical_request_bytes(&actor, &title, description.as_deref(), &repository_ids)?;

        let outcome = self.mutate_idempotent(
            CREATE_WORK_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                // Every named repository must already be registered. Failing
                // here leaves no work item and no receipt behind.
                let mut repositories = Vec::with_capacity(repository_ids.len());
                for repository in &repository_ids {
                    let record =
                        super::repository_by_id(conn, db_path, *repository)?.ok_or_else(|| {
                            OlorError::not_found(RepositoryId::ENTITY, *repository)
                                .with_detail("reason", json!("unknown_repository"))
                        })?;
                    repositories.push(record);
                }
                repositories.sort_by(|left, right| {
                    left.canonical_git_common_dir
                        .cmp(&right.canonical_git_common_dir)
                });

                let work_item = WorkItemRecord {
                    id: WorkItemId::generate(),
                    title: title.clone(),
                    description: description.clone(),
                    version: Version::INITIAL,
                    created_at_ms: now,
                };
                insert_work_item(conn, db_path, &work_item, &actor)?;
                for repository in &repository_ids {
                    insert_association(conn, db_path, work_item.id, *repository)?;
                }

                Ok(CreateWorkItemOutcome {
                    work_item,
                    repositories,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = outcome;
        value.replayed = replayed;
        Ok(value)
    }

    /// All work items, optionally only those associated with one repository.
    ///
    /// Ordered by `created_at_ms`, then id. Two statements inside one read
    /// snapshot: no per-work-item query. The result is capped at
    /// [`super::MAX_PAGE_LIMIT`] records.
    pub fn list_work_items(
        &self,
        repository: Option<RepositoryId>,
    ) -> Result<Vec<WorkItemDetail>, OlorError> {
        Ok(self
            .list_work_items_page(repository, super::MAX_PAGE_LIMIT, None)?
            .0)
    }

    pub fn list_work_items_page(
        &self,
        repository: Option<RepositoryId>,
        limit: i64,
        cursor: Option<&str>,
    ) -> Result<(Vec<WorkItemDetail>, Option<String>, bool), OlorError> {
        let limit = super::validate_page_limit(limit)?;
        self.read_snapshot(|db| {
            let now = crate::time::Timestamp::now()?;
            let cursor_key = cursor
                .map(|value| super::decode_scoped_page_cursor(value, b'w', repository, 24))
                .transpose()?;
            let mut records = work_items(
                &db.conn,
                &db.db_path,
                repository,
                cursor_key.as_deref(),
                limit + 1,
            )?;
            let has_more = records.len() > limit as usize;
            if has_more {
                records.pop();
            }
            let next_cursor = if has_more {
                records.last().map(|record| {
                    let mut key = record.created_at_ms.unix_millis().to_be_bytes().to_vec();
                    key.extend_from_slice(&record.id.to_blob());
                    super::encode_scoped_page_cursor(b'w', repository, &key)
                })
            } else {
                None
            };
            let work_item_ids = records.iter().map(|record| record.id).collect::<Vec<_>>();
            let mut tasks = super::task::load_task_summaries_by_work_items(
                &db.conn,
                &db.db_path,
                Some(&work_item_ids),
                now,
            )?;
            let mut grouped = associations(&db.conn, &db.db_path, repository)?;
            let mut bindings = bound_worktrees(&db.conn, &db.db_path, repository)?;
            let details = records
                .into_iter()
                .map(|work_item| {
                    let (tasks, tasks_total) = tasks
                        .remove(&work_item.id)
                        .unwrap_or_else(|| (Vec::new(), 0));
                    WorkItemDetail {
                        repositories: grouped.remove(&work_item.id).unwrap_or_default(),
                        bound_worktree_ids: bindings.remove(&work_item.id).unwrap_or_default(),
                        tasks_has_more: tasks_total > tasks.len() as i64,
                        tasks,
                        tasks_total,
                        work_item,
                    }
                })
                .collect();
            Ok((details, next_cursor, has_more))
        })
    }

    /// One work item plus its associated repositories. `not_found` when unknown.
    pub fn describe_work_item(&self, work_item: WorkItemId) -> Result<WorkItemDetail, OlorError> {
        self.read_snapshot(|db| {
            let now = crate::time::Timestamp::now()?;
            let record = work_item_by_id(&db.conn, &db.db_path, work_item)?
                .ok_or_else(|| OlorError::not_found(WorkItemId::ENTITY, work_item))?;
            let repositories = repositories_of(&db.conn, &db.db_path, work_item)?;
            let bound_worktree_ids = bound_worktrees_of(&db.conn, &db.db_path, work_item)?;
            let mut tasks = super::task::load_task_summaries_by_work_items(
                &db.conn,
                &db.db_path,
                Some(&[work_item]),
                now,
            )?;
            let (tasks, tasks_total) = tasks.remove(&work_item).unwrap_or_else(|| (Vec::new(), 0));
            Ok(WorkItemDetail {
                work_item: record,
                repositories,
                bound_worktree_ids,
                tasks_has_more: tasks_total > tasks.len() as i64,
                tasks,
                tasks_total,
            })
        })
    }
}

fn insert_work_item(
    conn: &Connection,
    db_path: &Path,
    record: &WorkItemRecord,
    actor: &ActorMetadata,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_WORK_ITEM,
        params![
            record.id.to_blob().to_vec(),
            record.title,
            record.description,
            record.version.to_db(),
            record.created_at_ms.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "insert a work item", error))
}

fn insert_association(
    conn: &Connection,
    db_path: &Path,
    work_item: WorkItemId,
    repository: RepositoryId,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_ASSOCIATION,
        params![work_item.to_blob().to_vec(), repository.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "associate a work item repository", error))
}

fn work_items(
    conn: &Connection,
    db_path: &Path,
    repository: Option<RepositoryId>,
    cursor: Option<&[u8]>,
    limit: i64,
) -> Result<Vec<WorkItemRecord>, OlorError> {
    let mut values = Vec::new();
    let (from, mut conditions) = match repository {
        Some(repo) => {
            values.push(rusqlite::types::Value::Blob(repo.to_blob().to_vec()));
            (
                "work_item_repositories f JOIN work_items w ON w.id=f.work_item_id",
                vec!["f.repository_id = ?".to_owned()],
            )
        }
        None => ("work_items w", Vec::new()),
    };
    if let Some(key) = cursor {
        conditions.push("(w.created_at_ms, w.id) > (?, ?)".to_owned());
        values.push(rusqlite::types::Value::Integer(i64::from_be_bytes(
            key[..8].try_into().expect("cursor timestamp"),
        )));
        values.push(rusqlite::types::Value::Blob(key[8..].to_vec()));
    }
    values.push(rusqlite::types::Value::Integer(limit));
    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let sql = format!(
        "SELECT w.id, w.title, w.description, w.version, w.created_at_ms FROM {from} {where_clause} ORDER BY w.created_at_ms, w.id LIMIT ?"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare a work item listing", error))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(values))
        .map_err(|error| super::conn::sql_failure(db_path, "read work item listing", error))?;
    let mut records = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read work item listing", error))?
    {
        records.push(codec::work_item_record(row)?);
    }
    Ok(records)
}

/// Load one work item row; shared with the task slice, which refuses to create a
/// task under a work item that does not exist.
pub(super) fn work_item_by_id(
    conn: &Connection,
    db_path: &Path,
    work_item: WorkItemId,
) -> Result<Option<WorkItemRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_WORK_ITEM_BY_ID)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare a work item lookup", error))?;
    let mut rows = statement
        .query(params![work_item.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read a work item by id", error))?;
    let row = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read a work item by id", error))?;
    match row {
        Some(row) => Ok(Some(codec::work_item_record(row)?)),
        None => Ok(None),
    }
}

fn repositories_of(
    conn: &Connection,
    db_path: &Path,
    work_item: WorkItemId,
) -> Result<Vec<RepositoryRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_REPOSITORIES_OF_WORK_ITEM)
        .map_err(|error| {
            super::conn::sql_failure(db_path, "prepare a work item repository listing", error)
        })?;
    let mut rows = statement
        .query(params![work_item.to_blob().to_vec()])
        .map_err(|error| {
            super::conn::sql_failure(db_path, "read the repositories of a work item", error)
        })?;
    let mut repositories = Vec::new();
    while let Some(row) = rows.next().map_err(|error| {
        super::conn::sql_failure(db_path, "read the repositories of a work item", error)
    })? {
        repositories.push(codec::repository_record(row)?);
    }
    Ok(repositories)
}

/// Grouped associations for every work item in the same (possibly filtered)
/// result set: one statement, never one per work item.
fn associations(
    conn: &Connection,
    db_path: &Path,
    repository: Option<RepositoryId>,
) -> Result<HashMap<WorkItemId, Vec<RepositoryRecord>>, OlorError> {
    let (sql, parameter) = match repository {
        Some(repository) => (SQL_ASSOCIATIONS_BY_REPOSITORY, Some(repository)),
        None => (SQL_ALL_ASSOCIATIONS, None),
    };
    let mut statement = conn.prepare(sql).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare a work item association listing", error)
    })?;
    let mut grouped: HashMap<WorkItemId, Vec<RepositoryRecord>> = HashMap::new();
    match parameter {
        Some(repository) => {
            let mut rows = statement
                .query(params![repository.to_blob().to_vec()])
                .map_err(|error| {
                    super::conn::sql_failure(db_path, "list work item associations", error)
                })?;
            while let Some(row) = rows.next().map_err(|error| {
                super::conn::sql_failure(db_path, "list work item associations", error)
            })? {
                collect_association(&mut grouped, row)?;
            }
        }
        None => {
            let mut rows = statement.query([]).map_err(|error| {
                super::conn::sql_failure(db_path, "list work item associations", error)
            })?;
            while let Some(row) = rows.next().map_err(|error| {
                super::conn::sql_failure(db_path, "list work item associations", error)
            })? {
                collect_association(&mut grouped, row)?;
            }
        }
    }
    Ok(grouped)
}

fn collect_association(
    grouped: &mut HashMap<WorkItemId, Vec<RepositoryRecord>>,
    row: &rusqlite::Row<'_>,
) -> Result<(), OlorError> {
    let work_item = codec::work_item_id(row, "work_item_repositories", "work_item_id")?;
    let repository = codec::repository_record(row)?;
    grouped.entry(work_item).or_default().push(repository);
    Ok(())
}

/// Load explicit worktree bindings for one work item via `worktree_bindings_work_item`.
/// BLOB ordering matches canonical `WorktreeId` ordering.
fn bound_worktrees_of(
    conn: &Connection,
    db_path: &Path,
    work_item: WorkItemId,
) -> Result<Vec<crate::ids::WorktreeId>, OlorError> {
    let mut statement = conn
        .prepare(
            "SELECT worktree_id FROM worktree_work_item_bindings \
             WHERE work_item_id = ?1 ORDER BY worktree_id",
        )
        .map_err(|error| {
            super::conn::sql_failure(db_path, "prepare bound worktree lookup", error)
        })?;
    let mut rows = statement
        .query(params![work_item.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read bound worktrees", error))?;
    let mut ids = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read bound worktrees", error))?
    {
        ids.push(codec::worktree_id(
            row,
            "worktree_work_item_bindings",
            "worktree_id",
        )?);
    }
    Ok(ids)
}

/// Load explicit worktree bindings in one indexed query, grouped by work item.
/// Scoped to work items of `repository` when filtered.
fn bound_worktrees(
    conn: &Connection,
    db_path: &Path,
    repository: Option<RepositoryId>,
) -> Result<HashMap<WorkItemId, Vec<crate::ids::WorktreeId>>, OlorError> {
    let mut grouped: HashMap<WorkItemId, Vec<crate::ids::WorktreeId>> = HashMap::new();
    match repository {
        None => {
            let mut statement = conn
                .prepare(
                    "SELECT work_item_id, worktree_id FROM worktree_work_item_bindings \
                     ORDER BY work_item_id, worktree_id",
                )
                .map_err(|error| {
                    super::conn::sql_failure(db_path, "prepare bound worktree listing", error)
                })?;
            let mut rows = statement.query([]).map_err(|error| {
                super::conn::sql_failure(db_path, "list bound worktrees", error)
            })?;
            while let Some(row) = rows
                .next()
                .map_err(|error| super::conn::sql_failure(db_path, "list bound worktrees", error))?
            {
                let work_item_id =
                    codec::work_item_id(row, "worktree_work_item_bindings", "work_item_id")?;
                let worktree_id =
                    codec::worktree_id(row, "worktree_work_item_bindings", "worktree_id")?;
                grouped.entry(work_item_id).or_default().push(worktree_id);
            }
        }
        Some(repository_id) => {
            let mut statement = conn
                .prepare(
                    "SELECT b.work_item_id, b.worktree_id \
                     FROM worktree_work_item_bindings b \
                     JOIN work_item_repositories wir ON wir.work_item_id = b.work_item_id \
                     WHERE wir.repository_id = ?1 \
                     ORDER BY b.work_item_id, b.worktree_id",
                )
                .map_err(|error| {
                    super::conn::sql_failure(
                        db_path,
                        "prepare filtered bound worktree listing",
                        error,
                    )
                })?;
            let mut rows = statement
                .query(params![repository_id.to_blob().to_vec()])
                .map_err(|error| {
                    super::conn::sql_failure(db_path, "list filtered bound worktrees", error)
                })?;
            while let Some(row) = rows.next().map_err(|error| {
                super::conn::sql_failure(db_path, "list filtered bound worktrees", error)
            })? {
                let work_item_id =
                    codec::work_item_id(row, "worktree_work_item_bindings", "work_item_id")?;
                let worktree_id =
                    codec::worktree_id(row, "worktree_work_item_bindings", "worktree_id")?;
                grouped.entry(work_item_id).or_default().push(worktree_id);
            }
        }
    }
    Ok(grouped)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "olorin-work-unit-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        path
    }

    fn register_repository(db: &mut Database, root: &str) -> RepositoryId {
        use crate::models::{GitLocation, PhysicalGitContext, RegisterRepositoryRequest};

        let git_dir = format!("{root}/.git");
        let request = RegisterRepositoryRequest {
            idempotency_key: IdempotencyKey::parse(&format!("register-{root}")).expect("key"),
            actor: ActorMetadata::parse("agent-1", None, None).expect("actor"),
            context: PhysicalGitContext {
                input_path: root.to_owned(),
                location: GitLocation::Worktree {
                    root: root.to_owned(),
                    git_dir: git_dir.clone(),
                    git_common_dir: git_dir,
                    linked: false,
                    branch: Some("main".to_owned()),
                    head_commit: None,
                },
                remotes: Vec::new(),
            },
        };
        db.register_repository(&request)
            .expect("registration succeeds")
            .repository
            .id
    }

    #[test]
    fn the_filtered_list_uses_the_reverse_association_index() {
        let dir = scratch("plan");
        let db_path = dir.join("olorin.sqlite3");
        let mut db = Database::open_read_write(&db_path).expect("write path opens");

        let root = std::env::temp_dir();
        let hot = register_repository(&mut db, root.join("src-hot").to_str().unwrap());
        let cold = register_repository(&mut db, root.join("src-cold").to_str().unwrap());

        // Enough rows that the planner has a reason to prefer the index.
        for index in 0..40 {
            let repositories = if index % 2 == 0 {
                vec![hot, cold]
            } else {
                vec![cold]
            };
            db.create_work_item(&CreateWorkItemRequest {
                idempotency_key: IdempotencyKey::parse(&format!("work-{index}")).expect("key"),
                actor: ActorMetadata::parse("agent-1", None, None).expect("actor"),
                title: format!("work item {index}"),
                description: None,
                repository_ids: repositories,
            })
            .expect("work item is created");
        }

        let plan = |sql: &str, parameter: Option<RepositoryId>| -> Vec<String> {
            let mut statement = db
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("prepare plan");
            let mut rows = match parameter {
                Some(repository) => statement
                    .query(params![repository.to_blob().to_vec()])
                    .expect("query plan"),
                None => statement.query([]).expect("query plan"),
            };
            let mut details = Vec::new();
            while let Some(row) = rows.next().expect("plan row") {
                details.push(row.get::<_, String>(3).expect("detail"));
            }
            details
        };

        let associations = plan(SQL_ASSOCIATIONS_BY_REPOSITORY, Some(hot)).join("\n");
        assert!(
            associations.contains("work_item_repositories_repository"),
            "association loading must use the same reverse index: {associations}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonical_request_bytes_ignore_repository_order_and_duplicates() {
        let actor = ActorMetadata::parse("agent-1", None, None).expect("actor");
        let first = RepositoryId::generate();
        let second = RepositoryId::generate();

        let mut a = vec![first, second, first];
        a.sort();
        a.dedup();
        let mut b = vec![second, first];
        b.sort();
        b.dedup();

        let left = canonical_request_bytes(&actor, "title", Some("body"), &a).expect("bytes");
        let right = canonical_request_bytes(&actor, "title", Some("body"), &b).expect("bytes");
        assert_eq!(left, right);

        let text = String::from_utf8(left).expect("utf-8");
        assert_eq!(
            text,
            format!(
                "{{\"operation\":\"work.create\",\"actor\":{{\"actor\":\"agent-1\",\
                 \"session\":null,\"harness\":null}},\"title\":\"title\",\
                 \"description\":\"body\",\"repository_ids\":[\"{0}\",\"{1}\"]}}",
                a[0], a[1]
            )
        );
    }
}
