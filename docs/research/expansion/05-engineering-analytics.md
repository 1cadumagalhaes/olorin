# 05 — Engineering analytics & recurring finding identity

**Research date:** 2026-12-07 · Olorin checkout `b77f84b` · schema v6

## 1. Executive conclusion and recommendation

**Recommendation: choose (a), defer a first-party analytics feature until Area C (Verifiers) has a stable observation contract.**

Schema v6 already supports several useful, objective *execution-process* measurements: attempts to acceptance, review rejection rates, elapsed claim/review times, stale recoveries, active deferrals, typed external blockers, current finding dispositions, explicit evidence waivers, task closures, and—when opted-in telemetry is present—CLI invocation outcomes, fencing conflicts, command durations and `olor gate` exit-10 counts.

These are useful query recipes for maintainers, but they are not software-quality metrics. The schema does not record verified test/lint outcomes, changed LOC, source content fingerprints, diagnostic locations, verifier configuration, code components, or a durable policy/config snapshot. It cannot establish regressions or tell whether a verifier result is current. `gate` exit 10 means runnable workflow remains, not a code failure.

Do not add a dedicated analytics module, event warehouse, ranking or persisted aggregate tables now. A small read-only `olor report` can be reconsidered after Area C provides repeatable, provenance-bearing verifier runs and diagnostics; until then, keep the SQL in research/operations and let external SQLite/DuckDB analysis consume an explicitly reviewed export only when there is demonstrated demand.

This follows RFC §8 (objective recurring regressions, no memory/RAG/productivity scores) and §10 (analytics consumes history; it does not mutate authoritative state). Current data can answer workflow questions; it cannot honestly answer whether a code change improved quality. Source basis: actual v6 DDL and storage code, not the RFC's baseline assumptions (RFC §1, §8, §10; `src/storage/mod.rs:90`).

**Scope note:** no production source was changed. All experimental database and log writes were confined to `/tmp/olorin-research/agent-5/`; the real user state database was not opened. Olorin's path resolver reads `XDG_STATE_HOME`/`HOME`, not `OLOR_STATE_DIR` (`src/paths.rs:55-79`), so the experiment used `XDG_STATE_HOME`.

## 2. Current v6 schema and telemetry inventory (observed)

`SCHEMA_VERSION` is 6; `OWNED_TABLES` has 24 tables. Migrations are additive and set `PRAGMA user_version` in the same transaction (`src/storage/mod.rs:90`, `src/storage/schema.rs:117-144, 790-873`). The following names and columns were verified by `PRAGMA table_info` on a temporary database initialized by `olor repo register`; DDL source ranges are included for audit (`src/storage/schema.rs`).

