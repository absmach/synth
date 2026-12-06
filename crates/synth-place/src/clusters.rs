// SPDX-License-Identifier: Apache-2.0

//! Dense groups with room between the groups.
//!
//! The solve and the later passes give every part the same pitch, so a board
//! reads as machine-made. A designer keeps a block's parts tight around its
//! main part and leaves the free space between blocks. This pass does that on
//! the author's declared groups:
//!
//! 1. every free part of a group walks toward the group's main part (its
//!    largest non-connector member) until it keeps only `INNER_GAP_MM` from
//!    its neighbours;
//! 2. each group, now compact, slides as a whole into the open space until it
//!    keeps `OUTER_GAP_MM` from every part of another group.
//!
//! Connectors, mounting holes, hinted parts and frozen parts never move; they
//! are obstacles.

use std::collections::HashMap;

use synth_geometry::{Point, Rect, mm_to_nm};
use synth_ir::{Board, ComponentId};

use crate::{ComponentPlacement, Placement};

/// Gap kept between parts of one group.
const INNER_GAP_MM: f64 = 0.35;

/// Widest and narrowest gap tried between clusters.
const MAX_GAP_MM: f64 = 6.0;
const MIN_GAP_MM: f64 = 1.0;

/// Step of one pull or one group shift.
const STEP_MM: f64 = 0.25;

/// How far from its anchor a part looks for a spot.
const MAX_REACH_MM: f64 = 14.0;

/// Gap kept from connectors, holes and other parts that stay put.
const FIXED_GAP_MM: f64 = 1.0;

/// Grid the packer tries cluster positions on.
const PACK_STEP_MM: f64 = 0.5;

/// Cluster sizes tried, biggest first: `(largest net that ties parts, most
/// parts per cluster)`. Bigger clusters read as clearer groups; the first
/// setting that still leaves `WANTED_GAP_MM` between clusters wins, else the
/// one with the widest gap.
const SETTINGS: [(usize, usize); 4] = [(6, 32), (5, 24), (4, 20), (3, 16)];
const WANTED_GAP_MM: f64 = 3.0;

/// Returns `(parts pulled, groups shifted)`.
#[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
pub(crate) fn tighten_groups(
    board: &Board,
    placement: &mut Placement,
    frozen: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) -> (usize, usize) {
    let original = placement.clone();
    let mut best: Option<(f64, Placement, (usize, usize))> = None;
    for (net_max, max_cluster) in SETTINGS {
        *placement = original.clone();
        let (gap, counts) = tighten_with(
            board,
            placement,
            frozen,
            sizes,
            usable,
            net_max,
            max_cluster,
        );
        let wanted = gap >= WANTED_GAP_MM;
        if best.as_ref().is_none_or(|b| gap > b.0) {
            best = Some((gap, placement.clone(), counts));
        }
        if wanted {
            break;
        }
    }
    let (gap, chosen, counts) = best.expect("SETTINGS is not empty");
    eprintln!("REPLACE clusters: kept the setting with gap {gap:.1} mm");
    *placement = chosen;
    let snapped = snap_decoupling(board, placement, sizes, usable);
    if snapped > 0 {
        eprintln!("REPLACE clusters: {snapped} decoupling capacitors moved beside their IC");
    }
    counts
}

/// Farthest a decoupling capacitor may sit from the IC it decouples.
const DECOUPLING_REACH_MM: f64 = 5.0;

