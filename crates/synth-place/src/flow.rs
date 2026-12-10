// SPDX-License-Identifier: Apache-2.0

//! Flow readings between review groups: do the nets that join two groups
//! cross another group's nets, and is a high-speed connector still near the
//! IC at the other end of its declared differential pair.
//!
//! Both are measurements with a warning, not gates. A crossing says the
//! groups are ordered so two linked blocks have to route past each other; a
//! long high-speed reach says the pair leaves the connector too far from the
//! part that drives it.

use std::collections::BTreeMap;

use synth_geometry::{Point, nm_to_mm};
use synth_ir::{Board, ComponentId};

use crate::Placement;

/// Nets that touch more groups than this are rails and say nothing about
/// which two groups belong together. Matches the placer's link rule.
const LINK_MAX_GROUPS: usize = 3;

/// A high-speed connector should stay this close to the IC at the other end
/// of its declared pair. Millimetres; the guides give no number.
pub const HS_REACH_MAX_MM: f64 = 10.0;

/// Kinds that can be the IC at the far end of a connector's pair.
const IC_KINDS: [&str; 7] = [
    "ic",
    "mcu",
    "processor",
    "sensor",
    "memory",
    "fpga",
    "regulator",
];

/// One declared pair's worst connector-to-IC reach.
#[derive(Debug, Clone, PartialEq)]
pub struct HsReach {
    pub connector: ComponentId,
    pub ic: ComponentId,
    pub pair: String,
    pub distance_mm: f64,
}

/// The flow readings and their warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowReport {
    pub link_crossings: usize,
    pub hs_connector_reach: Option<HsReach>,
    pub warnings: Vec<String>,
}

/// Measure flow on `placement`.
#[must_use]
pub fn measure(board: &Board, placement: &Placement) -> FlowReport {
    let link_crossings = link_crossings(board, placement);
    let hs_connector_reach = hs_connector_reach(board, placement);
    let mut warnings = Vec::new();
    if link_crossings > 0 {
        warnings.push(format!(
            "{link_crossings} inter-group link segment(s) cross; reorder the groups so \
             linked ones sit side by side"
        ));
    }
    if let Some(reach) = hs_connector_reach.as_ref()
        && reach.distance_mm > HS_REACH_MAX_MM
    {
        let refdes = |id: ComponentId| {
            board.component(id).map_or_else(
                || format!("#{}", id.0),
                |component| component.refdes.clone(),
            )
        };
        warnings.push(format!(
            "{} is {:.1} mm from {} on declared diff pair {}; keep the high-speed \
             connector within {HS_REACH_MAX_MM:.1} mm of the IC",
            refdes(reach.connector),
            reach.distance_mm,
            refdes(reach.ic),
            reach.pair,
        ));
    }
    FlowReport {
        link_crossings,
        hs_connector_reach,
        warnings,
    }
}

/// How many nets join each pair of groups, counting only nets that touch
/// `LINK_MAX_GROUPS` groups or fewer.
#[must_use]
pub fn group_links(board: &Board) -> BTreeMap<(String, String), usize> {
    let mut links = BTreeMap::new();
    for net in &board.nets {
        let mut names: Vec<&str> = net
            .endpoints
            .iter()
            .filter_map(|endpoint| board.component(endpoint.component)?.group.as_deref())
            .collect();
        names.sort_unstable();
        names.dedup();
        if names.len() > LINK_MAX_GROUPS {
            continue;
        }
        for (index, first) in names.iter().enumerate() {
            for second in &names[index + 1..] {
                *links
                    .entry((first.to_string(), second.to_string()))
                    .or_insert(0) += 1;
            }
        }
    }
    links
}

/// Inter-group link segments that properly cross.
#[must_use]
pub fn link_crossings(board: &Board, placement: &Placement) -> usize {
    let centres = group_centres(board, placement);
    let mut segments = Vec::new();
    for ((first, second), _) in group_links(board) {
        let (Some(&start), Some(&end)) = (centres.get(&first), centres.get(&second)) else {
            continue;
        };
        if start != end {
            segments.push(((first, second), start, end));
        }
    }
    let mut crossings = 0;
    for (index, (a, start_a, end_a)) in segments.iter().enumerate() {
        for (b, start_b, end_b) in &segments[index + 1..] {
            if shares_group(a, b) {
                continue;
            }
            if segments_cross(*start_a, *end_a, *start_b, *end_b) {
                crossings += 1;
            }
        }
    }
    crossings
}