| Table | Columns (in schema order) | DDL |
|---|---|---|
| `repositories` | id, canonical_git_common_dir, created_at_ms, registered_by_actor, registered_by_session, registered_by_harness | 202-220 |
| `repository_remotes` | repository_id, name, url | 223-224 |
| `worktrees` | id, repository_id, canonical_path, git_dir, linked, branch, head_commit, registered_at_ms | 226-234 |
| `idempotency_keys` | key, operation, request_bytes, response_json, created_at_ms | 236-249 |
| `work_items` | id, title, description, version, created_at_ms, created_by_actor, created_by_session, created_by_harness | 251-263 |
| `work_item_repositories` | work_item_id, repository_id | 265-274 |
| `tasks` | id, work_item_id, title, description, owner_actor, default_approver_actor, version, created_at_ms, created_by_actor, created_by_session, created_by_harness | 276-292 |
| `task_editors` | task_id, actor | 294-299 |
| `stages` | id, task_id, title, description, required, approver_actor, definition_revision, version, created_at_ms, created_by_actor, created_by_session, created_by_harness | 301-319 |
| `stage_dependencies` | task_id, stage_id, depends_on_stage_id, created_at_ms | 321-343 |
| `task_closures` | task_id, outcome, reason, closed_at_ms, closed_by_actor, closed_by_session, closed_by_harness | 345-359 |
| `stage_assignments` | stage_id, task_id, assignee_actor, assigned_at_ms, assigned_by_actor, assigned_by_session, assigned_by_harness | 362-374 |
| `stage_supersessions` | superseded_stage_id, superseding_stage_id, task_id, superseded_at_ms, superseded_by_actor, superseded_by_session, superseded_by_harness | 379-398 |
| `attempts` | id, task_id, stage_id, attempt_number, claim_id, generation, executor_actor, executor_session, executor_harness, definition_revision, definition_title, definition_description, definition_required, started_at_ms, lifecycle, interruption_reason, interruption_note, interrupted_at_ms, interrupted_by_actor, interrupted_by_session, interrupted_by_harness, execution_outcome, outcome_reason, submitted_at_ms, review_state, review_reason, reviewed_at_ms, reviewed_by_actor, reviewed_by_session, reviewed_by_harness | 400-501 |
| `claims` | id, task_id, stage_id, attempt_id, generation, holder_actor, holder_session, holder_harness, lease_ms, acquired_at_ms, renewed_at_ms, expires_at_ms, ended_at_ms, end_reason, ended_by_actor, ended_by_session, ended_by_harness | 503-556 |
| `findings` | id, repository_id, title, description, disposition, disposition_reason, work_item_id, task_id, stage_id, attempt_id, version, created_at_ms, created_by_actor, created_by_session, created_by_harness, updated_at_ms, updated_by_actor, updated_by_session, updated_by_harness | 558-592 |
| `evidence` | id, target_entity, attempt_id, finding_id, kind, reference, inline_text, description, source, created_at_ms, created_by_actor, created_by_session, created_by_harness | 596-622 |
| `external_refs` | id, target_entity, work_item_id, task_id, stage_id, attempt_id, finding_id, system, external_id, url, title, created_at_ms, created_by_actor, created_by_session, created_by_harness | 628-675 |
| `worktree_work_item_bindings` | worktree_id, work_item_id, bound_at_ms, bound_by_actor, bound_by_session, bound_by_harness | 677-694 |
| `stage_deferrals` | stage_id, task_id, reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness | 696-708 |
| `task_deferrals` | task_id, reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness | 710-728 |
| `attempt_blockers` | attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor, recorded_by_session, recorded_by_harness | 730-740 |
| `attempt_evidence_waivers` | attempt_id, reason, waived_at_ms, waived_by_actor, waived_by_session, waived_by_harness | 742-751 |
| `evidence_artifacts` | evidence_id, uri, sha256, media_type, recorded_at_ms | 753-765 |

The v1-v2 tables model repo/worktree, idempotency receipts, work/task/stage DAGs; v3 adds closures, assignments, supersession, attempts and fenced claims; v4 adds mutable findings, evidence, references and worktree bindings; v5 adds current stage/task deferral rows; v6 adds typed external blockers, evidence-waiver records and artifact metadata (`schema.rs:202-765`). There are 25 explicit secondary indexes in the initialized v6 database; notable analytics paths are `attempts_task_stage`, `findings_repository_disposition`, `evidence_attempt`, and the open-claim partial indexes (`schema.rs:492-596, 620-628`).

Important semantics from the implementation:

- `attempts` stores one lifecycle/outcome per attempt, and its stage-definition
  snapshot includes title, required flag and definition revision. Succeeded attempts can be pending, accepted or rejected; failed/blocked attempts are reviewless (`schema.rs:400-501`, `src/storage/review.rs:82-115, 250-274`).
- Claims preserve acquisition, renewal, expiration and ending timestamps. A
  `recovered` ending is evidence that an expired/stale claim was explicitly recovered; recovery rejects a live lease (`src/storage/claim.rs:613-656`). A still-open stale claim is only a current snapshot (`expires_at_ms < now`), not a historical count.
- `findings` is one mutable row keyed by generated finding ID with a current
  disposition and last-update timestamp; no `resolved_at` or normalized finding identity is present (`schema.rs:558-592`, `src/storage/finding.rs:24-25, 175-240, 244-365`). `finding.update` receipts can retain historic response snapshots, but reconstructing history requires decoding private, implementation-specific receipt blobs, not a stable analytics event contract (`src/storage/mod.rs:538-579`).
