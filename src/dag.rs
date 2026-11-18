//! Pure dependency-graph validation for one task's stage DAG.
//!
//! Contract (frozen, `docs/phase-2-contract.md` §9): this module imports only
//! `crate::ids` — never the storage layer, the SQLite driver or any I/O — so
//! the whole decision surface is exercisable without a database. Persistence,
//! version checks and the `OlorError` mapping belong to `src/storage/dag.rs`.
//!
//! # What [`validate`] promises
//!
//! * one deterministic topological order of the given stages, predecessors
//!   first, with ties (several ready stages) broken by ascending canonical
//!   stage id text (§12);
//! * a cycle witness built from real directed edges whose first element
//!   repeats as its last, so a caller can print the loop it found;
//! * explicit rejection of self-edges, duplicate edges and edges whose
//!   endpoint is not one of the supplied stages.
//!
//! # Deliberate decisions
//!
//! * An edge is `(dependent, predecessor)`: the left stage waits for the right
//!   one, and the returned order lists the predecessor first. `(a, b)` and
//!   `(b, a)` are different edges, and together they are a cycle.
//! * `stage_ids` may repeat. §9 freezes four `DagError` variants and none of
//!   them names a duplicate vertex, while a topological order is a permutation
//!   of the *distinct* stages; duplicates are therefore collapsed instead of
//!   rejected. This is a contract gap for the integrator, not a licence to
//!   invent a public error — and storage cannot hold one stage twice anyway.
//! * Error precedence follows the input order: each edge is checked in turn
//!   (unknown dependent, unknown predecessor, self-edge, duplicate edge) and
//!   the first problem found is the one reported. Cycles are only looked for
//!   once the edge set itself is well formed.
//! * `required`, approvers and eligibility do not appear here. An explicit edge
//!   constrains the order even when its predecessor is optional (§9: an edge
//!   blocks regardless of the predecessor's `required` flag); Phase 2 records
//!   and validates the graph only.
//! * Empty graphs, several roots, several components and isolated stages are
//!   all valid.
//!
//! # Cost
//!
//! With `V` = distinct stages and `E` = edges: indexing is `O(V + E)`,
//! assigning indices is one sort, `O(V log V)`; Kahn's loop is `O(V log V + E)`
//! because a binary heap yields the smallest ready id each time; the cycle walk
//! is at most `O(V + E)`. Space is `O(V + E)`. Extraction and the cycle walk
//! are iterative, so a 50 000-stage chain costs a loop, not 50 000 stack
//! frames.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::ids::StageId;

/// Rejection of a stage graph that cannot be persisted as a valid DAG.
///
/// The variants are frozen by `docs/phase-2-contract.md` §9. The storage slice
/// maps them to reason codes: `self_dependency` → `usage` (2),
/// `duplicate_dependency` → `conflict` (4), `unknown_stage` → `not_found` (3),
/// `dependency_cycle` → `invalid_transition` (5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DagError {
    /// A stage lists itself as its own predecessor.
    SelfDependency { stage: StageId },
    /// The same directed edge was supplied twice.
    DuplicateDependency { stage: StageId, depends_on: StageId },
    /// One endpoint of an edge is not part of the graph being validated.
    UnknownStage { stage: StageId },
    /// The edges close at least one loop. `path` is a real walk: every
    /// consecutive pair is a supplied `(dependent, predecessor)` edge and the
    /// last element repeats the first.
    Cycle { path: Vec<StageId> },
}

