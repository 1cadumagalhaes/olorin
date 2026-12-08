# 04 — Product surface: Olorin 0.3.0 vs T3 threads

**Study time:** 2026-12-07T22:24Z. **Window:** `1796160111000` → study time (this
agent ran no ledger or T3 queries; the window is recorded for schema
consistency with the other reports).

**Question.** Which capabilities exist in Olorin 0.3.0, which exist in T3
threads, where do they record the same fact twice, and what should change.

This file is documentation analysis only: no database, no telemetry, no Olorin
write verb, no T3 tool call. Numbers here count rows of the matrix, not usage.

## 0. Sources and citation convention

| prefix | source | state |
|---|---|---|
| *(none)* | Olorin repo `~/Projects/olorin` | 0.3.0, schema v6 |
| `T:` | T3 checkout `~/Projects/t3code` at `b79d277c` (2026-11-16) | snapshot dated 2026-11-16; predates the live tool list |
| `T-live:` | live T3 tool list supplied to this study (authoritative) | used only where the checkout has no equivalent: issue tools, PR create/merge/CI-log/rerun, MCP-server management |

Every cell carries the document heading or the tool name it rests on.

- Olorin headings are section titles of the file named to their left, e.g.
  `docs/state-machine.md §4 Claim and lease lifecycle`.
- T3 tool names are the registered names. The checkout registers **72** tools,
  listed by `queries/04-matrix.sh` steps 4a and 4b (`[Q4]`). A row that says
  "none" on the T3 side means the capability is not in that 72-name set, not
  that I could not find a heading for it.
- `T-live:` rows are marked where they appear; they are the only cells not
  verifiable inside the checkout.

## 1. Matrix

Verdict vocabulary: **both** (each side records the capability), **only-olorin**,
**only-t3**, **neither**.

### 1.1 Scope and decomposition

| # | capability | Olorin | T3 threads | verdict |
|---|---|---|---|---|
| A1 | Repository/project scope for work | `repository_id` scope on every list verb — `README.md › Reading state: scope and pagination` | project scope — `T:t3_thread_list` ("durable thread shells in one project"), `T:t3_project_list` | both |
| A2 | Objective container above the executable unit | work item, many-to-many with repositories — `docs/spec/olorin.md §3 Domain model` | none: a project scopes a checkout, the thread is the unit — `T:t3_project_list`, `T:t3_thread_launch` | only-olorin |
| A3 | Unit-of-work title | `TaskRecord.title` — `docs/phase-2-contract.md §7 Tasks` | thread title, renamed through `t3_thread_update` (`action: rename`) | both |
| A4 | Dependency graph between units of work | stage DAG, cycles rejected, edges only on acceptance — `docs/phase-2-contract.md §9 Dependency graph`, `docs/spec/olorin.md §4.1` | none: `delegate_task` is a call, `create_threads` gives "no sub-agent lineage", no edge type in `[Q4]`; step 6 of the query script is 0 hits for `dependsOn`/`depends_on` | only-olorin |
| A5 | Assignment of an executor to a unit | persisted `assignee` + roles, `stage assign` — `docs/phase-3-contract.md §7` | per-dispatch target selection (`target.providerInstanceId`, model) — `T:delegate_task`; no persisted assignee | both |
| A6 | Child-agent lineage | none: actor/session/harness are advisory strings, no parent entity — `docs/spec/olorin.md §3 Domain model, Identity`, `docs/state-machine.md §1 Entities and version boundaries` | subagent thread with lineage and a parent node — `T:delegate_task`, `T:docs/orchestration-v2/orchestrator-mcp-server.md › Delegated Task Lifecycle` | only-t3 |
| A7 | Worktree association and isolation | explicit `worktree bind`/`unbind`, never inferred — `docs/phase-4-contract.md §5 Storage API` | `isolation: "worktree"` on `delegate_task`; `t3_worktree_list`, `t3_worktree_status`, `t3_worktree_handoff` | both |
| A8 | Multi-machine reach | none, by design — `README.md › Limitations` ("One local SQLite file, single machine") | linked environments — `t3_environment_read`, `t3_environment_links`, `target.environmentId` on `delegate_task` | only-t3 |
| A9 | Search over past work | none: paged lists and filters only, no search verb — `integrations/skills/olorin/references/commands.md` (`[Q7]`: 0 hits) | `t3_thread_search` ("by title, branch, PR, project, then message text"), `t3_thread_read` timeline | only-t3 |
| A10 | Queue or steer a follow-up instruction | none — `README.md › What is Olorin?` ("not an agent runner") | `t3_thread_send` (`auto`/`queue`/`steer`/`restart`), `t3_queue` (list/read/edit/cancel/reorder/promote_to_steer) | only-t3 |