- Current stage/task deferrals are single rows and are deleted or overwritten on
  resume/re-defer (`src/storage/defer.rs:130-210, 250-354`). `idempotency_keys` stores successful unique mutation receipts (`operation`, canonical request bytes, response bytes, creation time); it can count action operations or be mined for history, but its request/response JSON is not a public analytics schema (`src/storage/mod.rs:538-579, 754-765`). No pruning path was found in storage.
- `evidence` can contain arbitrary inline text, references and source labels, and
  `attempt_evidence_waivers` records explicit waivers. These prove that a caller supplied evidence/waiver, not that an independent machine verified it (`schema.rs:596-627, 742-751`; `src/models.rs:1176-1183, 1714-1753`).
- Stage state is derived from definitions, attempts, claims, dependencies, closures
  and deferrals; it is not an event ledger. `olor status` reports derived counts, including open findings, but only for a registered repository (`src/storage/status.rs:22-23, 49-105, 155-240`; `src/models.rs:1873-1917`).

`events.jsonl` is a separate local append-only file, not a SQLite table. Telemetry schema v1 fields are `schema_version`, `ts_ms`, `duration_ms`, `kind`, `command`, `argv_hint`, `ok`, `exit_code`, `error_code`, `error_reason`, `actor`, `session`, `harness`, `olor_version` (`src/telemetry.rs:31-63`). Kinds are command, help, version and parse_error (`telemetry.rs:40-51`). Telemetry is local, enabled unless explicitly opted out, content-free by contract, best-effort, and never affects command result (`telemetry.rs:1-20, 247-272`). It omits titles, descriptions, reasons, paths, URLs, references, inline text, idempotency keys and raw error messages; `actor/session/ harness` remain advisory identifiers and may still be identifying.

`command` is a frozen CLI command ID. Events contain invocation duration and status; `gate` exit 10 is serialized as `ok:true, exit_code:10`, whereas `claim_fenced` is an error with `error_reason:"claim_fenced"`, `error_code:"conflict"`, exit 4. This is confirmed in CLI telemetry recording and gate result emission (`src/cli/mod.rs:1718-1780, 4532-4554`; `llms.txt`, “Machine contract”).

## 3. Capabilities, dependencies, assumptions and unknowns

### 3.1 Objective metrics computable now from schema v6 / events

| Measure | Source / valid interpretation | Limits |
|---|---|---|
| Attempts through first acceptance; attempts/attempt_number by stage/task | `attempts` joined to `stages`/`tasks`; count through minimum accepted attempt number | Only recorded Olor claims; include interrupted attempts separately |
| Review rejection rate | `rejected / (accepted + rejected)` by stage/task/reviewer; reviewable succeeded attempts are denominator | Excludes failed/blocked, pending, active; approver names are advisory, not authenticated |
| Submission/review latency; claim tenure | `reviewed_at_ms - submitted_at_ms`; `ended_at_ms - acquired_at_ms` | Wall-clock milliseconds; do not call these coding time or effort |
| Failed/blocked/interrupted attempts | `execution_outcome`, `interruption_reason`, task closure, stage required/revision | These are executor-submitted states, not test outcomes |
| Explicit stale recoveries / current stale claims | Historical `claims.end_reason='recovered'`; current open claims with `expires_at_ms < now` | Recoveries imply stale at action time; current stale count is a snapshot |
| Deferral/resume operation counts | `idempotency_keys.operation` for `stage.defer/resume`, `task.defer/resume` | Counts unique successful receipts, not replayed CLI invocations; use raw receipts cautiously |
| Current deferred population and age | `stage_deferrals`/`task_deferrals` timestamps and deadline | A resume deletes the current row; history needs receipts |
| Typed blockers and time to next attempt | `attempt_blockers` + `attempts` | `next attempt start - blocker recorded_at` is only a proxy; no explicit “unblocked” timestamp |
| Current finding disposition mix and creation/update volume | `findings.disposition`, `created_at_ms`, `updated_at_ms`, version | Not per-verifier, component, location, or historical resolution transition without receipt decoding |
| Evidence/waiver/artifact counts | `evidence`, `attempt_evidence_waivers`, `evidence_artifacts` | Presence is not proof of independent verification or evidence correctness |
| Task completion/failure/cancellation and active stage status | `task_closures`, stage snapshots, current `status` joins | Does not measure code quality or untracked work |
| Gate runnable-work count, CLI failure/error counts, command duration | `events.jsonl`; group by command/exit/error | Requires telemetry enabled and successful log writes; no task/repo/stage IDs in events |
| Fencing conflicts | `events.jsonl` where `error_reason='claim_fenced'` | Cannot be recovered from domain rows: failed transactions leave no success receipt |

