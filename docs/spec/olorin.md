
# Olorin — MVP specification

**Version:** Draft v0.1  
**Date:** 2026-11-17  
**Binary:** `olor`  
**Implementation:** Rust, synchronous CLI, `rusqlite`, SQLite  
**Status:** Agreed product scope; CLI spelling and schema are implementation proposals

## 1. Purpose and boundaries

Olorin is a **durable, repository-aware execution-state tool** for coding agents. It makes multi-stage work inspectable and recoverable across agents, sessions, and interruptions without itself running agents.

**Governing principle:** Olorin stores facts, validates operations, and reports state. Agents and humans decide what to do and perform the work.

Olorin **does not** provide an agent runtime, orchestration engine, scheduler, prompt execution, model routing, conversation memory, project board, issue tracker, visual UI, or automatic workflow decisions. Harness integrations are entirely out of scope; the tool cannot assume anything about how callers discover or invoke it.

External systems such as GitHub Issues and Linear remain the source of truth for project planning. Olorin stores only optional external references, not replicated issue state or synchronization.

## 2. MVP scope

| Included | Excluded |
|---|---|
| Work items, tasks, stages, attempts | Agent spawning, tool execution, runtime orchestration |
| Editable acyclic stage dependency graphs | Workflow programming language, templates, auto-branching |
| Assignments, claims, leases, stale recovery | Daemon, background retries, automatic reassignment |
| Explicit submission, approval, rejection | Automatic quality judgment or review independence guarantees |
| Persistent repository findings and lightweight evidence | Full logs, transcripts, diffs, agent memory |
| Repo/worktree discovery and explicit associations | GitHub/Linear API synchronization, issue boards |
| Atomic SQLite writes, versions, idempotency keys | Distributed database or network server |
| JSON-first, agent-friendly CLI | TUI, GUI, MCP, harness adapters |

One agent doing one simple task must be a first-class use case, not a degenerate case requiring manual construction of a complex graph.

## 3. Domain model

The structural hierarchy is **Work Item → Task → Stage → Attempt**.

| Entity | Responsibility | Key attributes |
|---|---|---|
| **Repository** | Logical source-code scope | Stable internal ID, Git discovery metadata, known checkouts |
| **Worktree** | Physical working checkout | Path, Git metadata, optional explicit work-item association |
| **Work item** | Objective spanning one or more tasks and repositories | ID, title/description, related repository IDs, external references |
| **Task** | Independently completable objective with its own workflow | Parent work item, owner, default approver, editors, terminal outcome |
| **Stage** | A step in a task's dependency graph | Description, required flag, dependency IDs, optional approver override, revision, status |
| **Attempt** | One execution of a stage | Immutable execution identity, actor/session metadata, claim, submitted outcome, evidence |
| **Claim** | Exclusive right to execute a stage for an attempt | Unique claim ID, holder, lease expiry, generation/version, active/stale/revoked status |
| **Finding** | Durable issue discovered during work | Repository ID, description, explicit disposition/status, origin/evidence/external refs |
| **Evidence** | Supporting information for an attempt or finding | Kind, external reference or short inline text, description, source/provenance |

**Simple task:** represented internally by one task with one implicit stage, owned, executed, and accepted by the same agent. CLI shortcuts should avoid forcing the caller to manage this structure manually.

**Findings** belong to repositories, not to the lifetime of their originating task. They can reference work items, tasks, stages, and attempts; they remain queryable after those tasks become terminal. A finding does not automatically block work or create a new task.

**External references** are generic URL/identifier links attached to relevant entities. Olorin does not interpret or synchronize the remote contents.

**Identity** is advisory: actor, session, and harness IDs are caller-provided metadata. Olorin can validate internally recorded responsibilities and claim IDs, but it cannot authenticate the real agent or guarantee independent reviewers.

## 4. Workflow semantics

### 4.1 Graphs and eligibility