### 1.2 Execution control

| # | capability | Olorin | T3 threads | verdict |
|---|---|---|---|---|
| B1 | Exclusive ownership of one unit | claim + monotonic generation, one open claim per stage — `docs/state-machine.md §4 Claim and lease lifecycle` | none: `[Q5]` finds `"claimed"` only as `completionDelivery.state` in `T:OrchestratorMcpToolkit.integration.test.ts` | only-olorin |
| B2 | Lease expiry and stale recovery | `renew`/`recover`/`release`/`transfer`; expiry never frees the stage — `docs/state-machine.md §4 Why expiry never auto-releases` | none: runs have terminal states, no lease — `T:t3_thread_wait` | only-olorin |
| B3 | Identity and history of one execution | attempt created at claim with a definition snapshot — `docs/state-machine.md §5 Attempt lifecycle versus review state` | run id pinned by `t3_thread_wait`, history by `t3_thread_read` (`runId`, positions) | both |
| B4 | Interrupt running work | none: no stop verb among the 51 leaves in `[Q2]`; closure only marks attempts `interrupted` administratively — `docs/state-machine.md §2 Task lifecycle` | `t3_thread_interrupt`, `t3_workflow_stop`, `task_cancel` | only-t3 |
| B5 | Resume held or interrupted work | next claim creates the next attempt; `--resume-deferred`, `--resume-blocked` — `docs/state-machine.md §3 Resuming on claim` | `t3_thread_send` `auto` starts an idle thread; `task_cancel` leaves other queued turns held for Resume | both |
| B6 | Scheduled or recurring execution | none — `docs/spec/olorin.md §1 Purpose and boundaries` ("does not provide … scheduler") | `schedule_task`, `list_scheduled_tasks`, `delete_scheduled_task`, `run_scheduled_task_now` | only-t3 |
| B7 | Handoff / context transfer text | `evidence --kind handoff` required before release or transfer — `integrations/skills/olorin/SKILL.md §2 Step C` | automatic `subagent_spawn`/`subagent_result` transfers, `t3_thread_transfer` (`fork`/`merge_back`/`status`) | both |
| B8 | Idempotent writes | key required on every write, replay of the receipt — `README.md › Design principles` #3, `docs/state-machine.md §9 Idempotency` | `clientRequestId` on `delegate_task`, `t3_thread_send`, `t3_thread_update` | both |
| B9 | Optimistic concurrency | `--expected-version` per entity, stale is a `conflict` — `README.md › Usage` flag table | none: `t3_thread_update` has typed actions and no version precondition | only-olorin |

### 1.3 Evidence, review, judgment