The database also has repository remotes, HEAD/worktree metadata and hashes for attached evidence artifacts, but no commit history, per-attempt HEAD/dirty fingerprint, changed-file/LOC snapshot, component map, verifier definition/run, or test outcome. `worktrees.head_commit` is registration/inspection metadata, not an immutable attempt input (`schema.rs:223-249, 753-765`).

### 3.2 What Area C (Verifiers) and Area B (Code Intelligence) could add

Area C can make repeated failures, pass/fail oscillation, timeout/error rates, new/fixed/unchanged/reintroduced diagnostics, and verifier-specific baselines measurable—provided runs retain tool version, config fingerprint, exact input/scope fingerprint, outcome, timestamps and diagnostic identity. “Flaky” must compare runs on identical relevant inputs and compatible environment/config; different inputs are not evidence of nondeterminism. Absence means fixed only after a complete successful scan of the same scope, never after timeout, parse failure, unsupported or partial output.

Area B can join diagnostic `symbol_id`/component and dependency facts to locations, then ask whether failures concentrate in changed/affected components. It does not supply a valid denominator by itself: define component exposure (runs/checks/changed symbols) and preserve unresolved/unknown edges. Before/after analysis needs an explicit workflow/policy configuration fingerprint and comparable run populations. Existing `attempts.definition_revision` snapshots only stage definition metadata; it is not a policy or verifier config snapshot.

Minimal additional data should be verifier observations, not stored analytics:

1. `verifier_runs`: stable verifier key, verifier/tool version, config fingerprint,
   relevant-input/scope fingerprint, optional `attempt_id`/`worktree_id`, start/end, normalized outcome, and provenance (`executed_here` vs `imported`).
2. Per-run diagnostics: verifier-run ID, tool/rule ID, preserved SARIF partial
   fingerprints, repo-relative location, optional Area-B symbol ID, an `identity_method` plus algorithm version, and optional link to a human `finding_id`. Keep run occurrences separate; derived match/group status need not be persisted.
3. Only if workflow comparisons require it, a reference to one immutable
   policy/workflow config fingerprint/version. Do not copy policy text into each row.

No v7 field is needed for the v6 SQL-only measures. Do not add historical aggregate counters, activity points, changed-LOC estimates, verifier tables before Area C contract review, or a generalized analytics event table. Prefer normalizing SARIF / JUnit / compiler output in Area C and connecting findings explicitly rather than reusing title/description text as machine identity (RFC §6, §10).

### 3.3 Methodological assumptions and untested hypotheses

- Every denominator must name its population: review rejection among reviewed
  successes; attempts per accepted stage among stages that eventually accepted; verifier failures per compatible verifier run; gate exit 10 per observed gate call. Report excluded pending/active/failed/blocked/superseded/open cases.
- Tracked tasks, registered repos, enabled telemetry, optional gate hooks and
  voluntarily configured verifiers are selected samples. No record of an untracked commit is not a pass. Never generalize a tracked-task rate to all development.
- Survivorship bias arises if analysis reports only completed/accepted tasks. Keep
  failed, cancelled, superseded, deferred and still-open populations visible; treat still-open examples as right-censored for completion latency.
- `definition_required` and reviewer fields allow stratification, not proof that
  policy was mandatory/enforced globally. Compare mandatory and voluntary checks separately; adoption changes alter the sample as much as policy quality.
