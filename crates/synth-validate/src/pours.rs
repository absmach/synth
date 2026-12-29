//! Declared copper fills (`pour "NET" { around REF, … }` and
//! `pour "NET" { polygon (x, y) … layers … }`).
//!
//! A pour gives a net copper the router does not draw: round the named
//! parts' pads, to widen a high-current path, or over an explicit polygon,
//! to split a layer between supplies. Each name has to resolve and each
//! polygon has to be a real area on the board before the exporter can place
//! it. One code:
//!
//! - `E-SYNTH-POUR-001` (error): the pour names a net the design does not
//!   declare, a part that is missing or has no pin on that net, a layer the
//!   board does not have as copper, or a negative margin; or its polygon has
//!   fewer than three distinct vertices, encloses no area, or lies wholly
//!   outside the declared board outline. Any of these would otherwise export
//!   a fill in the wrong place, or none at all.

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_ir::{Board, Pour};

use crate::{ErcCategory, ErcRule};

const CODE: &str = "E-SYNTH-POUR-001";

/// `E-SYNTH-POUR-001` in the ERC registry.
#[derive(Debug)]
pub struct PourRule;

impl ErcRule for PourRule {
    fn code(&self) -> &'static str {
        CODE
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for pour in &board.pours {
            check_pour(board, pour, file, &mut out);
        }
        out
    }
}

/// The copper layer names a board with `count` layers has, outermost first.
fn copper_layer_names(count: u32) -> Vec<String> {
    let mut names = vec!["F.Cu".to_string()];
    for inner in 1..count.saturating_sub(1) {
        names.push(format!("In{inner}.Cu"));
    }
    names.push("B.Cu".to_string());
    names
}

