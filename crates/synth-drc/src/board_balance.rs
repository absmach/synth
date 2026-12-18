// SPDX-License-Identifier: Apache-2.0

//! What a person sees first on a bad placement and no clearance check does:
//! one part of the board crammed while another sits empty, and parts left far
//! from the connector they work for.
//!
//! - `W-SYNTH-DRC-037`: most small parts sit in crowded spots while a real
//!   share of the board is unused.
//! - `W-SYNTH-DRC-038`: a part far from the connector it serves, or far from
//!   the part its own `near:` hint names.
//!
//! The limits are Synth's own, set so that the finished boards in
//! `qualification/` that a person accepted stay silent. Both halves of the
//! first rule are needed: a board may be dense, and a board may be roomy.

use std::collections::{BTreeMap, BTreeSet};

use synth_geometry::{Point, Rotation, nm_to_mm};
use synth_ir::{Board, Component, ComponentId, NetId, infer_power_domains};
use synth_place::{ComponentPlacement, Placement, fallback_courtyard};

use crate::Violation;

/// Raster step.
const CELL_MM: f64 = 0.5;
/// Empty space narrower than this is a routing channel, not unused board.
const EMPTY_SIDE_MM: f64 = 8.0;
/// Unused share of the board from which crowding elsewhere is a choice.
const EMPTY_SHARE: f64 = 0.10;
/// Less unused board than this is not worth moving parts for.
const EMPTY_MIN_MM2: f64 = 300.0;
/// Side of the neighbourhood a part's crowding is measured in.
const WINDOW_MM: f64 = 15.0;
/// A neighbourhood more covered than this is crowded.
const CROWDED: f64 = 0.55;
/// Share of small parts in crowded spots from which the board is lopsided.
const CROWDED_SHARE: f64 = 0.60;
/// Parts above this are big enough to be their own crowd.
const SMALL_PART_MM2: f64 = 80.0;
/// Fewer small parts than this say nothing about balance.
const MIN_SMALL_PARTS: usize = 30;

/// Farthest a supply capacitor may sit from what its own group has on the rail.
const CAP_MAX_MM: f64 = 30.0;
/// Farthest an interface chip may sit from its group's connector.
const CHIP_MAX_MM: f64 = 40.0;
/// Farthest a part may sit from the part its `near:` hint names.
const NEAR_MAX_MM: f64 = 40.0;

/// `[left, top, right, bottom]` in board millimetres.
type Area = [f64; 4];

#[must_use]
pub(crate) fn check_board_balance(board: &Board, placement: &Placement) -> Vec<Violation> {
    let mut out = stranded(board, placement);
    out.extend(lopsided(board, placement));
    out
}

// ---- W-SYNTH-DRC-037 -------------------------------------------------------

fn lopsided(board: &Board, placement: &Placement) -> Option<Violation> {
    let origin = placement.board_outline.min;
    let width = nm_to_mm(placement.board_outline.max.x_nm - origin.x_nm);
    let height = nm_to_mm(placement.board_outline.max.y_nm - origin.y_nm);
    let mut grid = Grid::new(width, height, board.outline.as_ref())?;
    let board_area_mm2 = grid.usable_area_mm2();
    if board_area_mm2 <= 0.0 {
        return None;
    }
    let mut small = Vec::new();
    for placed in &placement.components {
        // The back of a two-sided board is a set of clusters under the chips
        // they serve, with bare board between them. Only the top is judged.
        if placed.layer == synth_geometry::Layer::Bottom {
            continue;
        }
        let Some(component) = board.component(placed.id) else {
            continue;
        };
        let at = (
            nm_to_mm(placed.center.x_nm - origin.x_nm),
            nm_to_mm(placed.center.y_nm - origin.y_nm),
        );
        let (w, h) = component.part.as_ref().map_or_else(
            || fallback_courtyard(&component.kind),
            |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
        );
        grid.cover(turned(
            at,
            placed.rotation,
            [-w / 2.0, -h / 2.0, w / 2.0, h / 2.0],
        ));
        if let Some(area) = covered_area(component) {
            grid.cover(turned(at, placed.rotation, area));
        }
        if w * h <= SMALL_PART_MM2 {
            small.push(at);
        }
    }
    if small.len() < MIN_SMALL_PARTS {
        return None;
    }
    let crowded = small
        .iter()
        .filter(|at| grid.fill_around(**at) > CROWDED)
        .count();
    let (empty_mm2, largest) = grid.empty();
    #[allow(clippy::cast_precision_loss)]
    let crowded_share = crowded as f64 / small.len() as f64;
    let empty_share = empty_mm2 / board_area_mm2;
    if crowded_share < CROWDED_SHARE || empty_share < EMPTY_SHARE || empty_mm2 < EMPTY_MIN_MM2 {
        return None;
    }
    let [x0, y0, x1, y1] = largest;
    let middle = Point::new(
        origin.x_nm + synth_geometry::mm_to_nm(f64::midpoint(x0, x1)),
        origin.y_nm + synth_geometry::mm_to_nm(f64::midpoint(y0, y1)),
    );
    Some(Violation {
        code: "W-SYNTH-DRC-037".to_string(),
        message: format!(
            "{:.0}% of the small parts sit in crowded spots while {:.0}% of the board \
             ({empty_mm2:.0} mm2) is unused; the largest unused area is {:.0} x {:.0} mm at \
             x {x0:.0}, y {y0:.0}",
            crowded_share * 100.0,
            empty_share * 100.0,
            x1 - x0,
            y1 - y0,
        ),
        witness: vec![middle],
        nets: Vec::new(),
        components: Vec::new(),
        pos_mm: Some((nm_to_mm(middle.x_nm), nm_to_mm(middle.y_nm))),
        suggested_override: None,
    })
}

