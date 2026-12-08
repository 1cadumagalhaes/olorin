//! Phase 5 — deterministic property-based and randomized state-machine coverage.
//!
//! Two tests:
//!
//! * [`dag_validation_is_permutation_invariant_and_reports_real_cycles`] drives
//!   the pure validator in `olorin::dag` over 500 deterministically generated
//!   acyclic graphs. It proves the returned order is a permutation of the
//!   distinct stages, respects every edge, is invariant under permutation of
//!   both inputs, and that every rejection (`cycle`, `self_dependency`,
//!   `duplicate_dependency`, `unknown_stage`) is exact.
//! * [`multi_actor_state_machine_preserves_invariants`] runs six fixed seeds of
//!   randomized multi-actor operations against a real SQLite database and
//!   re-checks a fixed set of invariants after **every** operation: claim and
//!   review uniqueness, monotonic attempt/claim counters, immutable attempt
//!   history, dependency ordering, terminal task closure, repo-aware workflow
//!   summary consistency and `PRAGMA foreign_key_check`.
//!
//! Everything is deterministic: randomness comes from a self-contained
//! SplitMix64 generator seeded with explicit constants, so a failure names the
//! seed and step that reproduce it exactly. No crate was added for this file.

#![deny(missing_debug_implementations)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use olorin::config::VerificationClass;
use olorin::dag::{self, DagError};
use olorin::error::{ErrorCode, OlorError};
use olorin::execution::{derive_claim_status, evaluate_stage_state};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::VerificationRunId;
use olorin::ids::VerificationWaiverId;
use olorin::ids::{AttemptId, FindingId, RepositoryId, StageId, TaskId, WorkItemId, WorktreeId};
use olorin::models::{
    AcceptAttemptRequest, ActorMetadata, AddEvidenceRequest, AddExternalRefRequest,
    AddFindingRequest, AddStageDependencyRequest, AddStageRequest,
    AppendVerificationBaselineRequest, AssignStageRequest, AttemptRecord, BindWorktreeRequest,
    ClaimRecord, ClaimStageRequest, CloseTaskRequest, CreateGraphTaskRequest,
    CreateSimpleClaimedTaskRequest, CreateTaskRequest, CreateWorkItemRequest, EditStageRequest,
    EvidenceTarget, ExternalRefTarget, FindingOrigin, GitLocation, GrantVerificationWaiverRequest,
    NewVerificationRun, PhysicalGitContext, RecordVerificationRunRequest, RecoverClaimRequest,
    RegisterRepositoryRequest, RegistrationOutcome, RejectAttemptRequest, ReleaseClaimRequest,
    RemoteRef, RemoveStageDependencyRequest, RemoveStageRequest, RenewClaimRequest,
    RepositoryWorkflowSummary, RevokeVerificationWaiverRequest, SetTaskApproverRequest,
    SetTaskEditorsRequest, StageApproverRequest, StageExecutionState, StageGraphNodeSpec,
    StageGraphSpec, SubmitAttemptRequest, SubmitOutcomeKind, SupersedeStageRequest,
    TaskClosureOutcomeKind, TaskDetail, TaskPolicyRefreshRequest, TaskPolicySnapshotCapture,
    TaskRecord, TransferClaimRequest, UnbindWorktreeRequest, UpdateFindingRequest,
    VerificationBaselineKey, VerificationEligibility, VerificationFreshnessMode,
    VerificationOutcome, VerificationProvenance, VerificationRunBinding, WorkflowStageCounts,
};
use olorin::storage::Database;
use olorin::time::{LeaseDuration, Timestamp};
use olorin::version::Version;
use rusqlite::{Connection, OpenFlags, params};

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 PRNG
// ---------------------------------------------------------------------------

/// Tiny self-contained SplitMix64 generator.
///
/// `next_u64` is the canonical SplitMix64 step, so the stream is stable across
/// platforms and compiler versions; that is what makes every seed/step pair in
/// this file a complete reproduction recipe.
#[derive(Debug, Clone)]
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform value in `[low, high)`. Requires `low < high`.
    fn gen_range(&mut self, low: u64, high: u64) -> u64 {
        assert!(
            low < high,
            "gen_range needs a non-empty range: [{low}, {high})"
        );
        low + self.next_u64() % (high - low)
    }

    /// True with roughly `percent` percent probability.
    fn percent(&mut self, percent: u64) -> bool {
        debug_assert!(percent <= 100);
        self.gen_range(0, 100) < percent
    }

    fn choose<'a, T>(&mut self, values: &'a [T]) -> Option<&'a T> {
        if values.is_empty() {
            return None;
        }
        Some(&values[self.gen_range(0, values.len() as u64) as usize])
    }

    fn pick_index(&mut self, len: usize) -> usize {
        assert!(len > 0, "pick_index needs at least one element");
        self.gen_range(0, len as u64) as usize
    }

    /// Fisher–Yates shuffle, so every permutation is reachable.
    fn shuffle<T>(&mut self, values: &mut [T]) {
        if values.len() < 2 {
            return;
        }
        for index in (1..values.len()).rev() {
            let swap = self.gen_range(0, index as u64 + 1) as usize;
            values.swap(index, swap);
        }
    }
}

fn blob16(seed: u64, index: u64) -> [u8; 16] {
    let mut rng = SplitMix64::new(seed ^ index.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let high = rng.next_u64();
    let low = rng.next_u64();
    let mut bytes = [0_u8; 16];
    bytes[..8].copy_from_slice(&high.to_be_bytes());
    bytes[8..].copy_from_slice(&low.to_be_bytes());
    bytes
}

fn stage_of(seed: u64, index: u64) -> StageId {
    StageId::from_blob(&blob16(seed, index)).expect("generated stage id is 16 bytes")
}

// ---------------------------------------------------------------------------
// Property 1 — randomized pure DAG validation
// ---------------------------------------------------------------------------

const DAG_CASES: u64 = 500;
const DAG_SEED_BASE: u64 = 0x0DA6_0000_0000_0001;

fn position(order: &[StageId], stage: StageId) -> Option<usize> {
    order.iter().position(|candidate| *candidate == stage)
}

fn distinct_stages(stages: &[StageId]) -> Vec<StageId> {
    let mut distinct = stages.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    distinct
}

fn assert_valid_order(
    order: &[StageId],
    stages: &[StageId],
    edges: &[(StageId, StageId)],
    context: &str,
) {
    let distinct = distinct_stages(stages);
    let mut listed = order.to_vec();
    listed.sort_unstable();
    listed.dedup();
    assert_eq!(
        listed.len(),
        order.len(),
        "{context}: the order must not repeat a stage"
    );
    assert_eq!(
        listed, distinct,
        "{context}: the order must be a permutation of the distinct stages"
    );
    for &(dependent, predecessor) in edges {
        let predecessor_position = position(order, predecessor)
            .unwrap_or_else(|| panic!("{context}: predecessor {predecessor} is missing"));
        let dependent_position = position(order, dependent)
            .unwrap_or_else(|| panic!("{context}: dependent {dependent} is missing"));
        assert!(
            predecessor_position < dependent_position,
            "{context}: predecessor {predecessor} must precede dependent {dependent}"
        );
    }
}

fn assert_real_cycle(path: &[StageId], supplied: &HashSet<(StageId, StageId)>, context: &str) {
    assert!(
        path.len() >= 3,
        "{context}: a cycle witness must contain at least one edge, got {path:?}"
    );
    assert_eq!(
        path.first(),
        path.last(),
        "{context}: the witness must close on itself, got {path:?}"
    );
    for window in path.windows(2) {
        let edge = (window[0], window[1]);
        assert!(
            supplied.contains(&edge),
            "{context}: witness step {edge:?} is not a real directed edge; witness {path:?}"
        );
    }
}

fn unseen_stage(rng: &mut SplitMix64, stages: &[StageId], salt: u64) -> StageId {
    loop {
        let candidate = stage_of(DAG_SEED_BASE ^ salt, rng.next_u64());
        if !stages.contains(&candidate) {
            return candidate;
        }
    }
}

#[test]
fn dag_validation_is_permutation_invariant_and_reports_real_cycles() {
    let mut longer_cycle_cases = 0_u64;

    for case in 0..DAG_CASES {
        let seed = DAG_SEED_BASE ^ case.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rng = SplitMix64::new(seed);
        let context = format!("dag seed={seed} case={case}");

        let count = rng.gen_range(0, 41) as usize;
        let stages: Vec<StageId> = (0..count as u64)
            .map(|index| stage_of(seed, index))
            .collect();

        // The hidden topological rank is the generation index: every edge runs
        // from a higher index to a lower one, so the generated graph is acyclic
        // by construction and every edge respects the rank.
        let mut edges: Vec<(StageId, StageId)> = Vec::new();
        for dependent in 1..count {
            for predecessor in 0..dependent {
                if rng.percent(13) {
                    edges.push((stages[dependent], stages[predecessor]));
                }
            }
        }

        // Duplicate vertex inputs must be collapsed, never rejected.
        let mut stage_inputs = stages.clone();
        for _ in 0..rng.gen_range(0, 4) {
            if let Some(duplicate) = rng.choose(&stages) {
                stage_inputs.push(*duplicate);
            }
        }

        let order = dag::validate(&stage_inputs, &edges)
            .unwrap_or_else(|error| panic!("{context}: acyclic graph rejected: {error:?}"));
        assert_valid_order(&order, &stage_inputs, &edges, &format!("{context} order"));
        assert_eq!(
            order.len(),
            distinct_stages(&stage_inputs).len(),
            "{context}: order must cover each distinct stage once"
        );

        // Permutation invariance of both inputs, twice with different shuffles.
        for round in 0..2_u64 {
            let mut shuffled_stages = stage_inputs.clone();
            let mut shuffled_edges = edges.clone();
            rng.shuffle(&mut shuffled_stages);
            rng.shuffle(&mut shuffled_edges);
            let repeat = dag::validate(&shuffled_stages, &shuffled_edges)
                .unwrap_or_else(|_| panic!("{context} round={round}: valid graph rejected"));
            assert_eq!(
                repeat, order,
                "{context} round={round}: shuffling stages and edges must not change the order"
            );
        }

        // A back-edge over one real edge closes a two-edge loop.
        if let Some(&(dependent, predecessor)) = rng.choose(&edges) {
            let mut with_back_edge = edges.clone();
            with_back_edge.push((predecessor, dependent));
            let supplied: HashSet<(StageId, StageId)> = with_back_edge.iter().copied().collect();
            match dag::validate(&stage_inputs, &with_back_edge) {
                Err(DagError::Cycle { path }) => {
                    assert_real_cycle(&path, &supplied, &format!("{context} two-edge cycle"));
                }
                other => panic!(
                    "{context}: back-edge must be a cycle error, got {}",
                    describe_result(&other)
                ),
            }
        }

        // A back-edge over a two-edge chain closes a longer loop.
        if !edges.is_empty() {
            let mut tried = 0_u64;
            'search: while tried < 48 {
                tried += 1;
                let first = edges[rng.pick_index(edges.len())];
                let second = edges[rng.pick_index(edges.len())];
                let (a, b) = first;
                let (b2, c) = second;
                if b != b2 || a == c {
                    continue;
                }
                let mut with_back_edge = edges.clone();
                with_back_edge.push((c, a));
                let supplied: HashSet<(StageId, StageId)> =
                    with_back_edge.iter().copied().collect();
                match dag::validate(&stage_inputs, &with_back_edge) {
                    Err(DagError::Cycle { path }) => {
                        assert_real_cycle(&path, &supplied, &format!("{context} chain cycle"));
                        if path.len() >= 4 {
                            longer_cycle_cases += 1;
                        }
                        break 'search;
                    }
                    other => panic!(
                        "{context}: chain back-edge must be a cycle error, got {}",
                        describe_result(&other)
                    ),
                }
            }
        }

        // Random self-edges are the dedicated variant.
        if let Some(stage) = rng.choose(&distinct_stages(&stage_inputs)).copied() {
            let mut with_self_edge = edges.clone();
            with_self_edge.push((stage, stage));
            match dag::validate(&stage_inputs, &with_self_edge) {
                Err(DagError::SelfDependency { stage: reported }) => assert_eq!(
                    reported, stage,
                    "{context}: self-dependency must name the offending stage"
                ),
                other => panic!(
                    "{context}: self-edge must be self_dependency, got {}",
                    describe_result(&other)
                ),
            }
        }

        // Duplicate edges are rejected, not silently deduplicated.
        if let Some(edge) = rng.choose(&edges).copied() {
            let mut with_duplicate = edges.clone();
            with_duplicate.push(edge);
            match dag::validate(&stage_inputs, &with_duplicate) {
                Err(DagError::DuplicateDependency { stage, depends_on }) => assert_eq!(
                    (stage, depends_on),
                    edge,
                    "{context}: duplicate_dependency must name the repeated edge"
                ),
                other => panic!(
                    "{context}: duplicate edge must be duplicate_dependency, got {}",
                    describe_result(&other)
                ),
            }
        }

        // Unknown endpoints, on either side of the edge.
        let unknown = unseen_stage(&mut rng, &stage_inputs, case);
        if let Some(known) = rng.choose(&distinct_stages(&stage_inputs)).copied() {
            match dag::validate(&stage_inputs, &[(known, unknown)]) {
                Err(DagError::UnknownStage { stage }) => assert_eq!(
                    stage, unknown,
                    "{context}: unknown predecessor must be reported"
                ),
                other => panic!(
                    "{context}: unknown predecessor must be unknown_stage, got {}",
                    describe_result(&other)
                ),
            }
            match dag::validate(&stage_inputs, &[(unknown, known)]) {
                Err(DagError::UnknownStage { stage }) => assert_eq!(
                    stage, unknown,
                    "{context}: unknown dependent must be reported"
                ),
                other => panic!(
                    "{context}: unknown dependent must be unknown_stage, got {}",
                    describe_result(&other)
                ),
            }
        }
    }

    // A three-stage triangle is the minimal *longer* ancestor back-edge: the
    // witness must walk real edges and close on itself.
    let triangle = [
        stage_of(DAG_SEED_BASE, 900),
        stage_of(DAG_SEED_BASE, 901),
        stage_of(DAG_SEED_BASE, 902),
    ];
    let triangle_edges = [
        (triangle[0], triangle[1]),
        (triangle[1], triangle[2]),
        (triangle[2], triangle[0]),
    ];
    let supplied: HashSet<(StageId, StageId)> = triangle_edges.iter().copied().collect();
    match dag::validate(&triangle, &triangle_edges) {
        Err(DagError::Cycle { path }) => {
            assert_eq!(
                path.len(),
                4,
                "dag seed={DAG_SEED_BASE}: a 3-stage triangle witness must have 4 entries, got {path:?}"
            );
            assert_real_cycle(&path, &supplied, "dag triangle");
            longer_cycle_cases += 1;
        }
        other => panic!(
            "dag seed={DAG_SEED_BASE}: triangle must be a cycle error, got {}",
            describe_result(&other)
        ),
    }
    assert!(
        longer_cycle_cases > 0,
        "dag seed={DAG_SEED_BASE}: a longer ancestor back-edge must be exercised at least once"
    );
    assert_eq!(
        dag::validate(&[], &[]).expect("the empty graph is valid"),
        Vec::new(),
        "dag seed={DAG_SEED_BASE}: an empty graph yields an empty order"
    );
}

fn describe_result(result: &Result<Vec<StageId>, DagError>) -> String {
    match result {
        Ok(order) => format!("Ok({} stages)", order.len()),
        Err(error) => format!("{error:?}"),
    }
}

// ---------------------------------------------------------------------------
// Property 2 — deterministic multi-actor stateful fuzzer
// ---------------------------------------------------------------------------

const OWNER: &str = "owner";
const EDITOR: &str = "editor1";
const APPROVER: &str = "approver1";
const WORKER1: &str = "worker1";
const WORKER2: &str = "worker2";
const OUTSIDER: &str = "outsider";

const FUZZ_SEEDS: [u64; 6] = [
    0x0505_0000_0000_0001,
    0x0505_0000_0000_0002,
    0x0505_0000_0000_0003,
    0x0505_0000_0000_0004,
    0x0505_0000_0000_0005,
    0x0505_0000_0000_0006,
];
const STEPS_PER_SEED: usize = 144;

fn actor(name: &str) -> ActorMetadata {
    ActorMetadata::parse(name, None, None).expect("actor names in this file are valid")
}

fn unique_key(seed: u64, tag: &str) -> IdempotencyKey {
    IdempotencyKey::parse(&format!("phase5-{seed:016x}-{tag}"))
        .expect("generated idempotency keys are valid")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(seed: u64) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "olorin-phase5-properties-{seed:016x}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create scratch directory");
        Self(path)
    }

    fn dir(&self) -> &Path {
        &self.0
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("state/olorin.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Sorted attempt ids, so every choice over the shadow map is order-stable.
fn sorted_attempt_ids(shadow: &Shadow) -> Vec<AttemptId> {
    let mut ids: Vec<Vec<u8>> = shadow.attempts.keys().cloned().collect();
    ids.sort();
    ids.into_iter()
        .map(|blob| AttemptId::from_blob(&blob).expect("shadow attempt ids are valid"))
        .collect()
}

fn random_actor(rng: &mut SplitMix64, allow_outsider: bool) -> String {
    let pool: &[&str] = if allow_outsider {
        &[OWNER, EDITOR, APPROVER, WORKER1, WORKER2, OUTSIDER]
    } else {
        &[OWNER, EDITOR, WORKER1, WORKER2]
    };
    (*rng.choose(pool).expect("actor pools are non-empty")).to_owned()
}

/// Immutable attempt columns captured the first time an attempt is observed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImmutableAttempt {
    id: Vec<u8>,
    task_id: Vec<u8>,
    stage_id: Vec<u8>,
    attempt_number: i64,
    claim_id: Vec<u8>,
    generation: i64,
    executor_actor: String,
    definition_revision: i64,
    definition_title: String,
    definition_description: Option<String>,
    definition_required: i64,
    started_at_ms: i64,
}

/// Attempt row fields that must never change after a terminal closure.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FrozenAttempt {
    id: Vec<u8>,
    attempt_number: i64,
    claim_id: Vec<u8>,
    generation: i64,
    lifecycle: String,
    execution_outcome: Option<String>,
    review_state: Option<String>,
    submitted_at_ms: Option<i64>,
    reviewed_at_ms: Option<i64>,
}

/// Claim row fields that must never change after a terminal closure.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FrozenClaim {
    id: Vec<u8>,
    stage_id: Vec<u8>,
    attempt_id: Vec<u8>,
    generation: i64,
    ended_at_ms: Option<i64>,
    end_reason: Option<String>,
}