- Each task owns an editable **directed acyclic graph (DAG)** of stages.
- A stage is **eligible** only after all required predecessor stages have been **accepted**. Submission alone does not satisfy a dependency.
- Graph changes are explicitly requested by the task owner or an authorized editor. Workers may record findings and propose changes; they do not silently rewrite the graph.
- Olorin rejects cycles and other structurally invalid edits. It never selects the next stage, spawns agents, branches workflows, or retries execution.
- The workflow's default approver is its owner unless another approver is explicitly configured; stage-level overrides are supported.
- If a stage has never had an attempt, it can be edited or deleted. Once it has attempts, it cannot be deleted; it may be edited subject to execution safety or explicitly superseded.
- A stage's execution definition is frozen while an attempt is active. Ending that attempt is required before modifying the definition. Existing attempts must retain the definition/revision they executed against.
- Earlier accepted work and attempts are historical facts. Changing code or the graph never silently invalidates them. New work should be modeled explicitly, typically as a new or superseding stage.

### 4.2 Claims and leases

- Stages require an explicit, exclusive claim before execution.
- **Assignment** of responsibility is distinct from the **lease** protecting live execution.
- Claim acquisition is atomic. It returns a unique claim ID and generation that are required for submissions and updates to that attempt.
- A lease may be renewed explicitly by the caller. Olorin runs no heartbeat process.
- An expired lease becomes **stale**, not free. It remains unavailable for another claim until an authorized actor explicitly recovers, transfers, or releases it.
- Transfers/recovery invalidate prior claim IDs. Late writes from old holders fail rather than overwriting newer work.
- Cancelling or otherwise terminating a task invalidates its active claims.

### 4.3 Attempt outcomes and review

An attempt has one recorded execution outcome:

- **Succeeded:** The executor believes its stage work is ready for acceptance.
- **Failed:** Execution ended unsuccessfully; a reason is required.
- **Blocked:** Execution cannot proceed; a reason is required.

The assigned approver may **accept** a successful submission or **reject** it with a required reason. Acceptance satisfies downstream stage dependencies. Rejection preserves the original attempt and rationale; another attempt requires a new explicit action. Failed or blocked attempts likewise remain recorded for the responsible agent to evaluate. Olorin never automatically retries or changes the workflow in response.

A simple task may combine submission and self-acceptance atomically. The caller is still explicitly requesting both operations.

### 4.4 Task outcomes

Task closure is an **explicit action by the responsible agent** and does not happen merely because the last stage was accepted.

| Terminal outcome | Meaning | Preconditions |
|---|---|---|
| **Completed** | The objective was achieved | Required stages accepted; responsible actor explicitly closes it |
| **Failed** | Objective not achieved; the owner decides to stop | Explicit decision with required reason |
| **Cancelled** | Work intentionally abandoned | Explicit decision with required reason |

All three outcomes are **terminal and irreversible**. Tasks cannot be reopened. Their workflow graphs become immutable. A subsequently discovered defect becomes a new finding/task with a reference to the original, not a mutation of the closed task. Findings remain independently editable.

### 4.5 Explicit actions, not policy decisions

Olorin can report that a dependency is unmet, an approval is missing, a claim is stale, or a transition is invalid. It must not decide whether an issue merits a retry, whether a finding blocks work, whether a reviewer is credible, or whether a task's goal was truly achieved. A mechanism for exceptional overrides may be considered, but any override must be explicit, justified, recorded, and incapable of violating hard integrity guarantees or reopening terminal tasks.

## 5. Storage, discovery, and consistency

