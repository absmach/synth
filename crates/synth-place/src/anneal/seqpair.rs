// SPDX-License-Identifier: Apache-2.0

//! Sequence-pair search.
//!
//! A layout is two orderings of the parts. Part `a` is left of `b` when it
//! comes first in both; `a` is above `b` when it comes after `b` in the first
//! ordering and before it in the second. Every pair is related one way or the
//! other, and the layout is packed from those relations: each part as far
//! left and up as the parts before it and the gap between them allow. So no
//! layout the search tries ever overlaps, and every one is pushed tight; the
//! search only has to find the orderings that make the box small, the wires
//! short, and the edge, corner, `near` and outline rules hold.

use super::{Problem, Rng, area_cost, pair_gap};

/// The two orderings, and where each part stands in the second.
#[derive(Debug, Clone)]
struct Pair {
    first: Vec<usize>,
    second: Vec<usize>,
}

impl Pair {
    /// Orderings that reproduce the relative positions of `problem`'s layout:
    /// sorted by `x - y` and by `x + y`, so a part left of another comes
    /// first in both, and one above another after it in the first and before
    /// it in the second.
    fn from_layout(problem: &Problem) -> Self {
        let n = problem.parts.len();
        let mut first: Vec<usize> = (0..n).collect();
        let mut second: Vec<usize> = (0..n).collect();
        let p = &problem.parts;
        first.sort_by(|&a, &b| (p[a].x - p[a].y).total_cmp(&(p[b].x - p[b].y)));
        second.sort_by(|&a, &b| (p[a].x + p[a].y).total_cmp(&(p[b].x + p[b].y)));
        Self { first, second }
    }
}

/// Pack `pair` into `problem`'s part centres; returns the box `(w, h)`.
fn pack(problem: &mut Problem, pair: &Pair, gaps: &[f64], scratch: &mut Scratch) -> (f64, f64) {
    let n = problem.parts.len();
    for (k, &i) in pair.second.iter().enumerate() {
        scratch.rank[i] = k;
    }
    let sizes: Vec<(f64, f64)> = problem
        .parts
        .iter()
        .map(|p| {
            let (hw, hh) = p.extents();
            (2.0 * hw, 2.0 * hh)
        })
        .collect();
    // Left edges: each part right of everything before it in both orderings.
    for (k, &b) in pair.first.iter().enumerate() {
        let mut x = 0.0_f64;
        for &a in &pair.first[..k] {
            if scratch.rank[a] < scratch.rank[b] {
                x = x.max(scratch.x[a] + sizes[a].0 + gaps[a * n + b]);
            }
        }
        scratch.x[b] = x;
    }
    // Top edges: each part below everything after it in the first ordering
    // and before it in the second.
    for k in (0..n).rev() {
        let b = pair.first[k];
        let mut y = 0.0_f64;
        for &a in &pair.first[k + 1..] {
            if scratch.rank[a] < scratch.rank[b] {
                y = y.max(scratch.y[a] + sizes[a].1 + gaps[a * n + b]);
            }
        }
        scratch.y[b] = y;
    }
    // The box is round the held bounds: an edge connector's overhang reaches
    // past it. Shift so the box starts at the origin.
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for i in 0..n {
        let out = problem.parts[i].out;
        x0 = x0.min(scratch.x[i] + out[0]);
        y0 = y0.min(scratch.y[i] + out[1]);
        x1 = x1.max(scratch.x[i] + sizes[i].0 - out[2]);
        y1 = y1.max(scratch.y[i] + sizes[i].1 - out[3]);
    }
    for i in 0..n {
        let part = &mut problem.parts[i];
        part.x = scratch.x[i] + sizes[i].0 / 2.0 - x0;
        part.y = scratch.y[i] + sizes[i].1 / 2.0 - y0;
    }
    (x1 - x0, y1 - y0)
}

struct Scratch {
    rank: Vec<usize>,
    x: Vec<f64>,
    y: Vec<f64>,
}

/// The cost of the packed layout: box area, wire length, and the rules as a
/// penalty, which is returned on its own too.
fn cost(problem: &Problem, (w, h): (f64, f64), weight: f64) -> (f64, f64) {
    let envelope = (0.0, 0.0, w, h);
    let penalty = problem.layout_penalty(envelope) + problem.near_hard_penalty();
    // A support part past its reach costs as much board as a strip of its own
    // length: strong enough that the search keeps it close, never a rule.
    let support =
        SUPPORT_WEIGHT * problem.support_excess() + pull_weight() * problem.support_pull();
    let wire = problem.wire_weight
        * (0..problem.nets.len())
            .map(|n| problem.net_length(n))
            .sum::<f64>();
    (
        area_cost(w, h) + wire + problem.shape_cost() + support + weight * penalty,
        penalty,
    )
}

/// Square millimetres a support part's millimetre past its reach costs.
const SUPPORT_WEIGHT: f64 = 30.0;