- Self-reported attempts, reasons, inline evidence, waiver statements and role labels
  are not machine-observed verifier results. Keep distinct evidence classes and never sum them as equivalent “verified” outcomes.
- Agent/developer productivity scores, rankings, LOC/hour, time-to-close targets or
  attempts-per-person invite Goodhart effects, pressure people to under-report work, punish complex tasks, and confuse task decomposition/adoption with output. RFC §8 explicitly excludes vanity tracking; do not build these.
- Hypothesis, not tested: a handful of workflow measures will be actionable to
  maintainers if shown with stable denominators and explicit exclusions. There is no user study or longitudinal Olorin dataset in this audit.

## 4. Alternatives: defer vs queries vs subsystem vs export

| Option | Scope and benefit | Cost / maintenance | Decision |
|---|---|---|---|
| (a) Defer until Area C | Keep execution core unchanged; answer current questions with reviewed SQL recipes; revisit once runs/diagnostics are real | Now: 0–2 engineering days for research/query docs (this report). Later: ~2–5 days for first reports after C schema stabilizes. Low ongoing burden | **Recommended** |
| (b) Built-in read-only `olor report` / `metrics` | Convenient v6 process counts and later v7 verifier joins; one-command output | ~3–7 engineering days now for command, semantics, tests and docs; more query/API compatibility obligations. High risk of implying quality conclusions from workflow proxies | Revisit after C; no command now |
| (c) Dedicated analytics subsystem | Scheduled rollups, comparison engine, identity resolver, retention and dashboards | ~4–8 engineer-weeks for a useful first version, then ongoing schema/identity/privacy maintenance; premature data model and duplicate state | Reject for current scope |
| (d) Export-only JSONL / read-only SQLite view | External DuckDB/SQLite analysis without Olorin choosing scores; reusable machine-readable data | ~3–8 engineering days for versioned projection/export, redaction contract, tests and docs; export itself can leak paths, actors or inline evidence | Possible after C, not a prerequisite |

Ranges assume one Rust engineer familiar with this repo, no UI, no external service, no formal identity accuracy target and tests/docs included. They are planning estimates, not measured project history. A read-only query requires bundled SQLite already present (`Cargo.toml:5-24`, `rusqlite` with `bundled`); that convenience does not justify shipping a metric with an invalid denominator. For immediate offline analysis, users can run the checked SQL below against a copied synthetic/test DB; never point these examples at another repo's state without read-only access and explicit privacy review.

## 5. Reproducible SQLite and JSONL experiments

**Fixture:** `/tmp/olorin-research/agent-5/experiment.py` rebuilds only that scratch directory. It initializes v6 with the compiled Olorin binary and a fresh Git fixture, creates repo/work/task/stages through Olorin, executes actual task/stage defer/resume, claim and stale recovery commands, and generates actual gate exit-10 and `claim_fenced` events. It directly inserts a few small synthetic historical attempt, blocker, finding and evidence rows into this disposable DB to create queryable examples. No IDs/paths from the user's real state DB are read or printed.

Re-run from the repository root (requires the built `target/debug/olor`):

```sh
python3 /tmp/olorin-research/agent-5/experiment.py
```

The script opens all analytics reads with SQLite URI `mode=ro` and `PRAGMA query_only=ON`. It asserts `PRAGMA user_version = 6` and 24 Olorin tables. `PRAGMA table_info` inventory is emitted in its JSON output. Its DDL came from the current binary's real `repo register` path; it does not create or touch `~/.local/state/olorin/olorin.sqlite3`.

The following parameterized SQL was executed against that schema (bind `?` to the synthetic stage/repository blob or `now_ms` as applicable):

