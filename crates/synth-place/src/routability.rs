// SPDX-License-Identifier: Apache-2.0

//! A route-aware estimate of a placement, used to choose between candidates.
//!
//! The placer decides a floorplan from legality and connectivity hints alone:
//! it never asks how the board will actually route. Two placements can be
//! equally legal and equally short-sighted, and the one that routes is the
//! one whose copper is shorter and whose nets are not stretched across the
//! board. This module scores that, cheaply and deterministically, so the
//! export path can prefer the placement that routes more easily without
//! paying for a router run. (Idea borrowed from TraceMaker's `--route-check`;
//! this is its deterministic tier, with the real-route acceptance a separate
//! step.)

use serde::{Deserialize, Serialize};
use synth_geometry::Point;
use synth_ir::{Board, ComponentId};

use crate::{HPWL_MAX_NET_MEMBERS, Placement};

/// A net this long is treated as a routing hazard rather than a cost.
///
/// Half-perimeter, so it is the span the router must cross, not the length it
/// draws. 40 mm is comfortably longer than any two parts that belong together
/// on the boards Synth targets.
const OVERLONG_NET_NM: i64 = 40 * 1_000_000;

/// A route-aware score for one placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutabilityEstimate {
    /// Sum over nets of the net's half-perimeter bounding box, in nm.
    ///
    /// Total half-perimeter wire length: the standard cheap proxy for how
    /// much copper a route will need. Lower is easier to route.
    pub copper_length_nm: u64,
    /// Nets whose half-perimeter exceeds `OVERLONG_NET_NM`.
    ///
    /// A handful of long nets is a much worse sign than the same total length
    /// spread evenly, because each one is a congestion event the router has
    /// to solve.
    pub overlong_nets: usize,
    /// Highest number of distinct net bounding boxes sharing any 10 mm
    /// routing cell. This conservative, pre-route proxy spots local demand
    /// concentration; it is not a channel-capacity or DRC verdict.
    pub peak_net_span_overlap: u32,
}

impl RoutabilityEstimate {
    /// Ordering key: fewer hazards first, then less copper, then less local overlap.
    ///
    /// `overlong_nets` leads because one net spanning the board is a routing
    /// failure waiting to happen. Copper length remains the primary cost;
    /// local overlap only breaks ties between placements with equal hazards
    /// and copper length.
    #[must_use]
    pub fn key(&self) -> (usize, u64, u32) {
        (
            self.overlong_nets,
            self.copper_length_nm,
            self.peak_net_span_overlap,
        )
    }
}

/// Estimate how easily `placement` routes.
#[must_use]
pub fn routability(board: &Board, placement: &Placement) -> RoutabilityEstimate {
    let centres: std::collections::HashMap<ComponentId, Point> = placement
        .components
        .iter()
        .map(|placed| (placed.id, placed.center))
        .collect();

    let mut copper_length_nm: u64 = 0;
    let mut overlong_nets = 0usize;
    let peak_net_span_overlap = net_span_demand(board, placement, &centres);
    // Ground is poured, not routed: its span across the board is the plane
    // doing its job, never a long route.
    let domains = synth_ir::infer_power_domains(board);
    for net in &board.nets {
        let poured = domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_ground);
        let mut min_x = i64::MAX;
        let mut min_y = i64::MAX;
        let mut max_x = i64::MIN;
        let mut max_y = i64::MIN;
        let mut placed_endpoints = 0usize;
        for endpoint in &net.endpoints {
            let Some(point) = centres.get(&endpoint.component) else {
                continue;
            };
            placed_endpoints += 1;
            min_x = min_x.min(point.x_nm);
            min_y = min_y.min(point.y_nm);
            max_x = max_x.max(point.x_nm);
            max_y = max_y.max(point.y_nm);
        }
        if placed_endpoints < 2 {
            continue;
        }
        let span = (max_x - min_x) + (max_y - min_y);
        copper_length_nm += u64::try_from(span.max(0)).unwrap_or(0);
        if span > OVERLONG_NET_NM && !poured {
            overlong_nets += 1;
        }
    }

    RoutabilityEstimate {
        copper_length_nm,
        overlong_nets,
        peak_net_span_overlap,
    }
}