fn check_pour(board: &Board, pour: &Pour, file: &str, out: &mut Vec<Diagnostic>) {
    let mut report = |title: &str, found: String, expected: &str| {
        out.push(
            DiagnosticBuilder::new(CODE, Severity::Error, title)
                .location(Location::from_span(file.to_string(), pour.source_span))
                .expected(expected.to_string())
                .found(found)
                .explanation_url(format!("synth.docs/diagnostics/{CODE}"))
                .build(),
        );
    };
    let Some(net) = board.nets.iter().find(|net| net.name == pour.net) else {
        report(
            "pour names a net the design does not declare",
            format!("no net named `{}`", pour.net),
            "an existing net",
        );
        return;
    };
    for refdes in &pour.around {
        let Some(component) = board.components.iter().find(|c| &c.refdes == refdes) else {
            report(
                "pour names a part the design does not declare",
                format!("no component `{refdes}` to pour `{}` around", pour.net),
                "a part with a pin on the poured net",
            );
            continue;
        };
        if !net.endpoints.iter().any(|e| e.component == component.id) {
            report(
                "pour names a part with no pin on its net",
                format!("`{refdes}` has no pin on `{}`", pour.net),
                "a part with a pin on the poured net",
            );
        }
    }
    let copper = copper_layer_names(board.layers);
    for layer in &pour.layers {
        if !copper.iter().any(|name| name == layer) {
            report(
                "pour names a layer that is not copper on this board",
                format!("`{layer}` on a {}-layer board", board.layers),
                &format!("one of {}", copper.join(", ")),
            );
        }
    }
    if !pour.polygon.is_empty() {
        let polygon = pour.polygon_mm();
        let mut distinct: Vec<(f64, f64)> = Vec::new();
        for vertex in &polygon {
            if !distinct.iter().any(|seen| same_point(*seen, *vertex)) {
                distinct.push(*vertex);
            }
        }
        if distinct.len() < 3 {
            report(
                "pour polygon has fewer than three distinct vertices",
                format!("{} distinct vertex(es)", distinct.len()),
                "three or more different points",
            );
        } else if polygon_area_mm2(&polygon) <= MIN_AREA_MM2 {
            report(
                "pour polygon encloses no area",
                "vertices that lie on one line".to_string(),
                "a polygon with an area",
            );
        } else if let Some(outline) = board.outline.as_ref() {
            // A declared outline has its lower-left corner at the board
            // origin, the frame the polygon is written in. A board with no
            // declared outline is sized at export, which checks the same.
            let edge = outline.outline_points_mm().unwrap_or_else(|| {
                let (w, h) = (outline.width.to_mm(), outline.height.to_mm());
                vec![(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
            });
            if !polygons_overlap(&polygon, &edge) {
                report(
                    "pour polygon lies outside the board outline",
                    format!(
                        "no part of the polygon is inside the {} mm x {} mm outline",
                        outline.width.to_mm(),
                        outline.height.to_mm()
                    ),
                    "a polygon at least partly inside the board, in board coordinates",
                );
            }
        }
    }
    if pour.margin.is_some_and(|margin| margin.to_mm() < 0.0) {
        report(
            "pour margin is negative",
            format!(
                "margin {} mm",
                pour.margin.map_or(0.0, synth_ir::Length::to_mm)
            ),
            "a margin of zero or more",
        );
    }
}

/// Below this a polygon is a line: one square micrometre, far under anything
/// a fabricator can etch.
const MIN_AREA_MM2: f64 = 1e-6;

fn same_point(a: (f64, f64), b: (f64, f64)) -> bool {
    (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
}

/// Area of a simple polygon in square millimetres, whichever way it winds.
fn polygon_area_mm2(points: &[(f64, f64)]) -> f64 {
    let twice: f64 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
        .sum();
    twice.abs() / 2.0
}

/// Whether two simple polygons share any point: an edge of one crosses an
/// edge of the other, or one holds a vertex of the other.
fn polygons_overlap(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    let edges = |points: &[(f64, f64)]| -> Vec<((f64, f64), (f64, f64))> {
        points
            .iter()
            .copied()
            .zip(points.iter().copied().cycle().skip(1))
            .collect()
    };
    let crossing = edges(a).iter().any(|(a1, a2)| {
        edges(b)
            .iter()
            .any(|(b1, b2)| segments_cross(*a1, *a2, *b1, *b2))
    });
    // The interior points settle the case the vertex tests cannot: two
    // polygons with the same vertices, where every vertex is on an edge.
    crossing
        || a.iter().any(|p| point_in_polygon(b, *p))
        || b.iter().any(|p| point_in_polygon(a, *p))
        || interior_point(a).is_some_and(|p| point_in_polygon(b, p))
        || interior_point(b).is_some_and(|p| point_in_polygon(a, p))
}

/// A point strictly inside a simple polygon: the middle of the first span a
/// horizontal line cuts through it, at a height between two of its vertices.
fn interior_point(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let low = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let next = points
        .iter()
        .map(|p| p.1)
        .filter(|y| *y > low)
        .fold(f64::INFINITY, f64::min);
    if !next.is_finite() {
        return None;
    }
    let y = f64::midpoint(low, next);
    let mut crossings: Vec<f64> = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .filter(|(a, b)| (a.1 > y) != (b.1 > y))
        .map(|(a, b)| a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1))
        .collect();
    crossings.sort_by(f64::total_cmp);
    match crossings.as_slice() {
        [left, right, ..] => Some((f64::midpoint(*left, *right), y)),
        _ => None,
    }
}

/// Whether segments `a1`-`a2` and `b1`-`b2` cross at a point inside both.
fn segments_cross(a1: (f64, f64), a2: (f64, f64), b1: (f64, f64), b2: (f64, f64)) -> bool {
    let side = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let (d1, d2) = (side(b1, b2, a1), side(b1, b2, a2));
    let (d3, d4) = (side(a1, a2, b1), side(a1, a2, b2));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// Even-odd point-in-polygon test.
fn point_in_polygon(points: &[(f64, f64)], p: (f64, f64)) -> bool {
    let mut inside = false;
    for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    inside
}
