# Phase 7 contract — Olorin v0.4

**Scope: the whole v0.4 surface.** This document freezes the v0.4 contract: schema v7, the four new entity identifiers, the `.olorin/config.toml` (`config_version = 1`) contract, immutable task policy snapshots with `task create --template` and `task policy refresh` (slice 1), `verify import`, adapters, policy evaluation, baselines, waivers and gate/review hooks (slice 2, §6), and the explicit `verify run` runner, Pi exit-6 surfacing, fingerprint properties and CI (slice 3, §7). The slices append as §6 and §7; they never fork this file.

Every statement below was read back from the merged slice-1 code (`src/storage/mod.rs`, `src/storage/schema.rs`, `src/ids.rs`, `src/config/mod.rs`, `src/models.rs`, `src/storage/task.rs`, `src/cli/mod.rs`). Where the frozen implementation plan states a rule, the rule is normative; the DDL block in §1.2 is reproduced verbatim from `V7_DDL`.

Slice-1 boundaries that other slices must preserve:

- No `verify` verb, no verifier spawn, no subprocess anywhere in slice 1.
- No reader of `verification_runs`, `verification_waivers`, `verification_baselines` in slice 1; the tables are created, validated and left empty.
- The gate (`status`/`gate`) keeps its read-only, no-hash, no-TOML behavior and its exact JSON.
- Zero-configuration repositories keep byte-identical receipts and results.

---

## 1. Frozen schema v7

### 1.1 Surface