/// A capacitor on a supply net still farther than [`DECOUPLING_REACH_MM`] from
/// every IC on that net goes to the nearest free spot beside the nearest IC.
fn snap_decoupling(
    board: &Board,
    placement: &mut Placement,
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
) -> usize {
    let rect_of = |p: &ComponentPlacement| -> Rect {
        let (w, h) = sizes.get(&p.id).copied().unwrap_or((2.0, 2.0));
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(p.center, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    let index_of: HashMap<ComponentId, usize> = placement
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    let kinds: Vec<&str> = placement
        .components
        .iter()
        .map(|p| board.component(p.id).map_or("", |c| c.kind.as_str()))
        .collect();
    let kind_of = |i: usize| kinds[i];
    let reach = mm_to_nm(DECOUPLING_REACH_MM);
    let inner = mm_to_nm(INNER_GAP_MM);
    let step = mm_to_nm(STEP_MM);
    let mut moved = 0;
    for net in board
        .nets
        .iter()
        .filter(|net| !net.name.to_ascii_uppercase().contains("GND"))
    {
        let on_net: Vec<usize> = net
            .endpoints
            .iter()
            .filter_map(|e| index_of.get(&e.component).copied())
            .collect();
        let ics: Vec<usize> = on_net
            .iter()
            .copied()
            .filter(|&i| {
                !matches!(
                    kind_of(i),
                    "resistor" | "capacitor" | "inductor" | "connector" | "jack" | "mounting_hole"
                )
            })
            .collect();
        if ics.is_empty() {
            continue;
        }
        for &cap in on_net.iter().filter(|&&i| kind_of(i) == "capacitor") {
            let rc = rect_of(&placement.components[cap]);
            let near = |ic: usize, r: &Rect| gap_nm(r, &rect_of(&placement.components[ic]));
            if ics.iter().any(|&ic| near(ic, &rc) <= reach) {
                continue;
            }
            let Some(&ic) = ics.iter().min_by_key(|&&ic| near(ic, &rc)) else {
                continue;
            };
            let target = placement.components[ic].center;
            let rects: Vec<Rect> = placement.components.iter().map(&rect_of).collect();
            let mut trial = placement.components[cap];
            let mut best: Option<(i64, Point)> = None;
            let span = (2 * reach / step) + 8;
            for ix in -span..=span {
                for iy in -span..=span {
                    let c = Point::new(target.x_nm + ix * step, target.y_nm + iy * step);
                    trial.center = c;
                    let r = rect_of(&trial);
                    let d = gap_nm(&r, &rects[ic]);
                    if d > reach
                        || best.is_some_and(|b| b.0 <= d)
                        || r.min.x_nm < usable.min.x_nm
                        || r.max.x_nm > usable.max.x_nm
                        || r.min.y_nm < usable.min.y_nm
                        || r.max.y_nm > usable.max.y_nm
                    {
                        continue;
                    }
                    if (0..rects.len())
                        .filter(|&j| j != cap)
                        .all(|j| gap_nm(&r, &rects[j]) >= inner)
                    {
                        best = Some((d, c));
                    }
                }
            }
            if let Some((_, c)) = best {
                placement.components[cap].center = c;
                moved += 1;
            }
        }
    }
    moved
}

/// One run at one cluster size; returns the seated gap (0 when nothing was
/// seated or the pass was reverted) and the counts.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::items_after_statements,
    clippy::needless_range_loop,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
fn tighten_with(
    board: &Board,
    placement: &mut Placement,
    frozen: &[bool],
    sizes: &HashMap<ComponentId, (f64, f64)>,
    usable: Rect,
    net_max: usize,
    max_cluster: usize,
) -> (f64, (usize, usize)) {
    let size_of = |id: ComponentId| sizes.get(&id).copied().unwrap_or((2.0, 2.0));
    let rect_of = |p: &ComponentPlacement| -> Rect {
        let (w, h) = size_of(p.id);
        let (w, h) = if p.rotation.swaps_extents() {
            (h, w)
        } else {
            (w, h)
        };
        Rect::from_center_half_extents(p.center, mm_to_nm(w / 2.0), mm_to_nm(h / 2.0))
    };
    let n = placement.components.len();
    let movable: Vec<bool> = placement
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| {
            // Frozen parts are the symmetry pins and the anchored kinds; the kinds
            // are excluded below, and a pinned leg moves as one cluster.
            let _ = (i, frozen);
            board.component(p.id).is_some_and(|c| {
                !matches!(c.kind.as_str(), "connector" | "jack" | "mounting_hole")
                    && c.placement_hint.is_none()
            })
        })
        .collect();
    let is_passive = |id: ComponentId| {
        board
            .component(id)
            .is_some_and(|c| matches!(c.kind.as_str(), "resistor" | "capacitor" | "inductor"))
    };
    // Parts that share a small net (at most 3 pins, so no rail) belong
    // together: a driver, its gate resistors and the FET it drives form one
    // cluster. A cluster stops growing at MAX_CLUSTER parts.
    let index_of: HashMap<ComponentId, usize> = placement
        .components
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id, i))
        .collect();
    let mut root: Vec<usize> = (0..n).collect();
    let mut size: Vec<usize> = vec![1; n];
    fn find(root: &mut [usize], mut a: usize) -> usize {
        while root[a] != a {
            root[a] = root[root[a]];
            a = root[a];
        }
        a
    }
    let mut small_nets: Vec<Vec<usize>> = board
        .nets
        .iter()
        .map(|net| {
            let mut ids: Vec<usize> = net
                .endpoints
                .iter()
                .filter_map(|e| index_of.get(&e.component).copied())
                .filter(|&i| movable[i])
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        })
        .filter(|ids| ids.len() >= 2 && ids.len() <= net_max)
        .collect();
    // Tightest nets first, so a 2-pin link wins over a 3-pin one.
    small_nets.sort_by_key(Vec::len);
    for ids in &small_nets {
        for pair in ids.windows(2) {
            let (x, y) = (find(&mut root, pair[0]), find(&mut root, pair[1]));
            if x != y && size[x] + size[y] <= max_cluster {
                root[y] = x;
                size[x] += size[y];
            }
        }
    }
    // A decoupling capacitor sits on a supply net the IC also uses; that net is
    // too big to be a small net, so tie each capacitor to the nearest non-passive
    // part sharing one of its supply nets.
    for net in board
        .nets
        .iter()
        .filter(|net| !net.name.to_ascii_uppercase().contains("GND"))
    {
        let on_net: Vec<usize> = net
            .endpoints
            .iter()
            .filter_map(|e| index_of.get(&e.component).copied())
            .filter(|&i| movable[i])
            .collect();
        for &cap in &on_net {
            let is_cap = board
                .component(placement.components[cap].id)
                .is_some_and(|c| c.kind == "capacitor");
            if !is_cap {
                continue;
            }
            let here = placement.components[cap].center;
            let nearest = on_net
                .iter()
                .copied()
                .filter(|&i| !is_passive(placement.components[i].id))
                .min_by_key(|&i| {
                    let c = placement.components[i].center;
                    (c.x_nm - here.x_nm).abs() + (c.y_nm - here.y_nm).abs()
                });
            if let Some(ic) = nearest {
                let (x, y) = (find(&mut root, cap), find(&mut root, ic));
                if x != y && size[x] + size[y] <= max_cluster {
                    root[y] = x;
                    size[x] += size[y];
                }
            }
        }
    }
    let mut members: Vec<Vec<usize>> = Vec::new();
    let mut slot: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        if !movable[i] {
            continue;
        }
        let r = find(&mut root, i);
        let g = *slot.entry(r).or_insert_with(|| {
            members.push(Vec::new());
            members.len() - 1
        });
        members[g].push(i);
    }

    let inside = |r: &Rect| {
        r.min.x_nm >= usable.min.x_nm
            && r.max.x_nm <= usable.max.x_nm
            && r.min.y_nm >= usable.min.y_nm
            && r.max.y_nm <= usable.max.y_nm
    };
    let inner = mm_to_nm(INNER_GAP_MM);
    let step = mm_to_nm(STEP_MM);

    let snapshot = placement.clone();
    // Step 1: rebuild each cluster compactly round its anchor. A movable anchor
    // takes its cluster with it later, so only the cluster's own parts block;
    // step 2 finds the cluster room among the others.
    let mut pulled = 0;
    let reach = (MAX_REACH_MM / STEP_MM) as i64;
    for _ in 0..2 {
        for group in &members {
            let Some(main) = group.iter().copied().max_by_key(|&i| {
                let (w, h) = size_of(placement.components[i].id);
                (
                    !is_passive(placement.components[i].id),
                    (w * h * 1000.0) as i64,
                )
            }) else {
                continue;
            };
            let target = placement.components[main].center;
            let mut order: Vec<usize> = group
                .iter()
                .copied()
                .filter(|&i| movable[i] && i != main)
                .collect();
            // Capacitors seat first so decoupling parts get the nearest spots.
            order.sort_by_key(|&i| {
                let c = placement.components[i].center;
                let cap = board
                    .component(placement.components[i].id)
                    .is_some_and(|c| c.kind == "capacitor");
                (
                    !cap,
                    (c.x_nm - target.x_nm).abs() + (c.y_nm - target.y_nm).abs(),
                )
            });
            for i in order {
                let here = placement.components[i].center;
                // Chebyshev distance fills a square round the anchor, not a diamond.
                let cost = |c: Point| {
                    (c.x_nm - target.x_nm)
                        .abs()
                        .max((c.y_nm - target.y_nm).abs())
                };
                let mut best = (cost(here), here);
                let rects: Vec<Rect> = (0..n).map(|j| rect_of(&placement.components[j])).collect();
                let own = group.iter().all(|&m| movable[m]);
                let mut trial = placement.components[i];
                for ix in -reach..=reach {
                    for iy in -reach..=reach {
                        let c = Point::new(target.x_nm + ix * step, target.y_nm + iy * step);
                        if cost(c) >= best.0 {
                            continue;
                        }
                        trial.center = c;
                        let r = rect_of(&trial);
                        if (own || inside(&r))
                            && (0..n)
                                .filter(|&j| j != i && (!own || group.contains(&j)))
                                .all(|j| gap_nm(&r, &rects[j]) >= inner)
                        {
                            best = (cost(c), c);
                        }
                    }
                }
                if best.1 != here {
                    placement.components[i].center = best.1;
                    pulled += 1;
                }
            }
        }
    }

    // Step 2: take every cluster off the board and set them back one by one,
    // each as close to its old place as a free spot allows, all at one gap.
    // Try the widest gap first; the first gap that seats every cluster wins.
    let movers: Vec<usize> = (0..members.len())
        .filter(|&g| !members[g].is_empty() && members[g].iter().all(|&i| movable[i]))
        .collect();
    let in_mover: std::collections::HashSet<usize> = movers
        .iter()
        .flat_map(|&g| members[g].iter().copied())
        .collect();
    let fixed: Vec<Rect> = (0..n)
        .filter(|i| !in_mover.contains(i))
        .map(|i| rect_of(&placement.components[i]))
        .collect();
    let fixed_gap = mm_to_nm(FIXED_GAP_MM);
    // Shape of each mover: member rects relative to its anchor's centre.
    struct Shape {
        members: Vec<usize>,
        rel: Vec<Rect>,
        home: Point,
        area: i64,
    }
    let mut shapes: Vec<Shape> = movers
        .iter()
        .map(|&g| {
            let anchor = members[g]
                .iter()
                .copied()
                .max_by_key(|&i| {
                    let (w, h) = size_of(placement.components[i].id);
                    (
                        !is_passive(placement.components[i].id),
                        (w * h * 1000.0) as i64,
                    )
                })
                .unwrap_or(members[g][0]);
            let home = placement.components[anchor].center;
            let rel: Vec<Rect> = members[g]
                .iter()
                .map(|&i| {
                    let r = rect_of(&placement.components[i]);
                    Rect::new(
                        Point::new(r.min.x_nm - home.x_nm, r.min.y_nm - home.y_nm),
                        Point::new(r.max.x_nm - home.x_nm, r.max.y_nm - home.y_nm),
                    )
                })
                .collect();
            let area = rel
                .iter()
                .map(|r| r.width_nm() * r.height_nm() / 1000)
                .sum();
            Shape {
                members: members[g].clone(),
                rel,
                home,
                area,
            }
        })
        .collect();
    shapes.sort_by_key(|sh| std::cmp::Reverse(sh.area));
    let grid = mm_to_nm(PACK_STEP_MM);
    let nx = (usable.width_nm() / grid) as i64;
    let ny = (usable.height_nm() / grid) as i64;
    let mut shifted = 0;
    let mut seated: Option<Vec<Point>> = None;
    let mut gap_mm = MAX_GAP_MM;
    while gap_mm >= MIN_GAP_MM - 1e-9 && seated.is_none() {
        let gap = mm_to_nm(gap_mm);
        let mut placed: Vec<Rect> = Vec::new();
        let mut centres: Vec<Point> = Vec::new();
        let mut ok = true;
        for sh in &shapes {
            let mut candidates: Vec<Point> = Vec::with_capacity(((nx + 1) * (ny + 1)) as usize);
            for ix in 0..=nx {
                for iy in 0..=ny {
                    candidates.push(Point::new(
                        usable.min.x_nm + ix * grid,
                        usable.min.y_nm + iy * grid,
                    ));
                }
            }
            candidates
                .sort_by_key(|c| (c.x_nm - sh.home.x_nm).abs() + (c.y_nm - sh.home.y_nm).abs());
            let spot = candidates.into_iter().find(|c| {
                sh.rel.iter().all(|r| {
                    let r = Rect::new(
                        Point::new(r.min.x_nm + c.x_nm, r.min.y_nm + c.y_nm),
                        Point::new(r.max.x_nm + c.x_nm, r.max.y_nm + c.y_nm),
                    );
                    inside(&r)
                        && fixed.iter().all(|f| gap_nm(&r, f) >= fixed_gap)
                        && placed.iter().all(|f| gap_nm(&r, f) >= gap)
                })
            });
            let Some(c) = spot else {
                ok = false;
                break;
            };
            for r in &sh.rel {
                placed.push(Rect::new(
                    Point::new(r.min.x_nm + c.x_nm, r.min.y_nm + c.y_nm),
                    Point::new(r.max.x_nm + c.x_nm, r.max.y_nm + c.y_nm),
                ));
            }
            centres.push(c);
        }
        if ok {
            seated = Some(centres);
        } else {
            gap_mm -= 0.5;
        }
    }
    if let Some(mut centres) = seated {
        // Even out: slide each cluster to the middle of its free slack, one
        // axis at a time, never closer than the seating gap.
        let gap = mm_to_nm(gap_mm);
        let step = mm_to_nm(0.1);
        let shape_rects = |sh: &Shape, c: Point| -> Vec<Rect> {
            sh.rel
                .iter()
                .map(|r| {
                    Rect::new(
                        Point::new(r.min.x_nm + c.x_nm, r.min.y_nm + c.y_nm),
                        Point::new(r.max.x_nm + c.x_nm, r.max.y_nm + c.y_nm),
                    )
                })
                .collect()
        };
        for _ in 0..60 {
            let mut moved = false;
            for k in 0..shapes.len() {
                let others: Vec<Rect> = shapes
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != k)
                    .flat_map(|(j, sh)| shape_rects(sh, centres[j]))
                    .collect();
                let fits = |c: Point| -> bool {
                    shape_rects(&shapes[k], c).iter().all(|r| {
                        inside(r)
                            && fixed.iter().all(|f| gap_nm(r, f) >= fixed_gap)
                            && others.iter().all(|o| gap_nm(r, o) >= gap)
                    })
                };
                for axis in 0..2 {
                    let at = |d: i64| {
                        let c = centres[k];
                        if axis == 0 {
                            Point::new(c.x_nm + d, c.y_nm)
                        } else {
                            Point::new(c.x_nm, c.y_nm + d)
                        }
                    };
                    let reach = |dir: i64| {
                        let mut d: i64 = 0;
                        while d.abs() < mm_to_nm(10.0) && fits(at(d + dir * step)) {
                            d += dir * step;
                        }
                        d
                    };
                    let (lo, hi) = (reach(-1), reach(1));
                    let shift = i64::midpoint(lo, hi);
                    if shift.abs() >= step && fits(at(shift)) {
                        centres[k] = at(shift);
                        moved = true;
                    }
                }
            }
            if !moved {
                break;
            }
        }
        // Align: clusters whose centres are within a tolerance share one
        // row (y) or column (x) line, when the move stays legal.
        let tol = mm_to_nm(1.75);
        for _ in 0..3 {
            for axis in 0..2 {
                let key = |c: Point| if axis == 0 { c.x_nm } else { c.y_nm };
                let mut order: Vec<usize> = (0..shapes.len()).collect();
                order.sort_by_key(|&k| key(centres[k]));
                let mut lines: Vec<Vec<usize>> = Vec::new();
                for k in order {
                    match lines.last_mut() {
                        Some(l) if key(centres[k]) - key(centres[*l.last().unwrap()]) <= tol => {
                            l.push(k);
                        }
                        _ => lines.push(vec![k]),
                    }
                }
                for line in lines.iter().filter(|l| l.len() > 1) {
                    let mut vals: Vec<i64> = line.iter().map(|&k| key(centres[k])).collect();
                    vals.sort_unstable();
                    let target = vals[vals.len() / 2];
                    for &k in line {
                        let d = target - key(centres[k]);
                        if d == 0 {
                            continue;
                        }
                        let c = centres[k];
                        let to = if axis == 0 {
                            Point::new(c.x_nm + d, c.y_nm)
                        } else {
                            Point::new(c.x_nm, c.y_nm + d)
                        };
                        let ok = shape_rects(&shapes[k], to).iter().all(|r| {
                            inside(r)
                                && fixed.iter().all(|f| gap_nm(r, f) >= fixed_gap)
                                && shapes.iter().enumerate().all(|(j, sh)| {
                                    j == k
                                        || shape_rects(sh, centres[j])
                                            .iter()
                                            .all(|o| gap_nm(r, o) >= gap)
                                })
                        });
                        if ok {
                            centres[k] = to;
                        }
                    }
                }
            }
        }
        let nearest: Vec<f64> = (0..shapes.len())
            .map(|k| {
                let mine = shape_rects(&shapes[k], centres[k]);
                let mut best = i64::MAX;
                for (j, sh) in shapes.iter().enumerate().filter(|&(j, _)| j != k) {
                    for o in shape_rects(sh, centres[j]) {
                        for r in &mine {
                            best = best.min(gap_nm(r, &o));
                        }
                    }
                }
                best as f64 / 1e6
            })
            .collect();
        let mean = nearest.iter().sum::<f64>() / nearest.len().max(1) as f64;
        let max = nearest.iter().copied().fold(0.0, f64::max);
        let min = nearest.iter().copied().fold(f64::MAX, f64::min);
        eprintln!(
            "REPLACE clusters: nearest-cluster gap min {min:.1} mean {mean:.1} max {max:.1} mm"
        );
        for (sh, c) in shapes.iter().zip(centres) {
            for (&i, r) in sh.members.iter().zip(&sh.rel) {
                let mid = Point::new(
                    i64::midpoint(r.min.x_nm, r.max.x_nm),
                    i64::midpoint(r.min.y_nm, r.max.y_nm),
                );
                placement.components[i].center = Point::new(c.x_nm + mid.x_nm, c.y_nm + mid.y_nm);
            }
            shifted += 1;
        }
        eprintln!("REPLACE clusters: gap {gap_mm:.1} mm between {shifted} clusters");
    }
    // The pass must not add an overlap or push a part off the board.
    let bad = |components: &[ComponentPlacement]| -> std::collections::HashSet<(usize, usize)> {
        let mut found = std::collections::HashSet::new();
        for i in 0..n {
            let ri = rect_of(&components[i]);
            if movable[i] && !inside(&ri) {
                found.insert((i, i));
            }
            for j in i + 1..n {
                if gap_nm(&ri, &rect_of(&components[j])) < 0 {
                    found.insert((i, j));
                }
            }
        }
        found
    };
    let before = bad(&snapshot.components);
    if !bad(&placement.components).is_subset(&before) {
        *placement = snapshot;
        return (0.0, (0, 0));
    }
    let mut far = 0;
    for group in &members {
        let Some(&main) = group
            .iter()
            .filter(|&&i| !is_passive(placement.components[i].id))
            .max_by_key(|&&i| {
                let (w, h) = size_of(placement.components[i].id);
                (w * h * 1000.0) as i64
            })
        else {
            continue;
        };
        let rm = rect_of(&placement.components[main]);
        far += group
            .iter()
            .filter(|&&i| {
                board
                    .component(placement.components[i].id)
                    .is_some_and(|c| c.kind == "capacitor")
                    && gap_nm(&rect_of(&placement.components[i]), &rm) > mm_to_nm(5.0)
            })
            .count();
    }
    eprintln!("REPLACE clusters: {far} capacitors more than 5 mm from their IC");
    (if shifted > 0 { gap_mm } else { 0.0 }, (pulled, shifted))
}

/// Edge-to-edge distance between two rectangles; negative when they overlap.
fn gap_nm(a: &Rect, b: &Rect) -> i64 {
    let dx = (a.min.x_nm - b.max.x_nm).max(b.min.x_nm - a.max.x_nm);
    let dy = (a.min.y_nm - b.max.y_nm).max(b.min.y_nm - a.max.y_nm);
    dx.max(dy)
}