- **Storage:** one global SQLite database using an appropriate platform state directory; initialize and migrate it automatically and transactionally. Per-project physical databases are deferred until usage justifies them.
- **SQLite settings:** foreign keys enabled; WAL and a sensible busy timeout; transaction boundaries around every state mutation. Use appropriate writer locking for claim/transition races.
- **No event sourcing:** store authoritative current state, durable attempts, outcomes, approval/rejection decisions, evidence, and minimal audit metadata—not every read, prompt, or state transition event.
- **Optimistic concurrency:** mutable records carry versions. Updates using an outdated expected version are rejected; there is no automatic merge.
- **Idempotency:** state-changing operations accept a key. Repeating an identical request with that key returns the original result; reusing the key with different parameters returns a conflict. The mutation and idempotency record commit in one transaction.
- **Structured errors:** provide machine-readable error code, message, relevant current state/version, and safe next actions where applicable; never silently override a conflict.
- **Git discovery:** read-only detection of repository and worktree context. Logical repository identity and physical worktrees are distinct; branch names and remote URLs alone are insufficient as unique identity.
- **Association:** worktree-to-work-item binding/unbinding is always explicit. Claiming a stage never binds a worktree. When context is ambiguous, return candidate matches and require explicit selection.
- **Multi-repository work:** a work item may reference multiple repositories; findings remain scoped to the repository in which they were observed.
- **Retention:** no speculative archival engine in v0.1. Keep records compact, observe real database growth, and design cleanup only from measured needs.

## 6. CLI contract (proposed names)

The following are **logical operations**, not immutable command spelling. The implementation may consolidate related verbs while preserving their semantics.

| Area | Operations |
|---|---|
| Inspection | `olor status`, `olor work list/show`, `olor task show`, `olor stage show`, `olor finding list/show` |
| Work setup | `olor work create`, `olor task create`, `olor stage add/edit/supersede`, `olor stage depends` |
| Ownership | `olor task editor grant/revoke`, `olor stage assign/delegate/transfer`, `olor stage approver set` |
| Execution | `olor stage claim/renew/recover/release`, `olor stage submit/accept/reject` |
| Task closure | `olor task complete/fail/cancel` |
| Findings/evidence | `olor finding add/update`, `olor evidence add/list`, `olor ref add/list` |
| Git context | `olor worktree bind/unbind`, repository/worktree inspection |
| Simple-task shortcuts | Atomic create-and-claim; atomic submit-and-self-accept-and-complete |

**Output contract:** JSON by default; stable entity IDs, statuses, versions, and machine-readable errors. A human-readable flag is optional. Successful mutations should return the updated entity and pertinent next-step eligibility; queries should support focused output rather than dumping entire work histories.

**Mutation inputs:** stable IDs, caller identity metadata, expected version where relevant, idempotency key, and a valid claim ID for execution results. Include operation-specific reasons for rejected submissions, failed or blocked attempts, and failed/cancelled tasks.

**Status query:** summarize the repository's relevant active tasks, eligible/claimed/submitted/stale stages, and counts of unresolved findings; detailed results are requested separately. No automatic mutation from reading status.

**Exit codes:** distinguish success, usage errors, not found, concurrency conflict, invalid transition, and storage/internal errors. Exact numeric assignments are implementation detail.

## 7. Required invariants and acceptance tests

The MVP is not done until automated tests establish these properties:

1. **Single claimant:** concurrent processes cannot both acquire the same stage claim.
2. **Atomic writes:** a failure during a multi-record mutation leaves no partially applied state.
3. **Idempotent retry:** a committed operation retried after a lost response creates nothing twice; key/payload mismatch conflicts.
4. **Version safety:** outdated writes fail and return the current record version.
5. **Fenced ownership:** revoked/transferred/stale claims cannot submit into newer attempts.
6. **Stale means stale:** expiration alone does not release or reassign work.
7. **DAG integrity:** cycles are rejected; downstream stages become eligible only after prerequisite acceptance.
8. **Approval separation:** submission never implicitly accepts a stage, except when a caller explicitly invokes a combined operation.
9. **Attempt preservation:** rejection, failure, supersession, and later attempts never erase or rewrite previous outcomes.
10. **Active-stage safety:** changing a live attempt's execution definition is rejected.
11. **Terminal immutability:** completed, failed, and cancelled tasks cannot reopen or change their workflow.
12. **Finding durability:** unresolved findings persist after their originating tasks close.
13. **Read-only discovery:** repository inspection and status have no write side effects or implicit worktree binding.
14. **Simple usability:** a single agent can start and finish an ordinary task without manually constructing a multi-stage workflow.
15. **No runtime dependency:** all normal operations work locally without a daemon, connected service, or agent harness.