/// What a millimetre between a support part's pad and its pin costs, against
/// a millimetre of wire (1.0) and a square millimetre of board.
fn pull_weight() -> f64 {
    static WEIGHT: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *WEIGHT.get_or_init(|| {
        std::env::var("SYNTH_EXP_PULL")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(2.0)
    })
}

/// A random change to `pair` (or a part's rotation); returns the part turned
/// and the rotation it had, if one was, so the caller can turn it back.
#[allow(clippy::many_single_char_names)]
fn perturb(
    problem: &mut Problem,
    pair: &mut Pair,
    rng: &mut Rng,
) -> Option<(usize, synth_geometry::Rotation)> {
    let n = pair.first.len();
    let a = rng.below(n);
    let b = if n > 1 {
        (a + 1 + rng.below(n - 1)) % n
    } else {
        a
    };
    let choice = rng.unit();
    if choice < 0.35 {
        pair.first.swap(a, b);
    } else if choice < 0.55 {
        pair.second.swap(a, b);
    } else if choice < 0.75 {
        // The same two parts trade places in both orderings.
        let (pa, pb) = (pair.first[a], pair.first[b]);
        pair.first.swap(a, b);
        let ia = pair.second.iter().position(|&v| v == pa).unwrap_or(0);
        let ib = pair.second.iter().position(|&v| v == pb).unwrap_or(0);
        pair.second.swap(ia, ib);
    } else if choice < 0.85 {
        // One part moved to another place in the first ordering.
        let v = pair.first.remove(a);
        pair.first.insert(b.min(n - 1), v);
    } else if choice < 0.9 {
        let v = pair.second.remove(a);
        pair.second.insert(b.min(n - 1), v);
    } else {
        let i = pair.first[a];
        if problem.parts[i].turnable {
            let p = &mut problem.parts[i];
            let was = p.rotation;
            p.rotation = super::any_turn(p.rotation, rng.below(3));
            return Some((i, was));
        }
        pair.first.swap(a, b);
    }
    None
}