| # | capability | Olorin | T3 threads | verdict |
|---|---|---|---|---|
| C1 | Evidence attached to one execution | `evidence add`/`list`, kind + `--inline`/`--ref`/`--artifact` — `docs/phase-4-contract.md §5 Wave 2B`, `docs/state-machine.md §7` | turn items recorded automatically (tool calls, commands) — `T:t3_thread_read` `activity` view | both |
| C2 | Integrity re-check of evidence | digest recorded, never re-verified — `docs/state-machine.md §7` ("Artifact metadata is stored separately with its digest"), `README.md › Limitations` ("Evidence is stored, not verified") | PR checks are the nearest signal and do not attest a claim — `T:docs/user/source-control.md › Review and merge` | neither |
| C3 | Review verdict on delivered work | `stage accept`/`reject`, rejection reason required — `docs/phase-3-contract.md §7 CLI Command Surface` | PR review/approve/merge — `T:docs/user/source-control.md › Review and merge`, `T:read_pull_request_guide` | both |
| C4 | Approver authority and independence | effective approver, `actor_not_approver` refusal, advisory identity — `docs/phase-3-contract.md §8 Authorization & Check Order`, `docs/spec/olorin.md §3 Domain model, Identity` | none: permission modes gate tool use, not review authority — `T:docs/user/permission-modes.md` | only-olorin |
| C5 | Completion status of one execution | attempt lifecycle + submission outcome `succeeded`/`failed`/`blocked` — `docs/state-machine.md §5` | run status `completed`/`failed`/`cancelled`/`interrupted`/`rolled_back` — `T:t3_thread_wait` | both |
| C6 | Blocked state with a required unblock action | `--outcome blocked --blocker-class external --unblock-action` → `externally_blocked` — `docs/phase-6-contract.md`, `docs/state-machine.md §3` rule 8 | wait returns `hasPendingQuestion`/`pendingApproval`, but no recorded unblock action — `T:delegate_task` | only-olorin |
| C7 | Durable findings | `finding add/update/list/show`, repository-scoped, outlive the task — `docs/phase-4-contract.md §5 Wave 2A`, `docs/spec/olorin.md §3` | none: issues are external and hand-written — `T:docs/user/triage.md`; issue tools only `T-live:` | only-olorin |
| C8 | Deferral with a deadline / snooze | `stage defer`/`task defer --until\|--snooze-ms`, expiry derived on read, required stage still blocks closure — `docs/state-machine.md §3` rule 6 | `t3_thread_organize` (`snooze` needs `snoozedUntil`, `unsnooze`); snooze wakes early on pending request or failure — `T:t3_thread_read` | both |
| C9 | Pre-stop gate over unfinished work | `olor gate` exit 10 with `can_stop`/`runnable`/`blocked` — `docs/state-machine.md §8 The pre-stop gate and exit 10` | none in `[Q4]`; the nearest rule is settlement, which defers archiving while work is in progress — `T:docs/user/thread-sidebar.md › Settle finished work` | only-olorin |
| C10 | Closure vs settle/archive of the unit | `task complete`/`fail`/`cancel`, explicit and terminal — `docs/state-machine.md §2 Task lifecycle` | `t3_thread_organize` actions `settle`/`unsettle`/`archive`/`unarchive`; auto-settle after 7 idle days or a merged PR — `T:docs/user/thread-sidebar.md › Settle finished work` | both |
| C11 | Terminal immutability | closure is irreversible, later writes are `task_closed` — `docs/spec/olorin.md §7` invariant 11, `docs/state-machine.md §2` | reversible: `unsettle`/`unarchive` restore the thread, a new message reopens work — `T:t3_thread_organize` | only-olorin |
| C12 | Run cost and token accounting | none: telemetry holds duration and exit code, never titles or sizes — `README.md › Telemetry` | token use, cache savings and estimated cost — `T:docs/user/usage.md › Understand your usage` | only-t3 |

### 1.4 Links, integrations, surface

| # | capability | Olorin | T3 threads | verdict |
|---|---|---|---|---|
| D1 | PR link on the unit of work | generic `ref add --system github --external-id` or `--url`, opaque, no sync — `docs/phase-4-contract.md §6 CLI Command Surface`, `docs/spec/olorin.md §1` ("does not interpret or synchronize the remote contents") | `link_pull_request`, `list_thread_pull_requests`; the server also finds the PR for an unsettled thread's branch — `T:docs/user/thread-sidebar.md › Link a pull request` | both |
| D2 | PR state, checks, CI logs, merge | none by design: refs are opaque and nothing remote is read — `docs/spec/olorin.md §1` | `watch_pull_request`, checks links, auto-merge — `T:docs/user/source-control.md › Review and merge`; create/merge/CI-log/rerun tools `T-live:` | only-t3 |
| D3 | Issue tracker link and state | `ref` only, explicitly not replicated — `docs/spec/olorin.md §1` ("Olorin stores only optional external references, not replicated issue state") | issue tools `T-live:`; triage writes a GitHub issue by hand — `T:docs/user/triage.md` | only-t3 |
| D4 | Browser preview and devices | none — `docs/spec/olorin.md §2` excluded ("TUI, GUI, MCP, harness adapters") | `preview_open`, `preview_snapshot`, `preview_act`, `device_open`, `device_screenshot` | only-t3 |
| D5 | MCP-server management and themes | none — `docs/spec/olorin.md §2` excluded table (same as D4) | MCP management `T-live:`; `t3_theme_read`, `t3_theme_set` | only-t3 |
| D6 | Machine-readable contract for callers | one JSON document, `.result`, exit classes — `README.md › JSON contract` | typed MCP tools and results — `T:docs/orchestration-v2/orchestrator-mcp-server.md › Tool Surface` | both |
| D7 | Attachment at the harness settle boundary | Pi extension on `agent_before_settle`, fail-open, at most 2 forced continuations — `integrations/pi/README.md › What it does` | none: T3 is the harness; no gate tool in `[Q4]` | only-olorin |
| D8 | Cross-machine ownership fencing | none: claims are machine-local — `README.md › Limitations` | linked environments give per-environment state, still no work ownership — `t3_environment_read`, `T:delegate_task` `target.environmentId` | neither |