#[derive(Debug, Clone)]
struct FrozenTask {
    version: i64,
    attempts: Vec<FrozenAttempt>,
    claims: Vec<FrozenClaim>,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
enum Replayable {
    AddStage(AddStageRequest),
    Claim(ClaimStageRequest),
    Bind(BindWorktreeRequest),
    Submit(SubmitAttemptRequest),
    Close(CloseTaskRequest),
    AddFinding(AddFindingRequest),
    UpdateFinding(UpdateFindingRequest),
    RefreshPolicy(TaskPolicyRefreshRequest),
    ImportRun(RecordVerificationRunRequest),
    GrantWaiver(GrantVerificationWaiverRequest),
    RevokeWaiver(RevokeVerificationWaiverRequest),
    SetBaseline(AppendVerificationBaselineRequest),
}

#[derive(Debug, Default)]
struct Stats {
    steps: usize,
    tasks_created: usize,
    stages_added: usize,
    claims: usize,
    renews: usize,
    releases: usize,
    recovers: usize,
    transfers: usize,
    submits: usize,
    accepts: usize,
    rejects: usize,
    self_accepts: usize,
    supersedes: usize,
    closures_completed: usize,
    closures_failed: usize,
    closures_cancelled: usize,
    findings_added: usize,
    findings_updated: usize,
    evidence_added: usize,
    refs_added: usize,
    deps_added: usize,
    binds: usize,
    unbinds: usize,
    replays: usize,
    dependency_refusals: usize,
    closed_mutations_refused: usize,
    findings_on_closed_repository: usize,
    snapshots_created: usize,
    policies_refreshed: usize,
    policy_refresh_refusals: usize,
    runs_imported: usize,
    run_import_refusals: usize,
    waivers_granted: usize,
    waiver_refusals: usize,
    waivers_revoked: usize,
    waiver_revoke_refusals: usize,
    baselines_set: usize,
    baseline_refusals: usize,
}

impl Stats {
    fn merge(&mut self, other: &Self) {
        self.steps += other.steps;
        self.tasks_created += other.tasks_created;
        self.stages_added += other.stages_added;
        self.claims += other.claims;
        self.renews += other.renews;
        self.releases += other.releases;
        self.recovers += other.recovers;
        self.transfers += other.transfers;
        self.submits += other.submits;
        self.accepts += other.accepts;
        self.rejects += other.rejects;
        self.self_accepts += other.self_accepts;
        self.supersedes += other.supersedes;
        self.closures_completed += other.closures_completed;
        self.closures_failed += other.closures_failed;
        self.closures_cancelled += other.closures_cancelled;
        self.findings_added += other.findings_added;
        self.findings_updated += other.findings_updated;
        self.evidence_added += other.evidence_added;
        self.refs_added += other.refs_added;
        self.deps_added += other.deps_added;
        self.binds += other.binds;
        self.unbinds += other.unbinds;
        self.replays += other.replays;
        self.dependency_refusals += other.dependency_refusals;
        self.closed_mutations_refused += other.closed_mutations_refused;
        self.findings_on_closed_repository += other.findings_on_closed_repository;
        self.snapshots_created += other.snapshots_created;
        self.policies_refreshed += other.policies_refreshed;
        self.policy_refresh_refusals += other.policy_refresh_refusals;
        self.runs_imported += other.runs_imported;
        self.run_import_refusals += other.run_import_refusals;
        self.waivers_granted += other.waivers_granted;
        self.waiver_refusals += other.waiver_refusals;
        self.waivers_revoked += other.waivers_revoked;
        self.waiver_revoke_refusals += other.waiver_revoke_refusals;
        self.baselines_set += other.baselines_set;
        self.baseline_refusals += other.baseline_refusals;
    }
}

struct Shadow {
    repos: Vec<RepositoryId>,
    worktrees: Vec<(RepositoryId, WorktreeId)>,
    work_items: Vec<WorkItemId>,
    work_item_repos: HashMap<WorkItemId, Vec<RepositoryId>>,
    tasks: Vec<TaskId>,
    task_owner: HashMap<TaskId, String>,
    task_editors: HashMap<TaskId, Vec<String>>,
    task_work_item: HashMap<TaskId, WorkItemId>,
    task_versions: HashMap<TaskId, i64>,
    stage_task: HashMap<StageId, TaskId>,
    stage_versions: HashMap<StageId, i64>,
    bindings: HashMap<WorktreeId, WorkItemId>,
    findings: Vec<FindingId>,
    finding_repo: HashMap<FindingId, RepositoryId>,
    finding_versions: HashMap<FindingId, i64>,
    closed: BTreeSet<TaskId>,
    frozen: HashMap<TaskId, FrozenTask>,
    attempts: HashMap<Vec<u8>, ImmutableAttempt>,
    snapshot_revisions: HashMap<TaskId, i64>,
    runs: Vec<VerificationRunId>,
    run_key: HashMap<VerificationRunId, (RepositoryId, String, String)>,
    waivers: Vec<VerificationWaiverId>,
    revoked_waivers: HashSet<VerificationWaiverId>,
    successes: Vec<Replayable>,
}

impl Shadow {
    fn new() -> Self {
        Self {
            repos: Vec::new(),
            worktrees: Vec::new(),
            work_items: Vec::new(),
            work_item_repos: HashMap::new(),
            tasks: Vec::new(),
            task_owner: HashMap::new(),
            task_editors: HashMap::new(),
            task_work_item: HashMap::new(),
            task_versions: HashMap::new(),
            stage_task: HashMap::new(),
            stage_versions: HashMap::new(),
            bindings: HashMap::new(),
            findings: Vec::new(),
            finding_repo: HashMap::new(),
            finding_versions: HashMap::new(),
            closed: BTreeSet::new(),
            frozen: HashMap::new(),
            attempts: HashMap::new(),
            snapshot_revisions: HashMap::new(),
            runs: Vec::new(),
            run_key: HashMap::new(),
            waivers: Vec::new(),
            revoked_waivers: HashSet::new(),
            successes: Vec::new(),
        }
    }

    fn closed_repositories(&self) -> BTreeSet<RepositoryId> {
        let mut repos = BTreeSet::new();
        for task in &self.closed {
            if let Some(work_item) = self.task_work_item.get(task)
                && let Some(associated) = self.work_item_repos.get(work_item)
            {
                repos.extend(associated.iter().copied());
            }
        }
        repos
    }
}

/// One task as read from the database at the start of a step.
#[derive(Debug)]
struct TaskView {
    detail: TaskDetail,
}

impl TaskView {
    fn open(&self) -> bool {
        self.detail.status.is_open()
    }

    fn summary(&self, stage: StageId) -> Option<&olorin::models::StageExecutionSummary> {
        self.detail
            .stage_states
            .iter()
            .find(|summary| summary.stage_id == stage)
    }
}

#[derive(Debug, Clone)]
enum Action {
    CreateWorkItem {
        repos: Vec<RepositoryId>,
    },
    CreateTask {
        work_item: WorkItemId,
    },
    CreateSimpleClaimedTask {
        work_item: WorkItemId,
    },
    SetEditors {
        task: TaskId,
        actor_name: String,
        conflicting: bool,
    },
    SetTaskApprover {
        task: TaskId,
        actor_name: String,
    },
    AddStage {
        task: TaskId,
        required: bool,
        actor_name: String,
    },
    EditStage {
        stage: StageId,
        actor_name: String,
    },
    SetStageApprover {
        stage: StageId,
        approver: Option<String>,
        actor_name: String,
    },
    RemoveStage {
        stage: StageId,
        actor_name: String,
    },
    AddDependency {
        stage: StageId,
        predecessor: StageId,
        actor_name: String,
    },
    RemoveDependency {
        stage: StageId,
        predecessor: StageId,
        actor_name: String,
    },
    Assign {
        stage: StageId,
        assignee: Option<String>,
        actor_name: String,
    },
    Supersede {
        stage: StageId,
        required: bool,
        actor_name: String,
    },
    Claim {
        stage: StageId,
        actor_name: String,
        lease_ms: Option<i64>,
        resume_blocked: bool,
    },
    Renew {
        stage: StageId,
        actor_name: String,
    },
    Release {
        stage: StageId,
        actor_name: String,
    },
    Recover {
        stage: StageId,
        actor_name: String,
    },
    Transfer {
        stage: StageId,
        actor_name: String,
        to_actor: String,
    },
    Submit {
        stage: StageId,
        actor_name: String,
        outcome: SubmitOutcomeKind,
        self_accept: bool,
        complete_task: bool,
    },
    Accept {
        stage: StageId,
        attempt: AttemptId,
        actor_name: String,
    },
    Reject {
        stage: StageId,
        attempt: AttemptId,
        actor_name: String,
    },
    Close {
        task: TaskId,
        kind: TaskClosureOutcomeKind,
        actor_name: String,
    },
    AddFinding {
        repository: RepositoryId,
        actor_name: String,
        on_closed_repository: bool,
    },
    UpdateFinding {
        finding: FindingId,
        actor_name: String,
        on_closed_repository: bool,
    },
    AddEvidenceFinding {
        finding: FindingId,
        actor_name: String,
    },
    AddEvidenceAttempt {
        attempt: AttemptId,
        actor_name: String,
    },
    AddExternalRef {
        actor_name: String,
    },
    BindWorktree {
        worktree: WorktreeId,
        work_item: WorkItemId,
        actor_name: String,
    },
    UnbindWorktree {
        worktree: WorktreeId,
        actor_name: String,
    },
    Replay {
        index: usize,
    },
    CreateTaskWithPolicySnapshot {
        work_item: WorkItemId,
        stage_title: String,
    },
    RefreshTaskPolicy {
        task: TaskId,
        actor_name: String,
    },
    ImportVerificationRun {
        repository: RepositoryId,
        invalid: bool,
    },
    GrantWaiver {
        repository: RepositoryId,
        task: TaskId,
        stage: Option<StageId>,
        expired: bool,
    },
    RevokeWaiver {
        waiver: VerificationWaiverId,
        already_revoked: bool,
    },
    SetBaseline {
        run: VerificationRunId,
        mismatched: bool,
    },
}

impl Action {
    fn target_task(&self, shadow: &Shadow) -> Option<TaskId> {
        match self {
            Self::SetEditors { task, .. }
            | Self::SetTaskApprover { task, .. }
            | Self::AddStage { task, .. }
            | Self::Close { task, .. } => Some(*task),
            Self::EditStage { stage, .. }
            | Self::SetStageApprover { stage, .. }
            | Self::RemoveStage { stage, .. }
            | Self::AddDependency { stage, .. }
            | Self::RemoveDependency { stage, .. }
            | Self::Assign { stage, .. }
            | Self::Supersede { stage, .. }
            | Self::Claim { stage, .. }
            | Self::Renew { stage, .. }
            | Self::Release { stage, .. }
            | Self::Recover { stage, .. }
            | Self::Transfer { stage, .. }
            | Self::Submit { stage, .. }
            | Self::Accept { stage, .. }
            | Self::Reject { stage, .. } => shadow.stage_task.get(stage).copied(),
            Self::CreateWorkItem { .. }
            | Self::CreateTask { .. }
            | Self::CreateSimpleClaimedTask { .. }
            | Self::CreateTaskWithPolicySnapshot { .. }
            | Self::RefreshTaskPolicy { .. }
            | Self::ImportVerificationRun { .. }
            | Self::GrantWaiver { .. }
            | Self::RevokeWaiver { .. }
            | Self::SetBaseline { .. }
            | Self::AddFinding { .. }
            | Self::UpdateFinding { .. }
            | Self::AddEvidenceFinding { .. }
            | Self::AddEvidenceAttempt { .. }
            | Self::AddExternalRef { .. }
            | Self::BindWorktree { .. }
            | Self::UnbindWorktree { .. }
            | Self::Replay { .. } => None,
        }
    }

    fn is_task_or_stage_mutation(&self) -> bool {
        matches!(
            self,
            Self::SetEditors { .. }
                | Self::SetTaskApprover { .. }
                | Self::AddStage { .. }
                | Self::EditStage { .. }
                | Self::SetStageApprover { .. }
                | Self::RemoveStage { .. }
                | Self::AddDependency { .. }
                | Self::RemoveDependency { .. }
                | Self::Assign { .. }
                | Self::Supersede { .. }
                | Self::Claim { .. }
                | Self::Renew { .. }
                | Self::Release { .. }
                | Self::Recover { .. }
                | Self::Transfer { .. }
                | Self::Submit { .. }
                | Self::Accept { .. }
                | Self::Reject { .. }
                | Self::Close { .. }
        )
    }
}

struct Machine {
    seed: u64,
    step: usize,
    db: Database,
    raw: Connection,
    rng: SplitMix64,
    shadow: Shadow,
    stats: Stats,
    pre_accepted: HashSet<StageId>,
    pre_deps: HashMap<StageId, Vec<StageId>>,
}

impl Machine {
    fn new(seed: u64, scratch: &Scratch) -> Self {
        let db_path = scratch.db_path();
        fs::create_dir_all(db_path.parent().expect("database has a parent directory"))
            .expect("create database directory");
        let db = Database::open_read_write(&db_path).unwrap_or_else(|error| {
            panic!("seed={seed}: open a read-write database failed: {error:?}")
        });
        let raw = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap_or_else(|error| {
                panic!("seed={seed}: open the read-only inspection connection failed: {error:?}")
            });
        let mut machine = Self {
            seed,
            step: 0,
            db,
            raw,
            rng: SplitMix64::new(seed ^ 0xA5A5_5A5A_1234_4321),
            shadow: Shadow::new(),
            stats: Stats::default(),
            pre_accepted: HashSet::new(),
            pre_deps: HashMap::new(),
        };
        machine.register_world(scratch);
        machine
    }

    fn at(&self, action: &str) -> String {
        format!("seed={} step={} action={action}", self.seed, self.step)
    }

    fn key(&self, tag: &str) -> IdempotencyKey {
        unique_key(self.seed, &format!("{:03}-{tag}", self.step))
    }

    /// Register two repositories and three worktrees (one repository has two
    /// checkouts) through the real registration path.
    fn register_world(&mut self, scratch: &Scratch) {
        for repo_index in 0..2_usize {
            let branches: &[&str] = if repo_index == 0 {
                &["main", "feature"]
            } else {
                &["main"]
            };
            for branch in branches {
                let common_dir = scratch
                    .dir()
                    .join(format!("repo-{repo_index}"))
                    .join(".git");
                let root = scratch.dir().join(format!("repo-{repo_index}-{branch}"));
                fs::create_dir_all(&root).expect("create worktree directory");
                let root_text = root.to_string_lossy().into_owned();
                let common_text = common_dir.to_string_lossy().into_owned();
                let context = PhysicalGitContext {
                    input_path: root_text.clone(),
                    location: GitLocation::Worktree {
                        root: root_text.clone(),
                        git_dir: common_dir
                            .join("worktrees")
                            .join(branch)
                            .to_string_lossy()
                            .into_owned(),
                        git_common_dir: common_text,
                        linked: true,
                        branch: Some((*branch).to_owned()),
                        head_commit: Some(format!("c0ffee{repo_index}{branch}")),
                    },
                    remotes: vec![RemoteRef {
                        name: "origin".to_owned(),
                        url: format!("git@example.com:acme/repo-{repo_index}.git"),
                    }],
                };
                let request = RegisterRepositoryRequest {
                    idempotency_key: unique_key(
                        self.seed,
                        &format!("setup-repo-{repo_index}-{branch}"),
                    ),
                    actor: actor(OWNER),
                    context,
                };
                let outcome = self
                    .db
                    .register_repository(&request)
                    .unwrap_or_else(|error| {
                        panic!(
                            "seed={} step=setup: repository registration failed: {error:?}",
                            self.seed
                        )
                    });
                self.absorb_registration(outcome, &root_text);
            }
        }
        assert!(
            !self.shadow.repos.is_empty(),
            "seed={} step=setup: at least one repository must be registered",
            self.seed
        );
    }

    fn absorb_registration(&mut self, outcome: RegistrationOutcome, root: &str) {
        let repository = outcome.repository.id;
        if !self.shadow.repos.contains(&repository) {
            self.shadow.repos.push(repository);
        }
        let worktree = outcome
            .worktrees
            .iter()
            .find(|worktree| worktree.canonical_path == root)
            .unwrap_or_else(|| {
                panic!(
                    "seed={} step=setup: registered worktree {root} is missing",
                    self.seed
                )
            });
        self.shadow.worktrees.push((repository, worktree.id));
    }

    fn run(&mut self, steps: usize) {
        for _ in 0..steps {
            self.step_once();
        }
    }

    fn step_once(&mut self) {
        let views = self.load_views();
        self.begin_step(&views);
        let action = plan(&mut self.rng, &self.shadow, &views, self.step);
        let context = self.at(&format!("{action:?}"));
        let closed_target = action.is_task_or_stage_mutation()
            && action
                .target_task(&self.shadow)
                .is_some_and(|task| self.shadow.closed.contains(&task));
        let pre_accepted = std::mem::take(&mut self.pre_accepted);
        let pre_deps = self.pre_deps.clone();

        let result = self.execute(&action, &context);
        match &result {
            Ok(()) => {
                self.record_stats(&action);
                self.assert_dependency_gate(&action, &pre_accepted, &pre_deps, &context);
                if let Action::AddFinding {
                    on_closed_repository: true,
                    ..
                }
                | Action::UpdateFinding {
                    on_closed_repository: true,
                    ..
                } = action
                {
                    self.stats.findings_on_closed_repository += 1;
                }
            }
            Err(error) => {
                if closed_target {
                    assert_eq!(
                        error.code(),
                        ErrorCode::InvalidTransition,
                        "{context}: a mutation against a terminal task must be invalid_transition, got {error:?}"
                    );
                    assert_eq!(
                        error
                            .details()
                            .get("reason")
                            .and_then(serde_json::Value::as_str),
                        Some("task_closed"),
                        "{context}: a mutation against a terminal task must report task_closed, got {error:?}"
                    );
                    self.stats.closed_mutations_refused += 1;
                } else if let Some(reason) = error
                    .details()
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    && reason == "dependencies_unmet"
                {
                    self.stats.dependency_refusals += 1;
                } else if let Some(reason) = error
                    .details()
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                {
                    match action {
                        Action::RefreshTaskPolicy { .. } if reason == "task_has_open_claims" => {
                            self.stats.policy_refresh_refusals += 1;
                        }
                        Action::ImportVerificationRun { invalid: true, .. } => {
                            self.stats.run_import_refusals += 1;
                        }
                        Action::GrantWaiver { expired: true, .. }
                            if reason == "waiver_expiry_not_future" =>
                        {
                            self.stats.waiver_refusals += 1;
                        }
                        Action::RevokeWaiver {
                            already_revoked: true,
                            ..
                        } if reason == "waiver_already_revoked" => {
                            self.stats.waiver_revoke_refusals += 1;
                        }
                        Action::SetBaseline {
                            mismatched: true, ..
                        } if reason == "baseline_run_mismatch" => {
                            self.stats.baseline_refusals += 1;
                        }
                        _ => {}
                    }
                }
            }
        }

        let now = Timestamp::now().expect("capture a single verification instant");
        self.verify(&context, now);
        self.stats.steps += 1;
        self.step += 1;
    }

    fn load_views(&self) -> Vec<TaskView> {
        self.shadow
            .tasks
            .iter()
            .filter(|task| !self.shadow.closed.contains(task))
            .map(|task| TaskView {
                detail: self.db.describe_task(*task).unwrap_or_else(|error| {
                    panic!(
                        "seed={} step={}: describe_task failed: {error:?}",
                        self.seed, self.step
                    )
                }),
            })
            .collect()
    }

    fn begin_step(&mut self, views: &[TaskView]) {
        let mut accepted: HashSet<StageId> = HashSet::new();
        let mut deps: HashMap<StageId, Vec<StageId>> = HashMap::new();
        for view in views {
            for summary in &view.detail.stage_states {
                if summary
                    .latest_attempt
                    .as_ref()
                    .is_some_and(AttemptRecord::is_accepted)
                {
                    accepted.insert(summary.stage_id);
                }
            }
            for dependency in &view.detail.dependencies {
                deps.entry(dependency.stage_id)
                    .or_default()
                    .push(dependency.depends_on_stage_id);
            }
        }
        self.pre_accepted = accepted;
        self.pre_deps = deps;
    }