```sql
-- Attempts up to and including the first accepted attempt.
SELECT s.title, COUNT(*) AS attempts_through_acceptance
FROM stages s JOIN attempts a ON a.stage_id=s.id
WHERE EXISTS (SELECT 1 FROM attempts x
              WHERE x.stage_id=s.id AND x.review_state='accepted')
  AND a.attempt_number <= (
    SELECT MIN(x.attempt_number) FROM attempts x
    WHERE x.stage_id=s.id AND x.review_state='accepted'
  )
GROUP BY s.id ORDER BY s.title;

-- Rejection rate among reviewable succeeded attempts only.
SELECT s.title, COUNT(*) AS reviewed,
       SUM(CASE WHEN a.review_state='rejected' THEN 1 ELSE 0 END) AS rejected,
       ROUND(1.0*SUM(CASE WHEN a.review_state='rejected' THEN 1 ELSE 0 END)/COUNT(*),3) AS rate
FROM attempts a JOIN stages s ON s.id=a.stage_id
WHERE a.review_state IN ('accepted','rejected')
GROUP BY s.id ORDER BY s.title;

-- Historical stale recoveries and currently expired open claims.
SELECT SUM(CASE WHEN end_reason='recovered' THEN 1 ELSE 0 END) AS recovered,
       SUM(CASE WHEN ended_at_ms IS NULL AND expires_at_ms < ? THEN 1 ELSE 0 END) AS currently_stale,
       COUNT(*) AS claims FROM claims;

-- Successful unique mutation receipts (not invocation/replay counts).
SELECT operation,COUNT(*) FROM idempotency_keys
WHERE operation IN ('stage.defer','stage.resume','task.defer','task.resume')
GROUP BY operation ORDER BY operation;

-- Time from typed blocker record to the next attempt starting (a proxy only).
SELECT b.class, MIN(next.started_at_ms)-b.recorded_at_ms AS ms_to_next_attempt_start
FROM attempt_blockers b JOIN attempts blocked ON blocked.id=b.attempt_id
LEFT JOIN attempts next ON next.stage_id=blocked.stage_id
 AND next.attempt_number>blocked.attempt_number
GROUP BY b.attempt_id;

-- Accepted submission-to-review latency, not coding duration.
SELECT s.title, a.reviewed_at_ms-a.submitted_at_ms AS ms
FROM attempts a JOIN stages s ON s.id=a.stage_id
WHERE a.review_state='accepted' ORDER BY s.title;

-- Current state only; not historical transition counts.
SELECT disposition,COUNT(*) FROM findings GROUP BY disposition ORDER BY disposition;

SELECT COUNT(*) FROM stage_deferrals WHERE until_ms IS NULL OR until_ms>?;
```

**Validated outputs** from the synthetic fixture:

```text
attempts through acceptance: blocked-stage=2, review-stage=2
review rejection: blocked-stage 0/1=0.000; review-stage 1/2=0.500
claims: recovered=1, currently_stale=0, total=6
deferral receipts: stage.defer=2, stage.resume=1, task.defer=1, task.resume=1
next attempt after external blocker: 12,000 ms (proxy, not proven unblock time)
accepted submit-to-review: 2,000 ms per accepted stage
current finding dispositions: deferred=1, dismissed=1, open=1, resolved=1
currently active stage deferrals: 1
```

Query plans were also run against the fixture:

```sql
EXPLAIN QUERY PLAN SELECT COUNT(*) FROM attempts WHERE stage_id=?;
EXPLAIN QUERY PLAN
  SELECT disposition,COUNT(*) FROM findings WHERE repository_id=? GROUP BY disposition;
```

SQLite returned `SEARCH attempts USING COVERING INDEX sqlite_autoindex_attempts_4 (stage_id=?)` and `SEARCH findings USING COVERING INDEX findings_repository_disposition (repository_id=?)`; both are indexed searches, not full scans. These are SQLite-version-specific plan descriptions, not a performance benchmark. A full attempt-history scan by outcome and an operation-count scan of `idempotency_keys` have no dedicated analytics index; do not add indexes before a realistic workload demonstrates need.

Telemetry was parsed as JSONL using Python's standard `json` module, not treated as a JSON array or SQLite table:

```python
rows = [json.loads(line) for line in open(events_path) if line.strip()]
gate_10 = sum(e.get('command') == 'gate' and e.get('exit_code') == 10 for e in rows)
fenced = sum(e.get('error_reason') == 'claim_fenced' for e in rows)
```