### 1.5 Roll-up

| verdict | rows | ids |
|---|---:|---|
| both | 15 | A1 A3 A5 A7 B3 B5 B7 B8 C1 C3 C5 C8 C10 D1 D6 |
| only-olorin | 11 | A2 A4 B1 B2 B9 C4 C6 C7 C9 C11 D7 |
| only-t3 | 11 | A6 A8 A9 A10 B4 B6 C12 D2 D3 D4 D5 |
| neither | 2 | C2 D8 |
| **total** | **39** | |

Reading the split: Olorin owns the judgment half (claim, evidence-as-artifact,
review verdict, findings, gate); T3 owns everything that touches a live process
(interrupt, queue, schedule, preview, cost) and everything that touches another
machine. Only two capabilities are absent from both, and both are integrity
guarantees rather than features: nobody re-verifies an artifact against its
claim, and nobody can fence a claim across machines.

## 2. Duplicated facts

Each pair is the *same fact* stored in two systems, with what breaks when they
disagree.

| # | fact | Olorin record | T3 record | drift |
|---|---|---|---|---|
| 1 | What the work is called | `TaskRecord.title` — `docs/phase-2-contract.md §7` | thread `title`, renamed by `t3_thread_update` | renaming the thread leaves the task title stale, so `task list` and the sidebar disagree with no error anywhere |
| 2 | Whether the execution finished | `submission.outcome` + `review.state` — `docs/state-machine.md §5` | run status — `t3_thread_wait` | a T3 `completed` run says nothing about acceptance; an Olorin `succeeded` says nothing about the process exiting. Both are needed and neither implies the other |
| 3 | Which PR carries the change | `ref add --system github --url` — `docs/phase-4-contract.md §6` | `link_pull_request`, plus automatic branch discovery — `T:docs/user/thread-sidebar.md › Link a pull request` | T3 links automatically; Olorin needs an explicit write. Agents also paste the URL as `evidence --ref` (inferred from the two write paths available), producing a third copy that no verb can query |
| 4 | Is this unit still live | `task status` (`open`, then terminal) — `docs/state-machine.md §2` | settle/archive state, auto-settled after 7 days or merged PR — `T:t3_thread_organize` | a settled thread with an open Olorin task, or a completed task under an active thread; the gate then refuses a turn in a thread T3 already considers finished |
| 5 | What the next actor needs to know | `evidence --kind handoff` — `SKILL.md §2 Step C` | `subagent_spawn`/`subagent_result` context transfers, `t3_thread_transfer` — `T:docs/orchestration-v2/thread-lineage-and-context-transfer.md` | T3 generates the transfer; Olorin asks the agent to type a summary of the same moment. Two summaries, one of them written under time pressure |
| 6 | Who is doing it | `assignee` / claim holder — `docs/phase-3-contract.md §7` | child thread + `taskId` from `delegate_task`, `t3_thread_configure` provider/model | the ledger names an actor string; T3 names a thread. Nothing joins them unless the session field happens to hold the thread id |
| 7 | When it comes back | `stage defer --until` — `docs/state-machine.md §3` rule 6 | `t3_thread_organize snooze --snoozedUntil` | same field shape, different object and different wake rule: Olorin reopens at T, T3 also wakes on activity. Two deadlines that can disagree about the same piece of work |