/// Validates the whole graph and returns one deterministic topological order.
///
/// Predecessors come before the stages that depend on them. When several
/// stages are ready at the same time, the one with the smallest canonical id
/// text goes first (§12). Ties are therefore resolved the same way for every
/// permutation of `stage_ids` and `edges`.
///
/// Complexity: `O(V log V + E)` time and `O(V + E)` space for `V` distinct
/// stages and `E` edges.
pub fn validate(
    stage_ids: &[StageId],
    edges: &[(StageId, StageId)],
) -> Result<Vec<StageId>, DagError> {
    // Distinct stages in canonical ascending order. A stage's index is then
    // also its tie-break rank, so `Reverse<usize>` in the ready heap means
    // "smallest canonical stage id first", and `Ord` on `StageId` (UUID bytes)
    // matches canonical text order for the fixed hyphenated form (see
    // `stage_id_order_is_canonical_text_order`).
    let mut stages: Vec<StageId> = Vec::with_capacity(stage_ids.len());
    let mut seen_stages: HashSet<StageId> = HashSet::with_capacity(stage_ids.len());
    for &stage in stage_ids {
        if seen_stages.insert(stage) {
            stages.push(stage);
        }
    }
    stages.sort_unstable();

    let count = stages.len();
    let index: HashMap<StageId, usize> = stages
        .iter()
        .copied()
        .enumerate()
        .map(|(rank, stage)| (stage, rank))
        .collect();

    let mut successors: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut predecessors: Vec<Vec<usize>> = vec![Vec::new(); count];
    // Number of predecessors not yet placed in the order.
    let mut pending: Vec<usize> = vec![0; count];
    let mut seen_edges: HashSet<(StageId, StageId)> = HashSet::with_capacity(edges.len());

    for &(stage, depends_on) in edges {
        let dependent = *index.get(&stage).ok_or(DagError::UnknownStage { stage })?;
        let dependency = *index
            .get(&depends_on)
            .ok_or(DagError::UnknownStage { stage: depends_on })?;
        if dependent == dependency {
            return Err(DagError::SelfDependency { stage });
        }
        if !seen_edges.insert((stage, depends_on)) {
            return Err(DagError::DuplicateDependency { stage, depends_on });
        }
        successors[dependency].push(dependent);
        predecessors[dependent].push(dependency);
        pending[dependent] += 1;
    }

    let mut ready: BinaryHeap<Reverse<usize>> = (0..count)
        .filter(|&node| pending[node] == 0)
        .map(Reverse)
        .collect();
    let mut order: Vec<StageId> = Vec::with_capacity(count);
    while let Some(Reverse(current)) = ready.pop() {
        order.push(stages[current]);
        for &next in &successors[current] {
            pending[next] -= 1;
            if pending[next] == 0 {
                ready.push(Reverse(next));
            }
        }
    }

    if order.len() == count {
        return Ok(order);
    }

    Err(cycle_witness(&stages, &predecessors, &pending))
}