Use property-based and fault-injection tests for state transitions, claims, transaction boundaries, and retries where practical. Include CLI integration tests using real SQLite databases and multiple processes, not only unit tests of transition helpers.

## 8. Implementation sequence

**Phase 1 — Foundation.** Rust workspace, CLI scaffolding, typed IDs/enums, SQLite schema and migrations, JSON/error contract, repository discovery, basic status queries.

**Phase 2 — Core work model.** Create/query work items, tasks, stages; validate editable dependency DAG; task owner/editor/approver metadata; simple-task creation path.

**Phase 3 — Execution correctness.** Atomic claims, lease renewal and stale recovery, claim fencing, immutable attempts, submission/rejection/acceptance, explicit terminal task outcomes. Add concurrency and failure-path tests alongside each operation.

**Phase 4 — Durable context.** Repository-scoped findings, lightweight evidence, external references, explicit worktree associations, concise repo-aware status.

**Phase 5 — Hardening and usable release.** Idempotent retry coverage, fault injection, cross-platform packaging, CLI examples, state-machine reference, installation docs, and end-to-end single/multiagent scenarios.

Before adding anything beyond the above, compare the interaction cost and failure recovery of Olorin-assisted work with a baseline agent using only its harness and repository artifacts. Expand only in response to observed shortcomings.

## 9. Open implementation details (non-blocking)

- Exact CLI command naming, flags, JSON shapes, error-code numbers, and ID formatting.
- Physical table layout, stage definition snapshot strategy, migration implementation, and DB location conventions per OS.
- Practical defaults for lease duration, inline evidence limits, and idempotency-record retention.
- Whether exceptional transition overrides merit an MVP command; hard invariants must remain non-overridable.
- Final license selection: **AGPL-3.0-only is the proposed copyleft choice**, not yet treated as formally selected.
- Evidence authenticity attestation is **not** part of the MVP; evidence references and descriptions do not imply that Olorin has verified external contents.

These must not be allowed to silently expand the product into a policy engine, project tracker, memory system, or harness runtime.

## 10. References and lessons

- [Beads](https://github.com/gastownhall/beads): Agent-friendly work/dependency persistence; avoid duplicating its issue-tracker role.
- [Gas City](https://github.com/gastownhall/gascity): Multi-agent workflow graphs and operational recovery; Olorin deliberately excludes its execution/orchestration runtime.
- [Gas Town](https://github.com/gastownhall/gastown): Cross-session coordination and work continuity at a larger operational scope.
- [Concord MCP](https://github.com/Get-Concord-AI/concord-mcp): Shared agent coordination and explicit handoffs; avoid coupling to an agent messaging system.
- [StrongDM Attractor](https://github.com/strongdm/attractor): Explicit state-machine/workflow semantics; avoid adopting a workflow DSL in the MVP.
- [Motif](https://github.com/motif-Labs/motif): Provenance and persistent context; memory and long-term decision capture remain outside Olorin.
- [software-factory](https://github.com/nicolasmelo1/software-factory): Executable invariants and demonstrable verification; Olorin records evidence but does not become a software-policy checker.
- [ThePrimeagen's state-machine thread](https://x.com/ThePrimeagen/status/2121247828509069809): Inspectable nodes, explicit error paths, local intervention. Apply inspectability to work execution, not program flow or a visual UI.
- [XState](https://github.com/statelyai/xstate), [LangGraph](https://github.com/langchain-ai/langgraph), [Temporal](https://github.com/temporalio/temporal): Useful conceptual contrasts for state machines and durability; not runtime dependencies.
- [Amy](https://github.com/nicolasmelo1/amy) a reference for separating state-transition planning from side-effect execution, which aligns closely with Olorin's architecture.

## 11. Definition of done

A standalone `olor` binary can be used from any Git repository by one agent or several independent agents to describe work, execute claimed stages, submit and accept results, detect conflicts, recover stale ownership explicitly, retain findings and evidence, and terminate tasks immutably. Its behavior is deterministic, transaction-safe, independently tested, and useful without integration with any harness or external platform.