## 3. Facts only T3 records that Olorin needs

The "fact" and "where T3 holds it" columns are `observed` in the cited doc or
tool. The "why Olorin needs it" column is `inferred`: it is a judgment about
what an accept decision or a status report lacks, anchored on that fact.

| # | fact | where T3 holds it | why Olorin needs it | today |
|---|---|---|---|---|
| 1 | PR/CI state at review time | `watch_pull_request`, checks links — `T:docs/user/source-control.md › Review and merge` | `stage accept` is a judgment about delivered work; without CI state the approver re-runs checks or trusts a pasted log | the reviewer pastes output into `evidence`; nothing ties it to the PR (see §2 row 3) |
| 2 | Issue identity for a finding | issue tools `T-live:`; `T:docs/user/triage.md` | a finding that never becomes an issue is a note; `ref add --finding` exists but nothing prompts the agent to use it | optional and unstated in `SKILL.md §2 Step E` |
| 3 | Child-agent lineage | `delegate_task` result (`taskId`, `childThreadId`), subagent projections | an attempt's actor is a string; the ledger cannot answer "which child produced this" | only if the caller happens to put the thread id in `--session` |
| 4 | Run cost | `T:docs/user/usage.md › Understand your usage` | pricing a stage or comparing two attempts needs cost per attempt; Olorin records duration only | absent; see candidate 10 |
| 5 | Liveness of the attempt's process | `t3_thread_read` (`blockedOnThreadWait`, `pendingBackgroundTasks`), `t3_background_wait` | a live claim on an abandoned run and a live claim on a working run look identical until the lease expires | `claim_age_ms` only (`SKILL.md §5 When a claim has expired`) |
| 6 | Whether the thread is settled or archived | `t3_thread_organize`, `t3_thread_list` (`snoozed`, `pinned`) | `status` reports "open task" work that the harness already considers closed, which is exactly the state that trips the gate | absent |

## 4. Facts only Olorin records that T3 needs

Same split: the source column is `observed`, the "why T3 needs it" column is
`inferred` from the cited behaviour.

| # | fact | Olorin source | why T3 needs it | T3 today |
|---|---|---|---|---|
| 1 | Exclusive ownership with fencing | `docs/state-machine.md §4` | `delegate_task` defaults to `isolation: "shared"`; two children can edit one checkout with nothing excluding them | no ownership concept |
| 2 | A curated evidence set per attempt | `docs/phase-4-contract.md §5 Wave 2B` | turn items are unfiltered history; "these three commands are the proof" has no home | PR checks are per-branch, not per-attempt |
| 3 | Review verdict with a named approver | `docs/phase-3-contract.md §7` | non-PR work (docs, research, analysis) never gets a PR review, so it never gets a verdict | none |
| 4 | Durable findings | `docs/phase-4-contract.md §5 Wave 2A` | "discovered, out of scope, still open" survives the thread only as conversation text | none |
| 5 | A stop gate over unfinished required work | `docs/state-machine.md §8` | settlement is time- and PR-driven; a thread can settle with required stages never accepted | settlement defers only on in-flight work — `T:docs/user/thread-sidebar.md › Settle finished work` |
| 6 | Deferral that still blocks closure | `docs/state-machine.md §3` ("Why `deferred` still blocks `task complete` if `required`") | a snoozed thread only moves in the sidebar; nothing records that the work is still owed | `snooze`/`unsnooze` with `snoozedUntil`, no effect on work completeness |
| 7 | Irreversible closure | `docs/spec/olorin.md §7` invariant 11 | "this objective is done" has no immutable record; `unsettle` reverses it | reversible by design |

## 5. Improvement candidates

Sizes are relative cost for this repository: **S** = docs/skill text only,
**M** = read path or one additive column, **L** = new integration or schema
semantics. Class is one of *absorb from T3*, *stop duplicating T3*, *gap neither
covers*.