Observed fixture: **2 events**, **1 gate exit 10** (`ok=true`, code 10), and **1 claim_fenced** (`stage.submit`, `ok=false`, `error_code=conflict`, exit 4). This verifies the event shape and count logic, not telemetry completeness, user adoption, aggregate rates or production behavior. The event stream is opt-out; missing events are unknown, not zero failures.

## 6. Finding identity, minimal fields, privacy and boundaries

### 6.1 Identity contract and false-merge / false-split exercise

Today `findings.id` identifies one manually created mutable record. Its title, description and optional work/task/stage/attempt origin are not machine diagnostic identity (`schema.rs:558-592`; `src/models.rs:1602-1628`). v6 cannot dedupe a repeated rule result across lines, renames, scans or repositories. Never use title text as a fingerprint; agent phrasing is unstable and may contain sensitive data.

For verifier output, separate (a) each diagnostic occurrence in a run, (b) a cross-run diagnostic identity, and (c) a human-owned Olorin finding. Preserve tool identity and provenance; attach a diagnostic to a human finding only through an explicit, auditable link. Candidate matching priority:

1. Primary: verifier key + stable rule ID + the producer's SARIF
   `partialFingerprints` (preserve fingerprint key/value and producer/version). Treat this as producer-local identity; SARIF does not guarantee every tool emits a rename-stable, version-stable fingerprint. Format reference: https://sarifweb.azurewebsites.net/ (also listed in RFC §13; not evidence of any particular adapter's stability).
2. Supporting evidence: an Area-B stable `symbol_id` plus language/rule namespace,
   and git rename mapping (`git diff -M`) for path continuity. These improve matching but are not identity proof: qualified symbol IDs often change on symbol/file rename; rename similarity can confuse copied or substantially rewritten files.
3. Fallback only: normalized syntax/snippet hash plus rule and bounded context. Store
   the method/version and report ambiguity. Identical clones, formatting, refactors, rule changes and generated code create both misses and mistaken merges.
4. `rule_id + path + line` is a location, not identity. It splits on line shifts and
   file moves; `rule_id + path` fixes line shifts but merges multiple instances of one rule in a file. Keep path/line/range as occurrence evidence, not the sole key.

To make the trade-off concrete, the following **hand-labelled 8-pair micro-fixture** has four “same issue across versions” pairs (line shift; file rename; symbol rename; rule-ID change) and four distinct-issue pairs (two call sites in one file; a reused location with the same normalized snippet but different cause; duplicate normalized snippets in different symbols; a copied file). Counts are a transparent illustration, not a measured precision claim about any tool:

| Candidate key | True matches | False splits (FN) | False merges (FP) | True negatives | Fixture precision / recall |
|---|---:|---:|---:|---:|---:|
| rule + path + line | 1/4 | 3 | 1 | 3 | 50% / 25% |
| rule + path | 2/4 | 2 | 3 | 1 | 40% / 50% |
| path-qualified symbol + rule | 1/4 | 3 | 2 | 2 | 33% / 25% |
| normalized snippet + rule | 3/4 | 1 | 4 | 0 | 43% / 75% |
| SARIF partial fingerprint | tool-specific | tool-specific | tool-specific | tool-specific | requires adapter corpus |

In this fixture, line+path misses line shift, file rename and rule change; path-only matches line/symbol movement but conflates distinct same-file occurrences; symbol key is brittle to rename and still conflates diagnostics in one symbol; snippet hash matches several moves but merges clones. Git rename tracking can rescue the file-move case, not line movement, causal changes or copies. Fingerprint quality cannot be quantified without naming and testing actual verifier versions. Favor precision: on an ambiguous match, retain two diagnostic IDs and mark “possibly related” rather than silently erasing a recurrence. Record matching method/version so improvements can be replayed over run history.

A “fixed” / “reintroduced” claim requires a complete successful scan, same relevant input scope/config, and stable identity. A timeout, malformed output, unsupported language, absent verifier or changed scope is **unknown**, not clean. For oscillation, compare same tool/config/input fingerprint; unlike inputs do not establish flakiness.

### 6.2 Minimal v7+ fields, retention and trust firewall