/// Walks real edges inside the remainder Kahn's loop could not emit and returns
/// the loop it closes on.
///
/// Every stage left with a non-zero `pending` has at least one left-over
/// predecessor (its own count can only fall when one of them is emitted), so
/// the walk cannot get stuck before it repeats a stage. Starting at the
/// smallest such stage and always taking the smallest left-over predecessor
/// makes the witness independent of the input edge order.
fn cycle_witness(stages: &[StageId], predecessors: &[Vec<usize>], pending: &[usize]) -> DagError {
    let start = (0..stages.len())
        .find(|&node| pending[node] > 0)
        .expect("a short topological order leaves at least one pending stage");

    let mut first_visit: Vec<Option<usize>> = vec![None; stages.len()];
    let mut walk: Vec<usize> = Vec::new();
    let mut current = start;
    loop {
        if let Some(first) = first_visit[current] {
            walk.push(current);
            // `walk[first..]` closes on itself and every consecutive pair was
            // a supplied `(dependent, predecessor)` edge.
            let path: Vec<StageId> = walk[first..].iter().map(|&node| stages[node]).collect();
            return DagError::Cycle { path };
        }
        first_visit[current] = Some(walk.len());
        walk.push(current);
        current = predecessors[current]
            .iter()
            .copied()
            .filter(|&predecessor| pending[predecessor] > 0)
            .min()
            .expect("a pending stage has a pending predecessor");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stage whose canonical text order follows the numeric seed.
    fn stage(seed: u128) -> StageId {
        StageId::from_uuid(uuid::Uuid::from_u128(seed))
    }

    fn position(order: &[StageId], stage: StageId) -> usize {
        order
            .iter()
            .position(|candidate| *candidate == stage)
            .expect("stage is part of the order")
    }

    /// The order is a permutation of the distinct stages and respects every
    /// edge's direction (predecessor before dependent).
    fn assert_order(order: &[StageId], stages: &[StageId], edges: &[(StageId, StageId)]) {
        let mut distinct = stages.to_vec();
        distinct.sort_unstable();
        distinct.dedup();
        let mut listed = order.to_vec();
        listed.sort_unstable();
        listed.dedup();
        assert_eq!(listed, distinct, "order must list each stage");
        assert_eq!(listed.len(), order.len(), "order must not repeat a stage");
        for &(dependent, predecessor) in edges {
            assert!(
                position(order, predecessor) < position(order, dependent),
                "predecessor {predecessor} must precede dependent {dependent}"
            );
        }
    }

    /// A cycle witness is a closed walk over supplied edges with no interior
    /// repetition.
    fn assert_cycle(path: &[StageId], edges: &[(StageId, StageId)]) {
        assert!(
            path.len() >= 3,
            "a cycle needs at least two distinct stages"
        );
        assert_eq!(path.first(), path.last(), "the walk must close on itself");
        for pair in path.windows(2) {
            assert!(
                edges.contains(&(pair[0], pair[1])),
                "{} -> {} is not a supplied edge",
                pair[0],
                pair[1]
            );
        }
        let mut interior = path[..path.len() - 1].to_vec();
        let count = interior.len();
        interior.sort_unstable();
        interior.dedup();
        assert_eq!(interior.len(), count, "cycle repeats a stage");
    }

    #[test]
    fn empty_and_single_stage_graphs_are_valid() {
        assert_eq!(validate(&[], &[]), Ok(Vec::new()));

        let alone = stage(7);
        assert_eq!(validate(&[alone], &[]), Ok(vec![alone]));
    }

    #[test]
    fn disconnected_components_and_multiple_roots_are_valid() {
        let a = stage(1);
        let b = stage(2);
        let c = stage(3);
        let d = stage(4);
        let isolated = stage(5);
        // Two components (a <- c, b <- d) plus a stage no edge touches.
        let stages = [isolated, d, c, b, a];
        let edges = [(c, a), (d, b)];

        let order = validate(&stages, &edges).expect("disconnected graphs are valid");
        assert_eq!(order, vec![a, b, c, d, isolated]);
        assert_order(&order, &stages, &edges);
    }

    #[test]
    fn edge_points_from_dependent_to_predecessor() {
        let dependent = stage(1);
        let predecessor = stage(2);
        // The smaller id goes last because of the edge, not because of id
        // order; flipping the tuple flips the order.
        assert_eq!(
            validate(&[dependent, predecessor], &[(dependent, predecessor)]).expect("acyclic"),
            vec![predecessor, dependent]
        );
        assert_eq!(
            validate(&[dependent, predecessor], &[(predecessor, dependent)]).expect("acyclic"),
            vec![dependent, predecessor]
        );
    }

    #[test]
    fn ties_use_the_smallest_canonical_stage_id() {
        let first = stage(1);
        let second = stage(2);
        let third = stage(3);
        let last = stage(9);
        // `last` waits for `first` and `second`; `third` is ready from the
        // start and still loses to `first` and `second`.
        let stages = [last, third, second, first];
        let edges = [(last, first), (last, second)];

        let order = validate(&stages, &edges).expect("acyclic");
        assert_eq!(order, vec![first, second, third, last]);
        assert_order(&order, &stages, &edges);
    }

    #[test]
    fn edge_and_vertex_permutation_do_not_change_the_order() {
        let a = stage(1);
        let b = stage(2);
        let c = stage(3);
        let d = stage(4);
        let vertices = [d, b, a, c];
        let edges = [(b, a), (c, a), (d, b), (d, c)];
        let expected = vec![a, b, c, d];

        assert_eq!(validate(&vertices, &edges), Ok(expected.clone()));
        for shift in 0..vertices.len() {
            let mut rotated = vertices.to_vec();
            rotated.rotate_left(shift);
            let mut reversed = edges.to_vec();
            reversed.reverse();
            assert_eq!(validate(&rotated, &edges), Ok(expected.clone()));
            assert_eq!(validate(&rotated, &reversed), Ok(expected.clone()));
        }
    }

    #[test]
    fn stage_id_order_is_canonical_text_order() {
        // §12 resolves ties by canonical stage id *text*. `Ord` on the newtype
        // compares UUID bytes, which for the fixed lowercase hyphenated form is
        // the same order; prove it, since the heap sorts by this rank.
        let seeds = [
            0xffff_0000_0000_0000_0000_0000_0000_0000u128,
            1,
            0x0000_0000_0000_0001_0000_0000_0000_0000,
            0x0100_0000_0000_0000_0000_0000_0000_0000,
            0x00ff_ffff_ffff_ffff_ffff_ffff_ffff_ffff,
        ];
        let mut by_id: Vec<StageId> = seeds.iter().copied().map(stage).collect();
        by_id.sort_unstable();
        let mut by_text: Vec<StageId> = seeds.iter().copied().map(stage).collect();
        by_text.sort_by_key(|id| id.to_string());

        assert_eq!(by_id, by_text);
    }

    #[test]
    fn duplicate_stage_input_is_collapsed() {
        let dependent = stage(2);
        let predecessor = stage(1);
        // §9 has no duplicate-vertex variant; the order lists distinct stages.
        let order = validate(
            &[dependent, predecessor, dependent, predecessor],
            &[(dependent, predecessor)],
        )
        .expect("repeated stage input is collapsed, not rejected");
        assert_eq!(order, vec![predecessor, dependent]);
    }

    #[test]
    fn self_dependency_is_rejected() {
        let a = stage(1);
        let b = stage(2);
        // A self-edge is rejected even though it leaves the graph acyclic.
        assert_eq!(
            validate(&[a, b], &[(a, a)]),
            Err(DagError::SelfDependency { stage: a })
        );
        assert_eq!(
            validate(&[a, b], &[(b, a), (a, a)]),
            Err(DagError::SelfDependency { stage: a })
        );
    }

    #[test]
    fn duplicate_dependency_is_rejected_but_the_reverse_edge_is_not() {
        let a = stage(1);
        let b = stage(2);
        assert_eq!(
            validate(&[a, b], &[(a, b), (a, b)]),
            Err(DagError::DuplicateDependency {
                stage: a,
                depends_on: b,
            })
        );
        // The mirrored pair is two distinct edges, and together a cycle.
        assert!(matches!(
            validate(&[a, b], &[(a, b), (b, a)]),
            Err(DagError::Cycle { .. })
        ));
    }

    #[test]
    fn unknown_endpoints_are_rejected_on_either_side() {
        let known = stage(1);
        let foreign = stage(2);
        assert_eq!(
            validate(&[known], &[(foreign, known)]),
            Err(DagError::UnknownStage { stage: foreign })
        );
        assert_eq!(
            validate(&[known], &[(known, foreign)]),
            Err(DagError::UnknownStage { stage: foreign })
        );
    }

    #[test]
    fn opposing_edges_form_a_cycle_with_a_closed_witness() {
        let a = stage(1);
        let b = stage(2);
        let edges = [(a, b), (b, a)];

        let error = validate(&[a, b], &edges).expect_err("a <-> b is a cycle");
        let DagError::Cycle { path } = error else {
            panic!("expected a cycle, got {error:?}");
        };
        assert_eq!(path, vec![a, b, a]);
        assert_cycle(&path, &edges);
    }

    #[test]
    fn cycle_witness_is_a_deterministic_real_path() {
        let a = stage(1);
        let b = stage(2);
        let c = stage(3);
        let d = stage(4);
        let e = stage(5);
        // One loop a -> b -> d -> e -> c -> a, supplied in scrambled order.
        let edges = [(a, b), (c, a), (e, c), (d, e), (b, d)];
        let stages = [c, e, a, d, b];
        let expected = vec![a, b, d, e, c, a];

        for shift in 0..edges.len() {
            let mut rotated = edges.to_vec();
            rotated.rotate_left(shift);
            let error = validate(&stages, &rotated).expect_err("the graph is cyclic");
            let DagError::Cycle { path } = error else {
                panic!("expected a cycle, got {error:?}");
            };
            assert_cycle(&path, &edges);
            assert_eq!(path, expected, "witness must not depend on edge order");
        }
    }

    #[test]
    fn cycle_walk_takes_the_smallest_stuck_predecessor() {
        let a = stage(1);
        let b = stage(2);
        let c = stage(3);
        // a <-> b and b <-> c: `b` has two left-over predecessors, `a` and
        // `c`. The walk takes the smaller one and closes the shorter loop.
        let edges = [(a, b), (b, a), (b, c), (c, b)];

        let error = validate(&[a, b, c], &edges).expect_err("the graph is cyclic");
        let DagError::Cycle { path } = error else {
            panic!("expected a cycle, got {error:?}");
        };
        assert_eq!(path, vec![a, b, a]);
        assert_cycle(&path, &edges);
    }

    #[test]
    fn an_optional_predecessor_still_orders_its_edge() {
        // §9: `required` governs task closure, not edge force. An optional
        // stage is just a stage here, and no flag can relax the edge.
        let optional = stage(1);
        let dependent = stage(2);
        let unrelated = stage(3);
        let stages = [unrelated, dependent, optional];
        let edges = [(dependent, optional)];

        let order = validate(&stages, &edges).expect("acyclic");
        assert_eq!(order, vec![optional, dependent, unrelated]);
        assert_order(&order, &stages, &edges);
    }

    #[test]
    fn deep_graphs_are_validated_iteratively() {
        const LENGTH: usize = 50_000;
        let stages: Vec<StageId> = (1..=LENGTH as u128).map(stage).collect();
        // A chain: stages[i] depends on stages[i - 1].
        let mut edges: Vec<(StageId, StageId)> = (1..stages.len())
            .map(|i| (stages[i], stages[i - 1]))
            .collect();

        let order = validate(&stages, &edges).expect("a chain is acyclic");
        assert_eq!(order, stages, "the chain order is the id order here");

        // Close the chain into one long loop: the witness must come back
        // through real edges without recursing 50 000 frames deep.
        edges.push((stages[0], stages[stages.len() - 1]));
        let error = validate(&stages, &edges).expect_err("a closed chain is a cycle");
        let DagError::Cycle { path } = error else {
            panic!("expected a cycle, got {error:?}");
        };
        assert_eq!(path.len(), stages.len() + 1);
        assert_eq!(path.first(), path.last());
        assert_eq!(path[0], stages[0]);
        assert_eq!(edges[edges.len() - 1], (path[0], path[1]));
    }
}