/// The closest connector-to-IC reach on a declared pair, worst pair wins.
#[must_use]
pub fn hs_connector_reach(board: &Board, placement: &Placement) -> Option<HsReach> {
    let centre = |id: ComponentId| {
        placement
            .components
            .iter()
            .find(|placed| placed.id == id)
            .map(|placed| placed.center)
    };
    let mut worst: Option<HsReach> = None;
    for pair in &board.diff_pairs {
        let mut connectors: Vec<ComponentId> = Vec::new();
        let mut ics: Vec<ComponentId> = Vec::new();
        for (_, net) in board.diff_pair_legs(pair) {
            let Some(net) = net else {
                continue;
            };
            for endpoint in &net.endpoints {
                let Some(component) = board.component(endpoint.component) else {
                    continue;
                };
                if component.kind == "connector" {
                    connectors.push(component.id);
                } else if IC_KINDS.contains(&component.kind.as_str()) {
                    ics.push(component.id);
                }
            }
        }
        connectors.sort_unstable();
        connectors.dedup();
        ics.sort_unstable();
        ics.dedup();
        if connectors.is_empty() || ics.is_empty() {
            continue;
        }
        let mut nearest: Option<HsReach> = None;
        for &connector in &connectors {
            let Some(from) = centre(connector) else {
                continue;
            };
            for &ic in &ics {
                let Some(to) = centre(ic) else {
                    continue;
                };
                let distance_mm = distance_mm(from, to);
                if nearest
                    .as_ref()
                    .is_none_or(|reach| distance_mm < reach.distance_mm)
                {
                    nearest = Some(HsReach {
                        connector,
                        ic,
                        pair: format!("{} / {}", pair.positive, pair.negative),
                        distance_mm,
                    });
                }
            }
        }
        if let Some(reach) = nearest
            && worst
                .as_ref()
                .is_none_or(|current| reach.distance_mm > current.distance_mm)
        {
            worst = Some(reach);
        }
    }
    worst
}

/// Courtyard-centre average of each group's placed members.
fn group_centres(board: &Board, placement: &Placement) -> BTreeMap<String, Point> {
    let mut sums: BTreeMap<String, (i128, i128, i128)> = BTreeMap::new();
    for component in &board.components {
        let Some(group) = component.group.as_ref() else {
            continue;
        };
        let Some(placed) = placement
            .components
            .iter()
            .find(|placed| placed.id == component.id)
        else {
            continue;
        };
        let entry = sums.entry(group.clone()).or_insert((0, 0, 0));
        entry.0 += i128::from(placed.center.x_nm);
        entry.1 += i128::from(placed.center.y_nm);
        entry.2 += 1;
    }
    sums.into_iter()
        .map(|(group, (x, y, count))| {
            let count = count.max(1);
            (
                group,
                Point::new(
                    i64::try_from(x / count).unwrap_or(i64::MAX),
                    i64::try_from(y / count).unwrap_or(i64::MAX),
                ),
            )
        })
        .collect()
}

fn shares_group(a: &(String, String), b: &(String, String)) -> bool {
    a.0 == b.0 || a.0 == b.1 || a.1 == b.0 || a.1 == b.1
}

/// Proper crossing only: touching endpoints and collinear overlaps do not
/// count, so two links that meet at a shared group are not a crossing.
fn segments_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let side = |start: Point, end: Point, point: Point| {
        i128::from(end.x_nm - start.x_nm) * i128::from(point.y_nm - start.y_nm)
            - i128::from(end.y_nm - start.y_nm) * i128::from(point.x_nm - start.x_nm)
    };
    let d1 = side(c, d, a);
    let d2 = side(c, d, b);
    let d3 = side(a, b, c);
    let d4 = side(a, b, d);
    ((d1 > 0 && d2 < 0) || (d1 < 0 && d2 > 0)) && ((d3 > 0 && d4 < 0) || (d3 < 0 && d4 > 0))
}

fn distance_mm(a: Point, b: Point) -> f64 {
    let dx = nm_to_mm(a.x_nm - b.x_nm);
    let dy = nm_to_mm(a.y_nm - b.y_nm);
    (dx * dx + dy * dy).sqrt()
}