| # | capability | owner | evidence | expected effect | cost | class |
|---|---|---|---|---|---|---|
| 1 | Require a harness run ref per attempt: `olor ref add --attempt <ATT> --system t3 --url <thread-link>` as a Step C line | `integrations/skills/olorin/SKILL.md` | §2 row 2, §3 row 3; `ref add --attempt` already exists — `docs/phase-4-contract.md §6` | joins attempt to run with one write; no schema change; makes `task show` traceable to a transcript | S | absorb from T3 |
| 2 | Carry lineage in the existing session field: `--session <t3 childThreadId>` for delegated writes | `SKILL.md §2 Step B`, `§7` | §3 row 3; `--session` is already required — `README.md › Usage` | child-agent lineage without a new table; `task show` becomes attributable per child | S | absorb from T3 |
| 3 | Ban PR URLs from evidence; PR links go to `ref add --system github` | `SKILL.md §2 Step C` | §2 row 3 | removes the third, unqueryable copy; evidence stays a review artifact | S | stop duplicating T3 |
| 4 | One title rule: `work create` = `task create` = the T3 thread title, with `ref add --work --system t3` | `SKILL.md §2 Step A` | §2 row 1 | mechanical join, no re-typing drift between ledger and sidebar | S | stop duplicating T3 |
| 5 | State that settlement is not closure, in both directions | `SKILL.md §2 Step E`, `integrations/README.md §3` | §2 row 4; `T:t3_thread_organize` settle/unsettle | stops the exact failure the gate then reports: open task, settled thread | S | stop duplicating T3 |
| 6 | Declare gate scope: ledger stages only, never process liveness; keep fail-open | `docs/state-machine.md §8`, `integrations/pi/README.md` | C9 vs `t3_thread_read` `pendingBackgroundTasks` | prevents scope creep into an orchestrator; makes fail-open legible | S | gap neither covers |
| 7 | Report `claim_stale_candidate` when a claimed attempt's linked run is terminal | `olor status` (core) | §3 row 5; `claim_age_ms` exists — `SKILL.md §5` | recovery without waiting out the lease; visible abandonment | M | absorb from T3 |
| 8 | After `finding add`, record `ref add --finding --system github --external-id <n>` | `SKILL.md §2 Step E` | §3 row 2 | findings become trackable without Olorin syncing issue state | S | absorb from T3 |
| 9 | `status` explains expired deferrals (`deferral_expired`) | `olor status` (core) | C8; expiry is clock-derived and silent — `docs/state-machine.md §3` rule 6 | work that reopened at T is visible, not silently runnable | M | gap neither covers |
| 10 | Write run cost into the spec's excluded table as harness-owned | `docs/spec/olorin.md §2` | C12; `T:docs/user/usage.md` | prevents an "attempt cost" column no local binary can fill | S | gap neither covers |
| 11 | Print artifact digests at `stage accept` so the digest is a review input | core (`stage accept` output) + `SKILL.md §4` | C2; digest recorded, never re-read — `docs/state-machine.md §7` | makes the existing `--sha256` useful without building attestation | M | gap neither covers |
| 12 | Document that claims are machine-local and `--db-path` on a network share is unsupported | `README.md › Limitations`, `docs/spec/olorin.md §5` | A8, D8 | prevents a silent double-claim when 0.3.0 reaches the fleet | S (docs) / L (real sync) | gap neither covers |

Ordering by effect per cost: 1, 3, 5, 4, 2, 8 (all S, all remove a duplicated
write or make an existing field carry the join), then 6, 10 (S, scope control),
then 7, 9, 11 (M), then 12 (the only one with an L tail).

## 6. Contradictions inside Olorin docs

Behaviour is not contradicted here; the documents disagree with each other and,
in two cases, with the shipped tree.