    fn assert_dependency_gate(
        &self,
        action: &Action,
        pre_accepted: &HashSet<StageId>,
        pre_deps: &HashMap<StageId, Vec<StageId>>,
        context: &str,
    ) {
        let stage = match action {
            Action::Claim { stage, .. } => *stage,
            Action::Accept { stage, .. } => *stage,
            Action::Submit {
                stage,
                self_accept: true,
                ..
            } => *stage,
            _ => return,
        };
        if let Some(predecessors) = pre_deps.get(&stage) {
            for predecessor in predecessors {
                assert!(
                    pre_accepted.contains(predecessor),
                    "{context}: stage {stage} was claimed/accepted while predecessor {predecessor} had no accepted attempt"
                );
            }
        }
    }

    fn record_stats(&mut self, action: &Action) {
        match action {
            Action::CreateTask { .. } | Action::CreateSimpleClaimedTask { .. } => {
                self.stats.tasks_created += 1;
            }
            Action::AddStage { .. } => self.stats.stages_added += 1,
            Action::Claim { .. } => self.stats.claims += 1,
            Action::Renew { .. } => self.stats.renews += 1,
            Action::Release { .. } => self.stats.releases += 1,
            Action::Recover { .. } => self.stats.recovers += 1,
            Action::Transfer { .. } => self.stats.transfers += 1,
            Action::Submit { self_accept, .. } => {
                self.stats.submits += 1;
                if *self_accept {
                    self.stats.self_accepts += 1;
                }
            }
            Action::Accept { .. } => self.stats.accepts += 1,
            Action::Reject { .. } => self.stats.rejects += 1,
            Action::Supersede { .. } => self.stats.supersedes += 1,
            Action::Close { kind, .. } => match kind {
                TaskClosureOutcomeKind::Completed => self.stats.closures_completed += 1,
                TaskClosureOutcomeKind::Failed => self.stats.closures_failed += 1,
                TaskClosureOutcomeKind::Cancelled => self.stats.closures_cancelled += 1,
            },
            Action::AddFinding { .. } => self.stats.findings_added += 1,
            Action::UpdateFinding { .. } => self.stats.findings_updated += 1,
            Action::AddEvidenceFinding { .. } | Action::AddEvidenceAttempt { .. } => {
                self.stats.evidence_added += 1;
            }
            Action::AddExternalRef { .. } => self.stats.refs_added += 1,
            Action::AddDependency { .. } => self.stats.deps_added += 1,
            Action::BindWorktree { .. } => self.stats.binds += 1,
            Action::UnbindWorktree { .. } => self.stats.unbinds += 1,
            Action::Replay { .. } => self.stats.replays += 1,
            Action::CreateTaskWithPolicySnapshot { .. } => self.stats.snapshots_created += 1,
            Action::RefreshTaskPolicy { .. } => self.stats.policies_refreshed += 1,
            Action::ImportVerificationRun { .. } => self.stats.runs_imported += 1,
            Action::GrantWaiver { .. } => self.stats.waivers_granted += 1,
            Action::RevokeWaiver { .. } => self.stats.waivers_revoked += 1,
            Action::SetBaseline { .. } => self.stats.baselines_set += 1,
            Action::CreateWorkItem { .. }
            | Action::SetEditors { .. }
            | Action::SetTaskApprover { .. }
            | Action::EditStage { .. }
            | Action::SetStageApprover { .. }
            | Action::RemoveStage { .. }
            | Action::RemoveDependency { .. }
            | Action::Assign { .. } => {}
        }
    }

    // -- execution ---------------------------------------------------------