No analytics-specific v7 addition is needed for v6 measures. When Area C is ready, add only the normalized run and per-run diagnostic facts listed in §3.2; join `attempt_id`/`worktree_id` and optionally existing human `finding_id`, but do not copy current attempts/findings into a second analytics store. Area B may add optional symbol/component identity to diagnostic observations. Persist raw tool output only under explicit size/retention limits; otherwise preserve hashes and structured facts.

Observed trust today is caller-asserted: attempt outcomes, actors, review roles, `--reason`, `--inline` evidence and waiver explanations originate from CLI clients. The product documentation says names are advisory and there is no authentication or access control (`llms.txt`, “What Olorin is and is not”). Area C must label local execution vs imported report vs human/agent assertion; these are not equivalent truth classes. Local process observation is still not a cryptographic attestation.

Privacy and growth constraints:

- SQLite and `events.jsonl` are local by default, but local files can be backed up or
  synchronized. No network upload is part of this proposal. The telemetry log is append-only; the idempotency table retains successful write receipts; neither has a size/age bound in the inspected contract. Avoid adding per-run raw logs without an explicit retention/rotation plan. Do not prune authoritative attempts/findings as an implicit analytics side effect.
- Never export raw `canonical_git_common_dir`, worktree paths, branch/remotes, actor,
  session, harness, finding/task titles/descriptions, freeform reasons, URLs, evidence references/inline text/artifact URIs, receipt blobs or raw diagnostics by default. Even repo-relative paths, symbol names and SHA-256 artifact hashes can be identifying. Redact/aggregate locally; pseudonymize actors only within an explicit export scope, not with a global reusable hash.
- Reports must use a read-only connection and derived queries, not mutate lifecycle
  state. Any export needs opt-in, schema versioning, allowlisted fields, tests for redaction and an explicit user destination. Do not silently send analytics anywhere.
- Hard boundary: no conversation storage, embeddings, semantic search, memory,
  knowledge-base/RAG indexing, cross-repository identity graph, autonomous scoring or developer/agent productivity rankings. Analytics is a read-only view over facts.

## 7. Open questions, decision gates and next experiment

1. **Area C gate:** define `verifier_id`, version/config/input fingerprint, scope,
   outcome, provenance and output-completeness semantics before any recurring-failure metric. Which outputs are local execution vs imported assertions?
2. **Identity gate:** select one real adapter/tool and test its SARIF fingerprints on
   line shifts, file/symbol renames, duplicate diagnostics, rule upgrades, clean/fixed/ reintroduced findings and partial scans. Publish confusion counts and unknowns.
3. **Denominator gate:** for every proposed report, state its eligible run/stage
   population, exclusions, mandatory/voluntary status, time window and censoring rule. Do not ship a single headline “quality” or productivity score.
4. **Area B gate:** determine stable symbol/component identity and how unresolved or
   generated code is represented before component-concentration reporting.
5. **Privacy gate:** decide whether exports are needed at all; if so, specify fields,
   destination, explicit opt-in, retention and redaction test cases before implementing `olor export`.
6. **Product gate:** after C has data, ask a maintainer whether a recurring verifier
   report changes a real decision. If SQL plus export answers the need, do not create a dedicated analytics subsystem.

**Minimal next experiment:** once one Area-C adapter exists, produce a ten-diagnostic fixture with a frozen verifier version/config, repeat it on identical inputs, then exercise one line shift, one file rename, one symbol rename, one fix/reintroduction, one duplicate and one incomplete/timeout run. Compare exact SARIF matching against location, symbol and snippet fallbacks; count FP/FN against hand labels, verify that incomplete scans never mark findings fixed, and report results by verifier run/input fingerprint. Add no analytics table or command unless this experiment demonstrates a stable identity and a concrete maintainer decision that current SQL/export cannot answer.

**Verification record:** `python3 /tmp/olorin-research/agent-5/experiment.py` exited 0; v6/24-table assertions passed; 8 SQL queries returned the outputs above; both `EXPLAIN QUERY PLAN` statements returned indexed searches; actual telemetry produced one exit-10 and one `claim_fenced` event. No repository test suite was run; this is a bounded schema/query experiment, not an implementation change.