| # | claim A | claim B | consequence |
|---|---|---|---|
| 1 | `docs/spec/olorin.md §1`: "Harness integrations are entirely out of scope; the tool cannot assume anything about how callers discover or invoke it." (also §2 excluded: "TUI, GUI, MCP, harness adapters") | `CHANGELOG.md › v0.3.0`: "`integrations/pi/` attaches it to Pi's `agent_before_settle`."; `integrations/README.md §3`: "Attach the gate to a harness" | the product spec denies the thing 0.3.0 shipped; a reader cannot tell whether D7 is in scope |
| 2 | `docs/architecture.md` header: "Status: proposta após pesquisa … Aguardando aprovação do plano antes de implementação." | `docs/state-machine.md` preamble: "Everything below is a description of the implemented behaviour, not a proposal" | the architecture doc presents a released system as an unapproved proposal |
| 3 | `docs/architecture.md › Limites`: "Licença ainda não selecionada." | `README.md › License`: "AGPL-3.0-or-later."; `docs/spec/olorin.md §9`: "formally selected" | a stale statement of a legal fact, in the doc the phase contracts cite as authority |
| 4 | `docs/architecture.md › Limites`: "Sem async runtime, daemon, engine de workflow, MCP, UI ou adapters de harness." | `integrations/pi/README.md`: "A Pi 1.7 extension that attaches the `olor gate` decision to the last point where Pi will listen" | same contradiction as #1, in the file the contracts name as their rationale |
| 5 | `README.md › JSON contract`: "Reads take no `--idempotency-key` and never write" | `README.md › Telemetry`: "Every invocation appends one JSON line to a **local** log."; `SKILL.md §7`: "the local telemetry writer still appends one event" | "never write" is only true of ledger state; as written, every read writes one line. The narrower claim in the `docs/state-machine.md` preamble ("no read command and no background process changes execution state") is the correct one |
| 6 | `README.md › Design principles` #1: "Records facts, never advances work. No timers, no daemon, no automatic retry" | `integrations/pi/README.md › What it does`: "the turn does not settle quietly — Pi asks the model to resolve or settle it"; "sets `continue: true` for up to **2** forced continuations" | true of the binary, false of the shipped attachment; worth one distinguishing sentence |
| 7 | `DESIGN.md › Voice`: "Numbers are concrete: `50 subcommands`, `exit 4`, `v5`, `200 rows`."; `DESIGN.md › Layout and navigation`: footer "reads `Olorin 0.2.0, AGPL-3.0-or-later.`" | `README.md › Command surface`: "Eleven families, 51 leaf subcommands."; `integrations/skills/olorin/references/commands.md` title: "all 51 leaf subcommands" (family counts in `[Q2]` sum to 51); `olor --version` → `0.3.0` | the site copy ships a stale command count and a stale release version, and the doc's own rule ("A claim without a number gets cut") makes the wrong number load-bearing |
| 8 | `README.md › What it is not`: "not access control — owner, editor and approver are recorded names, not identity" | `SKILL.md §7`: "`--actor` determines owner, editor, assignee, claim-holder, and approver checks." | behaviour is consistent (no authentication), framing is not: one doc says "not access control", the other documents a refusal table |

## 7. Limits and unknowns

- **T3 checkout predates the live tool list.** `b79d277c` is dated 2026-11-16; the
  live tool list includes issue, PR create/merge/CI-log/rerun, and MCP-server
  management tools that are absent from this tree. Four matrix cells (C7, D2,
  D3, D5) and one row of §3 are the only `T-live:` entries, and each says so.
- **No usage evidence here.** I ran no SQLite query, no telemetry aggregation
  and no T3 tool call. Every number in this file is a row count of §1. Each
  matrix cell and each "source" column is `observed` in the cited doc or tool;
  the "why needed" columns in §3–§4 and the cost/effect columns in §5 are
  `inferred` and labelled as such where they appear.
- **Docs describe behaviour, not usage.** The matrix says what each system can
  record, not what either recorded in the window. Whether Olorin's evidence rows
  actually carry digests, or T3 threads actually link PRs, is the other agents'
  question.
- **Not verified:** whether the live T3 issue tools can read an issue's state
  (`state` is in the study surface list, not in the checkout); whether T3's
  PR/CI tools are exposed over MCP or only through the app; whether Pi's
  `agent_before_settle` exists in the Pi version installed on the fleet.
- **Deliberately not run:** `olor status`/`gate` against the study databases.
  They are read-only, but their output belongs to the adoption report, not to a
  documentation matrix.