| Item | Location | Value |
|---|---|---|
| `SCHEMA_VERSION` | `src/storage/mod.rs` | `7` |
| `V6_TABLES: [&str; 24]` | `src/storage/schema.rs` | the frozen v6 table list (today's former `OWNED_TABLES`) |
| `V7_DDL: &str` | `src/storage/schema.rs` | §1.2, verbatim |
| `V7_OBJECT_NAMES: [&str; 15]` | `src/storage/schema.rs` | §1.1 object list, DDL order |
| `OWNED_TABLES: [&str; 28]` | `src/storage/schema.rs` | the 24 v6 tables plus the four v7 tables, creation order |

The four new tables are `task_policy_snapshots`, `verification_runs`, `verification_waivers` and `verification_baselines`.

`V7_OBJECT_NAMES` (15 names, DDL order — tables and indexes interleaved exactly as the DDL creates them):

1. `task_policy_snapshots`
2. `task_policy_snapshots_config`
3. `task_policy_snapshots_source`
4. `verification_runs`
5. `verification_runs_repo_verifier`
6. `verification_runs_task`
7. `verification_runs_attempt`
8. `verification_runs_claim_generation`
9. `verification_runs_artifact_sha256`
10. `verification_runs_running`
11. `verification_waivers`
12. `verification_waivers_scope`
13. `verification_waivers_active_expiry`
14. `verification_baselines`
15. `verification_baselines_run`

### 1.2 Frozen DDL

The following block is the frozen schema-v7 addition and is byte-for-byte `V7_DDL` from `src/storage/schema.rs`. Any edit here is a contract change and must land together with the same edit in code.

```sql
CREATE TABLE task_policy_snapshots (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    task_id BLOB NOT NULL CHECK (typeof(task_id)='blob' AND length(task_id)=16) REFERENCES tasks(id) ON DELETE RESTRICT,
    revision INTEGER NOT NULL CHECK (revision > 0),
    config_digest TEXT NOT NULL CHECK (length(config_digest)=64 AND config_digest=lower(config_digest) AND config_digest NOT GLOB '*[^0-9a-f]*'),
    previous_config_digest TEXT CHECK (previous_config_digest IS NULL OR (length(previous_config_digest)=64 AND previous_config_digest=lower(previous_config_digest) AND previous_config_digest NOT GLOB '*[^0-9a-f]*')),
    source_path TEXT NOT NULL CHECK (length(source_path)>0),
    source_revision TEXT CHECK (source_revision IS NULL OR length(source_revision)>0),
    selected_template TEXT CHECK (selected_template IS NULL OR length(selected_template)>0),
    resolved_graph_json TEXT NOT NULL CHECK (json_valid(resolved_graph_json) AND json_type(resolved_graph_json)='object'),
    resolved_policy_json TEXT NOT NULL CHECK (json_valid(resolved_policy_json) AND json_type(resolved_policy_json)='object'),
    captured_at_ms INTEGER NOT NULL,
    captured_by_actor TEXT NOT NULL CHECK (length(captured_by_actor)>0),
    captured_by_session TEXT,
    captured_by_harness TEXT,
    refresh_reason TEXT CHECK (refresh_reason IS NULL OR length(refresh_reason)>0),
    UNIQUE (task_id, revision)
) STRICT;
CREATE INDEX task_policy_snapshots_config ON task_policy_snapshots (config_digest, captured_at_ms);
CREATE INDEX task_policy_snapshots_source ON task_policy_snapshots (source_path, captured_at_ms);

CREATE TABLE verification_runs (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    repository_id BLOB NOT NULL CHECK (typeof(repository_id)='blob' AND length(repository_id)=16) REFERENCES repositories(id) ON DELETE RESTRICT,
    worktree_id BLOB CHECK (worktree_id IS NULL OR (typeof(worktree_id)='blob' AND length(worktree_id)=16)) REFERENCES worktrees(id) ON DELETE RESTRICT,
    verifier_key TEXT NOT NULL CHECK (length(verifier_key)>0),
    verifier_revision INTEGER NOT NULL CHECK (verifier_revision>0),
    definition_sha256 TEXT NOT NULL CHECK (length(definition_sha256)=64 AND definition_sha256=lower(definition_sha256) AND definition_sha256 NOT GLOB '*[^0-9a-f]*'),
    tool_version TEXT CHECK (tool_version IS NULL OR length(tool_version)>0),
    adapter_version TEXT NOT NULL CHECK (length(adapter_version)>0),
    task_id BLOB CHECK (task_id IS NULL OR (typeof(task_id)='blob' AND length(task_id)=16)) REFERENCES tasks(id) ON DELETE RESTRICT,
    stage_id BLOB CHECK (stage_id IS NULL OR (typeof(stage_id)='blob' AND length(stage_id)=16)),
    attempt_id BLOB CHECK (attempt_id IS NULL OR (typeof(attempt_id)='blob' AND length(attempt_id)=16)),
    claim_id BLOB CHECK (claim_id IS NULL OR (typeof(claim_id)='blob' AND length(claim_id)=16)) REFERENCES claims(id) ON DELETE RESTRICT,
    generation INTEGER CHECK (generation IS NULL OR generation>0),
    policy_snapshot_revision INTEGER CHECK (policy_snapshot_revision IS NULL OR policy_snapshot_revision>0),
    provenance TEXT NOT NULL CHECK (provenance IN ('observed_by_olor','imported_report','agent_assertion')),
    freshness_mode TEXT NOT NULL CHECK (freshness_mode IN ('pre_post_hash','point_in_time_import')),
    verification_class TEXT NOT NULL CHECK (verification_class IN ('command','trace_match','bounded_check','exhaustive_model','inductive_proof')),
    exploration_complete INTEGER CHECK (exploration_complete IS NULL OR exploration_complete IN (0,1)),
    lifecycle TEXT NOT NULL CHECK (lifecycle IN ('running','finished')),
    outcome TEXT CHECK (outcome IS NULL OR outcome IN ('passed','failed','execution_error','timeout','unsupported','skipped')),
    eligibility TEXT CHECK (eligibility IS NULL OR eligibility IN ('valid','stale','stale_fence','ineligible')),
    complete INTEGER NOT NULL DEFAULT 0 CHECK (complete IN (0,1)),
    scope_declared INTEGER NOT NULL DEFAULT 0 CHECK (scope_declared IN (0,1)),
    scope_complete INTEGER NOT NULL DEFAULT 0 CHECK (scope_complete IN (0,1)),
    reusable INTEGER NOT NULL DEFAULT 0 CHECK (reusable IN (0,1)),
    started_at_ms INTEGER NOT NULL,
    finished_at_ms INTEGER,
    duration_ms INTEGER CHECK (duration_ms IS NULL OR duration_ms>=0),
    pre_fingerprint TEXT CHECK (pre_fingerprint IS NULL OR (length(pre_fingerprint)=64 AND pre_fingerprint=lower(pre_fingerprint) AND pre_fingerprint NOT GLOB '*[^0-9a-f]*')),
    post_fingerprint TEXT CHECK (post_fingerprint IS NULL OR (length(post_fingerprint)=64 AND post_fingerprint=lower(post_fingerprint) AND post_fingerprint NOT GLOB '*[^0-9a-f]*')),
    input_scope_digest TEXT CHECK (input_scope_digest IS NULL OR (length(input_scope_digest)=64 AND input_scope_digest=lower(input_scope_digest) AND input_scope_digest NOT GLOB '*[^0-9a-f]*')),
    errors INTEGER NOT NULL DEFAULT 0 CHECK (errors>=0),
    warnings INTEGER NOT NULL DEFAULT 0 CHECK (warnings>=0),
    notes INTEGER NOT NULL DEFAULT 0 CHECK (notes>=0),
    policy_verdict TEXT NOT NULL DEFAULT 'not_evaluated' CHECK (policy_verdict IN ('not_evaluated','pass','fail','advisory')),
    reason TEXT CHECK (reason IS NULL OR length(reason)>0),
    artifact_uri TEXT CHECK (artifact_uri IS NULL OR length(artifact_uri)>0),
    artifact_sha256 TEXT CHECK (artifact_sha256 IS NULL OR (length(artifact_sha256)=64 AND artifact_sha256=lower(artifact_sha256) AND artifact_sha256 NOT GLOB '*[^0-9a-f]*')),
    artifact_bytes INTEGER CHECK (artifact_bytes IS NULL OR artifact_bytes>=0),
    artifact_refs_json TEXT CHECK (artifact_refs_json IS NULL OR (json_valid(artifact_refs_json) AND json_type(artifact_refs_json)='array')),
    bounds_json TEXT CHECK (bounds_json IS NULL OR json_valid(bounds_json)),
    assumptions_json TEXT CHECK (assumptions_json IS NULL OR json_valid(assumptions_json)),
    counterexamples_json TEXT CHECK (counterexamples_json IS NULL OR json_valid(counterexamples_json)),
    runner_pid INTEGER CHECK (runner_pid IS NULL OR runner_pid>0),
    runner_start_token TEXT CHECK (runner_start_token IS NULL OR length(runner_start_token)>0),
    exit_code INTEGER,
    signal INTEGER CHECK (signal IS NULL OR signal>0),
    FOREIGN KEY (task_id, stage_id) REFERENCES stages(task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, stage_id, attempt_id) REFERENCES attempts(task_id, stage_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, policy_snapshot_revision) REFERENCES task_policy_snapshots(task_id, revision) ON DELETE RESTRICT,
    CHECK ((stage_id IS NULL) OR task_id IS NOT NULL),
    CHECK ((attempt_id IS NULL) OR (task_id IS NOT NULL AND stage_id IS NOT NULL)),
    CHECK ((claim_id IS NULL AND generation IS NULL) OR (claim_id IS NOT NULL AND generation IS NOT NULL AND task_id IS NOT NULL AND stage_id IS NOT NULL AND attempt_id IS NOT NULL)),
    CHECK (policy_snapshot_revision IS NULL OR task_id IS NOT NULL),
    CHECK ((artifact_uri IS NULL AND artifact_sha256 IS NULL AND artifact_bytes IS NULL) OR (artifact_uri IS NOT NULL AND artifact_sha256 IS NOT NULL AND artifact_bytes IS NOT NULL)),
    CHECK ((lifecycle='running' AND finished_at_ms IS NULL AND duration_ms IS NULL AND outcome IS NULL AND eligibility IS NULL AND complete=0)
        OR (lifecycle='finished' AND finished_at_ms IS NOT NULL AND duration_ms IS NOT NULL AND outcome IS NOT NULL AND eligibility IS NOT NULL AND finished_at_ms>=started_at_ms)),
    CHECK (eligibility IS NOT 'valid' OR (lifecycle='finished' AND complete=1 AND scope_complete=1 AND outcome IN ('passed','failed') AND input_scope_digest IS NOT NULL AND pre_fingerprint IS NOT NULL AND post_fingerprint IS NOT NULL AND pre_fingerprint=post_fingerprint)),
    CHECK (reusable=0 OR (scope_declared=1 AND scope_complete=1 AND complete=1 AND eligibility='valid'))
) STRICT;
CREATE INDEX verification_runs_repo_verifier ON verification_runs (repository_id, verifier_key, started_at_ms DESC, id);
CREATE INDEX verification_runs_task ON verification_runs (task_id, stage_id, started_at_ms DESC) WHERE task_id IS NOT NULL;
CREATE INDEX verification_runs_attempt ON verification_runs (attempt_id, started_at_ms DESC) WHERE attempt_id IS NOT NULL;
CREATE INDEX verification_runs_claim_generation ON verification_runs (claim_id, generation) WHERE claim_id IS NOT NULL;
CREATE INDEX verification_runs_artifact_sha256 ON verification_runs (artifact_sha256) WHERE artifact_sha256 IS NOT NULL;
CREATE INDEX verification_runs_running ON verification_runs (started_at_ms) WHERE lifecycle='running';

CREATE TABLE verification_waivers (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    repository_id BLOB NOT NULL CHECK (typeof(repository_id)='blob' AND length(repository_id)=16) REFERENCES repositories(id) ON DELETE RESTRICT,
    task_id BLOB NOT NULL CHECK (typeof(task_id)='blob' AND length(task_id)=16) REFERENCES tasks(id) ON DELETE RESTRICT,
    stage_id BLOB CHECK (stage_id IS NULL OR (typeof(stage_id)='blob' AND length(stage_id)=16)),
    verifier_key TEXT NOT NULL CHECK (length(verifier_key)>0),
    scope_key TEXT NOT NULL CHECK (length(scope_key)>0),
    diagnostic_identity TEXT CHECK (diagnostic_identity IS NULL OR length(diagnostic_identity)>0),
    config_rule_digest TEXT NOT NULL CHECK (length(config_rule_digest)=64 AND config_rule_digest=lower(config_rule_digest) AND config_rule_digest NOT GLOB '*[^0-9a-f]*'),
    reason TEXT NOT NULL CHECK (length(reason)>0),
    granted_by_actor TEXT NOT NULL CHECK (length(granted_by_actor)>0),
    granted_by_session TEXT,
    granted_by_harness TEXT,
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER,
    permanent INTEGER NOT NULL CHECK (permanent IN (0,1)),
    revoked_at_ms INTEGER,
    revoked_by_actor TEXT CHECK (revoked_by_actor IS NULL OR length(revoked_by_actor)>0),
    revoked_by_session TEXT,
    revoked_by_harness TEXT,
    revoke_reason TEXT CHECK (revoke_reason IS NULL OR length(revoke_reason)>0),
    FOREIGN KEY (task_id, stage_id) REFERENCES stages(task_id, id) ON DELETE RESTRICT,
    CHECK ((permanent=1 AND expires_at_ms IS NULL) OR (permanent=0 AND expires_at_ms IS NOT NULL AND expires_at_ms>created_at_ms)),
    CHECK ((revoked_at_ms IS NULL AND revoked_by_actor IS NULL AND revoked_by_session IS NULL AND revoked_by_harness IS NULL AND revoke_reason IS NULL)
        OR (revoked_at_ms IS NOT NULL AND revoked_at_ms>=created_at_ms AND revoked_by_actor IS NOT NULL AND revoke_reason IS NOT NULL AND length(revoke_reason)>0))
) STRICT;
CREATE INDEX verification_waivers_scope ON verification_waivers (repository_id, verifier_key, task_id, stage_id, diagnostic_identity, expires_at_ms);
CREATE INDEX verification_waivers_active_expiry ON verification_waivers (expires_at_ms) WHERE revoked_at_ms IS NULL AND permanent=0;

CREATE TABLE verification_baselines (
    id BLOB NOT NULL PRIMARY KEY CHECK (typeof(id)='blob' AND length(id)=16),
    repository_id BLOB NOT NULL CHECK (typeof(repository_id)='blob' AND length(repository_id)=16) REFERENCES repositories(id) ON DELETE RESTRICT,
    verifier_key TEXT NOT NULL CHECK (length(verifier_key)>0),
    definition_sha256 TEXT NOT NULL CHECK (length(definition_sha256)=64 AND definition_sha256=lower(definition_sha256) AND definition_sha256 NOT GLOB '*[^0-9a-f]*'),
    input_scope_digest TEXT NOT NULL CHECK (length(input_scope_digest)=64 AND input_scope_digest=lower(input_scope_digest) AND input_scope_digest NOT GLOB '*[^0-9a-f]*'),
    revision INTEGER NOT NULL CHECK (revision > 0),
    run_id BLOB NOT NULL CHECK (typeof(run_id)='blob' AND length(run_id)=16) REFERENCES verification_runs(id) ON DELETE RESTRICT,
    reason TEXT NOT NULL CHECK (length(reason)>0),
    set_at_ms INTEGER NOT NULL,
    set_by_actor TEXT NOT NULL CHECK (length(set_by_actor)>0),
    set_by_session TEXT,
    set_by_harness TEXT,
    UNIQUE (repository_id, verifier_key, definition_sha256, input_scope_digest, revision)
) STRICT;
CREATE INDEX verification_baselines_run ON verification_baselines (run_id);
```

### 1.3 Structural invariants

- **Additive only**: zero `ALTER TABLE`, zero backfill, zero trigger, zero rewritten legacy row. v7 consists of `CREATE TABLE`/`CREATE INDEX` statements only.
- **`STRICT`**: all four tables are `STRICT`; column affinity never coerces an id, digest or enum into another type.
- **16-byte BLOB ids**: every id column carries `CHECK (typeof(col)='blob' AND length(col)=16)`; nullable ids carry the same check behind `col IS NULL OR`.
- **Lowercase hex digests**: every digest column is `length=64 AND lower(...) AND NOT GLOB '*[^0-9a-f]*'`.
- **`ON DELETE RESTRICT`**: every foreign key is restrictive. `verification_waivers` and `verification_runs` reference stages through the composite `stages(task_id,id)` shape, and `verification_runs` additionally references attempts through `attempts(task_id,stage_id,id)`; a policy snapshot is referenced by `(task_id, policy_snapshot_revision)` → `task_policy_snapshots(task_id, revision)`.
- **JSON shape checks**: `resolved_graph_json` and `resolved_policy_json` must be JSON **objects**; `artifact_refs_json` must be a JSON **array**; `bounds_json`/`assumptions_json`/`counterexamples_json` are merely `json_valid`.
- **Object-name collision refusal**: collision detection compares owned object names only (tables and indexes, never data); the v7 refusal list is exactly the 15 names above.

### 1.4 Semantic freezes

Frozen enum sets, from the DDL `CHECK`s:

| Column | Allowed values | Invariant |
|---|---|---|
| `verification_runs.lifecycle` | `running`, `finished` | `running` ⇒ `finished_at_ms`, `duration_ms`, `outcome`, `eligibility` all NULL and `complete=0`; `finished` ⇒ all four present and `finished_at_ms >= started_at_ms` |
| `verification_runs.outcome` | `passed`, `failed`, `execution_error`, `timeout`, `unsupported`, `skipped` (or NULL while running) | **no `waived` member**; a waiver is a policy-evaluation result in S2, never a fabricated run row |
| `verification_runs.eligibility` | `valid`, `stale`, `stale_fence`, `ineligible` (or NULL while running) | `valid` ⇔ finished + `complete=1` + `scope_complete=1` + `outcome IN ('passed','failed')` + non-null `input_scope_digest` + non-null and **equal** `pre_fingerprint`/`post_fingerprint` |
| `verification_runs.policy_verdict` | `not_evaluated` (default), `pass`, `fail`, `advisory` | a complete diagnostic scan with legacy findings is `outcome='passed'`, `eligibility='valid'`, and may still carry `policy_verdict='fail'` |
| `verification_runs.provenance` | `observed_by_olor`, `imported_report`, `agent_assertion` | allowedness is decided per snapshotted rule in S2 |
| `verification_runs.freshness_mode` | `pre_post_hash`, `point_in_time_import` | `pre_post_hash` for local runs (pre and post computed separately); `point_in_time_import` for imports (both set to the observed import fingerprint); no snapshot-isolation claim |
| `verification_runs.verification_class` | `command`, `trace_match`, `bounded_check`, `exhaustive_model`, `inductive_proof` | strict rank `0/1/2/3/4`; satisfaction is only `run.rank() >= policy_min.rank()` |
| `task_policy_snapshots.revision` | integer `> 0`, `UNIQUE (task_id, revision)` | 1 at capture; `previous revision + 1` at each refresh |

`eligibility='valid'` means "complete, fresh observation", **not** "the tool passed": a complete failing test/build run is `outcome='failed', eligibility='valid'`.

Additional frozen rules:

- `reusable=1` requires `scope_declared=1 AND scope_complete=1 AND complete=1 AND eligibility='valid'`.
- The `(artifact_uri, artifact_sha256, artifact_bytes)` triple is all-or-nothing, and the rule applies **only** to the primary artifact; `artifact_refs_json` is a self-describing array of `{uri,sha256,bytes}` that may be non-null without a primary artifact (raw-exit observations, failed spawns, `verify assert`, stderr/formal sidecars).
- Exactly one `running → finished` update per run row, guarded `WHERE lifecycle='running'`.
- `verification_baselines` is append-only: never updated, never replaced. Latest = `MAX(revision)` for `(repository_id, verifier_key, definition_sha256, input_scope_digest)`. A task policy snapshot pins a baseline revision; `baseline set` affects future snapshots only (S2).
- `verification_waivers` binds `task_id` (not merely the repository), optional `stage_id` through the composite stages FK, an exact non-empty `scope_key`, an optional diagnostic identity, and the authorizing `config_rule_digest`. Expiry/revocation cross-checks are `CHECK`s, not application-only rules.
- `task_policy_snapshots.selected_template`/`source_revision`/`refresh_reason`/`previous_config_digest` are nullable; the first snapshot has `previous_config_digest=NULL`, `refresh_reason=NULL`.

### 1.5 Migration contract

`ensure_schema` keeps its single `BEGIN IMMEDIATE`: the version read, every ownership/collision check and all DDL run inside that one write transaction, and `PRAGMA user_version` is written **only after all DDL succeeded**, immediately before the single commit. Reading the version outside the lock would let a concurrent initialiser take a stale branch.

| `PRAGMA user_version` found | Behavior |
|---|---|
| `0` | Refuse if *any* object already exists (foreign schema, file untouched). Otherwise `V1_DDL` → `V2_DDL` → `V3_DDL` → `V4_DDL` → `V5_DDL` → `V6_DDL` → `V7_DDL`, then `user_version=7`. |
| `1..=5` | `ensure_tables_present(..., V{found}_TABLES)`; then `refuse_collision` for every later version's object list — including `V7_OBJECT_NAMES` with version `7` — **before any DDL**; then apply the missing `V(n+1)…V7` DDL in order. |
| `6` | `ensure_tables_present(..., &V6_TABLES)`; `refuse_collision(..., &V7_OBJECT_NAMES, 7)`; `apply_ddl(..., V7_DDL, "apply schema v7")`. |
| `7` (equal) | Verify all 28 `OWNED_TABLES` are present, commit, no-op. |
| `> 7` | `schema_too_new` (existing behavior). |

Additive and rollback guarantees:

- A DB at any version `0…6` reaches v7 with its legacy row counts unchanged; the migration never touches rows.
- Every failure (collision, unsupported version, missing table, failing DDL, SQLite error) rolls back the transaction, so neither objects nor `user_version` advance: the file is left exactly as it was before the attempt.
- Collision refusal is refusal *without change*: the colliding object is named in `details`, and no DDL runs.
- Reads never migrate: `ensure_schema` runs only from `open_read_write` and `migrate_only`. A read path opens read-only, classifies the version and reports the existing `migration_required`/`schema_too_new` error without touching the file.
- Concurrent initialisers converge: the second waiter observes the completed schema inside the lock and takes the `found == 7` no-op path.

---

## 2. Entity identifiers

`src/ids.rs` gains four `entity_id!` declarations next to the existing ones — same UUIDv7 generation, same prefix parse/display, same serde, same 16-byte BLOB conversion through the macro (no ad-hoc byte arrays):

```rust
entity_id!(PolicySnapshotId, "psnap_", "policy snapshot");
entity_id!(VerificationRunId, "vrun_", "verification run");
entity_id!(VerificationWaiverId, "vwaiv_", "verification waiver");
entity_id!(VerificationBaselineId, "vbase_", "verification baseline");
```

- Text forms appear in JSON, logs and CLI arguments; SQL literals never carry a text id.
- No id is ever declared in TOML. `.olorin/config.toml` has no id field.
- A snapshot's `revision` is an integer, independent of `PolicySnapshotId`.

---

## 3. `.olorin/config.toml` (`config_version = 1`)

### 3.1 Location and mode

- Exactly one path is read: `<root>/.olorin/config.toml`, where `<root>` is `--path` (default `.`). No parent directory lookup, no alternate filename, no environment override.
- Missing file ⇒ `configured=false`, `mode="ad_hoc"`; that is a success, not an error.
- Present-but-invalid file ⇒ hard `usage` (exit 2) with `details.field` and, for parser failures, `details.line`/`details.column`. There is no silent fallback, no partial acceptance, no "best effort" mode.
- `config validate`, `config effective` and `init` never open SQLite: a poisoned or unwritable `--db-path` cannot affect them, because the DB path is resolved only after they have produced their result.
- Module: `src/config/mod.rs`, exposed as `pub mod config` in `src/lib.rs`. All DTOs derive `Debug, Clone, PartialEq, Eq, Serialize, Deserialize`; `#[serde(deny_unknown_fields)]` is on **every** object, including vector elements; all maps/sets are `BTreeMap`/`BTreeSet` so resolution is deterministic.

### 3.2 Declaration shape and defaults

```text
ConfigFile { config_version: u32 = 1, workflow: WorkflowDefaults { default: Option<String> },
  roles: BTreeMap<String, RoleConfig { kind: human, description? }>,
  workflows: BTreeMap<String, WorkflowConfig { stages: Vec<StageGraphNodeSpec>,
      dependencies: Vec<StageGraphEdgeSpec>, summary?, policy: WorkflowPolicy }>,
  verifiers: BTreeMap<String, VerifierConfig>,
  waivers: WaiverConfig { allowed: Vec<AllowedWaiverRule> } }

WorkflowPolicy { required_verifiers: BTreeMap<stage_key, Vec<verifier_key>>,
  minimum_class: BTreeMap<verifier_key, VerificationClass>,
  require_exploration_complete: BTreeSet<verifier_key>,
  allow_import: BTreeSet<verifier_key>, allow_agent_assertion: BTreeSet<verifier_key>,
  allow_empty_scan: BTreeSet<verifier_key>, reuse: BTreeMap<verifier_key, none|unchanged_inputs>,
  review: Option<ReviewRequirement { mode, role, stage_key? }> }

VerifierConfig { revision=1, argv: Vec<String>, cwd=".", env_allowlist: Vec<String>,
  timeout_ms=120_000, max_output_bytes=1_048_576,
  protocol: raw_exit|sarif_21|cargo_json|go_test_json|junit_xml|custom_json,
  verification_class=command, require_complete=true, input_scope=["."], allow_shell=false,
  version_argv?, success_exit_codes=[0], stable_identity=false,
  baseline_policy: none|no_new_findings }

AllowedWaiverRule { verifier, stage?, scope? (exact scope_key; absent ⇒ any scope), diagnostic?,
  require_expiry=true, max_duration_ms?, allow_permanent=false }
```

`VerifierConfig` field order **is** the canonical JSON field order used by `definition_sha256`; it must not be reordered.

### 3.3 Strict parsing and deterministic validation order

Validation is deterministic, filesystem-only and DB-free; the same bytes always produce the same first failure.

1. Read the exact bytes; a non-UTF-8 file is `invalid_utf8` with `details.offset`.
2. Parse TOML; a parser failure reports `invalid_toml` with line/column.
3. `config_version` must equal `1`; otherwise `unsupported_config_version` with `details.config_version` and `details.supported_config_version`.
4. **Strict key walk against the schema first**, at every depth, including vector elements, so unknown keys report a stable field path (for example `verifiers.test.max_ouput_bytes`) instead of a serde message. `deny_unknown_fields` remains the second line of defense.
5. Decode into the typed model, then run semantic validation: names non-empty and free of control characters; every text field free of control characters; `[workflow].default`, when set, exists in `workflows`; every policy verifier/stage/role/waiver reference resolves; duplicate `success_exit_codes`, duplicate `env_allowlist` names and duplicate waiver references are rejected; empty or contradictory policies are rejected (for example a repository-root `"."` scope mixed with other `input_scope` entries).
6. Every workflow converts through the existing `stage_graph()` → `validate_stage_graph_spec` **before any DB open**. No alternate DAG validator exists or may be added.
7. Digest and snapshot identity are computed from the validated model and the raw bytes (§3.6).

### 3.4 Path rules (portable, lexical, no filesystem probing)

`cwd` and every `input_scope` entry pass the same lexical validation:

- reject empty values, control characters and NUL;
- reject a leading `/`, a leading drive root (`C:`), any backslash;
- reject any absolute, `.` or `..` component;
- `.` is accepted **only** as the whole root scope, and only as the sole `input_scope` entry;
- symlink containment is *not* a validation-time check; it is rechecked immediately before execution in slice 3.

### 3.5 Hard non-overridable bounds

| Field | Range / rule |
|---|---|
| `timeout_ms` | `1..=3_600_000`; outside ⇒ `out_of_bounds` with `details.range` |
| `max_output_bytes` | `1..=16_777_216`; outside ⇒ `out_of_bounds` with `details.range` |
| `argv` / `version_argv` | non-empty array of non-empty strings without control characters |
| `env_allowlist` | variable **names** only (`[A-Za-z0-9_]`), unique |
| `success_exit_codes` | non-empty, unique |
| `input_scope` | at least one entry; every entry passes §3.4 |
| `allow_shell` | opt-in only; accepted solely for a recognized `sh -c` / `/bin/sh -c` / `cmd /c` / `cmd.exe /c` argv form, and disclosed as a warning by `config validate` (`config effective` reports policy only, not verifier definitions). Execution stays argv-array in every case. |
| `require_complete = false` | never promotes an incomplete observation to a complete one (S2/S3 policy keeps the predicate) |

The ceilings are not configurable and not overridable by CLI flag, environment variable or per-invocation argument.

### 3.6 Identity and digest rules

| Digest | Definition |
|---|---|
| `config_digest` | `lowercase_hex(SHA256(exact file bytes))` — whitespace, comments and uncommitted edits are all inside the digest; never a Git commit id alone |
| `definition_sha256` | `SHA256(canonical JSON of (verifier_key, VerifierConfig))`, fixed field order, sorted maps, no maps/floats/non-string keys |
| `config_rule_digest` | `SHA256(canonical JSON of the one AllowedWaiverRule)` |
| `input_scope_digest` | `lowercase_hex(SHA256(canonical JSON of the sorted, de-duplicated, normalized input_scope path list))` — scope only, independent of the verifier definition; baselines key on both separately |

`env_allowlist` contributes names only; values never enter a digest. Anything not listed here is not part of a digest.

### 3.7 `config validate` and `config effective`

Both are pure reads of the declaration file, emit the standard success envelope (`{"schema_version":...,"ok":true,"command":...,"result":{...}}`), and never touch SQLite.

`config.validate` → `{configured, path, config_version, config_digest?, workflow_count, verifier_count, warnings[]}`. `config_digest` is omitted when no file exists; `warnings` currently reports each `allow_shell` verifier.

`config.effective` → `{configured, config_version, source, mode, config_digest?, source_path?, selected_template?, role_names[], stages[{key,required}], required_verifiers{stage:[keys]}, minimum_class{verifier:class}}`.

- Template selection: explicit `--template` wins; else `[workflow].default`; else none. `mode` is `template` when a workflow resolved, `ad_hoc` otherwise.
- `--template` with no declaration file is a `usage` error; an unknown template is `usage`/`unknown_template`.
- No declaration file at all → `{config_version:1, source:"none", mode:"ad_hoc", configured:false}` with no digest, no source path and no selected template.

### 3.8 `init --plan` and `init --apply`

`olor init` is one leaf with two exclusive modes; neither mode opens SQLite, and neither mode spawns a process.

- `init --plan` statically parses **only** `Cargo.toml`, `pyproject.toml`, `package.json`, `go.mod` and `Makefile` as data. It reads no other file, executes no build script, and detects no build-script marker. Result: `{observed[], proposals[], warnings[], source_files[], candidate_config, diff}`. When a declaration file already exists the plan proposes no replacement (`proposals` empty, diff states the file is preserved) and adds a warning saying so.
- `init --apply` requires `--confirm`. The candidate is the built-in minimal declaration (`config_version = 1`); it is parsed and validated **before** any write, so an invalid candidate writes nothing. An existing file without `--force` is `conflict`/`config_already_exists`. The write is same-directory temp file plus atomic rename, creating `.olorin/` if needed, and produces `{applied, path, config_digest}` where `config_digest` is the digest of the bytes actually written.
- No other Olorin state is created by `init`: no database, no artifact root, no telemetry file.

### 3.9 Zero-configuration guarantee

With no `.olorin/config.toml`, `config validate`/`config effective` report the ad-hoc shapes above, `task create` selects no template and writes no snapshot row, and every pre-existing receipt and result keeps its exact wire bytes.

---

## 4. Immutable task policy snapshots

### 4.1 Capture

A template is selected when `--template <NAME>` is given or `[workflow].default` resolves; explicit wins. When no template resolves, nothing is captured and the task stays ad hoc.

The capture (`TaskPolicySnapshotCapture`) is built from the validated configuration, not from a digest alone:

- `config_digest` (raw bytes), `source_path` (`…/.olorin/config.toml`), `source_revision` (unset in slice 1), `selected_template`;
- `resolved_graph`: the complete resolved `StageGraphSpec`;
- `resolved_policy`: `{workflow, policy, roles, verifiers, waiver_rules, pinned_baselines, stage_keys}`, where `verifiers` maps each referenced key to `{key, revision, definition_sha256, input_scope_digest, config}`, `waiver_rules` is the applicable rules sorted by `config_rule_digest` so declaration order never matters, and `pinned_baselines` is empty in slice 1 (slice 2 fills it).

Persisted form: `resolved_graph_json` additionally stores the complete `stage_key → stage_id` mapping as `{"graph": <graph>, "stage_id_by_key": {<key>: <stage id>}}`, because `stages` keeps no key column. The mapping is therefore re-derivable on refresh and on `stage supersede` (§4.4).

Rows are written **inside** the task-create transaction (both the plain and the graph create paths), with `revision = 1`, `previous_config_digest = NULL`, `refresh_reason = NULL`, the actor/session/harness that created the task, and a new `psnap_` id. A failed create leaves no snapshot row.

### 4.2 Immutability

- `task_policy_snapshots` is insert-only: no `UPDATE`, no `DELETE`, no replace. A policy change is always a **new revision**.
- `(task_id, revision)` is unique; the revision counter is per task and starts at 1.
- Historical snapshots are never rewritten, so an older attempt keeps the exact policy it was evaluated under (slice 2) and a body of evidence stays interpretable after a configuration change.
- The latest snapshot of a task is read as `ORDER BY revision DESC LIMIT 1`.

### 4.3 `task create --template`

- `task create` gains `--template <NAME>` and `--path <DIR>` (default `.`) for declaration-file resolution.
- A selected template is mutually exclusive with `--simple`, `--claim`, `--lease-ms` and a supplied `--graph-file`/`--graph-json`; the combination is refused as a `usage` error before the database is opened.
- `--template` without a declaration file, and an unknown template, are `usage` errors before the database is opened.
- The workflow's stage graph becomes the created graph, so stage/stage-dependency creation is the existing graph path, unchanged.
- `task.create` gains an optional `policy_snapshot {id, revision, config_digest, selected_template}` field that is **omitted** when absent and never emitted as `{}`, so ad-hoc, `--simple`, `--claim` and explicit-graph receipts keep their exact old bytes. Both create paths encode the field into the canonical idempotency request bytes with the same omission rule.

### 4.4 `task policy refresh`

`TaskCommand::Policy::Refresh` — `task policy refresh <TASK> --expected-version <V> --reason <TEXT> --idempotency-key <KEY> --actor <NAME> [--template <NAME>] [--path <DIR>] [--session <S>] [--harness <H>]` — captures a new immutable revision.

Order of operations:

1. Parse the task id, expected version, idempotency key, actor/session/harness and reason.
2. Read and validate the declaration file, resolving the template exactly as in §4.3. Refresh requires a declaration file and a resolvable template (`--template` or `[workflow].default`); otherwise it is a `usage` error. Steps 1–2 happen before the database is opened, so a bad declaration or template never reaches SQLite.
3. Re-validate the capture shape (`config_digest` is lowercase 64-hex, `source_path` and `selected_template` non-empty, `resolved_policy` a JSON object), build the **canonical request bytes** (`operation`, actor, task id, expected version, reason, full capture) and take the idempotency receipt path first.
4. Inside one write transaction, in this order:
   - load the task (missing ⇒ `not_found`);
   - authorization: the actor must be the task owner or a task editor;
   - `expected_version` must equal the stored task version, else the existing version-conflict error;
   - the task must still be open (closed/deleted tasks refuse through the existing `invalid_transition` path);
   - **open-claim refusal**: `EXISTS (SELECT 1 FROM claims WHERE task_id=? AND ended_at_ms IS NULL)` ⇒ `invalid_transition` (exit 5) with `details.reason="task_has_open_claims"` and `details.task_id`. A claim that has ended never blocks a refresh.
   - read the previous snapshot `(revision, config_digest, resolved_graph_json)`; `revision = previous + 1` (1 when there is none), and carry `previous_config_digest` plus the supplied `reason` as `refresh_reason`;
   - re-derive `stage_id_by_key` for the new graph from the previous mapping and the task's existing stages: a key keeps its previous stage id when that stage still exists and is unused; otherwise a stage is matched only when its title is unique and unused; anything else is `conflict`/`template_graph_mismatch` with the offending `stage_key`. Stage rows are never created, deleted or renamed by refresh;
   - insert the new snapshot row and its `psnap_` id;
   - advance the task version by exactly one;
   - write the receipt and the outcome in the same commit.

Refusal and failure leave **no** snapshot row, **no** version bump and **no** receipt. A successful refresh therefore changes exactly three things: one new snapshot row, one task version increment, one receipt.

Replay: a repeat with the same idempotency key and the same canonical bytes returns the **original** outcome — same snapshot id, same revision, same `task_version`, same `previous_revision`/`captured_at_ms` — with no new row and no version bump. The same key with different canonical bytes is `conflict` (exit 4). The internal `replayed` marker is `#[serde(skip)]`, so replay reproduces the original JSON byte-for-byte.

Result shape (serialized fields of `TaskPolicyRefreshOutcome`):

```text
{ "task_id", "task_version", "previous_revision",
  "policy_snapshot": { "id", "revision", "config_digest", "selected_template" },
  "previous_config_digest", "captured_at_ms" }
```

`previous_revision` and `previous_config_digest` are `null` for a task that had no snapshot (only possible when the task was created ad hoc).

### 4.5 Read-back guarantees for slice 2 and slice 3

- A task's effective policy is the row with `MAX(revision)`; nothing in slice 1 makes an older row authoritative.
- Snapshot rows are the only place a resolved policy lives; the configuration file may change or disappear afterwards and the snapshot stays intact and readable.
- `stage supersede` (existing) and refresh both re-derive `stage_key → stage_id`; a snapshot is never edited to follow a stage rename.
- Slice 2 attaches runs to `policy_snapshot_revision` and refuses a run whose binding disagrees with the pinned snapshot.

---

## 5. Slice-1 verification contract

| Target | Cases | Command |
|---|---|---|
| `phase7_schema` | v0 and every v1…v6 fixture → v7 with identical legacy row counts; 28 tables / 15 objects; `STRICT` and FK policies; every enum/`CHECK` refusal; collision refusal without changes; injected-DDL rollback; concurrent initialisers converge | `cargo test --test phase7_schema` |
| `phase7_config` | strict unknown keys at every depth, version/ref/cycle/path tables, deterministic digests, poisoned `--db-path` proof | `cargo test --test phase7_config` |
| `phase7_init` | plan is static-only, no build-script marker executed, process spy, apply confirm/force/atomic, existing-file behavior, empty fixture | `cargo test --test phase7_init` |
| `phase7_policy` | revision-1 capture on both create paths, unchanged old receipt bytes, refresh/version/revision/previous-digest, open-claim refusal, replay | `cargo test --test phase7_policy` |
| `src/paths.rs`, `src/telemetry.rs` | artifact-root precedence/no-mkdir/platform roots; telemetry hint whitelist positives and adversarial unknowns | `cargo test --lib` |

Acceptance for the slice: `cargo test --test phase7_schema --test phase7_config --test phase7_init --test phase7_policy` and `make check` green, with the required assertions listed above. Negative evidence required: no `verify` leaf in `olor --help`, no verifier child process in any slice-1 verb, zero-config receipts and gate JSON unchanged.

---

## 6. Slice 2 — import, adapters, policy, baselines, waivers, hooks

Slice 2 adds only read/write paths over the frozen v7 tables. It does not modify §1–§5. `src/verify/runner.rs` and `verify run` remain slice 3.

### 6.1 Adapter contract

Every adapter receives untrusted bytes and returns a `NormalizedReport` that keeps outcome, completeness, invocation success, counts, empty-report, adapter warnings, producer/version, dialect, class, exploration completeness and bounded formal metadata **separate**. Shared ceilings are hard: 50 MiB per report/sidecar, 100 000 diagnostics, 64 KiB formal summary, duplicate JSON members rejected. A cap hit makes the report incomplete and the run `eligibility='ineligible'`; it can never be `passed`.

| Format | Framing / terminal truth | Clean observation requires | Never clean |
|---|---|---|---|
| SARIF 2.1.0 | object `version="2.1.0"`, nonempty `runs`, `results[]` | every relevant invocation `executionSuccessful=true`, complete parse, empty scan permitted by the snapshot | missing/false invocation, missing `results`, unknown `uriBaseId`, unsafe/escaping URI, path traversal |
| Cargo JSON | one JSON object per line, exactly one terminal `build-finished` | `success=true`, no unstructured bytes | missing/duplicate/conflicting terminal, malformed/truncated final line |
| Go `test -json` | NDJSON terminal `pass|fail|skip` per `(Package,Test)` and package | all observed packages/tests terminal, failed tests ⇒ `failed` | missing package terminal, contradictory duplicates, empty/noise stream |
| JUnit common v1 | well-formed XML, `testsuites`/`testsuite`/`testcase`, failure/error/skipped | complete document, consistent declared counts, empty only if permitted | DOCTYPE/entity, malformed/unsupported core, truncated |
| Raw exit | `--format exit --exit-code N` mapped through the definition | mapped success code, explicit exit present | missing exit status |
| Custom JSON | versioned envelope `schema_version:1`, typed `verification` object | valid enums, explicit outcome | unknown version/enum, invalid shape |

Malformed, truncated, unsupported and execution-error observations are **successful writes** (`ok:true`, exit 0) that persist their own outcome; they are never promoted to a pass.

### 6.2 Artifact layout and guardrails

`OLOR_ARTIFACT_DIR` wins; otherwise `<explicit --db-path parent>/olorin-artifacts/`, otherwise `<state_root>/olorin-artifacts/`. Resolution never creates a directory. A resolved root inside the repository worktree is `artifact_root_inside_worktree` (exit 2). Objects live at `<root>/<sha256[0..2]>/<sha256>`, URI `artifact://sha256/<sha256>`, files `0600`, directories `0700`; writes stream through SHA-256 to a same-filesystem temp file, `sync_all`, create the shard, then rename. Reusing a digest path requires byte count **and** SHA-256 verification; a mismatch is `artifact_digest_mismatch` (exit 6) and is never overwritten. `artifact_refs_json` contains pointers only (`{uri,sha256,bytes}`), never payload or diagnostics.

### 6.3 Identity and baselines

Stable identity precedence: SARIF `partialFingerprints`; else an explicitly declared stable identity with named producer/version. A rule+normalized path+line/range+message fallback is `low_confidence` advisory only. The four-state delta is `new|reintroduced|unchanged|fixed`; `new`/`reintroduced` require complete, artifact-verified intervening history. Missing or tampered history fails closed (`baseline_run_ineligible`). Blocking `no_new_findings` without stable identity is `identity_insufficient` and never writes a baseline.

Task create and `task policy refresh` resolve the latest (`MAX(revision)`) baseline per `(repository_id, verifier_key, definition_sha256, input_scope_digest)` from the creating worktree's Git context and persist it in `resolved_policy_json.pinned_baselines`; an unpinned legacy snapshot falls back to the latest revision resolved at preflight. `baseline set` never rewrites an existing snapshot.

`verification_baselines` is append-only. Baseline `N+1` is refused unless the candidate run is `finished`, `complete=1`, `eligibility='valid'`, `outcome='passed'`, has a present and verified artifact, a complete successful framing/terminal, and — for an empty report — a policy that permits the empty scan. The predicate deliberately does **not** require zero findings or `policy_verdict='pass'`: a complete successful scan with legacy findings can seed a baseline. Failed builds/tests, `executionSuccessful=false`, execution errors, timeouts, unsupported/skipped and truncated/malformed reports can never seed. `baseline set` affects future snapshots only.

`verify baseline show` returns the latest revision, or the pinned `--revision`; `verify baseline set` returns `{"verification_baseline": {..., "replayed": bool}}`.

### 6.4 Policy predicate (first failure wins)

Inputs are resolved **before** the write transaction; the transaction itself performs no hashing, parsing, artifact read, TOML read or subprocess spawn. Evaluation order:

1. Rule is required for the resolved stage key/ID and the snapshot revision matches.
2. Repository/worktree, verifier key, `definition_sha256`, adapter version, scope digest and pinned baseline revision match.
3. Provenance allowed by that exact snapshotted rule (`observed_by_olor`; `imported_report` only with explicit opt-in; `agent_assertion` only with explicit opt-in).
4. Run health: `lifecycle=finished`, `complete=1`, `eligibility='valid'`, required outcome, `policy_verdict='pass'`.
5. Class `>= min_class`, within the verifier ceiling, and `exploration_complete=Some(true)` when required.
6. Fresh binding: `run.post_fingerprint == current_input_fingerprint`, exact attempt/claim/generation/worktree; a different fence is allowed only with `reuse=unchanged_inputs` and `reusable=1`.
7. Baseline delta has no blocking `new`/`reintroduced` and stable identity is sufficient.
8. Otherwise an active waiver — repository + task + verifier + policy digest + exact scope/stage/diagnostic, unrevoked and unexpired — yields `waived` without fabricating a run. When no waiver candidate exists, the original predicate reason is reported.

Latest-run selection is `(started_at_ms,id)` under the exact attempt fence: an older pass never overrides a newer failure. Refusals are `invalid_transition` (exit 5) with `details.reason`, `details.verification[]` (verifier, run, digests, fingerprints, delta), `details.policy_snapshot_revision` and next actions.

### 6.5 Waivers

`waiver add` selects an `[[waivers.allowed]]` rule matching verifier + optional stage + optional exact scope + optional diagnostic identity, computes `config_rule_digest = SHA256(canonical JSON of that rule)` and persists it. A permanent waiver requires `allow_permanent=true`; expiry is required unless permanent, must be in the future, and must respect `max_duration_ms`. No matching rule is `waiver_not_allowed` (exit 5). Revocation stamps the row; grant history is preserved. `waiver list` defaults to active rows and includes revoked rows with `--include-revoked`.

### 6.6 CLI result shapes

- `verify import` / `verify assert`: `.result.verification_run` contains ids, binding, class, fingerprints, counts, policy verdict, baseline delta, artifact pointers and `replayed`.
- `verify list`: `.result` is the paged `verification_runs` list (`runs`, `next_cursor`); filters `--verifier`, `--stage`, `--attempt`, `--limit 1..=200`, `--cursor` are repository-scoped.
- `verify show`: `.result.verification_run`; bounded formal fields are already part of the persisted DTO and no raw diagnostics/payload are emitted.
- `verify baseline set|show`, `verify waiver add|revoke|list`: the corresponding `verification_baseline` / `verification_waiver` / paged waiver list.

A blocking `new`/`reintroduced` or identity-insufficient delta makes the imported run `policy_verdict=fail` even when the scan itself succeeded, so gate cannot disclose `satisfied` for a run whose submit/accept would refuse. Recorded `failed|timeout|unsupported|malformed|incomplete` imports return `ok:true` and exit 0.

### 6.7 Stage submit/accept hooks

`stage submit` and `stage accept` order is fixed:

1. Request/actor validation.
2. Canonical request bytes.
3. Read-only receipt replay check. A hit returns the original response without hashing; the same key with different canonical bytes is `conflict`.
4. Only when the latest snapshot requires verifiers: resolve the Git context from `--path` (default `.`), compute the current fingerprint with the **run's** freshness mode, SHA-verify artifact refs, load the latest attempt-fenced run, baseline delta and waivers.
5. `BEGIN IMMEDIATE`.
6. Preserve receipt → stage/task/open → claim fence → holder → lease → self-accept/owner → v6 evidence check → pure policy evaluation with the precomputed inputs → existing writes → receipt + outcome, one commit.

`--no-evidence` waives only the v6 evidence count and never enters the verifier branch. `stage reject` is never gated. `--self-accept` shares the same predicate. On `stage accept`, preflight path/fingerprint/artifact errors are captured and returned only **after** approver authorization and attempt validation pass. A refusal rolls back the evidence waiver, claim end, attempt update, closure and receipt.

### 6.8 Gate disclosure

`gate` joins the existing read-only snapshot: latest task policy, latest persisted run per required verifier and active waivers. It performs no hashing, TOML read, artifact read, verifier spawn, write or migration. Each open stage may carry `verification[]` with `{verifier_key,status,run_id,policy_snapshot_revision}` where status is `missing|failed|stale|waived|satisfied`. Any `missing`, `failed` or `stale` blocker forces `can_stop=false` (exit 10) and adds a reason clause. With no required verifiers the field is omitted, so zero-policy gate JSON is byte-identical to the pre-v0.4 output.

### 6.9 Slice-2 tests and acceptance

| Target | Cases |
|---|---|
| `phase7_import` | every adapter fixture, caps, duplicate keys, path traversal, empty/clean rules, artifact spill + tamper (`artifact_digest_mismatch`, exit 6) |
| `phase7_baseline` | append-only revisions, eligibility refusals leave bytes unchanged, 10-diagnostic mutation (9 unchanged / 1 fixed / 1 new), identity-insufficient |
| `phase7_waivers` | allowed-rule digest, scope/stage/identity matching, expiry/revocation, disclosure |
| `phase7_hooks` | submit refusal rollback, replay without hashing, stale/self-accept, accept withholding, reject ungated, process spy (no verifier spawn), zero-config gate JSON diff |
| `phase7_policy` | class floor/ceiling, provenance, exploration completeness, latest-run selection, waiver precedence |
| `verify_fingerprint` | determinism, staged/unstaged, untracked, symlink, deletion, mode/ignore edit, narrow scope |

Acceptance: `cargo test --test verify_fingerprint --test phase7_import --test phase7_policy --test phase7_baseline --test phase7_waivers --test phase7_hooks` and `make check` green.

## 7. Slice 3 — explicit runner, process lifecycle, properties and CI

Slice 3 adds no schema, table, column or migration: it consumes the frozen v7 rows from §2 and the read/write paths from §6. It does not modify §1–§6.

### 7.1 Trust Model B and the spawn boundary

`verify run` is the **only** verb that spawns a verifier. The caller who runs it is the authorizer. The runner is an observer/stamper, **not** a sandbox: the configured command runs with the caller's privileges, filesystem access and network access, and can do anything the caller could do. `verify import`, `verify assert`, `stage submit`, `stage accept`, `status` and `gate` may fingerprint and read persisted facts but never execute a verifier. `src/verify/runner.rs` is `pub(crate)`; `tests/verify_architecture.rs` asserts by source inspection that only the `Verify::Run` dispatch reaches it and that neither status module contains runner or fingerprint symbols, `std::process::Command` or TOML parsing.

### 7.2 Four runner guardrails

1. **Spawn only here.** No other command family constructs the runner or starts the child.
2. **argv only.** The declaration is a `Vec<OsString>`, never a shell string. `sh|bash|dash|zsh|ksh -c`, `cmd /c` and PowerShell `-Command`/`-c` are rejected (`shell_not_allowed`, exit 2) unless `allow_shell = true`, and even then only a recognized direct payload form is accepted (`invalid_shell_form`).
3. **Scrubbed environment and resolved binary.** The child starts from an empty environment (`env_clear()`) plus exactly the names in `env_allowlist`; values are never persisted in a run row, receipt, artifact pointer or error. `argv[0]` is resolved like a shell would resolve it and then canonicalized; `cwd` must be inside the canonical worktree. The optional `version_argv` probe is separately bounded to 5 s / 64 KiB, uses the same scrubbed environment, and its failure means "no tool version", never a failed run.
4. **Two hard bounds.** The wall clock is `timeout_ms` clamped to 1 ms…1 h (`MAX_TIMEOUT_MS`), never the declared value unbounded. stdout and stderr each have a two-thread drainer that reads to EOF and keeps at most `max_output_bytes`; excess bytes are discarded and set `truncated=true`. A truncated stream makes the run `execution_error` with reason `output_cap_exceeded`, never `passed`. There is no tokio or async runtime.

### 7.3 Process-tree cleanup and completion

POSIX uses `CommandExt::pre_exec` with only `libc::setpgid(0, 0)` (async-signal-safe) so the leader owns a new process group. The supervisor polls `try_wait()` every ~10 ms; on deadline or leader exit it sends `SIGTERM` to `-pgid`, waits 500 ms, sends `SIGKILL`, reaps the leader, joins both drainers, and tolerates `ESRCH`. Windows calls `CreateProcessW` with `CREATE_SUSPENDED` and `CREATE_UNICODE_ENVIRONMENT`, a mutable `lpCommandLine`, `STARTUPINFOEXW` + `EXTENDED_STARTUPINFO_PRESENT`, a `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` restricted to the three stdio pipe handles, assigns the process to a Job Object with `KILL_ON_JOB_CLOSE`, then `ResumeThread`. Completion is **leader exit and both pipe EOFs**: a leader that exits while a grandchild still holds a pipe keeps the run alive until the deadline, then the whole tree is killed.

### 7.4 Provisional lifecycle and receipts

`verify run` is two transactions around an unbounded execution:

1. **Resolve (outside every transaction):** config, repository/worktree/fence, canonical executable, `definition_sha256`, pre-fingerprint, optional reuse lookup (a candidate must be finished, complete, `passed`, `valid`, same definition/scope/post-fingerprint, with every artifact byte-verified). Shell/argv validation and a read-only receipt preflight happen before hashing.
2. **Reserve (short tx):** receipt lookup, canonical request validation, live claim-fence check, insert `lifecycle='running'` (`complete=0`, outcome/eligibility NULL, pre-fingerprint, digests, fence) and a provisional receipt pointing at the `vrun_…` id; commit.
3. **Stamp (immediately after spawn):** `runner_pid` and `runner_start_token` with `WHERE lifecycle='running'`, so a crash leaves fail-closed unknown liveness rather than a false orphan.
4. **Execute (no transaction):** spill stdout, stderr and the report to content-addressed artifacts.
5. **Finish (short tx):** re-read claim/snapshot; one guarded update to `finished` with outcome, eligibility, completeness, post-fingerprint, counts, artifacts, exit, signal and duration; `pre != post` ⇒ `stale`; changed/expired/transferred fence ⇒ `stale_fence`; cap/unparseable/missing artifact/incomplete scope ⇒ `ineligible`; a complete fresh failing run is `failed` + `valid`. Finalize the receipt atomically through `finalize_provisional_receipt(key, operation, request_bytes, response_json)`, which verifies the same key/operation/request bytes and replaces only `response_json` in the same transaction; `mutate_idempotent` is not used because it replays any existing receipt.

`VerifyRunOutcome` decodes both the provisional `running` payload and the final `finished` payload. A same-key retry re-reads the current row and reports it (`replayed=true`), never spawns or inserts. `running` rows are read-only ineligible. **Orphaned** is a derived view: `lifecycle=running` plus a recorded pid that is provably absent (`ESRCH`); unknown liveness fails closed (`orphaned=false`), and no read-side mutation, cleanup or state transition is performed.

### 7.5 `verify run` CLI

```text
olor verify run <VERIFIER_KEY> [--path <DIR>] [--repository <REPO_ID>]
                [--stage <STAGE_ID> --claim-id <CLAIM_ID> --generation <G>]
                [--no-reuse]
                --idempotency-key <KEY> --actor <NAME> [--session <ID>] [--harness <ID>]
```

The result is `.result.verification_run` (the same DTO as `verify show`) plus derived `replayed`, `reused` and `orphaned`. Recorded `failed`, `timeout` and `unsupported` runs are decisions, not CLI errors: `ok:true`, exit 0. Spawn/config/fence failures are usage or invalid-transition errors before a run exists; a process that starts and then fails is a recorded `execution_error`.

### 7.6 Pi exit-6 envelope

The Pi gate classifies `killed` first and keeps the exit-10 behavior byte-identical (hidden continuation message, at most two continuations, the third appends and stops). On exit code 6 it parses `.error.code`. Only `migration_required` (visible remediation: run `olor migrate`) and `schema_too_new` (upgrade the binary) produce a visible `custom_message` with `display:true, continue:false`, and neither increments the continuation counter. Malformed, missing or other codes, timeouts and a missing binary stay silent fail-open.

### 7.7 Slice-3 tests and acceptance

| Target | Cases |
|---|---|
| `tests/verify_runner.rs` | sentinel spawn spy; `SECRET_TOKEN` absent unless allowlisted; grandchild killed on timeout; held pipe still hits the deadline; stream cap ⇒ `execution_error` never `passed`; mid-run edit ⇒ `stale`; claim transfer ⇒ `stale_fence`; provisional row + same-key retry reports `orphaned` and never respawns |
| `tests/verify_architecture.rs` | no runner/fingerprint/Command/TOML in status or storage-status; every runner call site inside `fn verify_run`; one `Verify::Run` dispatch; runner stays private |
| `tests/gate_latency.rs` | warm-up + 100 samples; p95 < 50 ms reference and < 250 ms on a 50,000-file synthetic tree (5,000 on Windows), with the config directory removed |
| `tests/phase5_properties.rs` | six new Actions (`CreateTaskWithPolicySnapshot`, `RefreshTaskPolicy`, `ImportVerificationRun`, `GrantWaiver`, `RevokeWaiver`, `SetBaseline`) with success + refusal counters and per-action anti-vacuity; mutation tests prove each guard goes red |
| `tests/gate_cli.rs` / `scripts/check-gate.sh` | gate exit-0/exit-10 and no-write contract unchanged |

Acceptance: `cargo test --test verify_runner --test verify_architecture --test gate_latency --test phase5_properties` plus `make check`, `make gate-check`, `make llms-check` and `make install-check` green. The release workflow keeps all five targets, static checks for the two Linux musl artifacts, and a per-target signed size delta against the `b77f84be` baseline built on the same runner, toolchain and target with an isolated `CARGO_TARGET_DIR`, recorded in `$GITHUB_STEP_SUMMARY`.