/// Search orderings for `moves` steps from `problem`'s current layout, and
/// leave the best layout found in it: the one with the lowest cost among
/// those that keep the rules, or, when none did, the one that broke them
/// least.
pub(super) fn run(problem: &mut Problem, rng: &mut Rng, moves: usize, shuffle: usize) {
    let n = problem.parts.len();
    if n < 2 {
        return;
    }
    let gaps: Vec<f64> = (0..n * n)
        .map(|k| pair_gap(&problem.parts[k / n], &problem.parts[k % n]))
        .collect();
    let mut scratch = Scratch {
        rank: vec![0; n],
        x: vec![0.0; n],
        y: vec![0.0; n],
    };
    let mut pair = Pair::from_layout(problem);
    // Later runs start from a shuffled copy of the layout's orderings. A
    // shuffle step that happens to turn a part is put back: the search below
    // is the only place that records a turn, and its best layout must
    // describe the pair it was scored with.
    for _ in 0..shuffle {
        if let Some((i, was)) = perturb(problem, &mut pair, rng) {
            problem.parts[i].rotation = was;
        }
    }
    let weight_at = |progress: f64| 40.0 * 200.0_f64.powf(progress);
    let mut size = pack(problem, &pair, &gaps, &mut scratch);
    let (mut current, _) = cost(problem, size, weight_at(0.0));
    // Start hot enough that a typical worsening step passes half the time.
    let mut sample = 0.0;
    for _ in 0..64 {
        let mut trial = pair.clone();
        let turned = perturb(problem, &mut trial, rng);
        let trial_size = pack(problem, &trial, &gaps, &mut scratch);
        sample += (cost(problem, trial_size, weight_at(0.0)).0 - current).abs();
        // Back to the rotation it had: the turn is one, two or three quarter
        // turns, and a quarter turn does not undo it.
        if let Some((i, was)) = turned {
            problem.parts[i].rotation = was;
        }
    }
    let t0 = (sample / 64.0).max(1.0);
    let t_end = t0 * 1e-4;
    let mut best: Option<(f64, f64, Pair, Vec<super::Part>)> = None;
    let mut last_weight = weight_at(0.0);
    for step in 0..moves {
        #[allow(clippy::cast_precision_loss)]
        let progress = step as f64 / moves as f64;
        let temperature = t0 * (t_end / t0).powf(progress);
        let weight = weight_at(progress);
        if (weight / last_weight) > 1.05 {
            // Re-score the accepted layout as the rules harden.
            size = pack(problem, &pair, &gaps, &mut scratch);
            current = cost(problem, size, weight).0;
            last_weight = weight;
        }
        let mut trial = pair.clone();
        let turned = perturb(problem, &mut trial, rng);
        let trial_size = pack(problem, &trial, &gaps, &mut scratch);
        let (trial_cost, penalty) = cost(problem, trial_size, weight);
        let delta = trial_cost - current;
        if delta <= 0.0 || rng.unit() < (-delta / temperature).exp() {
            pair = trial;
            current = trial_cost;
            size = trial_size;
            // Ranked by whether the rules hold, then by area and wire.
            let plain = trial_cost - weight * penalty;
            let rank = if penalty <= 0.05 { 0.0 } else { 1e9 + penalty };
            if best
                .as_ref()
                .is_none_or(|(r, c, _, _)| (rank, plain) < (*r, *c))
            {
                best = Some((rank, plain, pair.clone(), problem.parts.clone()));
            }
        } else if let Some((i, was)) = turned {
            problem.parts[i].rotation = was;
        }
    }
    let _ = size;
    if let Some((_, _, _, parts)) = best {
        problem.parts = parts;
    } else {
        let _ = pack(problem, &pair, &gaps, &mut scratch);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Part, Problem, Role};
    use super::*;
    use synth_geometry::Rotation;

    fn part(x: f64, y: f64, w: f64, h: f64) -> Part {
        Part {
            out: [0.0; 4],
            faced: false,
            inset: 0.0,
            escapes: false,
            escape_by_rotation: [[0.0; 4]; 4],
            x,
            y,
            w,
            h,
            rotation: Rotation::Zero,
            role: Role::Free,
            turnable: false,
            gap: 0.5,
            through_hole: false,
            tht_inset: 0.0,
            smd_inset: 0.0,
            smd: true,
        }
    }

    fn problem(parts: Vec<Part>) -> Problem {
        let n = parts.len();
        Problem {
            parts,
            nets: Vec::new(),
            nets_of: vec![Vec::new(); n],
            pins: Vec::new(),
            near: Vec::new(),
            reach: Vec::new(),
            wire_weight: 1.0,
            shape: super::super::Shape::default(),
            box_limit: None,
        }
    }

    #[test]
    fn a_packed_pair_keeps_the_layouts_relative_positions_and_gaps() {
        // Three parts: one left, one right of it, one below the first.
        let mut p = problem(vec![
            part(0.0, 0.0, 2.0, 1.0),
            part(10.0, 0.0, 2.0, 1.0),
            part(0.0, 10.0, 2.0, 1.0),
        ]);
        let pair = Pair::from_layout(&p);
        let gaps: Vec<f64> = (0..9)
            .map(|k| pair_gap(&p.parts[k / 3], &p.parts[k % 3]))
            .collect();
        let mut scratch = Scratch {
            rank: vec![0; 3],
            x: vec![0.0; 3],
            y: vec![0.0; 3],
        };
        let (w, h) = pack(&mut p, &pair, &gaps, &mut scratch);
        assert!(
            (w - 4.5).abs() < 1e-9,
            "two 2 mm parts and a 0.5 mm gap: {w}"
        );
        assert!(
            (h - 2.5).abs() < 1e-9,
            "two 1 mm rows and a 0.5 mm gap: {h}"
        );
        assert!(p.parts[1].x > p.parts[0].x, "the right part stays right");
        assert!(p.parts[2].y > p.parts[0].y, "the lower part stays below");
    }

    #[test]
    fn a_turn_that_is_taken_back_leaves_the_part_as_it_was() {
        // The turn is one, two or three quarter turns; taking it back by a
        // quarter turn left the part facing a third way, and the search's
        // cost no longer described its layout.
        let mut parts = vec![part(0.0, 0.0, 4.0, 2.0), part(6.0, 0.0, 2.0, 2.0)];
        for p in &mut parts {
            p.turnable = true;
        }
        let mut p = problem(parts);
        let mut pair = Pair::from_layout(&p);
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut turns = 0;
        for _ in 0..2_000 {
            let before: Vec<Rotation> = p.parts.iter().map(|part| part.rotation).collect();
            let mut trial = pair.clone();
            if let Some((i, was)) = perturb(&mut p, &mut trial, &mut rng) {
                assert_ne!(p.parts[i].rotation, was);
                p.parts[i].rotation = was;
                turns += 1;
            } else {
                pair = trial;
            }
            let after: Vec<Rotation> = p.parts.iter().map(|part| part.rotation).collect();
            assert_eq!(before, after);
        }
        assert!(turns > 50, "the search turned a part {turns} times");
    }

    #[test]
    fn no_packed_layout_overlaps() {
        let mut p = problem(
            (0..12)
                .map(|k| {
                    part(
                        f64::from(k % 4) * 3.0,
                        f64::from(k / 4) * 3.0,
                        1.0 + f64::from(k % 3),
                        1.0,
                    )
                })
                .collect(),
        );
        let mut rng = Rng(11);
        run(&mut p, &mut rng, 2000, 0);
        for i in 0..p.parts.len() {
            for j in (i + 1)..p.parts.len() {
                assert!(
                    super::super::intrusion(&p.parts[i], &p.parts[j]) < 1e-9,
                    "parts {i} and {j} keep their gap"
                );
            }
        }
    }
}