    fn execute(&mut self, action: &Action, context: &str) -> Result<(), OlorError> {
        match action {
            Action::CreateWorkItem { repos } => {
                let request = CreateWorkItemRequest {
                    idempotency_key: self.key("work-item"),
                    actor: actor(OWNER),
                    title: format!("work-{}-{}", self.seed, self.step),
                    description: Some("phase5 fuzz work item".to_owned()),
                    repository_ids: repos.clone(),
                };
                match self.db.create_work_item(&request) {
                    Ok(outcome) => {
                        let id = outcome.work_item.id;
                        self.shadow.work_items.push(id);
                        self.shadow.work_item_repos.insert(
                            id,
                            outcome
                                .repositories
                                .iter()
                                .map(|repository| repository.id)
                                .collect(),
                        );
                        let _ = request;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::CreateTask { work_item } => {
                let request = CreateTaskRequest {
                    idempotency_key: self.key("task"),
                    actor: actor(OWNER),
                    work_item_id: *work_item,
                    title: format!("task-{}-{}", self.seed, self.step),
                    description: Some("fuzz task".to_owned()),
                    default_approver: None,
                    simple: false,
                    policy_snapshot: None,
                };
                match self.db.create_task(&request) {
                    Ok(outcome) => {
                        let task = outcome.task;
                        self.absorb_task(&task);
                        for stage in &outcome.stages {
                            self.shadow.stage_task.insert(stage.id, task.id);
                        }
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::CreateSimpleClaimedTask { work_item } => {
                let request = CreateSimpleClaimedTaskRequest {
                    idempotency_key: self.key("simple-claimed-task"),
                    actor: actor(OWNER),
                    work_item_id: *work_item,
                    title: format!("simple-{}-{}", self.seed, self.step),
                    description: None,
                    lease_ms: Some(LeaseDuration::DEFAULT),
                };
                match self.db.create_simple_claimed_task(&request) {
                    Ok(outcome) => {
                        let task = outcome.task;
                        self.absorb_task(&task);
                        for stage in &outcome.stages {
                            self.shadow.stage_task.insert(stage.id, task.id);
                        }
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::SetEditors {
                task,
                actor_name,
                conflicting,
            } => {
                let (add, remove) = if *conflicting {
                    (vec![EDITOR.to_owned()], vec![EDITOR.to_owned()])
                } else if self.rng.percent(50) {
                    (vec![EDITOR.to_owned()], Vec::new())
                } else {
                    (Vec::new(), vec![EDITOR.to_owned()])
                };
                let request = SetTaskEditorsRequest {
                    idempotency_key: self.key("task-editors"),
                    actor: actor(actor_name),
                    task_id: *task,
                    add,
                    remove,
                    expected_version: self.task_version(*task),
                };
                match self.db.set_task_editors(&request) {
                    Ok(outcome) => {
                        self.shadow
                            .task_editors
                            .insert(outcome.task.id, outcome.task.editors.clone());
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::SetTaskApprover { task, actor_name } => {
                let approver = if self.rng.percent(60) {
                    Some(APPROVER.to_owned())
                } else {
                    None
                };
                let request = SetTaskApproverRequest {
                    idempotency_key: self.key("task-approver"),
                    actor: actor(actor_name),
                    task_id: *task,
                    approver,
                    expected_version: self.task_version(*task),
                };
                self.db.set_task_approver(&request).map(|_| ())
            }
            Action::AddStage {
                task,
                required,
                actor_name,
            } => {
                let request = AddStageRequest {
                    idempotency_key: self.key("stage-add"),
                    actor: actor(actor_name),
                    task_id: *task,
                    title: format!("stage-{}-{}", self.seed, self.step),
                    description: None,
                    required: *required,
                    expected_task_version: self.task_version(*task),
                };
                match self.db.add_stage(&request) {
                    Ok(outcome) => {
                        if let Some(stage) = &outcome.stage {
                            self.shadow.stage_task.insert(stage.id, *task);
                        }
                        self.shadow.successes.push(Replayable::AddStage(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::EditStage { stage, actor_name } => {
                let detail = self
                    .db
                    .describe_stage(*stage)
                    .unwrap_or_else(|error| panic!("{context}: describe_stage failed: {error:?}"));
                let request = EditStageRequest {
                    idempotency_key: self.key("stage-edit"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    title: Some(format!("stage-edited-{}-{}", self.seed, self.step)),
                    description: if self.rng.percent(40) {
                        Some("edited description".to_owned())
                    } else {
                        None
                    },
                    clear_description: false,
                    required: if self.rng.percent(30) {
                        Some(true)
                    } else {
                        None
                    },
                    expected_stage_version: detail.stage.version,
                };
                self.db.edit_stage(&request).map(|_| ())
            }
            Action::SetStageApprover {
                stage,
                approver,
                actor_name,
            } => {
                let request = StageApproverRequest {
                    idempotency_key: self.key("stage-approver"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    approver: approver.clone(),
                    expected_stage_version: self.stage_version(*stage),
                };
                self.db.set_stage_approver(&request).map(|_| ())
            }
            Action::RemoveStage { stage, actor_name } => {
                let stage_detail = self
                    .db
                    .describe_stage(*stage)
                    .unwrap_or_else(|error| panic!("{context}: describe_stage failed: {error:?}"));
                let task = stage_detail.stage.task_id;
                let request = RemoveStageRequest {
                    idempotency_key: self.key("stage-remove"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    expected_task_version: self.task_version(task),
                    expected_stage_version: stage_detail.stage.version,
                };
                match self.db.remove_stage(&request) {
                    Ok(outcome) => {
                        if outcome.stage.is_none() {
                            self.shadow.stage_task.remove(stage);
                            self.shadow.stage_versions.remove(stage);
                        }
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::AddDependency {
                stage,
                predecessor,
                actor_name,
            } => {
                let task = self.task_of_stage(*stage);
                let request = AddStageDependencyRequest {
                    idempotency_key: self.key("stage-depends-add"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    depends_on_stage_id: *predecessor,
                    expected_task_version: self.task_version(task),
                };
                self.db.add_stage_dependency(&request).map(|_| ())
            }
            Action::RemoveDependency {
                stage,
                predecessor,
                actor_name,
            } => {
                let task = self.task_of_stage(*stage);
                let request = RemoveStageDependencyRequest {
                    idempotency_key: self.key("stage-depends-remove"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    depends_on_stage_id: *predecessor,
                    expected_task_version: self.task_version(task),
                };
                self.db.remove_stage_dependency(&request).map(|_| ())
            }
            Action::Assign {
                stage,
                assignee,
                actor_name,
            } => {
                let request = AssignStageRequest {
                    idempotency_key: self.key("stage-assign"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    assignee: assignee.clone(),
                    expected_stage_version: self.stage_version(*stage),
                };
                self.db.assign_stage(&request).map(|_| ())
            }
            Action::Supersede {
                stage,
                required,
                actor_name,
            } => {
                let stage_detail = self
                    .db
                    .describe_stage(*stage)
                    .unwrap_or_else(|error| panic!("{context}: describe_stage failed: {error:?}"));
                let task = stage_detail.stage.task_id;
                let request = SupersedeStageRequest {
                    idempotency_key: self.key("stage-supersede"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    title: format!("superseding-{}-{}", self.seed, self.step),
                    description: None,
                    required: *required,
                    expected_task_version: self.task_version(task),
                    expected_stage_version: stage_detail.stage.version,
                };
                match self.db.supersede_stage(&request) {
                    Ok(outcome) => {
                        self.shadow
                            .stage_task
                            .insert(outcome.superseding_stage.id, task);
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::Claim {
                stage,
                actor_name,
                lease_ms,
                resume_blocked,
            } => {
                let request = ClaimStageRequest {
                    idempotency_key: self.key("stage-claim"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    lease_ms: lease_ms.map(|millis| {
                        LeaseDuration::from_millis(millis).expect("fuzz leases are valid")
                    }),
                    resume_blocked: *resume_blocked,
                    resume_deferred: false,
                };
                match self.db.claim_stage(&request) {
                    Ok(outcome) => {
                        self.shadow.successes.push(Replayable::Claim(request));
                        let _ = outcome;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::Renew { stage, actor_name } => {
                let claim = self.require_open_claim(*stage, context);
                let request = RenewClaimRequest {
                    idempotency_key: self.key("stage-renew"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    claim_id: claim.id,
                    generation: claim.generation,
                    lease_ms: Some(LeaseDuration::DEFAULT),
                };
                self.db.renew_claim(&request).map(|_| ())
            }
            Action::Release { stage, actor_name } => {
                let claim = self.require_open_claim(*stage, context);
                let request = ReleaseClaimRequest {
                    idempotency_key: self.key("stage-release"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    claim_id: claim.id,
                    generation: claim.generation,
                    reason: Some("fuzz release".to_owned()),
                };
                self.db.release_claim(&request).map(|_| ())
            }
            Action::Recover { stage, actor_name } => {
                let claim = self.require_open_claim(*stage, context);
                // Recovery requires an expired lease. A short lease is waited out
                // so the recovery is reached instead of raced; a long-lived claim
                // is still attempted immediately and the API must refuse it with
                // `claim_not_stale`.
                let now = Timestamp::now().expect("read the clock for a recovery");
                let remaining = claim
                    .expires_at_ms
                    .unix_millis()
                    .saturating_sub(now.unix_millis());
                if remaining > 0 && remaining <= 25 {
                    self.advance_past(claim.expires_at_ms);
                }
                let request = RecoverClaimRequest {
                    idempotency_key: self.key("stage-recover"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    claim_id: claim.id,
                    generation: claim.generation,
                    reason: Some("fuzz stale recovery".to_owned()),
                };
                self.db.recover_claim(&request).map(|_| ())
            }
            Action::Transfer {
                stage,
                actor_name,
                to_actor,
            } => {
                let claim = self.require_open_claim(*stage, context);
                let request = TransferClaimRequest {
                    idempotency_key: self.key("stage-transfer"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    claim_id: claim.id,
                    generation: claim.generation,
                    to_actor: to_actor.clone(),
                    lease_ms: Some(LeaseDuration::DEFAULT),
                    reason: Some("fuzz transfer".to_owned()),
                };
                self.db.transfer_claim(&request).map(|_| ())
            }
            Action::Submit {
                stage,
                actor_name,
                outcome,
                self_accept,
                complete_task,
            } => {
                let claim = self.require_open_claim(*stage, context);
                let reason = match outcome {
                    SubmitOutcomeKind::Succeeded => Some("docs only".to_owned()),
                    SubmitOutcomeKind::Failed => Some("fuzz failure".to_owned()),
                    SubmitOutcomeKind::Blocked => Some("fuzz blockage".to_owned()),
                };
                let request = SubmitAttemptRequest {
                    idempotency_key: self.key("stage-submit"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    claim_id: claim.id,
                    generation: claim.generation,
                    outcome: *outcome,
                    reason,
                    blocker_class: (*outcome == SubmitOutcomeKind::Blocked)
                        .then_some(olorin::models::BlockerClass::External),
                    unblock_action: (*outcome == SubmitOutcomeKind::Blocked)
                        .then(|| "resolve fuzz dependency".to_owned()),
                    self_accept: *self_accept,
                    complete_task: *complete_task,
                    no_evidence: *outcome == SubmitOutcomeKind::Succeeded,
                };
                match self.db.submit_attempt(&request) {
                    Ok(reply) => {
                        if !reply.task_status.is_open() {
                            let task = self.task_of_stage(*stage);
                            self.freeze_task(task);
                        }
                        self.shadow.successes.push(Replayable::Submit(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::Accept {
                stage,
                attempt,
                actor_name,
            } => {
                let request = AcceptAttemptRequest {
                    idempotency_key: self.key("stage-accept"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    attempt_id: *attempt,
                    reason: Some("fuzz acceptance".to_owned()),
                };
                self.db.accept_attempt(&request).map(|_| ())
            }
            Action::Reject {
                stage,
                attempt,
                actor_name,
            } => {
                let request = RejectAttemptRequest {
                    idempotency_key: self.key("stage-reject"),
                    actor: actor(actor_name),
                    stage_id: *stage,
                    attempt_id: *attempt,
                    reason: "fuzz rejection".to_owned(),
                };
                self.db.reject_attempt(&request).map(|_| ())
            }
            Action::Close {
                task,
                kind,
                actor_name,
            } => {
                let (outcome, reason) = match kind {
                    TaskClosureOutcomeKind::Completed => (*kind, None),
                    TaskClosureOutcomeKind::Failed => (*kind, Some("fuzz task failed".to_owned())),
                    TaskClosureOutcomeKind::Cancelled => {
                        (*kind, Some("fuzz task cancelled".to_owned()))
                    }
                };
                let request = CloseTaskRequest {
                    idempotency_key: self.key("task-close"),
                    actor: actor(actor_name),
                    task_id: *task,
                    outcome,
                    reason,
                    expected_version: self.task_version(*task),
                };
                match self.db.close_task(&request) {
                    Ok(reply) => {
                        assert!(
                            !reply.status.is_open(),
                            "{context}: a successful closure must leave the task terminal"
                        );
                        self.freeze_task(*task);
                        self.shadow.successes.push(Replayable::Close(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::AddFinding {
                repository,
                actor_name,
                ..
            } => {
                let origin = self.random_origin();
                let request = AddFindingRequest {
                    idempotency_key: self.key("finding-add"),
                    actor: actor(actor_name),
                    repository_id: *repository,
                    title: format!("finding-{}-{}", self.seed, self.step),
                    description: Some("fuzz finding".to_owned()),
                    origin,
                };
                match self.db.add_finding(&request) {
                    Ok(outcome) => {
                        let finding = outcome.finding;
                        self.shadow.findings.push(finding.id);
                        self.shadow
                            .finding_repo
                            .insert(finding.id, finding.repository_id);
                        self.shadow
                            .finding_versions
                            .insert(finding.id, finding.version.get());
                        self.shadow.successes.push(Replayable::AddFinding(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::UpdateFinding {
                finding,
                actor_name,
                ..
            } => {
                let version = self
                    .db
                    .describe_finding(*finding)
                    .unwrap_or_else(|error| panic!("{context}: describe_finding failed: {error:?}"))
                    .finding
                    .version;
                let disposition = match self.rng.gen_range(0, 4) {
                    0 => Some(olorin::models::FindingDisposition::Open),
                    1 => Some(olorin::models::FindingDisposition::Resolved),
                    2 => Some(olorin::models::FindingDisposition::Deferred),
                    _ => Some(olorin::models::FindingDisposition::Dismissed),
                };
                let reason = match disposition {
                    Some(olorin::models::FindingDisposition::Dismissed)
                    | Some(olorin::models::FindingDisposition::Deferred) => {
                        Some("fuzz disposition".to_owned())
                    }
                    _ => None,
                };
                let request = UpdateFindingRequest {
                    idempotency_key: self.key("finding-update"),
                    actor: actor(actor_name),
                    finding_id: *finding,
                    expected_version: version,
                    title: Some(format!("finding-edited-{}-{}", self.seed, self.step)),
                    description: None,
                    clear_description: false,
                    disposition,
                    disposition_reason: reason,
                    clear_disposition_reason: false,
                };
                match self.db.update_finding(&request) {
                    Ok(outcome) => {
                        self.shadow
                            .finding_versions
                            .insert(outcome.finding.id, outcome.finding.version.get());
                        self.shadow
                            .successes
                            .push(Replayable::UpdateFinding(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::AddEvidenceFinding {
                finding,
                actor_name,
            } => {
                let request = AddEvidenceRequest {
                    idempotency_key: self.key("evidence-finding"),
                    actor: actor(actor_name),
                    target: EvidenceTarget::Finding {
                        finding_id: *finding,
                    },
                    kind: "log".to_owned(),
                    reference: Some(format!("https://example.com/evidence/{}", self.step)),
                    artifact: None,
                    sha256: None,
                    media_type: None,
                    inline_text: None,
                    description: None,
                    source: None,
                };
                self.db.add_evidence(&request).map(|_| ())
            }
            Action::AddEvidenceAttempt {
                attempt,
                actor_name,
            } => {
                let request = AddEvidenceRequest {
                    idempotency_key: self.key("evidence-attempt"),
                    actor: actor(actor_name),
                    target: EvidenceTarget::Attempt {
                        attempt_id: *attempt,
                    },
                    kind: "test".to_owned(),
                    reference: None,
                    artifact: None,
                    sha256: None,
                    media_type: None,
                    inline_text: Some("inline fuzz evidence".to_owned()),
                    description: None,
                    source: None,
                };
                self.db.add_evidence(&request).map(|_| ())
            }
            Action::AddExternalRef { actor_name } => {
                let target = self.random_external_target();
                let request = AddExternalRefRequest {
                    idempotency_key: self.key("external-ref"),
                    actor: actor(actor_name),
                    target,
                    system: "github".to_owned(),
                    external_id: Some(format!("fuzz-{}-{}", self.seed, self.step)),
                    url: None,
                    title: None,
                };
                self.db.add_external_ref(&request).map(|_| ())
            }
            Action::BindWorktree {
                worktree,
                work_item,
                actor_name,
            } => {
                let request = BindWorktreeRequest {
                    idempotency_key: self.key("worktree-bind"),
                    actor: actor(actor_name),
                    worktree_id: *worktree,
                    work_item_id: *work_item,
                };
                match self.db.bind_worktree(&request) {
                    Ok(outcome) => {
                        self.shadow
                            .bindings
                            .insert(outcome.binding.worktree_id, outcome.binding.work_item_id);
                        self.shadow.successes.push(Replayable::Bind(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::UnbindWorktree {
                worktree,
                actor_name,
            } => {
                let request = UnbindWorktreeRequest {
                    idempotency_key: self.key("worktree-unbind"),
                    actor: actor(actor_name),
                    worktree_id: *worktree,
                };
                match self.db.unbind_worktree(&request) {
                    Ok(outcome) => {
                        self.shadow.bindings.remove(&outcome.worktree_id);
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::CreateTaskWithPolicySnapshot {
                work_item,
                stage_title,
            } => {
                let graph = StageGraphSpec {
                    stages: vec![StageGraphNodeSpec {
                        key: "policy".to_owned(),
                        title: stage_title.clone(),
                        description: None,
                        required: true,
                        assignee: None,
                        approver: None,
                        depends_on: Vec::new(),
                    }],
                    dependencies: Vec::new(),
                };
                let request = CreateGraphTaskRequest {
                    idempotency_key: self.key("graph-policy-task"),
                    actor: actor(OWNER),
                    work_item_id: *work_item,
                    title: format!("policy-{}-{}", self.seed, self.step),
                    description: None,
                    default_approver: None,
                    policy_snapshot: Some(self.policy_capture(&graph, 'd')),
                    graph,
                };
                match self.db.create_graph_task(&request) {
                    Ok(outcome) => {
                        let task = outcome.task;
                        self.absorb_task(&task);
                        for stage in &outcome.stages {
                            self.shadow.stage_task.insert(stage.id, task.id);
                        }
                        self.shadow.snapshot_revisions.insert(task.id, 1);
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::RefreshTaskPolicy { task, actor_name } => {
                let detail = self
                    .db
                    .describe_task(*task)
                    .unwrap_or_else(|error| panic!("{context}: describe_task failed: {error:?}"));
                let Some(stage) = detail.stages.first() else {
                    return Ok(());
                };
                let graph = StageGraphSpec {
                    stages: vec![StageGraphNodeSpec {
                        key: "refresh".to_owned(),
                        title: stage.title.clone(),
                        description: None,
                        required: stage.required,
                        assignee: None,
                        approver: None,
                        depends_on: Vec::new(),
                    }],
                    dependencies: Vec::new(),
                };
                let request = TaskPolicyRefreshRequest {
                    idempotency_key: self.key("policy-refresh"),
                    actor: actor(actor_name),
                    task_id: *task,
                    expected_version: detail.task.version,
                    reason: "phase5 property refresh".to_owned(),
                    policy_snapshot: self.policy_capture(&graph, 'e'),
                };
                match self.db.refresh_task_policy(&request) {
                    Ok(outcome) => {
                        self.shadow
                            .snapshot_revisions
                            .insert(*task, outcome.policy_snapshot.revision);
                        self.shadow
                            .successes
                            .push(Replayable::RefreshPolicy(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::ImportVerificationRun {
                repository,
                invalid,
            } => {
                let now = Timestamp::now().expect("read the clock for a verification run");
                let digest_a = if *invalid { None } else { Some("a".repeat(64)) };
                let request = RecordVerificationRunRequest {
                    idempotency_key: self.key("import-run"),
                    actor: actor(OWNER),
                    run: NewVerificationRun {
                        repository_id: *repository,
                        worktree_id: self
                            .shadow
                            .worktrees
                            .iter()
                            .find(|(repo, _)| repo == repository)
                            .map(|(_, worktree)| *worktree),
                        verifier_key: "fuzz-verifier".to_owned(),
                        verifier_revision: Version::new(1).expect("version 1"),
                        definition_sha256: "b".repeat(64),
                        tool_version: Some("fuzz-1".to_owned()),
                        adapter_version: "fuzz-adapter-v1".to_owned(),
                        binding: VerificationRunBinding::default(),
                        provenance: VerificationProvenance::ImportedReport,
                        freshness_mode: VerificationFreshnessMode::PointInTimeImport,
                        verification_class: VerificationClass::Command,
                        exploration_complete: None,
                        outcome: VerificationOutcome::Passed,
                        eligibility: VerificationEligibility::Valid,
                        complete: true,
                        scope_declared: true,
                        scope_complete: true,
                        reusable: true,
                        started_at_ms: now,
                        finished_at_ms: now,
                        duration_ms: 0,
                        pre_fingerprint: digest_a,
                        post_fingerprint: Some("a".repeat(64)),
                        input_scope_digest: Some("c".repeat(64)),
                        errors: 0,
                        warnings: 0,
                        notes: 0,
                        policy_verdict: olorin::models::PolicyVerdict::NotEvaluated,
                        reason: None,
                        artifact: None,
                        artifact_refs: Vec::new(),
                        bounds: None,
                        assumptions: None,
                        counterexamples: None,
                        exit_code: Some(0),
                        signal: None,
                    },
                };
                match self.db.record_finished_verification_run(&request) {
                    Ok(outcome) => {
                        let id = outcome.run.id;
                        self.shadow.runs.push(id);
                        self.shadow
                            .run_key
                            .insert(id, (*repository, "b".repeat(64), "c".repeat(64)));
                        self.shadow.successes.push(Replayable::ImportRun(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::GrantWaiver {
                repository,
                task,
                stage,
                expired,
            } => {
                let now = Timestamp::now().expect("read the clock for a waiver");
                let expires_at_ms = Some(if *expired {
                    Timestamp::from_unix_millis(now.unix_millis().saturating_sub(60_000))
                } else {
                    Timestamp::from_unix_millis(now.unix_millis() + 3_600_000)
                });
                let request = GrantVerificationWaiverRequest {
                    idempotency_key: self.key("waiver-grant"),
                    actor: actor(OWNER),
                    repository_id: *repository,
                    task_id: *task,
                    stage_id: *stage,
                    verifier_key: "fuzz-verifier".to_owned(),
                    scope_key: format!("scope-{}-{}", self.seed, self.step),
                    diagnostic_identity: None,
                    config_rule_digest: "d".repeat(64),
                    reason: "phase5 property waiver".to_owned(),
                    expires_at_ms,
                };
                match self.db.grant_verification_waiver(&request) {
                    Ok(outcome) => {
                        self.shadow.waivers.push(outcome.waiver.id);
                        self.shadow.successes.push(Replayable::GrantWaiver(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::RevokeWaiver {
                waiver,
                already_revoked,
            } => {
                let request = RevokeVerificationWaiverRequest {
                    idempotency_key: self.key("waiver-revoke"),
                    actor: actor(OWNER),
                    waiver_id: *waiver,
                    reason: "phase5 property revoke".to_owned(),
                };
                match self.db.revoke_verification_waiver(&request) {
                    Ok(outcome) => {
                        self.shadow.revoked_waivers.insert(outcome.waiver.id);
                        self.shadow
                            .successes
                            .push(Replayable::RevokeWaiver(request));
                        Ok(())
                    }
                    Err(error) => {
                        let _ = already_revoked;
                        Err(error)
                    }
                }
            }
            Action::SetBaseline { run, mismatched } => {
                let (repository, definition, scope) = self
                    .shadow
                    .run_key
                    .get(run)
                    .cloned()
                    .unwrap_or_else(|| panic!("{context}: run {run} has no shadow key"));
                let request = AppendVerificationBaselineRequest {
                    idempotency_key: self.key("baseline-set"),
                    actor: actor(OWNER),
                    key: VerificationBaselineKey {
                        repository_id: repository,
                        verifier_key: "fuzz-verifier".to_owned(),
                        definition_sha256: if *mismatched {
                            "f".repeat(64)
                        } else {
                            definition
                        },
                        input_scope_digest: scope,
                    },
                    run_id: *run,
                    reason: "phase5 property baseline".to_owned(),
                };
                match self.db.append_verification_baseline(&request) {
                    Ok(_) => {
                        self.shadow.successes.push(Replayable::SetBaseline(request));
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
            Action::Replay { index } => {
                let replay = self.shadow.successes[*index].clone();
                self.replay(&replay, context)
            }
        }
    }

    fn replay(&mut self, replay: &Replayable, context: &str) -> Result<(), OlorError> {
        match replay {
            Replayable::AddStage(request) => {
                let outcome = self.db.add_stage(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key add_stage replay must be marked replayed"
                );
            }
            Replayable::Claim(request) => {
                let outcome = self.db.claim_stage(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key claim replay must be marked replayed"
                );
            }
            Replayable::Bind(request) => {
                let outcome = self.db.bind_worktree(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key bind replay must be marked replayed"
                );
            }
            Replayable::Submit(request) => {
                let outcome = self.db.submit_attempt(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key submit replay must be marked replayed"
                );
            }
            Replayable::Close(request) => {
                let outcome = self.db.close_task(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key close replay must be marked replayed"
                );
            }
            Replayable::AddFinding(request) => {
                let outcome = self.db.add_finding(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key finding add replay must be marked replayed"
                );
            }
            Replayable::UpdateFinding(request) => {
                let outcome = self.db.update_finding(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key finding update replay must be marked replayed"
                );
            }
            Replayable::RefreshPolicy(request) => {
                let outcome = self.db.refresh_task_policy(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key policy refresh replay must be marked replayed"
                );
            }
            Replayable::ImportRun(request) => {
                let outcome = self.db.record_finished_verification_run(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key verification run replay must be marked replayed"
                );
            }
            Replayable::GrantWaiver(request) => {
                let outcome = self.db.grant_verification_waiver(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key waiver grant replay must be marked replayed"
                );
            }
            Replayable::RevokeWaiver(request) => {
                let outcome = self.db.revoke_verification_waiver(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key waiver revoke replay must be marked replayed"
                );
            }
            Replayable::SetBaseline(request) => {
                let outcome = self.db.append_verification_baseline(request)?;
                assert!(
                    outcome.replayed,
                    "{context}: an exact-key baseline replay must be marked replayed"
                );
            }
        }
        Ok(())
    }

    fn policy_capture(&self, graph: &StageGraphSpec, nibble: char) -> TaskPolicySnapshotCapture {
        TaskPolicySnapshotCapture {
            config_digest: nibble.to_string().repeat(64),
            source_path: ".olorin/config.toml".to_owned(),
            source_revision: None,
            selected_template: "fuzz".to_owned(),
            resolved_graph: serde_json::to_value(graph).expect("graph serializes"),
            resolved_policy: serde_json::json!({
                "workflow": "fuzz",
                "policy": {},
                "verifiers": {},
                "waiver_rules": [],
                "pinned_baselines": {},
            }),
        }
    }

    /// Absorb one task plus its ownership metadata into the shadow model.
    fn absorb_task(&mut self, task: &TaskRecord) {
        self.shadow.tasks.push(task.id);
        self.shadow.task_owner.insert(task.id, task.owner.clone());
        self.shadow
            .task_editors
            .insert(task.id, task.editors.clone());
        self.shadow
            .task_work_item
            .insert(task.id, task.work_item_id);
    }

    fn task_version(&self, task: TaskId) -> Version {
        self.db
            .describe_task(task)
            .unwrap_or_else(|error| {
                panic!(
                    "seed={} step={}: describe_task({task}) failed: {error:?}",
                    self.seed, self.step
                )
            })
            .task
            .version
    }

    fn stage_version(&self, stage: StageId) -> Version {
        self.db
            .describe_stage(stage)
            .unwrap_or_else(|error| {
                panic!(
                    "seed={} step={}: describe_stage({stage}) failed: {error:?}",
                    self.seed, self.step
                )
            })
            .stage
            .version
    }

    fn task_of_stage(&self, stage: StageId) -> TaskId {
        self.db
            .describe_stage(stage)
            .unwrap_or_else(|error| {
                panic!(
                    "seed={} step={}: describe_stage({stage}) failed: {error:?}",
                    self.seed, self.step
                )
            })
            .stage
            .task_id
    }

    fn require_open_claim(&self, stage: StageId, context: &str) -> ClaimRecord {
        let detail = self
            .db
            .describe_stage(stage)
            .unwrap_or_else(|error| panic!("{context}: describe_stage failed: {error:?}"));
        detail.open_claim.unwrap_or_else(|| {
            // The plan saw a claim; a missing one means the model is wrong.
            panic!("{context}: expected an open claim on stage {stage}")
        })
    }

    /// Block until the wall clock is past `expires_at_ms`, so a stale-claim verb
    /// is reachable deterministically instead of racing the lease.
    fn advance_past(&self, expires_at_ms: Timestamp) {
        loop {
            let now = Timestamp::now().expect("read the clock");
            if now.unix_millis() > expires_at_ms.unix_millis() {
                return;
            }
            let wait = expires_at_ms
                .unix_millis()
                .saturating_sub(now.unix_millis())
                .saturating_add(1);
            thread::sleep(Duration::from_millis(u64::try_from(wait).unwrap_or(1)));
        }
    }

    fn random_origin(&mut self) -> FindingOrigin {
        if self.shadow.tasks.is_empty() || self.rng.percent(35) {
            return FindingOrigin::default();
        }
        let task_id = self.shadow.tasks[self.rng.pick_index(self.shadow.tasks.len())];
        let work_item = self
            .shadow
            .task_work_item
            .get(&task_id)
            .copied()
            .expect("shadow tasks carry their work item");
        let derive_stage = self.rng.percent(50);
        let stage_id = if derive_stage {
            let mut stages: Vec<StageId> = self
                .shadow
                .stage_task
                .iter()
                .filter(|(_, task)| **task == task_id)
                .map(|(stage, _)| *stage)
                .collect();
            stages.sort();
            if stages.is_empty() {
                None
            } else {
                Some(stages[self.rng.pick_index(stages.len())])
            }
        } else {
            None
        };
        FindingOrigin {
            work_item_id: Some(work_item),
            task_id: Some(task_id),
            stage_id,
            attempt_id: None,
        }
    }

    fn random_external_target(&mut self) -> ExternalRefTarget {
        let choice = self.rng.gen_range(0, 5);
        if choice == 0
            && let Some(work_item) = self
                .shadow
                .work_items
                .get(self.rng.pick_index(self.shadow.work_items.len()))
        {
            return ExternalRefTarget::WorkItem {
                work_item_id: *work_item,
            };
        }
        if choice <= 2
            && let Some(&task_id) = self
                .shadow
                .tasks
                .get(self.rng.pick_index(self.shadow.tasks.len()))
        {
            return ExternalRefTarget::Task { task_id };
        }
        if choice == 3 && !self.shadow.stage_task.is_empty() {
            let mut stages: Vec<StageId> = self.shadow.stage_task.keys().copied().collect();
            stages.sort();
            return ExternalRefTarget::Stage {
                stage_id: stages[self.rng.pick_index(stages.len())],
            };
        }
        if let Some(finding) = self
            .shadow
            .findings
            .get(self.rng.pick_index(self.shadow.findings.len()))
        {
            return ExternalRefTarget::Finding {
                finding_id: *finding,
            };
        }
        let work_item = self.shadow.work_items[self.rng.pick_index(self.shadow.work_items.len())];
        ExternalRefTarget::WorkItem {
            work_item_id: work_item,
        }
    }

    /// Snapshot every row a terminal closure freezes, so later steps can prove
    /// nothing was rewritten.
    fn freeze_task(&mut self, task: TaskId) {
        let blob = task.to_blob().to_vec();
        let version: i64 = self
            .raw
            .query_row(
                "SELECT version FROM tasks WHERE id = ?1",
                params![blob],
                |row| row.get(0),
            )
            .expect("read the task version of a just-closed task");
        let attempts = self.frozen_attempts(task);
        let claims = self.frozen_claims(task);
        self.shadow.closed.insert(task);
        self.shadow.frozen.insert(
            task,
            FrozenTask {
                version,
                attempts,
                claims,
            },
        );
    }

    fn frozen_attempts(&self, task: TaskId) -> Vec<FrozenAttempt> {
        let mut statement = self
            .raw
            .prepare(
                "SELECT id, attempt_number, claim_id, generation, lifecycle, execution_outcome, \
                 review_state, submitted_at_ms, reviewed_at_ms FROM attempts \
                 WHERE task_id = ?1 ORDER BY stage_id, attempt_number",
            )
            .expect("prepare frozen attempt query");
        statement
            .query_map(params![task.to_blob().to_vec()], |row| {
                Ok(FrozenAttempt {
                    id: row.get(0)?,
                    attempt_number: row.get(1)?,
                    claim_id: row.get(2)?,
                    generation: row.get(3)?,
                    lifecycle: row.get(4)?,
                    execution_outcome: row.get(5)?,
                    review_state: row.get(6)?,
                    submitted_at_ms: row.get(7)?,
                    reviewed_at_ms: row.get(8)?,
                })
            })
            .expect("query frozen attempts")
            .collect::<Result<Vec<_>, _>>()
            .expect("decode frozen attempts")
    }

    fn frozen_claims(&self, task: TaskId) -> Vec<FrozenClaim> {
        let mut statement = self
            .raw
            .prepare(
                "SELECT id, stage_id, attempt_id, generation, ended_at_ms, end_reason FROM claims \
                 WHERE task_id = ?1 ORDER BY stage_id, generation",
            )
            .expect("prepare frozen claim query");
        statement
            .query_map(params![task.to_blob().to_vec()], |row| {
                Ok(FrozenClaim {
                    id: row.get(0)?,
                    stage_id: row.get(1)?,
                    attempt_id: row.get(2)?,
                    generation: row.get(3)?,
                    ended_at_ms: row.get(4)?,
                    end_reason: row.get(5)?,
                })
            })
            .expect("query frozen claims")
            .collect::<Result<Vec<_>, _>>()
            .expect("decode frozen claims")
    }

    // -- invariant verification -------------------------------------------

    fn verify(&mut self, context: &str, now: Timestamp) {
        let mut details: BTreeMap<TaskId, TaskDetail> = BTreeMap::new();
        for task in &self.shadow.tasks {
            if self.shadow.closed.contains(task) {
                continue;
            }
            let detail = self
                .db
                .describe_task_at(*task, now)
                .unwrap_or_else(|error| {
                    panic!("{context}: describe_task_at({task}) failed: {error:?}")
                });
            details.insert(*task, detail);
        }
        self.verify_versions(context, &details);
        self.verify_uniqueness(context);
        self.verify_counters(context);
        self.verify_attempt_immutability(context);
        self.verify_dependency_ordering(context);
        self.verify_terminal_closures(context);
        self.verify_foreign_keys(context);
        self.verify_verification_state(context);
        self.verify_status_consistency(context, now, &details);
    }

    /// Schema-v7 state invariants: lifecycle completeness, freshness honesty,
    /// dense immutable snapshot/baseline revisions and waiver consistency.
    fn verify_verification_state(&self, context: &str) {
        let bad_running = self.count(
            "SELECT COUNT(*) FROM verification_runs WHERE lifecycle='running' \
             AND (finished_at_ms IS NOT NULL OR duration_ms IS NOT NULL \
                  OR outcome IS NOT NULL OR eligibility IS NOT NULL OR complete != 0)",
            context,
        );
        assert_eq!(
            bad_running, 0,
            "{context}: a running verification run carried terminal facts"
        );
        let bad_valid = self.count(
            "SELECT COUNT(*) FROM verification_runs WHERE eligibility='valid' \
             AND (lifecycle != 'finished' OR complete != 1 OR scope_complete != 1 \
                  OR outcome NOT IN ('passed','failed') OR input_scope_digest IS NULL \
                  OR pre_fingerprint IS NULL OR post_fingerprint IS NULL \
                  OR pre_fingerprint != post_fingerprint)",
            context,
        );
        assert_eq!(
            bad_valid, 0,
            "{context}: an eligibility=valid row violated freshness completeness"
        );
        let bad_running_eligible = self.count(
            "SELECT COUNT(*) FROM verification_runs WHERE lifecycle='running' AND eligibility IS NOT NULL",
            context,
        );
        assert_eq!(
            bad_running_eligible, 0,
            "{context}: a running row was policy eligible"
        );
        let bad_snapshots = self.count(
            "SELECT COUNT(*) FROM (SELECT task_id FROM task_policy_snapshots GROUP BY task_id \
             HAVING MIN(revision) != 1 OR MAX(revision) != COUNT(*) OR COUNT(DISTINCT revision) != COUNT(*))",
            context,
        );
        assert_eq!(
            bad_snapshots, 0,
            "{context}: policy snapshot revisions are not dense 1..=N"
        );
        let bad_baselines = self.count(
            "SELECT COUNT(*) FROM (SELECT repository_id, verifier_key, definition_sha256, input_scope_digest \
             FROM verification_baselines GROUP BY repository_id, verifier_key, definition_sha256, input_scope_digest \
             HAVING MIN(revision) != 1 OR MAX(revision) != COUNT(*) OR COUNT(DISTINCT revision) != COUNT(*))",
            context,
        );
        assert_eq!(
            bad_baselines, 0,
            "{context}: baseline revisions are not dense 1..=N"
        );
        let bad_waivers = self.count(
            "SELECT COUNT(*) FROM verification_waivers WHERE \
             (permanent=1 AND expires_at_ms IS NOT NULL) \
             OR (permanent=0 AND (expires_at_ms IS NULL OR expires_at_ms <= created_at_ms)) \
             OR (revoked_at_ms IS NULL) != (revoked_by_actor IS NULL)",
            context,
        );
        assert_eq!(
            bad_waivers, 0,
            "{context}: waiver permanence/revocation facts are contradictory"
        );
    }

    fn verify_versions(&mut self, context: &str, details: &BTreeMap<TaskId, TaskDetail>) {
        for (task_id, detail) in details {
            let version = detail.task.version.get();
            if let Some(previous) = self.shadow.task_versions.insert(*task_id, version) {
                assert!(
                    version >= previous,
                    "{context}: task {task_id} version went backwards ({previous} -> {version})"
                );
            }
            for stage in &detail.stages {
                let stage_version = stage.version.get();
                if let Some(previous) = self.shadow.stage_versions.insert(stage.id, stage_version) {
                    assert!(
                        stage_version >= previous,
                        "{context}: stage {} version went backwards ({previous} -> {stage_version})",
                        stage.id
                    );
                }
            }
        }
    }

    fn verify_uniqueness(&self, context: &str) {
        let duplicate_claims = self.count(
            "SELECT COUNT(*) FROM (SELECT stage_id FROM claims WHERE ended_at_ms IS NULL \
             GROUP BY stage_id HAVING COUNT(*) > 1)",
            context,
        );
        assert_eq!(
            duplicate_claims, 0,
            "{context}: a stage holds more than one open claim"
        );
        let duplicate_accepted = self.count(
            "SELECT COUNT(*) FROM (SELECT stage_id FROM attempts WHERE review_state = 'accepted' \
             GROUP BY stage_id HAVING COUNT(*) > 1)",
            context,
        );
        assert_eq!(
            duplicate_accepted, 0,
            "{context}: a stage holds more than one accepted attempt"
        );
        let duplicate_pending = self.count(
            "SELECT COUNT(*) FROM (SELECT stage_id FROM attempts \
             WHERE review_state = 'pending_review' GROUP BY stage_id HAVING COUNT(*) > 1)",
            context,
        );
        assert_eq!(
            duplicate_pending, 0,
            "{context}: a stage holds more than one pending-review attempt"
        );
    }

    fn verify_counters(&self, context: &str) {
        let mut attempt_numbers: BTreeMap<Vec<u8>, Vec<i64>> = BTreeMap::new();
        {
            let mut statement = self
                .raw
                .prepare("SELECT stage_id, attempt_number FROM attempts")
                .expect("prepare attempt counter query");
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?))
                })
                .expect("query attempt counters");
            for row in rows {
                let (stage, number) = row.expect("decode attempt counter row");
                attempt_numbers.entry(stage).or_default().push(number);
            }
        }
        for (stage, mut numbers) in attempt_numbers {
            numbers.sort_unstable();
            let expected: Vec<i64> = (1..=numbers.len() as i64).collect();
            assert_eq!(
                numbers,
                expected,
                "{context}: attempt_number of stage {} must be a gapless 1..=N sequence",
                hex(&stage)
            );
        }

        let mut generations: BTreeMap<Vec<u8>, Vec<i64>> = BTreeMap::new();
        {
            let mut statement = self
                .raw
                .prepare("SELECT stage_id, generation FROM claims")
                .expect("prepare claim counter query");
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?))
                })
                .expect("query claim counters");
            for row in rows {
                let (stage, generation) = row.expect("decode claim counter row");
                generations.entry(stage).or_default().push(generation);
            }
        }
        for (stage, mut values) in generations {
            values.sort_unstable();
            let expected: Vec<i64> = (1..=values.len() as i64).collect();
            assert_eq!(
                values,
                expected,
                "{context}: claim generation of stage {} must be a gapless 1..=M sequence",
                hex(&stage)
            );
        }

        let mismatched = self.count(
            "SELECT COUNT(*) FROM claims c JOIN attempts a ON a.id = c.attempt_id \
             WHERE c.generation <> a.generation OR c.stage_id <> a.stage_id \
             OR a.claim_id <> c.id",
            context,
        );
        assert_eq!(
            mismatched, 0,
            "{context}: every claim must pair with its attempt on the same generation and stage"
        );

        let counts = self.count(
            "SELECT COUNT(*) FROM (SELECT stage_id FROM attempts \
             EXCEPT SELECT stage_id FROM claims)",
            context,
        ) + self.count(
            "SELECT COUNT(*) FROM (SELECT stage_id FROM claims \
             EXCEPT SELECT stage_id FROM attempts)",
            context,
        );
        assert_eq!(
            counts, 0,
            "{context}: attempts and claims must cover exactly the same stages"
        );
    }

    fn verify_attempt_immutability(&mut self, context: &str) {
        let mut statement = self
            .raw
            .prepare(
                "SELECT id, task_id, stage_id, attempt_number, claim_id, generation, \
                 executor_actor, definition_revision, definition_title, definition_description, \
                 definition_required, started_at_ms FROM attempts",
            )
            .expect("prepare attempt immutability query");
        let rows = statement
            .query_map([], |row| {
                Ok(ImmutableAttempt {
                    id: row.get(0)?,
                    task_id: row.get(1)?,
                    stage_id: row.get(2)?,
                    attempt_number: row.get(3)?,
                    claim_id: row.get(4)?,
                    generation: row.get(5)?,
                    executor_actor: row.get(6)?,
                    definition_revision: row.get(7)?,
                    definition_title: row.get(8)?,
                    definition_description: row.get(9)?,
                    definition_required: row.get(10)?,
                    started_at_ms: row.get(11)?,
                })
            })
            .expect("query immutable attempt columns");
        for row in rows {
            let attempt = row.expect("decode immutable attempt row");
            if let Some(previous) = self.shadow.attempts.get(&attempt.id) {
                assert_eq!(
                    previous,
                    &attempt,
                    "{context}: attempt {} immutable fields changed",
                    hex(&attempt.id)
                );
            } else {
                self.shadow.attempts.insert(attempt.id.clone(), attempt);
            }
        }
    }

    /// No stage may be claimed or accepted while any predecessor lacks an
    /// accepted attempt.
    ///
    /// This mirrors `execution::require_stage_claimable` exactly: an explicit
    /// edge is honoured as written, so the predecessor's `required` flag never
    /// relaxes it, and a predecessor that was superseded without ever being
    /// accepted still blocks its dependents. Acceptance is permanent (attempts
    /// are immutable), so an accepted predecessor stays accepted even after it
    /// is superseded and history is preserved.
    fn verify_dependency_ordering(&self, context: &str) {
        let accepted = self.blob_set(
            "SELECT DISTINCT stage_id FROM attempts WHERE review_state = 'accepted'",
            context,
        );
        let claimed = self.blob_set(
            "SELECT DISTINCT stage_id FROM claims WHERE ended_at_ms IS NULL",
            context,
        );
        let mut statement = self
            .raw
            .prepare("SELECT stage_id, depends_on_stage_id FROM stage_dependencies")
            .expect("prepare dependency ordering query");
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .expect("query dependency edges");
        for row in rows {
            let (stage, predecessor) = row.expect("decode dependency edge");
            if (accepted.contains(&stage) || claimed.contains(&stage))
                && !accepted.contains(&predecessor)
            {
                panic!(
                    "{context}: stage {} is claimed/accepted while predecessor {} has no accepted attempt",
                    hex(&stage),
                    hex(&predecessor)
                );
            }
        }
    }

    fn verify_terminal_closures(&self, context: &str) {
        let mut statement = self
            .raw
            .prepare("SELECT tc.task_id, t.version FROM task_closures tc JOIN tasks t ON t.id = tc.task_id")
            .expect("prepare task closure query");
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?))
            })
            .expect("query task closures");
        let mut observed: BTreeSet<TaskId> = BTreeSet::new();
        for row in rows {
            let (blob, version) = row.expect("decode task closure row");
            let task = TaskId::from_blob(&blob)
                .unwrap_or_else(|error| panic!("{context}: invalid task id blob: {error}"));
            observed.insert(task);
            let frozen =
                self.shadow.frozen.get(&task).unwrap_or_else(|| {
                    panic!("{context}: closed task {task} has no frozen snapshot")
                });
            assert_eq!(
                version, frozen.version,
                "{context}: closed task {task} version changed after closure"
            );
            assert_eq!(
                self.frozen_attempts(task),
                frozen.attempts,
                "{context}: attempts of closed task {task} changed after closure"
            );
            assert_eq!(
                self.frozen_claims(task),
                frozen.claims,
                "{context}: claims of closed task {task} changed after closure"
            );
            let open: i64 = self
                .raw
                .query_row(
                    "SELECT COUNT(*) FROM claims WHERE task_id = ?1 AND ended_at_ms IS NULL",
                    params![task.to_blob().to_vec()],
                    |row| row.get(0),
                )
                .expect("count open claims of a closed task");
            assert_eq!(
                open, 0,
                "{context}: closed task {task} must have zero open claims"
            );
        }
        assert_eq!(
            observed, self.shadow.closed,
            "{context}: the shadow model must know every closure the database holds"
        );
        let active_attempts: i64 = self
            .raw
            .query_row(
                "SELECT COUNT(*) FROM attempts a JOIN task_closures tc ON tc.task_id = a.task_id \
                 WHERE a.lifecycle = 'active'",
                [],
                |row| row.get(0),
            )
            .expect("count active attempts of closed tasks");
        assert_eq!(
            active_attempts, 0,
            "{context}: terminal closure must interrupt every active attempt"
        );
    }

    fn verify_foreign_keys(&self, context: &str) {
        let mut statement = self
            .raw
            .prepare("PRAGMA foreign_key_check")
            .expect("prepare foreign key check");
        let mut rows = statement.query([]).expect("run foreign key check");
        let mut violations = 0_usize;
        while let Some(row) = rows.next().expect("read foreign key violation") {
            let table: String = row.get(0).expect("violating table name");
            eprintln!("{context}: foreign key violation in {table}");
            violations += 1;
        }
        assert_eq!(
            violations, 0,
            "{context}: PRAGMA foreign_key_check must return no rows"
        );
    }

    fn verify_status_consistency(
        &self,
        context: &str,
        now: Timestamp,
        details: &BTreeMap<TaskId, TaskDetail>,
    ) {
        for repository in &self.shadow.repos {
            let expected = self.expected_summary(*repository, None, now, details);
            let actual = self
                .db
                .repository_workflow_summary(*repository, None, now)
                .unwrap_or_else(|error| {
                    panic!("{context}: repository_workflow_summary failed: {error:?}")
                });
            assert_eq!(
                actual, expected,
                "{context}: repository {repository} workflow summary disagrees with ground truth"
            );
        }
        if self.step.is_multiple_of(10) {
            for (repository, worktree) in &self.shadow.worktrees {
                let expected = self.expected_summary(*repository, Some(*worktree), now, details);
                let actual = self
                    .db
                    .repository_workflow_summary(*repository, Some(*worktree), now)
                    .unwrap_or_else(|error| {
                        panic!("{context}: worktree-scoped summary failed: {error:?}")
                    });
                assert_eq!(
                    actual, expected,
                    "{context}: worktree {worktree} summary disagrees with ground truth"
                );
            }
        }
    }

    /// Ground truth for [`Database::repository_workflow_summary`], derived from
    /// `list_work_items`, `describe_task`, `describe_work_item`,
    /// `list_findings` and the explicit worktree bindings only.
    fn expected_summary(
        &self,
        repository: RepositoryId,
        worktree: Option<WorktreeId>,
        now: Timestamp,
        details: &BTreeMap<TaskId, TaskDetail>,
    ) -> RepositoryWorkflowSummary {
        let mut relevant: BTreeSet<WorkItemId> = BTreeSet::new();
        let associated = self
            .db
            .list_work_items(Some(repository))
            .expect("list work items of a repository");
        for detail in &associated {
            assert!(
                detail
                    .repositories
                    .iter()
                    .any(|candidate| candidate.id == repository),
                "seed={} step={}: a repository-filtered work item must reference it",
                self.seed,
                self.step
            );
            for bound in &detail.bound_worktree_ids {
                assert_eq!(
                    self.shadow.bindings.get(bound),
                    Some(&detail.work_item.id),
                    "seed={} step={}: bound worktree {bound} disagrees with the shadow model",
                    self.seed,
                    self.step
                );
            }
            relevant.insert(detail.work_item.id);
        }
        let bound_work_item_id = worktree.and_then(|worktree| {
            let bound = self.shadow.bindings.get(&worktree).copied();
            if let Some(work_item) = bound {
                let detail = self
                    .db
                    .describe_work_item(work_item)
                    .expect("describe a bound work item");
                assert!(
                    detail.bound_worktree_ids.contains(&worktree),
                    "seed={} step={}: describe_work_item is missing binding {worktree}",
                    self.seed,
                    self.step
                );
                relevant.insert(work_item);
            }
            bound
        });

        let mut tasks: Vec<&TaskDetail> = details
            .values()
            .filter(|detail| detail.status.is_open())
            .filter(|detail| relevant.contains(&detail.task.work_item_id))
            .collect();
        tasks.sort_by_key(|detail| (detail.task.created_at_ms, detail.task.id));

        let mut active_tasks = Vec::with_capacity(tasks.len());
        let mut stage_counts = WorkflowStageCounts::default();
        for detail in tasks {
            let mut accepted: HashSet<StageId> = HashSet::new();
            for summary in &detail.stage_states {
                if summary
                    .latest_attempt
                    .as_ref()
                    .is_some_and(AttemptRecord::is_accepted)
                {
                    accepted.insert(summary.stage_id);
                }
            }
            let mut predecessors: HashMap<StageId, Vec<StageId>> = HashMap::new();
            for dependency in &detail.dependencies {
                predecessors
                    .entry(dependency.stage_id)
                    .or_default()
                    .push(dependency.depends_on_stage_id);
            }
            let mut summary = olorin::models::ActiveTaskSummary {
                task_id: detail.task.id,
                work_item_id: detail.task.work_item_id,
                title: detail.task.title.clone(),
                owner: detail.task.owner.clone(),
                default_approver: detail.task.default_approver.clone(),
                deferred: detail.deferral.clone(),
                required_accepted: 0,
                required_total: detail
                    .stages
                    .iter()
                    .filter(|stage| {
                        stage.required
                            && !detail.stage_states.iter().any(|state| {
                                state.stage_id == stage.id
                                    && state.state == StageExecutionState::Superseded
                            })
                    })
                    .count() as i64,
                externally_blocked_stage_ids: Vec::new(),
                deferred_stage_ids: Vec::new(),
                stages: Vec::new(),
                eligible_stage_ids: Vec::new(),
                claimed_stage_ids: Vec::new(),
                stale_stage_ids: Vec::new(),
                submitted_stage_ids: Vec::new(),
            };
            for stage in &detail.stages {
                let stage_state = detail
                    .stage_states
                    .iter()
                    .find(|summary| summary.stage_id == stage.id)
                    .expect("every stage has a state summary");
                let claim = stage_state.open_claim.as_ref().map(|claim| ClaimRecord {
                    status: derive_claim_status(None, claim.expires_at_ms, now),
                    ..claim.clone()
                });
                let attempts: Vec<AttemptRecord> =
                    stage_state.latest_attempt.iter().cloned().collect();
                let empty: Vec<StageId> = Vec::new();
                let stage_predecessors = predecessors.get(&stage.id).unwrap_or(&empty);
                let (state, _) = evaluate_stage_state(
                    &detail.status,
                    stage.id,
                    stage_state.superseded_by,
                    claim.as_ref(),
                    &attempts,
                    stage_predecessors,
                    &accepted,
                    detail.deferral.as_ref(),
                    stage_state.deferral.as_ref(),
                    now,
                );
                if state == StageExecutionState::Accepted {
                    stage_counts.accepted += 1;
                    if stage.required {
                        summary.required_accepted += 1;
                    }
                    continue;
                }
                if state == StageExecutionState::Superseded
                    || state == StageExecutionState::TaskClosed
                {
                    continue;
                }
                match state {
                    StageExecutionState::Eligible => {
                        summary.eligible_stage_ids.push(stage.id);
                        stage_counts.eligible += 1;
                    }
                    StageExecutionState::Claimed => {
                        summary.claimed_stage_ids.push(stage.id);
                        stage_counts.claimed += 1;
                    }
                    StageExecutionState::Stale => {
                        summary.stale_stage_ids.push(stage.id);
                        stage_counts.stale += 1;
                    }
                    StageExecutionState::Submitted => {
                        summary.submitted_stage_ids.push(stage.id);
                        stage_counts.submitted += 1;
                    }
                    StageExecutionState::BlockedByDependencies => {
                        stage_counts.blocked_by_dependencies += 1;
                    }
                    StageExecutionState::ExternallyBlocked => {
                        summary.externally_blocked_stage_ids.push(stage.id);
                        stage_counts.externally_blocked += 1;
                    }
                    StageExecutionState::Deferred => {
                        summary.deferred_stage_ids.push(stage.id);
                        stage_counts.deferred += 1;
                    }
                    StageExecutionState::Accepted
                    | StageExecutionState::Superseded
                    | StageExecutionState::TaskClosed => {}
                }
            }
            summary.stages = detail
                .stages
                .iter()
                .filter(|stage| {
                    !detail.stage_states.iter().any(|state| {
                        state.stage_id == stage.id
                            && matches!(
                                state.state,
                                StageExecutionState::Accepted | StageExecutionState::Superseded
                            )
                    })
                })
                .map(|stage| {
                    let state = detail
                        .stage_states
                        .iter()
                        .find(|state| state.stage_id == stage.id)
                        .expect("every stage has a state summary");
                    olorin::models::StatusStageItem {
                        stage_id: stage.id,
                        title: stage.title.clone(),
                        required: stage.required,
                        state: state.state,
                        assignee: state.assignee.clone(),
                        effective_approver: olorin::roles::effective_approver(
                            stage.approver.as_deref(),
                            detail.task.default_approver.as_deref(),
                            &detail.task.owner,
                        )
                        .to_owned(),
                        blocker_reason: state.blocker_reason.clone(),
                        blocker_class: (state.state == StageExecutionState::ExternallyBlocked)
                            .then(|| {
                                state
                                    .latest_attempt
                                    .as_ref()
                                    .and_then(|attempt| attempt.blocker.as_ref())
                                    .map(|blocker| blocker.class.as_str().to_owned())
                            })
                            .flatten(),
                        unblock_action: (state.state == StageExecutionState::ExternallyBlocked)
                            .then(|| {
                                state
                                    .latest_attempt
                                    .as_ref()
                                    .and_then(|attempt| attempt.blocker.as_ref())
                                    .map(|blocker| blocker.unblock_action.clone())
                            })
                            .flatten(),
                        deferral: state.deferral.clone(),
                        holder: state
                            .open_claim
                            .as_ref()
                            .map(|claim| claim.holder.actor.clone()),
                        claim_age_ms: state.open_claim.as_ref().map(|claim| {
                            now.unix_millis()
                                .saturating_sub(claim.acquired_at_ms.unix_millis())
                        }),
                        claim_expires_at_ms: state
                            .open_claim
                            .as_ref()
                            .map(|claim| claim.expires_at_ms),
                    }
                })
                .collect();
            summary.eligible_stage_ids.sort();
            summary.claimed_stage_ids.sort();
            summary.stale_stage_ids.sort();
            summary.submitted_stage_ids.sort();
            active_tasks.push(summary);
        }

        let unresolved_findings = self
            .db
            .list_findings(&olorin::models::ListFindingsFilter {
                repository_id: Some(repository),
                work_item_id: None,
                task_id: None,
                stage_id: None,
                disposition: None,
                unresolved_only: true,
                limit: 200,
                cursor: None,
            })
            .expect("list unresolved repository findings")
            .len() as i64;

        RepositoryWorkflowSummary {
            repository_id: repository,
            bound_work_item_id,
            active_tasks_total: active_tasks.len() as i64,
            active_tasks_has_more: active_tasks.len() > 50,
            active_tasks,
            stage_counts,
            unresolved_findings,
        }
    }

    fn count(&self, sql: &str, context: &str) -> i64 {
        self.raw
            .query_row(sql, [], |row| row.get(0))
            .unwrap_or_else(|error| panic!("{context}: count query failed: {error:?}"))
    }

    fn blob_set(&self, sql: &str, context: &str) -> HashSet<Vec<u8>> {
        let mut statement = self
            .raw
            .prepare(sql)
            .unwrap_or_else(|error| panic!("{context}: prepare blob set failed: {error:?}"));
        let rows = statement
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .unwrap_or_else(|error| panic!("{context}: query blob set failed: {error:?}"));
        rows.collect::<Result<HashSet<_>, _>>()
            .unwrap_or_else(|error| panic!("{context}: decode blob set failed: {error:?}"))
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

// ---------------------------------------------------------------------------
// Randomized plan construction
// ---------------------------------------------------------------------------

fn plan(rng: &mut SplitMix64, shadow: &Shadow, views: &[TaskView], step: usize) -> Action {
    let open_views: Vec<&TaskView> = views.iter().filter(|view| view.open()).collect();
    let closed_tasks: Vec<TaskId> = shadow.closed.iter().copied().collect();

    if shadow.work_items.is_empty() {
        return Action::CreateWorkItem {
            repos: shadow.repos.clone(),
        };
    }
    if shadow.tasks.is_empty() {
        let work_item = shadow.work_items[rng.pick_index(shadow.work_items.len())];
        return if rng.percent(60) {
            Action::CreateSimpleClaimedTask { work_item }
        } else {
            Action::CreateTask { work_item }
        };
    }

    // Deliberately probe terminal tasks: every task/stage mutation must be
    // refused with `task_closed`.
    if !closed_tasks.is_empty() && rng.percent(16) {
        let task = closed_tasks[rng.pick_index(closed_tasks.len())];
        let mut stages: Vec<StageId> = shadow
            .stage_task
            .iter()
            .filter(|(_, owner)| **owner == task)
            .map(|(stage, _)| *stage)
            .collect();
        stages.sort();
        return match rng.gen_range(0, 5) {
            0 => Action::AddStage {
                task,
                required: rng.percent(50),
                actor_name: OWNER.to_owned(),
            },
            1 if !stages.is_empty() => Action::EditStage {
                stage: stages[rng.pick_index(stages.len())],
                actor_name: OWNER.to_owned(),
            },
            2 if !stages.is_empty() => Action::Claim {
                stage: stages[rng.pick_index(stages.len())],
                actor_name: WORKER1.to_owned(),
                lease_ms: None,
                resume_blocked: false,
            },
            3 => Action::Close {
                task,
                kind: TaskClosureOutcomeKind::Cancelled,
                actor_name: OWNER.to_owned(),
            },
            _ => Action::SetEditors {
                task,
                actor_name: OWNER.to_owned(),
                conflicting: false,
            },
        };
    }

    // Findings stay mutable in a repository whose tasks are terminal.
    let closed_repositories = shadow.closed_repositories();
    if !closed_repositories.is_empty() && rng.percent(14) {
        let repository = *closed_repositories
            .iter()
            .nth(rng.pick_index(closed_repositories.len()))
            .expect("non-empty closed repository set");
        let candidates: Vec<FindingId> = shadow
            .findings
            .iter()
            .copied()
            .filter(|finding| shadow.finding_repo.get(finding) == Some(&repository))
            .collect();
        if !candidates.is_empty() && rng.percent(60) {
            return Action::UpdateFinding {
                finding: candidates[rng.pick_index(candidates.len())],
                actor_name: random_actor(rng, true),
                on_closed_repository: true,
            };
        }
        return Action::AddFinding {
            repository,
            actor_name: random_actor(rng, true),
            on_closed_repository: true,
        };
    }

    // Collect stage-level candidate pools from the current snapshot.
    let mut task_ids: Vec<TaskId> = Vec::new();
    let mut editable: Vec<StageId> = Vec::new();
    let mut eligible: Vec<StageId> = Vec::new();
    let mut blocked: Vec<StageId> = Vec::new();
    let mut externally_blocked: Vec<StageId> = Vec::new();
    let mut pending: Vec<(StageId, AttemptId)> = Vec::new();
    let mut claimed: Vec<(StageId, ClaimRecord)> = Vec::new();
    let mut deps: Vec<(StageId, StageId)> = Vec::new();
    let mut all_stages_by_task: HashMap<TaskId, Vec<StageId>> = HashMap::new();
    for view in &open_views {
        let task = view.detail.task.id;
        task_ids.push(task);
        let mut stages_of_task = Vec::new();
        for stage in &view.detail.stages {
            stages_of_task.push(stage.id);
            if let Some(summary) = view.summary(stage.id) {
                match summary.state {
                    StageExecutionState::Eligible => eligible.push(stage.id),
                    StageExecutionState::BlockedByDependencies => blocked.push(stage.id),
                    StageExecutionState::ExternallyBlocked => externally_blocked.push(stage.id),
                    _ => {}
                }
                if let Some(attempt) = &summary.latest_attempt
                    && attempt.is_pending_review()
                {
                    pending.push((stage.id, attempt.id));
                }
                if let Some(claim) = &summary.open_claim {
                    claimed.push((stage.id, claim.clone()));
                }
                if summary.superseded_by.is_none()
                    && summary.open_claim.is_none()
                    && summary.latest_attempt.is_none()
                {
                    editable.push(stage.id);
                }
            }
        }
        all_stages_by_task.insert(task, stages_of_task);
        for dependency in &view.detail.dependencies {
            deps.push((dependency.stage_id, dependency.depends_on_stage_id));
        }
    }
    if task_ids.is_empty() {
        let work_item = shadow.work_items[rng.pick_index(shadow.work_items.len())];
        return if rng.percent(50) {
            Action::CreateSimpleClaimedTask { work_item }
        } else {
            Action::CreateTask { work_item }
        };
    }
    let dependency_set: HashSet<(StageId, StageId)> = deps.iter().copied().collect();
    let now = Timestamp::now().expect("read the clock while planning");
    let now_millis = now.unix_millis();
    let recoverable: Vec<(StageId, ClaimRecord)> = claimed
        .iter()
        .filter(|(_, claim)| {
            claim.lease_ms.as_millis() <= 5 || claim.expires_at_ms.unix_millis() <= now_millis
        })
        .cloned()
        .collect();
    let live_claims: Vec<(StageId, ClaimRecord)> = claimed
        .iter()
        .filter(|(_, claim)| claim.expires_at_ms.unix_millis() > now_millis)
        .cloned()
        .collect();

    // Rotate the action family deterministically, then randomize every target,
    // actor, lease and outcome inside the family. Rotation is what guarantees
    // that rarely reachable transitions (supersession, stale recovery, transfer,
    // completion) are actually exercised instead of merely being possible.
    if step.is_multiple_of(29) && !claimed.is_empty() {
        let (stage, claim) = claimed[rng.pick_index(claimed.len())].clone();
        if let Some(to_actor) = [WORKER1, WORKER2, EDITOR, OUTSIDER]
            .into_iter()
            .find(|actor| *actor != claim.holder.actor)
        {
            return Action::Transfer {
                stage,
                actor_name: claim.holder.actor.clone(),
                to_actor: to_actor.to_owned(),
            };
        }
    }
    if step.is_multiple_of(23) && !shadow.bindings.is_empty() {
        let mut bound: Vec<WorktreeId> = shadow.bindings.keys().copied().collect();
        bound.sort();
        return Action::UnbindWorktree {
            worktree: bound[rng.pick_index(bound.len())],
            actor_name: random_actor(rng, true),
        };
    }
    if step.is_multiple_of(17) && !shadow.worktrees.is_empty() && !shadow.work_items.is_empty() {
        let (_, worktree) = shadow.worktrees[rng.pick_index(shadow.worktrees.len())];
        return Action::BindWorktree {
            worktree,
            work_item: shadow.work_items[rng.pick_index(shadow.work_items.len())],
            actor_name: random_actor(rng, true),
        };
    }
    match step % 16 {
        // Families are rotated so that a fresh, never-attempted stage is created
        // every decade; the next two families can then edit its graph and
        // supersede it before a claim turns it into history.
        0 => return add_stage_action(rng, &task_ids),
        1 => {
            if let Some(action) =
                dependency_action(rng, shadow, &editable, &all_stages_by_task, &dependency_set)
            {
                return action;
            }
            return add_stage_action(rng, &task_ids);
        }
        2 => {
            if let Some(action) = supersede_action(rng, &editable) {
                return action;
            }
            return add_stage_action(rng, &task_ids);
        }
        3 => {
            if let Some(action) = claim_from(rng, step, &eligible, &blocked, &externally_blocked) {
                return action;
            }
        }
        4 => {
            // Even decades submit the claim created by family 3; odd decades
            // keep it alive so the lifecycle family has a claim to act on.
            if (step / 10).is_multiple_of(2)
                && let Some(action) = submit_from(rng, views, shadow, &claimed)
            {
                return action;
            }
        }
        5 => {
            if let Some(action) = review_from(rng, views, shadow, &pending) {
                return action;
            }
        }
        6 => {
            if let Some(action) =
                lifecycle_from(rng, step / 10 % 4, &claimed, &recoverable, &live_claims)
            {
                return action;
            }
        }
        7 => {
            if let Some(action) = context_action(rng, shadow) {
                return action;
            }
        }
        8 => {
            if let Some(action) = edit_action(rng, &editable, &task_ids) {
                return action;
            }
        }
        9 => {
            if let Some(action) = close_action(rng, views, &task_ids) {
                return action;
            }
        }
        10 => {
            if !shadow.work_items.is_empty() {
                let work_item = shadow.work_items[rng.pick_index(shadow.work_items.len())];
                return Action::CreateTaskWithPolicySnapshot {
                    work_item,
                    stage_title: format!("policy-stage-{step}"),
                };
            }
        }
        11 => {
            let claimed_tasks: HashSet<TaskId> = claimed
                .iter()
                .map(|(stage, _)| shadow.stage_task[stage])
                .collect();
            let with_stages = |task: &TaskId| shadow.stage_task.values().any(|owner| owner == task);
            let candidates: Vec<TaskId> = task_ids
                .iter()
                .copied()
                .filter(|task| !claimed_tasks.contains(task) && with_stages(task))
                .collect();
            let open_claim_candidates: Vec<TaskId> = task_ids
                .iter()
                .copied()
                .filter(|task| claimed_tasks.contains(task))
                .collect();
            if !open_claim_candidates.is_empty() && (candidates.is_empty() || rng.percent(25)) {
                return Action::RefreshTaskPolicy {
                    task: open_claim_candidates[rng.pick_index(open_claim_candidates.len())],
                    actor_name: OWNER.to_owned(),
                };
            }
            if !candidates.is_empty() {
                return Action::RefreshTaskPolicy {
                    task: candidates[rng.pick_index(candidates.len())],
                    actor_name: OWNER.to_owned(),
                };
            }
            if !task_ids.is_empty() {
                return Action::RefreshTaskPolicy {
                    task: task_ids[rng.pick_index(task_ids.len())],
                    actor_name: OWNER.to_owned(),
                };
            }
        }
        12 => {
            if !shadow.repos.is_empty() {
                return Action::ImportVerificationRun {
                    repository: shadow.repos[rng.pick_index(shadow.repos.len())],
                    invalid: rng.percent(25),
                };
            }
        }
        13 => {
            if !task_ids.is_empty() && !shadow.repos.is_empty() {
                let task = task_ids[rng.pick_index(task_ids.len())];
                let repository = shadow.task_work_item.get(&task).and_then(|work_item| {
                    shadow
                        .work_item_repos
                        .get(work_item)
                        .and_then(|repos| repos.first().copied())
                });
                if let Some(repository) = repository {
                    let stages: Vec<StageId> = shadow
                        .stage_task
                        .iter()
                        .filter(|(_, owner)| **owner == task)
                        .map(|(stage, _)| *stage)
                        .collect();
                    let stage = if !stages.is_empty() && rng.percent(35) {
                        Some(stages[rng.pick_index(stages.len())])
                    } else {
                        None
                    };
                    return Action::GrantWaiver {
                        repository,
                        task,
                        stage,
                        expired: rng.percent(25),
                    };
                }
            }
        }
        14 => {
            if !shadow.waivers.is_empty() {
                let revoked: Vec<VerificationWaiverId> = shadow
                    .waivers
                    .iter()
                    .copied()
                    .filter(|waiver| shadow.revoked_waivers.contains(waiver))
                    .collect();
                let live: Vec<VerificationWaiverId> = shadow
                    .waivers
                    .iter()
                    .copied()
                    .filter(|waiver| !shadow.revoked_waivers.contains(waiver))
                    .collect();
                let already_revoked = !revoked.is_empty() && (live.is_empty() || rng.percent(25));
                let pool = if already_revoked { &revoked } else { &live };
                if let Some(waiver) = pool.get(rng.pick_index(pool.len())) {
                    return Action::RevokeWaiver {
                        waiver: *waiver,
                        already_revoked,
                    };
                }
            }
        }
        15 if !shadow.runs.is_empty() => {
            return Action::SetBaseline {
                run: shadow.runs[rng.pick_index(shadow.runs.len())],
                mismatched: rng.percent(25),
            };
        }
        _ => {}
    }

    if !eligible.is_empty() && rng.percent(55) {
        let stage = eligible[rng.pick_index(eligible.len())];
        return claim_action(rng, stage);
    }
    if !editable.is_empty() && rng.percent(40) {
        return Action::AddStage {
            task: shadow.stage_task[&editable[rng.pick_index(editable.len())]],
            required: rng.percent(50),
            actor_name: random_actor(rng, false),
        };
    }

    // Generic fallback: a weighted list of per-candidate entries. Availability
    // itself is a weight; the fixed weights bias the interesting transitions.
    let mut picks: Vec<(u32, Action)> = Vec::new();
    picks.push((
        2,
        Action::CreateWorkItem {
            repos: shadow.repos.clone(),
        },
    ));
    for work_item in &shadow.work_items {
        picks.push((
            3,
            Action::CreateTask {
                work_item: *work_item,
            },
        ));
        picks.push((
            4,
            Action::CreateSimpleClaimedTask {
                work_item: *work_item,
            },
        ));
    }
    if !shadow.repos.is_empty() {
        picks.push((
            4,
            Action::AddFinding {
                repository: shadow.repos[rng.pick_index(shadow.repos.len())],
                actor_name: random_actor(rng, true),
                on_closed_repository: false,
            },
        ));
    }
    if !shadow.findings.is_empty() {
        let finding = shadow.findings[rng.pick_index(shadow.findings.len())];
        picks.push((
            4,
            Action::UpdateFinding {
                finding,
                actor_name: random_actor(rng, true),
                on_closed_repository: false,
            },
        ));
        picks.push((
            2,
            Action::AddEvidenceFinding {
                finding,
                actor_name: random_actor(rng, true),
            },
        ));
    }
    if !shadow.attempts.is_empty() {
        let attempts = sorted_attempt_ids(shadow);
        picks.push((
            2,
            Action::AddEvidenceAttempt {
                attempt: attempts[rng.pick_index(attempts.len())],
                actor_name: random_actor(rng, true),
            },
        ));
    }
    picks.push((
        2,
        Action::AddExternalRef {
            actor_name: random_actor(rng, true),
        },
    ));
    if !shadow.work_items.is_empty() && !shadow.worktrees.is_empty() {
        let (_, worktree) = shadow.worktrees[rng.pick_index(shadow.worktrees.len())];
        let work_item = shadow.work_items[rng.pick_index(shadow.work_items.len())];
        picks.push((
            3,
            Action::BindWorktree {
                worktree,
                work_item,
                actor_name: random_actor(rng, true),
            },
        ));
    }
    if !shadow.bindings.is_empty() {
        let mut bound: Vec<WorktreeId> = shadow.bindings.keys().copied().collect();
        bound.sort();
        picks.push((
            2,
            Action::UnbindWorktree {
                worktree: bound[rng.pick_index(bound.len())],
                actor_name: random_actor(rng, true),
            },
        ));
    }
    if !shadow.work_items.is_empty() {
        let work_item = shadow.work_items[rng.pick_index(shadow.work_items.len())];
        picks.push((
            3,
            Action::CreateTaskWithPolicySnapshot {
                work_item,
                stage_title: format!("fallback-policy-{step}"),
            },
        ));
    }
    let refreshable: Vec<TaskId> = task_ids
        .iter()
        .copied()
        .filter(|task| shadow.stage_task.values().any(|owner| owner == task))
        .collect();
    if !refreshable.is_empty() {
        picks.push((
            2,
            Action::RefreshTaskPolicy {
                task: refreshable[rng.pick_index(refreshable.len())],
                actor_name: OWNER.to_owned(),
            },
        ));
    }
    if !shadow.repos.is_empty() {
        picks.push((
            3,
            Action::ImportVerificationRun {
                repository: shadow.repos[rng.pick_index(shadow.repos.len())],
                invalid: rng.percent(25),
            },
        ));
    }
    if !task_ids.is_empty() && !shadow.repos.is_empty() {
        let task = task_ids[rng.pick_index(task_ids.len())];
        if let Some(repository) = shadow.task_work_item.get(&task).and_then(|work_item| {
            shadow
                .work_item_repos
                .get(work_item)
                .and_then(|repos| repos.first().copied())
        }) {
            picks.push((
                2,
                Action::GrantWaiver {
                    repository,
                    task,
                    stage: None,
                    expired: rng.percent(25),
                },
            ));
        }
    }
    if !shadow.waivers.is_empty() {
        picks.push((
            2,
            Action::RevokeWaiver {
                waiver: shadow.waivers[rng.pick_index(shadow.waivers.len())],
                already_revoked: false,
            },
        ));
    }
    if !shadow.runs.is_empty() {
        picks.push((
            2,
            Action::SetBaseline {
                run: shadow.runs[rng.pick_index(shadow.runs.len())],
                mismatched: rng.percent(25),
            },
        ));
    }
    if !shadow.successes.is_empty() {
        picks.push((
            3,
            Action::Replay {
                index: rng.pick_index(shadow.successes.len()),
            },
        ));
    }
    for task in &task_ids {
        picks.push((
            2,
            Action::SetEditors {
                task: *task,
                actor_name: if rng.percent(85) {
                    OWNER.to_owned()
                } else {
                    random_actor(rng, true)
                },
                conflicting: rng.percent(20),
            },
        ));
        picks.push((
            1,
            Action::SetTaskApprover {
                task: *task,
                actor_name: if rng.percent(85) {
                    OWNER.to_owned()
                } else {
                    random_actor(rng, true)
                },
            },
        ));
        let kind = if task_completable(shadow, views, *task) && rng.percent(60) {
            TaskClosureOutcomeKind::Completed
        } else if rng.percent(50) {
            TaskClosureOutcomeKind::Failed
        } else {
            TaskClosureOutcomeKind::Cancelled
        };
        picks.push((
            3,
            Action::Close {
                task: *task,
                kind,
                actor_name: if rng.percent(85) {
                    OWNER.to_owned()
                } else {
                    random_actor(rng, true)
                },
            },
        ));
        picks.push((
            3,
            Action::AddStage {
                task: *task,
                required: rng.percent(50),
                actor_name: random_actor(rng, false),
            },
        ));
    }
    if !editable.is_empty() {
        let stage = editable[rng.pick_index(editable.len())];
        picks.push((
            3,
            Action::EditStage {
                stage,
                actor_name: random_actor(rng, true),
            },
        ));
        picks.push((
            2,
            Action::SetStageApprover {
                stage,
                approver: if rng.percent(55) {
                    Some(APPROVER.to_owned())
                } else {
                    None
                },
                actor_name: if rng.percent(80) {
                    OWNER.to_owned()
                } else {
                    random_actor(rng, true)
                },
            },
        ));
        picks.push((
            3,
            Action::Assign {
                stage,
                assignee: match rng.gen_range(0, 5) {
                    0 => None,
                    1 => Some(WORKER1.to_owned()),
                    2 => Some(WORKER2.to_owned()),
                    3 => Some(EDITOR.to_owned()),
                    _ => Some(OUTSIDER.to_owned()),
                },
                actor_name: random_actor(rng, false),
            },
        ));
        picks.push((
            2,
            Action::RemoveStage {
                stage,
                actor_name: random_actor(rng, false),
            },
        ));
    }
    if !blocked.is_empty() {
        picks.push((
            3,
            Action::Claim {
                stage: blocked[rng.pick_index(blocked.len())],
                actor_name: WORKER1.to_owned(),
                lease_ms: None,
                resume_blocked: false,
            },
        ));
    }
    if !deps.is_empty() {
        let (stage, predecessor) = deps[rng.pick_index(deps.len())];
        picks.push((
            2,
            Action::RemoveDependency {
                stage,
                predecessor,
                actor_name: random_actor(rng, false),
            },
        ));
    }
    let total: u64 = picks.iter().map(|(weight, _)| u64::from(*weight)).sum();
    let mut roll = rng.gen_range(0, total.max(1));
    for (weight, action) in &picks {
        let weight = u64::from(*weight);
        if roll < weight {
            return action.clone();
        }
        roll -= weight;
    }
    picks[picks.len() - 1].1.clone()
}

fn dependency_action(
    rng: &mut SplitMix64,
    shadow: &Shadow,
    editable: &[StageId],
    all_stages_by_task: &HashMap<TaskId, Vec<StageId>>,
    dependency_set: &HashSet<(StageId, StageId)>,
) -> Option<Action> {
    if editable.is_empty() {
        return None;
    }
    let stage = editable[rng.pick_index(editable.len())];
    let task = shadow.stage_task.get(&stage).copied()?;
    let candidates: Vec<StageId> = all_stages_by_task
        .get(&task)?
        .iter()
        .copied()
        .filter(|candidate| *candidate != stage)
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let mut predecessor = candidates[rng.pick_index(candidates.len())];
    if dependency_set.contains(&(stage, predecessor)) && !rng.percent(30) {
        predecessor = candidates[rng.pick_index(candidates.len())];
    }
    Some(Action::AddDependency {
        stage,
        predecessor,
        actor_name: if rng.percent(85) {
            OWNER.to_owned()
        } else {
            random_actor(rng, false)
        },
    })
}

fn supersede_action(rng: &mut SplitMix64, editable: &[StageId]) -> Option<Action> {
    if editable.is_empty() {
        return None;
    }
    Some(Action::Supersede {
        stage: editable[rng.pick_index(editable.len())],
        required: rng.percent(50),
        actor_name: if rng.percent(85) {
            OWNER.to_owned()
        } else {
            EDITOR.to_owned()
        },
    })
}

fn claim_from(
    rng: &mut SplitMix64,
    step: usize,
    eligible: &[StageId],
    blocked: &[StageId],
    externally_blocked: &[StageId],
) -> Option<Action> {
    // A claim of a stage with an unmet predecessor must be refused; the fixed
    // cadence makes that ordering guard reachable even when other stages are
    // eligible.
    if step % 20 == 14 && !externally_blocked.is_empty() {
        let stage = externally_blocked[rng.pick_index(externally_blocked.len())];
        let mut action = claim_action(rng, stage);
        if let Action::Claim { resume_blocked, .. } = &mut action {
            *resume_blocked = true;
        }
        return Some(action);
    }
    if step % 20 == 13 && !blocked.is_empty() {
        let stage = blocked[rng.pick_index(blocked.len())];
        return Some(claim_action(rng, stage));
    }
    if !eligible.is_empty() {
        let stage = eligible[rng.pick_index(eligible.len())];
        let mut action = claim_action(rng, stage);
        // A short lease on a fixed cadence guarantees that the lifecycle family
        // a few steps later has a genuinely expired claim to recover.
        if (step / 10).is_multiple_of(2)
            && let Action::Claim { lease_ms, .. } = &mut action
        {
            *lease_ms = Some(1);
        }
        return Some(action);
    }
    if !blocked.is_empty() && (rng.percent(60) || step % 20 == 13) {
        let stage = blocked[rng.pick_index(blocked.len())];
        return Some(claim_action(rng, stage));
    }
    None
}

fn submit_from(
    rng: &mut SplitMix64,
    views: &[TaskView],
    shadow: &Shadow,
    claimed: &[(StageId, ClaimRecord)],
) -> Option<Action> {
    if claimed.is_empty() {
        return None;
    }
    let (stage, claim) = claimed[rng.pick_index(claimed.len())].clone();
    let holder = claim.holder.actor.clone();
    let approver = effective_approver_of(views, shadow, stage);
    let can_self_accept = holder == approver;
    if !can_self_accept {
        return Some(submit_action(rng, stage, holder, false));
    }
    let task = shadow.stage_task.get(&stage).copied()?;
    let complete = rng.percent(45) && completable_if_accepted(views, task, stage);
    let roll = rng.gen_range(0, 100);
    let (self_accept, complete_task) = if roll < 45 {
        (false, false)
    } else {
        (true, complete)
    };
    let outcome = if self_accept {
        SubmitOutcomeKind::Succeeded
    } else {
        match rng.gen_range(0, 10) {
            0 => SubmitOutcomeKind::Failed,
            1 => SubmitOutcomeKind::Blocked,
            _ => SubmitOutcomeKind::Succeeded,
        }
    };
    Some(Action::Submit {
        stage,
        actor_name: holder,
        outcome,
        self_accept,
        complete_task,
    })
}

fn review_from(
    rng: &mut SplitMix64,
    views: &[TaskView],
    shadow: &Shadow,
    pending: &[(StageId, AttemptId)],
) -> Option<Action> {
    if pending.is_empty() {
        return None;
    }
    let (stage, attempt) = pending[rng.pick_index(pending.len())];
    let actor_name = approver_for(rng, views, shadow, stage);
    Some(if rng.percent(65) {
        Action::Accept {
            stage,
            attempt,
            actor_name,
        }
    } else {
        Action::Reject {
            stage,
            attempt,
            actor_name,
        }
    })
}

fn lifecycle_from(
    rng: &mut SplitMix64,
    kind_index: usize,
    claimed: &[(StageId, ClaimRecord)],
    recoverable: &[(StageId, ClaimRecord)],
    live_claims: &[(StageId, ClaimRecord)],
) -> Option<Action> {
    // The lifecycle verb rotates by decade, so recovery, release, transfer and
    // renewal are each reached by construction instead of by luck.
    match kind_index {
        0 => {
            if recoverable.is_empty() {
                return None;
            }
            let (stage, _) = recoverable[rng.pick_index(recoverable.len())];
            Some(Action::Recover {
                stage,
                actor_name: if rng.percent(85) {
                    OWNER.to_owned()
                } else {
                    EDITOR.to_owned()
                },
            })
        }
        1 => {
            if claimed.is_empty() {
                return None;
            }
            let (stage, claim) = claimed[rng.pick_index(claimed.len())].clone();
            // The holder always has release authority; a random actor usually
            // does not, so keep the release legal and randomize elsewhere.
            Some(Action::Release {
                stage,
                actor_name: claim.holder.actor.clone(),
            })
        }
        2 => {
            if claimed.is_empty() {
                return None;
            }
            let (stage, claim) = claimed[rng.pick_index(claimed.len())].clone();
            Some(Action::Transfer {
                stage,
                actor_name: claim.holder.actor.clone(),
                to_actor: random_actor(rng, false),
            })
        }
        _ => {
            let pool = if live_claims.is_empty() {
                claimed
            } else {
                live_claims
            };
            if pool.is_empty() {
                return None;
            }
            let (stage, claim) = pool[rng.pick_index(pool.len())].clone();
            Some(Action::Renew {
                stage,
                actor_name: if rng.percent(85) {
                    claim.holder.actor.clone()
                } else {
                    random_actor(rng, true)
                },
            })
        }
    }
}

fn context_action(rng: &mut SplitMix64, shadow: &Shadow) -> Option<Action> {
    let roll = rng.gen_range(0, 100);
    if roll < 25 && !shadow.repos.is_empty() {
        return Some(Action::AddFinding {
            repository: shadow.repos[rng.pick_index(shadow.repos.len())],
            actor_name: random_actor(rng, true),
            on_closed_repository: false,
        });
    }
    if roll < 45 && !shadow.findings.is_empty() {
        return Some(Action::UpdateFinding {
            finding: shadow.findings[rng.pick_index(shadow.findings.len())],
            actor_name: random_actor(rng, true),
            on_closed_repository: false,
        });
    }
    if roll < 55 && !shadow.findings.is_empty() {
        return Some(Action::AddEvidenceFinding {
            finding: shadow.findings[rng.pick_index(shadow.findings.len())],
            actor_name: random_actor(rng, true),
        });
    }
    if roll < 65 && !shadow.attempts.is_empty() {
        let attempts = sorted_attempt_ids(shadow);
        return Some(Action::AddEvidenceAttempt {
            attempt: attempts[rng.pick_index(attempts.len())],
            actor_name: random_actor(rng, true),
        });
    }
    if roll < 75 {
        return Some(Action::AddExternalRef {
            actor_name: random_actor(rng, true),
        });
    }
    if roll < 88 && !shadow.worktrees.is_empty() && !shadow.work_items.is_empty() {
        let (_, worktree) = shadow.worktrees[rng.pick_index(shadow.worktrees.len())];
        return Some(Action::BindWorktree {
            worktree,
            work_item: shadow.work_items[rng.pick_index(shadow.work_items.len())],
            actor_name: random_actor(rng, true),
        });
    }
    if roll < 94 && !shadow.bindings.is_empty() {
        let mut bound: Vec<WorktreeId> = shadow.bindings.keys().copied().collect();
        bound.sort();
        return Some(Action::UnbindWorktree {
            worktree: bound[rng.pick_index(bound.len())],
            actor_name: random_actor(rng, true),
        });
    }
    if !shadow.successes.is_empty() {
        return Some(Action::Replay {
            index: rng.pick_index(shadow.successes.len()),
        });
    }
    if !shadow.repos.is_empty() {
        return Some(Action::AddFinding {
            repository: shadow.repos[rng.pick_index(shadow.repos.len())],
            actor_name: random_actor(rng, true),
            on_closed_repository: false,
        });
    }
    None
}

fn close_action(rng: &mut SplitMix64, views: &[TaskView], task_ids: &[TaskId]) -> Option<Action> {
    if task_ids.is_empty() {
        return None;
    }
    let task = task_ids[rng.pick_index(task_ids.len())];
    let completable = views
        .iter()
        .find(|view| view.detail.task.id == task)
        .is_some_and(|view| {
            let superseded: HashSet<StageId> = view
                .detail
                .stage_states
                .iter()
                .filter(|summary| summary.superseded_by.is_some())
                .map(|summary| summary.stage_id)
                .collect();
            let accepted: HashSet<StageId> = view
                .detail
                .stage_states
                .iter()
                .filter(|summary| {
                    summary
                        .latest_attempt
                        .as_ref()
                        .is_some_and(AttemptRecord::is_accepted)
                })
                .map(|summary| summary.stage_id)
                .collect();
            view.detail.stages.iter().all(|stage| {
                !stage.required || superseded.contains(&stage.id) || accepted.contains(&stage.id)
            })
        });
    let kind = if completable && rng.percent(55) {
        TaskClosureOutcomeKind::Completed
    } else if rng.percent(50) {
        TaskClosureOutcomeKind::Failed
    } else {
        TaskClosureOutcomeKind::Cancelled
    };
    Some(Action::Close {
        task,
        kind,
        actor_name: if rng.percent(85) {
            OWNER.to_owned()
        } else {
            random_actor(rng, true)
        },
    })
}

fn add_stage_action(rng: &mut SplitMix64, task_ids: &[TaskId]) -> Action {
    Action::AddStage {
        task: task_ids[rng.pick_index(task_ids.len())],
        required: rng.percent(50),
        actor_name: if rng.percent(85) {
            OWNER.to_owned()
        } else {
            random_actor(rng, false)
        },
    }
}

fn edit_action(rng: &mut SplitMix64, editable: &[StageId], task_ids: &[TaskId]) -> Option<Action> {
    if !editable.is_empty() {
        let stage = editable[rng.pick_index(editable.len())];
        return Some(match rng.gen_range(0, 6) {
            0 => Action::EditStage {
                stage,
                actor_name: random_actor(rng, true),
            },
            1 => Action::SetStageApprover {
                stage,
                approver: if rng.percent(55) {
                    Some(APPROVER.to_owned())
                } else {
                    None
                },
                actor_name: if rng.percent(80) {
                    OWNER.to_owned()
                } else {
                    random_actor(rng, true)
                },
            },
            2 => Action::Assign {
                stage,
                assignee: match rng.gen_range(0, 5) {
                    0 => None,
                    1 => Some(WORKER1.to_owned()),
                    2 => Some(WORKER2.to_owned()),
                    3 => Some(EDITOR.to_owned()),
                    _ => Some(OUTSIDER.to_owned()),
                },
                actor_name: random_actor(rng, false),
            },
            3 => Action::RemoveStage {
                stage,
                actor_name: random_actor(rng, false),
            },
            _ => Action::AddStage {
                task: task_ids[rng.pick_index(task_ids.len())],
                required: rng.percent(50),
                actor_name: random_actor(rng, false),
            },
        });
    }
    if !task_ids.is_empty() {
        let task = task_ids[rng.pick_index(task_ids.len())];
        return Some(if rng.percent(60) {
            Action::AddStage {
                task,
                required: rng.percent(50),
                actor_name: random_actor(rng, false),
            }
        } else {
            Action::SetEditors {
                task,
                actor_name: if rng.percent(85) {
                    OWNER.to_owned()
                } else {
                    random_actor(rng, true)
                },
                conflicting: rng.percent(20),
            }
        });
    }
    None
}

fn completable_if_accepted(views: &[TaskView], task: TaskId, stage: StageId) -> bool {
    let Some(view) = views
        .iter()
        .find(|view| view.detail.task.id == task && view.open())
    else {
        return false;
    };
    let superseded: HashSet<StageId> = view
        .detail
        .stage_states
        .iter()
        .filter(|summary| summary.superseded_by.is_some())
        .map(|summary| summary.stage_id)
        .collect();
    let mut accepted: HashSet<StageId> = view
        .detail
        .stage_states
        .iter()
        .filter(|summary| {
            summary
                .latest_attempt
                .as_ref()
                .is_some_and(AttemptRecord::is_accepted)
        })
        .map(|summary| summary.stage_id)
        .collect();
    accepted.insert(stage);
    view.detail.stages.iter().all(|candidate| {
        !candidate.required
            || superseded.contains(&candidate.id)
            || accepted.contains(&candidate.id)
    })
}

fn claim_action(rng: &mut SplitMix64, stage: StageId) -> Action {
    let actor_name = if rng.percent(75) {
        [WORKER1, WORKER2][rng.pick_index(2)].to_owned()
    } else {
        random_actor(rng, true)
    };
    Action::Claim {
        stage,
        actor_name,
        lease_ms: if rng.percent(25) { Some(1) } else { None },
        resume_blocked: false,
    }
}

fn submit_action(
    rng: &mut SplitMix64,
    stage: StageId,
    holder: String,
    can_self_accept: bool,
) -> Action {
    if !can_self_accept {
        return if rng.percent(60) {
            Action::Submit {
                stage,
                actor_name: holder,
                outcome: SubmitOutcomeKind::Succeeded,
                self_accept: false,
                complete_task: false,
            }
        } else if rng.percent(50) {
            Action::Submit {
                stage,
                actor_name: holder,
                outcome: SubmitOutcomeKind::Failed,
                self_accept: false,
                complete_task: false,
            }
        } else {
            Action::Submit {
                stage,
                actor_name: holder,
                outcome: SubmitOutcomeKind::Blocked,
                self_accept: false,
                complete_task: false,
            }
        };
    }
    let roll = rng.gen_range(0, 100);
    if roll < 40 {
        return Action::Submit {
            stage,
            actor_name: holder,
            outcome: SubmitOutcomeKind::Succeeded,
            self_accept: false,
            complete_task: false,
        };
    }
    if roll < 60 {
        return Action::Submit {
            stage,
            actor_name: holder,
            outcome: SubmitOutcomeKind::Succeeded,
            self_accept: true,
            complete_task: false,
        };
    }
    if roll < 72 {
        return Action::Submit {
            stage,
            actor_name: holder,
            outcome: SubmitOutcomeKind::Succeeded,
            self_accept: true,
            complete_task: true,
        };
    }
    if roll < 88 {
        return Action::Submit {
            stage,
            actor_name: holder,
            outcome: SubmitOutcomeKind::Failed,
            self_accept: false,
            complete_task: false,
        };
    }
    Action::Submit {
        stage,
        actor_name: holder,
        outcome: SubmitOutcomeKind::Blocked,
        self_accept: false,
        complete_task: false,
    }
}

/// Resolve the effective approver of a stage, occasionally naming somebody else
/// on purpose so unauthorized reviews are exercised too.
fn approver_for(
    rng: &mut SplitMix64,
    views: &[TaskView],
    shadow: &Shadow,
    stage: StageId,
) -> String {
    if rng.percent(12) {
        return OUTSIDER.to_owned();
    }
    effective_approver_of(views, shadow, stage)
}

/// Effective approver of a stage: stage override, then task default, then owner.
fn effective_approver_of(views: &[TaskView], shadow: &Shadow, stage: StageId) -> String {
    let task = shadow.stage_task.get(&stage).copied();
    for view in views {
        if Some(view.detail.task.id) != task {
            continue;
        }
        if let Some(record) = view.detail.stages.iter().find(|record| record.id == stage) {
            let effective = olorin::roles::effective_approver(
                record.approver.as_deref(),
                view.detail.task.default_approver.as_deref(),
                &view.detail.task.owner,
            );
            return effective.to_owned();
        }
    }
    OWNER.to_owned()
}

fn task_completable(shadow: &Shadow, views: &[TaskView], task: TaskId) -> bool {
    let Some(view) = views.iter().find(|view| view.detail.task.id == task) else {
        return false;
    };
    if !view.open() {
        return false;
    }
    let mut accepted: HashSet<StageId> = HashSet::new();
    for summary in &view.detail.stage_states {
        if summary
            .latest_attempt
            .as_ref()
            .is_some_and(AttemptRecord::is_accepted)
        {
            accepted.insert(summary.stage_id);
        }
    }
    let superseded: HashSet<StageId> = view
        .detail
        .stage_states
        .iter()
        .filter(|summary| summary.superseded_by.is_some())
        .map(|summary| summary.stage_id)
        .collect();
    view.detail.stages.iter().all(|stage| {
        !stage.required || superseded.contains(&stage.id) || accepted.contains(&stage.id)
    }) && !shadow.closed.contains(&task)
}

// ---------------------------------------------------------------------------
// The fuzz test
// ---------------------------------------------------------------------------

#[test]
fn multi_actor_state_machine_preserves_invariants() {
    let mut totals = Stats::default();

    for seed in FUZZ_SEEDS {
        let scratch = Scratch::new(seed);
        let mut machine = Machine::new(seed, &scratch);
        machine.run(STEPS_PER_SEED);
        totals.merge(&machine.stats);
    }

    // Anti-vacuity: the seed set must actually reach every interesting corner.
    assert!(
        totals.claims >= 1,
        "seeds={FUZZ_SEEDS:?}: no claim ever succeeded"
    );
    assert!(
        totals.renews >= 1,
        "seeds={FUZZ_SEEDS:?}: no claim renewal ever succeeded"
    );
    assert!(
        totals.releases >= 1,
        "seeds={FUZZ_SEEDS:?}: no claim release ever succeeded"
    );
    assert!(
        totals.recovers >= 1,
        "seeds={FUZZ_SEEDS:?}: no stale claim was ever recovered"
    );
    assert!(
        totals.transfers >= 1,
        "seeds={FUZZ_SEEDS:?}: no claim was ever transferred"
    );
    assert!(
        totals.submits >= 1,
        "seeds={FUZZ_SEEDS:?}: no attempt was ever submitted"
    );
    assert!(
        totals.accepts >= 1,
        "seeds={FUZZ_SEEDS:?}: no attempt was ever accepted explicitly"
    );
    assert!(
        totals.rejects >= 1,
        "seeds={FUZZ_SEEDS:?}: no attempt was ever rejected"
    );
    assert!(
        totals.self_accepts >= 1,
        "seeds={FUZZ_SEEDS:?}: no self-accepted submission ever succeeded"
    );
    assert!(
        totals.supersedes >= 1,
        "seeds={FUZZ_SEEDS:?}: no stage was ever superseded"
    );
    assert!(
        totals.closures_completed >= 1,
        "seeds={FUZZ_SEEDS:?}: no task was ever completed"
    );
    assert!(
        totals.closures_failed >= 1,
        "seeds={FUZZ_SEEDS:?}: no task was ever failed"
    );
    assert!(
        totals.closures_cancelled >= 1,
        "seeds={FUZZ_SEEDS:?}: no task was ever cancelled"
    );
    assert!(
        totals.findings_added >= 1,
        "seeds={FUZZ_SEEDS:?}: no finding was ever added"
    );
    assert!(
        totals.findings_updated >= 1,
        "seeds={FUZZ_SEEDS:?}: no finding was ever updated"
    );
    assert!(
        totals.findings_on_closed_repository >= 1,
        "seeds={FUZZ_SEEDS:?}: findings were never mutated in a repository with a closed task"
    );
    assert!(
        totals.closed_mutations_refused >= 1,
        "seeds={FUZZ_SEEDS:?}: no mutation against a terminal task was attempted"
    );
    assert!(
        totals.replays >= 1,
        "seeds={FUZZ_SEEDS:?}: no idempotent replay was ever exercised"
    );
    assert!(
        totals.evidence_added >= 1,
        "seeds={FUZZ_SEEDS:?}: no evidence was ever added"
    );
    assert!(
        totals.snapshots_created >= 1,
        "seeds={FUZZ_SEEDS:?}: no task with a policy snapshot was created"
    );
    assert!(
        totals.policies_refreshed >= 1,
        "seeds={FUZZ_SEEDS:?}: no policy snapshot was ever refreshed"
    );
    assert!(
        totals.policy_refresh_refusals >= 1,
        "seeds={FUZZ_SEEDS:?}: refreshing a policy with an open claim was never refused"
    );
    assert!(
        totals.runs_imported >= 1,
        "seeds={FUZZ_SEEDS:?}: no verification run was ever imported"
    );
    assert!(
        totals.run_import_refusals >= 1,
        "seeds={FUZZ_SEEDS:?}: no invalid verification run import was refused"
    );
    assert!(
        totals.waivers_granted >= 1,
        "seeds={FUZZ_SEEDS:?}: no verification waiver was ever granted"
    );
    assert!(
        totals.waiver_refusals >= 1,
        "seeds={FUZZ_SEEDS:?}: no expired waiver grant was refused"
    );
    assert!(
        totals.waivers_revoked >= 1,
        "seeds={FUZZ_SEEDS:?}: no verification waiver was ever revoked"
    );
    assert!(
        totals.waiver_revoke_refusals >= 1,
        "seeds={FUZZ_SEEDS:?}: a second waiver revoke was never refused"
    );
    assert!(
        totals.baselines_set >= 1,
        "seeds={FUZZ_SEEDS:?}: no verification baseline was ever set"
    );
    assert!(
        totals.baseline_refusals >= 1,
        "seeds={FUZZ_SEEDS:?}: no mismatched baseline append was refused"
    );
    assert!(
        totals.refs_added >= 1,
        "seeds={FUZZ_SEEDS:?}: no external reference was ever added"
    );
    assert!(
        totals.binds >= 1,
        "seeds={FUZZ_SEEDS:?}: no worktree was ever bound"
    );
    assert!(
        totals.unbinds >= 1,
        "seeds={FUZZ_SEEDS:?}: no worktree was ever unbound"
    );
    assert!(
        totals.deps_added >= 1,
        "seeds={FUZZ_SEEDS:?}: no dependency edge was ever added"
    );
    assert!(
        totals.dependency_refusals >= 1,
        "seeds={FUZZ_SEEDS:?}: the unmet-predecessor claim guard was never reached"
    );

    println!(
        "phase5 fuzz summary: seeds={} steps={} tasks={} stages={} deps={} claims={} renews={} \
         releases={} recovers={} transfers={} submits={} self_accepts={} accepts={} rejects={} \
         supersedes={} closures={}/{} /{} findings={}/{} evidence={} refs={} binds={} unbinds={} \
         replays={} dependency_refusals={} closed_mutations_refused={} findings_on_closed_repo={}",
        FUZZ_SEEDS.len(),
        totals.steps,
        totals.tasks_created,
        totals.stages_added,
        totals.deps_added,
        totals.claims,
        totals.renews,
        totals.releases,
        totals.recovers,
        totals.transfers,
        totals.submits,
        totals.self_accepts,
        totals.accepts,
        totals.rejects,
        totals.supersedes,
        totals.closures_completed,
        totals.closures_failed,
        totals.closures_cancelled,
        totals.findings_added,
        totals.findings_updated,
        totals.evidence_added,
        totals.refs_added,
        totals.binds,
        totals.unbinds,
        totals.replays,
        totals.dependency_refusals,
        totals.closed_mutations_refused,
        totals.findings_on_closed_repository,
    );
}

#[test]
fn splitmix64_stream_is_deterministic_and_stable() {
    let mut first = SplitMix64::new(0x0123_4567_89AB_CDEF);
    let mut second = SplitMix64::new(0x0123_4567_89AB_CDEF);
    let mut values = Vec::new();
    for _ in 0..8 {
        let left = first.next_u64();
        assert_eq!(
            left,
            second.next_u64(),
            "seed=0x0123456789ABCDEF: the same seed must produce the same stream"
        );
        values.push(left);
    }
    assert!(
        values.windows(2).all(|window| window[0] != window[1]),
        "seed=0x0123456789ABCDEF: consecutive outputs must not repeat here"
    );

    let mut rng = SplitMix64::new(7);
    for _ in 0..200 {
        let value = rng.gen_range(3, 9);
        assert!(
            (3..9).contains(&value),
            "seed=7: gen_range must stay inside the requested range, got {value}"
        );
    }
    let mut items = [0_u8, 1, 2, 3, 4, 5];
    let mut shuffled = items;
    rng.shuffle(&mut shuffled);
    items.sort_unstable();
    let mut sorted_shuffled = shuffled;
    sorted_shuffled.sort_unstable();
    assert_eq!(
        items, sorted_shuffled,
        "seed=7: shuffle must be a permutation"
    );
}

// ---------------------------------------------------------------------------
// Mutation tests — each frozen v7 guard must go red when the state it protects
// is corrupted behind the API's back.
// ---------------------------------------------------------------------------

#[test]
fn verification_guards_reject_mutated_state() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let scratch = Scratch::new(0x4D55_5441_5445);
    let mut machine = Machine::new(0x4D55_5441_5445, &scratch);
    let repository = machine.shadow.repos[0];
    machine
        .execute(
            &Action::CreateWorkItem {
                repos: vec![repository],
            },
            "mutation setup",
        )
        .expect("create a work item");
    let work_item = machine.shadow.work_items[0];
    machine
        .execute(
            &Action::CreateTaskWithPolicySnapshot {
                work_item,
                stage_title: "mutation stage".to_owned(),
            },
            "mutation setup",
        )
        .expect("create a policy-snapshot task");
    let task = *machine
        .shadow
        .snapshot_revisions
        .keys()
        .next()
        .expect("the snapshot task exists");
    machine
        .execute(
            &Action::ImportVerificationRun {
                repository,
                invalid: false,
            },
            "mutation setup",
        )
        .expect("import a finished verification run");
    let run = machine.shadow.runs[0];

    let rw = Connection::open(scratch.db_path()).expect("open a second writer");

    // (1) A policy snapshot is immutable JSON: mutating its bytes must trip the
    // frozen v7 CHECK constraint.
    let mutated = catch_unwind(AssertUnwindSafe(|| {
        rw.execute(
            "UPDATE task_policy_snapshots SET resolved_policy_json='not-json' WHERE task_id=?1",
            rusqlite::params![task.to_blob()],
        )
        .expect("mutating policy bytes behind the API is rejected");
    }));
    assert!(
        mutated.is_err(),
        "a mutated old snapshot payload survived the v7 snapshot CHECK"
    );

    // (3) A stale generation can never be stamped valid: pre != post violates
    // the eligibility=valid CHECK.
    let stale_valid = catch_unwind(AssertUnwindSafe(|| {
        rw.execute(
            "UPDATE verification_runs SET post_fingerprint=?1 WHERE id=?2",
            rusqlite::params!["d".repeat(64), run.to_blob()],
        )
        .expect("stale fingerprints cannot be marked valid");
    }));
    assert!(
        stale_valid.is_err(),
        "a run whose live bytes changed was still allowed to be valid"
    );

    // (4) The exact policy guard: a bounded check can never satisfy a
    // proof-level requirement. `satisfies` is what `verify::policy` calls, so
    // deleting the rank comparison makes this assertion red.
    assert!(
        !VerificationClass::BoundedCheck.satisfies(VerificationClass::InductiveProof),
        "bounded_check must not satisfy an inductive_proof requirement"
    );
    assert!(
        VerificationClass::InductiveProof.satisfies(VerificationClass::InductiveProof)
            && VerificationClass::InductiveProof.satisfies(VerificationClass::BoundedCheck),
        "a proof must satisfy both proof- and bounded-level minima"
    );

    // (2) Refreshing a policy while a claim is open is refused by the API.
    let claimed_task = machine
        .db
        .create_simple_claimed_task(&CreateSimpleClaimedTaskRequest {
            idempotency_key: unique_key(0x4D55_5441_5445, "mutation-claimed-task"),
            actor: actor(OWNER),
            work_item_id: work_item,
            title: "mutation claimed task".to_owned(),
            description: None,
            lease_ms: Some(LeaseDuration::DEFAULT),
        })
        .expect("create a claimed task")
        .task
        .id;
    let refresh_error = machine
        .execute(
            &Action::RefreshTaskPolicy {
                task: claimed_task,
                actor_name: OWNER.to_owned(),
            },
            "mutation refresh",
        )
        .expect_err("refreshing a policy with an open claim must fail");
    assert_eq!(
        refresh_error
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some("task_has_open_claims"),
        "a refresh with an open claim must report task_has_open_claims"
    );

    // (5) Expired and already-revoked waivers are refused by the API.
    let expired_error = machine
        .execute(
            &Action::GrantWaiver {
                repository,
                task,
                stage: None,
                expired: true,
            },
            "mutation waiver",
        )
        .expect_err("a waiver that is already expired must be refused");
    assert_eq!(
        expired_error
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some("waiver_expiry_not_future"),
        "an expired waiver must report waiver_expiry_not_future"
    );
    let other_repository = machine.shadow.repos[1];
    let wrong_scope_error = machine
        .execute(
            &Action::GrantWaiver {
                repository: other_repository,
                task,
                stage: None,
                expired: false,
            },
            "mutation waiver",
        )
        .expect_err("a waiver whose task belongs to another repository must be refused");
    assert_eq!(
        wrong_scope_error
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some("waiver_scope_mismatch"),
        "a cross-repository waiver must report waiver_scope_mismatch"
    );
    machine
        .execute(
            &Action::GrantWaiver {
                repository,
                task,
                stage: None,
                expired: false,
            },
            "mutation waiver",
        )
        .expect("grant a live waiver");
    let waiver = *machine.shadow.waivers.last().expect("a waiver exists");
    machine
        .execute(
            &Action::RevokeWaiver {
                waiver,
                already_revoked: false,
            },
            "mutation waiver",
        )
        .expect("revoke the live waiver");
    machine.step = 1;
    let revoked_error = machine
        .execute(
            &Action::RevokeWaiver {
                waiver,
                already_revoked: true,
            },
            "mutation waiver",
        )
        .expect_err("a second revoke must be refused");
    assert_eq!(
        revoked_error
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some("waiver_already_revoked"),
        "a revoked waiver must report waiver_already_revoked"
    );

    // (6) A running (identity-insufficient) run cannot seed a baseline.
    let running_id = VerificationRunId::from_blob(&blob16(0xBAD0_0001, 1))
        .expect("the generated running run id is 16 bytes");
    rw.execute(
        "INSERT INTO verification_runs \
         (id, repository_id, verifier_key, verifier_revision, definition_sha256, \
          adapter_version, provenance, freshness_mode, verification_class, lifecycle, \
          started_at_ms, input_scope_digest) \
         VALUES (?1, ?2, 'fuzz-verifier', 1, ?3, 'fuzz-adapter-v1', 'imported_report', \
                 'point_in_time_import', 'command', 'running', 1, ?4)",
        rusqlite::params![
            running_id.to_blob(),
            repository.to_blob(),
            "b".repeat(64),
            "c".repeat(64)
        ],
    )
    .expect("insert a running verification run");
    let baseline_key = VerificationBaselineKey {
        repository_id: repository,
        verifier_key: "fuzz-verifier".to_owned(),
        definition_sha256: "b".repeat(64),
        input_scope_digest: "c".repeat(64),
    };
    let baseline_error = machine
        .db
        .append_verification_baseline(&AppendVerificationBaselineRequest {
            idempotency_key: unique_key(0x4D55_5441_5445, "mutation-baseline-running"),
            actor: actor(OWNER),
            key: baseline_key.clone(),
            run_id: running_id,
            reason: "mutation probe".to_owned(),
        })
        .expect_err("a running run cannot seed a baseline");
    assert_eq!(
        baseline_error
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some("baseline_run_running"),
        "a running baseline seed must report baseline_run_running"
    );
    let mut wrong_scope = baseline_key;
    wrong_scope.input_scope_digest = "e".repeat(64);
    let mismatched_error = machine
        .db
        .append_verification_baseline(&AppendVerificationBaselineRequest {
            idempotency_key: unique_key(0x4D55_5441_5445, "mutation-baseline-scope"),
            actor: actor(OWNER),
            key: wrong_scope,
            run_id: run,
            reason: "mutation probe".to_owned(),
        })
        .expect_err("a wrong-scope baseline seed must fail");
    assert_eq!(
        mismatched_error
            .details()
            .get("reason")
            .and_then(serde_json::Value::as_str),
        Some("baseline_run_mismatch"),
        "a baseline seed with the wrong identity must report baseline_run_mismatch"
    );
}
