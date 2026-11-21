//! Task roles and approver resolution — **OWNER: task slice (Phase 2 commit 2)**.
//!
//! Pure domain logic: no SQL, no I/O, no filesystem, no clock, and no import of
//! the storage or connection layers. The contract's §2 ripgrep gate over this
//! file is the proof, and `tests/phase2_task.rs` asserts the same three tokens
//! never appear here.
//!
//! Frozen semantics (`docs/phase-2-contract.md` §11):
//!
//! * the actor is advisory metadata supplied by the caller, never
//!   authentication: these functions answer "which recorded responsibility does
//!   this actor hold", not "who is this person";
//! * only the owner manages role metadata (editors, default approver); owner and
//!   editors edit the graph and stage definitions; a reader does neither;
//! * the effective approver is resolved as stage override → task default →
//!   owner, and being the effective approver alone grants **no** edit right;
//! * the role decision needs the actor, the owner and the stored editor list.
//!   The effective approver is deliberately not an input: it never changes the
//!   authorization answer, and passing it would invite the opposite assumption.

/// The responsibility an actor holds on one task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskRole {
    /// The task owner: manages roles and edits the graph.
    Owner,
    /// An additional editor: edits the graph, never manages roles.
    Editor,
    /// No recorded responsibility: reads only.
    Reader,
}

/// `details.reason` code for role metadata attempted by a non-owner.
pub const REASON_ACTOR_NOT_OWNER: &str = "actor_not_owner";

/// `details.reason` code for graph/definition edits attempted by a reader.
pub const REASON_ACTOR_NOT_OWNER_OR_EDITOR: &str = "actor_not_owner_or_editor";

/// `details.reason` code for acceptance/rejection attempted by a non-approver.
pub const REASON_ACTOR_NOT_APPROVER: &str = "actor_not_approver";

/// `details.reason` code for claiming a stage assigned to another actor.
pub const REASON_ACTOR_NOT_ASSIGNEE: &str = "actor_not_assignee";

/// `details.reason` code for renew/submit attempted by a non-holder.
pub const REASON_ACTOR_NOT_CLAIM_HOLDER: &str = "actor_not_claim_holder";

/// `details.reason` code for release attempted by neither the holder nor an owner/editor.
pub const REASON_ACTOR_NOT_HOLDER_OR_EDITOR: &str = "actor_not_holder_or_editor";

/// Resolve who may accept a stage: explicit stage override, then the task's
/// explicit default approver, then the owner.
///
/// Pure resolution only; an approver never gains edit authority from this answer.
pub fn effective_approver<'a>(
    stage: Option<&'a str>,
    task: Option<&'a str>,
    owner: &'a str,
) -> &'a str {
    stage.or(task).unwrap_or(owner)
}

/// Whether `actor` is the effective approver for a stage.
pub fn may_approve(actor: &str, stage: Option<&str>, task: Option<&str>, owner: &str) -> bool {
    actor == effective_approver(stage, task, owner)
}

/// Classify `actor` against the recorded responsibilities of one task.
///
/// Ownership wins over the editor list, so a stored editor entry that names the
/// owner (which the mutation path never writes) still classifies as owner.
pub fn task_role(actor: &str, owner: &str, editors: &[String]) -> TaskRole {
    if actor == owner {
        TaskRole::Owner
    } else if editors.iter().any(|editor| editor == actor) {
        TaskRole::Editor
    } else {
        TaskRole::Reader
    }
}

/// Owner and editors may edit the graph and stage definitions.
pub fn may_edit(role: TaskRole) -> bool {
    matches!(role, TaskRole::Owner | TaskRole::Editor)
}

/// Only the owner may change editors or the default approver.
pub fn may_manage_roles(role: TaskRole) -> bool {
    matches!(role, TaskRole::Owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editors(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn roles_follow_the_recorded_responsibilities() {
        let stored = editors(&["alice", "bob"]);
        assert_eq!(task_role("owner-1", "owner-1", &stored), TaskRole::Owner);
        assert_eq!(task_role("alice", "owner-1", &stored), TaskRole::Editor);
        assert_eq!(task_role("carol", "owner-1", &stored), TaskRole::Reader);
        assert_eq!(task_role("owner-1", "owner-1", &[]), TaskRole::Owner);
        assert_eq!(task_role("", "owner-1", &[]), TaskRole::Reader);
    }

    #[test]
    fn ownership_wins_over_a_stale_editor_entry() {
        // The mutation path never stores the owner as an editor; if a foreign
        // writer did, the owner must still hold owner rights.
        let stored = editors(&["owner-1"]);
        assert_eq!(task_role("owner-1", "owner-1", &stored), TaskRole::Owner);
        assert!(may_manage_roles(task_role("owner-1", "owner-1", &stored)));
    }

    #[test]
    fn edit_and_role_management_are_distinct_authorities() {
        assert!(may_edit(TaskRole::Owner));
        assert!(may_edit(TaskRole::Editor));
        assert!(!may_edit(TaskRole::Reader));

        assert!(may_manage_roles(TaskRole::Owner));
        assert!(!may_manage_roles(TaskRole::Editor));
        assert!(!may_manage_roles(TaskRole::Reader));
    }

    #[test]
    fn approver_resolution_prefers_stage_then_task_then_owner() {
        assert_eq!(
            effective_approver(Some("stage"), Some("task"), "owner"),
            "stage"
        );
        assert_eq!(effective_approver(None, Some("task"), "owner"), "task");
        assert_eq!(effective_approver(None, None, "owner"), "owner");
        assert_eq!(effective_approver(Some("stage"), None, "owner"), "stage");
    }

    #[test]
    fn being_the_effective_approver_grants_no_edit_right() {
        let approver = effective_approver(Some("reviewer"), None, "owner-1");
        assert_eq!(approver, "reviewer");

        // The approver was never asked about, because it cannot change the
        // answer: an actor with no recorded responsibility stays a reader.
        let role = task_role(approver, "owner-1", &[]);
        assert_eq!(role, TaskRole::Reader);
        assert!(!may_edit(role));
        assert!(!may_manage_roles(role));
    }

    #[test]
    fn role_decisions_are_independent_of_the_editor_order() {
        let forward = editors(&["alice", "bob"]);
        let backward = editors(&["bob", "alice"]);
        for actor in ["alice", "bob", "carol", "owner-1"] {
            assert_eq!(
                task_role(actor, "owner-1", &forward),
                task_role(actor, "owner-1", &backward)
            );
        }
    }
}