/// Count distinct predicted net spans per cell and return the peak count.
///
/// A net occupies the cells in its endpoint bounding box. This intentionally
/// errs toward flagging potential crowding: detailed routing, planes and
/// layer assignment are not available at placement time. The grid is anchored
/// to the placed component bounds, making the score translation invariant,
/// and capped at 64 × 64 cells to bound work on large outlines.
fn net_span_demand(
    board: &Board,
    placement: &Placement,
    centres: &std::collections::HashMap<ComponentId, Point>,
) -> u32 {
    const CELL_NM: i64 = 10_000_000;
    const MAX_CELLS: i64 = 64;
    let Some(first) = placement
        .components
        .first()
        .map(|component| component.center)
    else {
        return 0;
    };
    let (min_x, min_y, max_x, max_y) = placement.components.iter().fold(
        (first.x_nm, first.y_nm, first.x_nm, first.y_nm),
        |(min_x, min_y, max_x, max_y), component| {
            (
                min_x.min(component.center.x_nm),
                min_y.min(component.center.y_nm),
                max_x.max(component.center.x_nm),
                max_y.max(component.center.y_nm),
            )
        },
    );
    let width = (max_x - min_x).max(1);
    let height = (max_y - min_y).max(1);
    let columns = ((width + CELL_NM - 1) / CELL_NM).clamp(1, MAX_CELLS);
    let rows = ((height + CELL_NM - 1) / CELL_NM).clamp(1, MAX_CELLS);
    let cell_width = (width + columns - 1) / columns;
    let cell_height = (height + rows - 1) / rows;
    let grid_len = usize::try_from(columns * rows).expect("bounded grid size is positive");
    let mut demand = vec![0_u32; grid_len];

    let domains = synth_ir::infer_power_domains(board);
    for net in &board.nets {
        // Match `total_hpwl_nm`: poured ground and high-fanout rails/buses
        // are not ordinary routed spans and otherwise dominate every cell.
        let poured = domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_ground);
        if poured || net.endpoints.len() > HPWL_MAX_NET_MEMBERS {
            continue;
        }
        let mut seen_components = std::collections::HashSet::new();
        let mut endpoints = Vec::new();
        for endpoint in &net.endpoints {
            if !seen_components.insert(endpoint.component) {
                continue;
            }
            if let Some(point) = centres.get(&endpoint.component) {
                endpoints.push(*point);
            }
        }
        if endpoints.len() < 2 {
            continue;
        }
        let (left, top, right, bottom) = endpoints.iter().skip(1).fold(
            (
                endpoints[0].x_nm,
                endpoints[0].y_nm,
                endpoints[0].x_nm,
                endpoints[0].y_nm,
            ),
            |(left, top, right, bottom), point| {
                (
                    left.min(point.x_nm),
                    top.min(point.y_nm),
                    right.max(point.x_nm),
                    bottom.max(point.y_nm),
                )
            },
        );
        let x0 = ((left - min_x).div_euclid(cell_width)).clamp(0, columns - 1);
        let x1 = ((right - min_x).div_euclid(cell_width)).clamp(0, columns - 1);
        let y0 = ((top - min_y).div_euclid(cell_height)).clamp(0, rows - 1);
        let y1 = ((bottom - min_y).div_euclid(cell_height)).clamp(0, rows - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let index =
                    usize::try_from(y * columns + x).expect("clamped grid index is non-negative");
                demand[index] = demand[index].saturating_add(1);
            }
        }
    }

    demand.iter().copied().max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::RoutabilityEstimate;

    #[test]
    fn overlap_breaks_ties_after_hazards_and_copper_length() {
        let shorter = RoutabilityEstimate {
            overlong_nets: 1,
            copper_length_nm: 100,
            peak_net_span_overlap: 20,
        };
        let longer = RoutabilityEstimate {
            overlong_nets: 1,
            copper_length_nm: 101,
            peak_net_span_overlap: 1,
        };
        assert!(shorter.key() < longer.key());

        let less_overlap = RoutabilityEstimate {
            copper_length_nm: 100,
            peak_net_span_overlap: 2,
            ..shorter
        };
        assert!(less_overlap.key() < shorter.key());
    }
}