/// The area a plugged-in module takes up, from `covers "x0 y0 x1 y1"`:
/// millimetres from the part's centre, as the part sits unrotated.
fn covered_area(component: &Component) -> Option<Area> {
    let numbers: Vec<f64> = component
        .properties
        .get("covers")?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [x0, y0, x1, y1] = numbers[..] else {
        return None;
    };
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

/// `area` turned counter-clockwise with its part (board y points down) and
/// moved to where the part sits.
fn turned(at: (f64, f64), rotation: Rotation, [x0, y0, x1, y1]: Area) -> Area {
    let [left, top, right, bottom] = match rotation {
        Rotation::Zero => [x0, y0, x1, y1],
        Rotation::Ninety => [y0, -x1, y1, -x0],
        Rotation::OneEighty => [-x1, -y1, -x0, -y0],
        Rotation::TwoSeventy => [-y1, x0, -y0, x1],
    };
    [at.0 + left, at.1 + top, at.0 + right, at.1 + bottom]
}

struct Grid {
    columns: usize,
    rows: usize,
    usable: Vec<bool>,
    covered: Vec<bool>,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
impl Grid {
    fn new(width: f64, height: f64, outline: Option<&synth_ir::BoardOutline>) -> Option<Self> {
        let columns = (width / CELL_MM) as usize;
        let rows = (height / CELL_MM) as usize;
        (columns > 0 && rows > 0).then(|| {
            let usable: Vec<bool> = (0..rows)
                .flat_map(|row| {
                    (0..columns).map(move |column| {
                        outline.is_none_or(|outline| {
                            outline.contains_point_mm(
                                (column as f64 + 0.5) * CELL_MM,
                                (row as f64 + 0.5) * CELL_MM,
                                0.0,
                            )
                        })
                    })
                })
                .collect();
            Self {
                columns,
                rows,
                usable,
                covered: vec![false; columns * rows],
            }
        })
    }

    fn usable_area_mm2(&self) -> f64 {
        self.usable.iter().filter(|inside| **inside).count() as f64 * CELL_MM * CELL_MM
    }

    fn cover(&mut self, [x0, y0, x1, y1]: Area) {
        let span = |low: f64, high: f64, end: usize| {
            let first = (low.max(0.0) / CELL_MM) as usize;
            let last = (high.max(0.0) / CELL_MM).ceil() as usize;
            first.min(end)..last.min(end)
        };
        for row in span(y0, y1, self.rows) {
            for column in span(x0, x1, self.columns) {
                let index = row * self.columns + column;
                if self.usable[index] {
                    self.covered[index] = true;
                }
            }
        }
    }

    /// Covered share of the window around a point, shifted to stay on board.
    fn fill_around(&self, (x, y): (f64, f64)) -> f64 {
        let side = (WINDOW_MM / CELL_MM) as usize;
        let span = |at: f64, end: usize| {
            let first = ((at / CELL_MM).max(0.0) as usize).saturating_sub(side / 2);
            let first = first.min(end.saturating_sub(side));
            first..(first + side).min(end)
        };
        let (rows, columns) = (span(y, self.rows), span(x, self.columns));
        let (full, usable) = rows
            .flat_map(|row| columns.clone().map(move |column| (row, column)))
            .fold((0_usize, 0_usize), |(full, usable), (row, column)| {
                let index = row * self.columns + column;
                if self.usable[index] {
                    (full + usize::from(self.covered[index]), usable + 1)
                } else {
                    (full, usable)
                }
            });
        full as f64 / usable.max(1) as f64
    }

    /// Total unused area, as separate rectangles no narrower than
    /// `EMPTY_SIDE_MM`, and the largest of them.
    fn empty(mut self) -> (f64, Area) {
        let mut total = 0.0;
        let mut first = [0.0; 4];
        while let Some((column, row, width, height)) = self.largest_empty() {
            let area = [
                column as f64 * CELL_MM,
                row as f64 * CELL_MM,
                (column + width) as f64 * CELL_MM,
                (row + height) as f64 * CELL_MM,
            ];
            if total == 0.0 {
                first = area;
            }
            total += (width * height) as f64 * CELL_MM * CELL_MM;
            for y in row..row + height {
                for x in column..column + width {
                    self.covered[y * self.columns + x] = true;
                }
            }
        }
        (total, first)
    }

    /// Largest uncovered rectangle: the histogram method, one row at a time.
    fn largest_empty(&self) -> Option<(usize, usize, usize, usize)> {
        let least = (EMPTY_SIDE_MM / CELL_MM) as usize;
        let mut heights = vec![0_usize; self.columns];
        let mut best: Option<(usize, usize, usize, usize)> = None;
        for row in 0..self.rows {
            let mut open: Vec<(usize, usize)> = Vec::new();
            for column in 0..=self.columns {
                let height = if column == self.columns
                    || !self.usable[row * self.columns + column]
                    || self.covered[row * self.columns + column]
                {
                    0
                } else {
                    heights[column] + 1
                };
                if column < self.columns {
                    heights[column] = height;
                }
                let mut start = column;
                while let Some((left, tall)) = open.pop_if(|(_, tall)| *tall >= height) {
                    start = left;
                    let wide = column - left;
                    if wide.min(tall) >= least
                        && best.is_none_or(|(_, _, w, h)| wide * tall > w * h)
                    {
                        best = Some((left, row + 1 - tall, wide, tall));
                    }
                }
                open.push((start, height));
            }
        }
        best
    }
}

// ---- W-SYNTH-DRC-038 -------------------------------------------------------

fn stranded(board: &Board, placement: &Placement) -> Vec<Violation> {
    let domains = infer_power_domains(board);
    let mut nets: BTreeMap<ComponentId, BTreeSet<NetId>> = BTreeMap::new();
    for net in &board.nets {
        if domains
            .get(net.id)
            .is_some_and(synth_ir::PowerDomainKind::is_ground)
        {
            continue;
        }
        for endpoint in &net.endpoints {
            nets.entry(endpoint.component).or_default().insert(net.id);
        }
    }
    let placed: BTreeMap<ComponentId, &ComponentPlacement> = placement
        .components
        .iter()
        .map(|one| (one.id, one))
        .collect();
    let mut out = Vec::new();
    for part in board.components.iter().filter(|part| !part.dnp) {
        let Some(here) = placed.get(&part.id).map(|one| one.center) else {
            continue;
        };
        let reach = |other: &Component| {
            let there = placed.get(&other.id)?.center;
            Some(nm_to_mm(there.x_nm - here.x_nm).hypot(nm_to_mm(there.y_nm - here.y_nm)))
        };
        let Some((mm, other, limit, why)) =
            hinted(board, part, &reach).or_else(|| served(board, part, &nets, &domains, &reach))
        else {
            continue;
        };
        if mm <= limit {
            continue;
        }
        out.push(Violation {
            code: "W-SYNTH-DRC-038".to_string(),
            message: format!(
                "{} is {mm:.1} mm from {}, {why} (limit {limit:.0} mm)",
                part.refdes, other.refdes
            ),
            witness: vec![here],
            nets: Vec::new(),
            components: vec![part.refdes.clone(), other.refdes.clone()],
            pos_mm: Some((nm_to_mm(here.x_nm), nm_to_mm(here.y_nm))),
            suggested_override: None,
        });
    }
    out
}

type Reach<'a> = (f64, &'a Component, f64, &'static str);

/// The part a `near:` hint names. A test point goes where a probe reaches it.
fn hinted<'a>(
    board: &'a Board,
    part: &Component,
    reach: &dyn Fn(&Component) -> Option<f64>,
) -> Option<Reach<'a>> {
    if part.kind == "testpoint" {
        return None;
    }
    let near = part.placement_hint.as_ref()?.near.as_deref()?;
    let refdes = near.split('.').next()?;
    let other = board.components.iter().find(|one| one.refdes == refdes)?;
    Some((
        reach(other)?,
        other,
        NEAR_MAX_MM,
        "the part its `near` hint names",
    ))
}

/// What the part's own group has for it to serve: for a supply capacitor
/// anything active on its rail, for an interface chip the connector.
fn served<'a>(
    board: &'a Board,
    part: &Component,
    nets: &BTreeMap<ComponentId, BTreeSet<NetId>>,
    domains: &synth_ir::PowerDomainMap,
    reach: &dyn Fn(&Component) -> Option<f64>,
) -> Option<Reach<'a>> {
    let group = part.group.as_ref()?;
    let own = nets.get(&part.id)?;
    let capacitor = part.kind == "capacitor";
    if capacitor {
        let rail = own.len() == 1
            && own.iter().all(|net| {
                domains
                    .get(*net)
                    .is_some_and(synth_ir::PowerDomainKind::is_rail)
            });
        if !rail {
            return None;
        }
    } else if !matches!(part.kind.as_str(), "regulator" | "level_shifter") {
        return None;
    }
    let peers = || {
        board
            .components
            .iter()
            .filter(|one| !one.dnp && one.id != part.id && one.group.as_ref() == Some(group))
            .filter(|one| {
                nets.get(&one.id)
                    .is_some_and(|theirs| !theirs.is_disjoint(own))
            })
    };
    // A group without its connector on these nets is not an interface.
    if !peers().any(|one| one.kind == "connector") {
        return None;
    }
    let (mm, other) = peers()
        .filter(|one| {
            one.kind == "connector"
                || (capacitor
                    && !matches!(
                        one.kind.as_str(),
                        "capacitor" | "resistor" | "testpoint" | "diode" | "led"
                    ))
        })
        .filter_map(|one| Some((reach(one)?, one)))
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(if capacitor {
        (
            mm,
            other,
            CAP_MAX_MM,
            "the nearest part of its group on the rail it holds up",
        )
    } else {
        (
            mm,
            other,
            CHIP_MAX_MM,
            "the connector of its group it works for",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;
    use synth_geometry::{Layer, Rect, mm_to_nm};

    fn lower(source: &str) -> Board {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("registry");
        let file = "balance.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        synth_ir::lower(parse.ast.as_ref().expect("parses"), &registry, &file)
            .board
            .expect("lowers")
    }

    fn place(board: &Board, side: f64, at: impl Fn(usize, &str) -> (f64, f64)) -> Placement {
        let point = |(x, y): (f64, f64)| Point::new(mm_to_nm(x), mm_to_nm(y));
        Placement {
            board_outline: Rect::new(point((0.0, 0.0)), point((side, side))),
            components: board
                .components
                .iter()
                .enumerate()
                .map(|(index, part)| ComponentPlacement {
                    id: part.id,
                    center: point(at(index, &part.refdes)),
                    rotation: Rotation::Zero,
                    layer: Layer::Top,
                })
                .collect(),
        }
    }

    /// Sixty-four resistors on a 60 mm board; `covers` goes on the first.
    fn resistors(covers: &str) -> Board {
        let mut source = String::from("board \"b\" { layers 2\n");
        for index in 0..64 {
            let extra = if index == 0 { covers } else { "" };
            let _ = writeln!(
                source,
                "component R{index}: resistor \"r_generic_0603\" value \"1k\" {extra}"
            );
        }
        source.push('}');
        lower(&source)
    }

    /// An eight by eight block of parts from the top-left corner.
    #[allow(clippy::cast_precision_loss)]
    fn block(step: (f64, f64)) -> impl Fn(usize, &str) -> (f64, f64) {
        move |index, _| {
            let (column, row) = ((index % 8) as f64, (index / 8) as f64);
            (3.0 + column * step.0, 3.0 + row * step.1)
        }
    }

    fn codes(board: &Board, placement: &Placement) -> Vec<String> {
        check_board_balance(board, placement)
            .into_iter()
            .map(|one| one.code)
            .collect()
    }

    #[test]
    fn a_crowd_beside_an_empty_board_is_reported_once_and_says_where() {
        let board = resistors("");
        let found = check_board_balance(&board, &place(&board, 60.0, block((3.3, 1.8))));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "W-SYNTH-DRC-037");
        let (x, y) = found[0].pos_mm.expect("position");
        assert!(x > 28.0 || y > 17.0, "inside the crowd: {x}, {y}");
    }

    #[test]
    fn the_same_parts_spread_out_or_on_a_board_their_size_are_fine() {
        let board = resistors("");
        assert!(codes(&board, &place(&board, 60.0, block((7.5, 7.5)))).is_empty());
        assert!(codes(&board, &place(&board, 29.0, block((3.3, 3.2)))).is_empty());
    }

    #[test]
    fn the_area_under_a_plugged_in_module_is_not_unused() {
        let board = resistors("covers \"-3 14 57 57\"");
        let placement = place(&board, 60.0, block((7.5, 1.8)));
        assert!(codes(&board, &placement).is_empty());
        let open = resistors("");
        assert_eq!(
            codes(&open, &place(&open, 60.0, block((3.3, 1.8)))),
            ["W-SYNTH-DRC-037"]
        );
    }

    #[test]
    fn a_covered_area_turns_with_its_part() {
        let area = [-30.0, -37.0, 25.0, 3.0];
        assert_eq!(
            turned((45.0, 55.0), Rotation::OneEighty, area),
            [20.0, 52.0, 75.0, 92.0]
        );
        assert_eq!(
            turned((0.0, 0.0), Rotation::Ninety, area),
            [-37.0, -25.0, 3.0, 30.0]
        );
    }

    #[test]
    fn cells_outside_a_shaped_outline_are_not_crowded_or_unused_board() {
        let board = lower(
            r#"board "disc" { layers 2 outline circle 60mm
               component R1: resistor "r_generic_0603" }"#,
        );
        let outline = board.outline.as_ref().expect("declared circle");
        let mut grid = Grid::new(60.0, 60.0, Some(outline)).expect("grid");
        assert!(grid.usable_area_mm2() < 3_600.0);
        assert!(grid.usable_area_mm2() > 2_700.0);

        // Cover all of the actual board. Outside cells must not affect either
        // the empty-area total or the crowding denominator near the edge.
        grid.cover([0.0, 0.0, 60.0, 60.0]);
        assert_eq!(grid.fill_around((2.0, 30.0)), 1.0);
        assert_eq!(grid.empty(), (0.0, [0.0; 4]));
    }

    const CARD: &str = r#"board "card" { layers 2
        power "+3V3" 3.3v
        power "+5V" 5v
        group "CARD" {
          component J1: connector "header_1x2"
          component C1: capacitor "c_generic_0603" value "100nF"
          component R1: resistor "r_generic_0603" value "10k" { placement_hint { near: "J1" priority: soft } }
        }
        component U1: mcu "stm32g030f6p6"
        net "+3V3" { J1.p1 C1.p1 R1.p1 U1.vdd }
        net "GND" { J1.p2 C1.p2 U1.vss }
    }"#;

    #[test]
    fn parts_left_far_from_their_connector_are_reported() {
        let board = lower(CARD);
        let far = |names: &'static [&'static str]| {
            place(&board, 100.0, move |_, refdes| {
                if names.contains(&refdes) {
                    (90.0, 90.0)
                } else {
                    (10.0, 10.0)
                }
            })
        };
        // The chip sits beside the capacitor: it is another group's, so the
        // connector still has nothing.
        let found = check_board_balance(&board, &far(&["C1", "R1", "U1"]));
        let parts: Vec<_> = found.iter().map(|one| one.components.join(" ")).collect();
        assert_eq!(parts, ["C1 J1", "R1 J1"], "{found:?}");
        assert!(found.iter().all(|one| one.code == "W-SYNTH-DRC-038"));
        assert!(check_board_balance(&board, &far(&["U1"])).is_empty());
    }

    /// The same crowded top, with every part of a second, tidy block moved to
    /// the back: the back neither counts as used board nor as crowding.
    #[test]
    fn parts_on_the_back_are_not_judged() {
        let board = resistors("");
        let mut placement = place(&board, 60.0, block((3.3, 1.8)));
        assert!(
            lopsided(&board, &placement).is_some(),
            "the fixture must be lopsided on the top"
        );
        for placed in &mut placement.components {
            placed.layer = Layer::Bottom;
        }
        assert!(lopsided(&board, &placement).is_none());
    }
}
