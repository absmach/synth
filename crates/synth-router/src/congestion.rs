// SPDX-License-Identifier: Apache-2.0

//! A compact spatial summary of routed copper, for diagnosing dense-board
//! failures without retaining or serializing every sampled track point.

// Board geometry is bounded to a few hundred millimetres, well inside f64's
// exact-integer range. Float ratios are used only for segment interpolation;
// signed-to-unsigned casts follow explicit positive clamps above.
#![allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use synth_drc::pcb_read::{PcbBoard, Point};

/// Version of the deterministic routed-copper occupancy estimate.
pub const CONGESTION_MODEL_VERSION: &str = "synth-congestion-v1";
const MAX_AXIS_CELLS: i64 = 64;
const TARGET_CELL_MM: i64 = 10;
const NM_PER_MM: i64 = 1_000_000;

/// Board-space grid of routed track occupancy. A cell's track length is the
/// sum of the portions of track segments crossing it; it is a diagnostic
/// density estimate, not a fabrication or electrical signoff result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CongestionMap {
    pub model_version: String,
    pub cell_width_mm: f64,
    pub cell_height_mm: f64,
    pub origin_x_mm: f64,
    pub origin_y_mm: f64,
    pub columns: u32,
    pub rows: u32,
    pub cells: Vec<CongestionCell>,
    /// Nets still open after validation, in the same order used by retry
    /// recommendations. Empty when routing completed cleanly.
    pub unresolved_nets: Vec<String>,
}

/// One non-empty cell in the routed-copper map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CongestionCell {
    pub column: u32,
    pub row: u32,
    pub layer: String,
    pub track_length_mm: f64,
    pub segment_count: u32,
    pub via_count: u32,
}

/// Estimate routed track occupancy on a bounded grid.
///
/// The grid spans the parsed board geometry and is capped at 64 by 64 cells.
/// Tracks are sampled at half-cell intervals so even diagonal and long tracks
/// contribute to the cells they cross. Duplicate samples in the same cell do
/// not inflate track length; segment length is distributed over visited cells.
#[must_use]
pub fn map(board: &PcbBoard, unresolved_nets: Vec<String>) -> CongestionMap {
    let bounds = board_bounds(board);
    let (min_x, min_y, max_x, max_y) =
        bounds.unwrap_or((0, 0, TARGET_CELL_MM * NM_PER_MM, TARGET_CELL_MM * NM_PER_MM));
    let width = (max_x - min_x).max(1);
    let height = (max_y - min_y).max(1);
    let cell_nm = TARGET_CELL_MM * NM_PER_MM;
    let columns = ((width + cell_nm - 1) / cell_nm).clamp(1, MAX_AXIS_CELLS);
    let rows = ((height + cell_nm - 1) / cell_nm).clamp(1, MAX_AXIS_CELLS);
    let cell_w = (width + columns - 1) / columns;
    let cell_h = (height + rows - 1) / rows;
    let mut cells: BTreeMap<(i64, i64, String), (f64, u32, u32)> = BTreeMap::new();

    for segment in board.segments.iter().chain(&board.arc_chords) {
        let length = distance(segment.start, segment.end);
        let steps = ((length / (cell_w.min(cell_h) as f64 / 2.0)).ceil() as usize).clamp(1, 4096);
        let mut visited = std::collections::BTreeSet::new();
        for index in 0..=steps {
            let t = index as f64 / steps as f64;
            let x = segment.start.x_nm as f64 + (segment.end.x_nm - segment.start.x_nm) as f64 * t;
            let y = segment.start.y_nm as f64 + (segment.end.y_nm - segment.start.y_nm) as f64 * t;
            visited.insert((
                cell_index(x.round() as i64, min_x, cell_w, columns),
                cell_index(y.round() as i64, min_y, cell_h, rows),
            ));
        }
        let share = length / visited.len().max(1) as f64;
        for (column, row) in visited {
            let entry = cells
                .entry((column, row, segment.layer.clone()))
                .or_default();
            entry.0 += share;
            entry.1 = entry.1.saturating_add(1);
        }
    }
    for via in &board.vias {
        let column = cell_index(via.at.x_nm, min_x, cell_w, columns);
        let row = cell_index(via.at.y_nm, min_y, cell_h, rows);
        let copper_layers: Vec<&str> = via
            .layers
            .iter()
            .filter(|layer| layer.ends_with(".Cu"))
            .map(String::as_str)
            .collect();
        for layer in copper_layers {
            let entry = cells.entry((column, row, layer.to_owned())).or_default();
            entry.2 = entry.2.saturating_add(1);
        }
    }

    CongestionMap {
        model_version: CONGESTION_MODEL_VERSION.to_owned(),
        cell_width_mm: cell_w as f64 / NM_PER_MM as f64,
        cell_height_mm: cell_h as f64 / NM_PER_MM as f64,
        origin_x_mm: min_x as f64 / NM_PER_MM as f64,
        origin_y_mm: min_y as f64 / NM_PER_MM as f64,
        columns: columns as u32,
        rows: rows as u32,
        cells: cells
            .into_iter()
            .map(
                |((column, row, layer), (track, segments, vias))| CongestionCell {
                    column: column as u32,
                    row: row as u32,
                    layer,
                    track_length_mm: track / NM_PER_MM as f64,
                    segment_count: segments,
                    via_count: vias,
                },
            )
            .collect(),
        unresolved_nets,
    }
}

fn board_bounds(board: &PcbBoard) -> Option<(i64, i64, i64, i64)> {
    let mut points = Vec::new();
    for (start, end) in &board.edge_cuts {
        points.extend([*start, *end]);
    }
    if points.is_empty() {
        for segment in board.segments.iter().chain(&board.arc_chords) {
            points.extend([segment.start, segment.end]);
        }
        points.extend(board.vias.iter().map(|via| via.at));
    }
    let first = *points.first()?;
    Some(points.iter().skip(1).fold(
        (first.x_nm, first.y_nm, first.x_nm, first.y_nm),
        |(min_x, min_y, max_x, max_y), point| {
            (
                min_x.min(point.x_nm),
                min_y.min(point.y_nm),
                max_x.max(point.x_nm),
                max_y.max(point.y_nm),
            )
        },
    ))
}

fn cell_index(coordinate: i64, origin: i64, size: i64, count: i64) -> i64 {
    ((coordinate - origin).div_euclid(size)).clamp(0, count - 1)
}

fn distance(start: Point, end: Point) -> f64 {
    let dx = (end.x_nm - start.x_nm) as f64;
    let dy = (end.y_nm - start.y_nm) as f64;
    dx.hypot(dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsed_route_occupancy_is_bounded_and_reports_open_nets() {
        let source = r#"(kicad_pcb (version 20260206) (generator "test")
          (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
          (net 0 "") (net 1 "SIG")
          (segment (start 1 1) (end 39 39) (width 0.25) (layer "F.Cu") (net 1))
          (gr_line (start 0 0) (end 40 0) (layer "Edge.Cuts") (width 0.1))
          (gr_line (start 40 0) (end 40 40) (layer "Edge.Cuts") (width 0.1))
          (gr_line (start 40 40) (end 0 40) (layer "Edge.Cuts") (width 0.1))
          (gr_line (start 0 40) (end 0 0) (layer "Edge.Cuts") (width 0.1)))"#;
        let board = PcbBoard::parse(source).expect("test board parses");
        let report = map(&board, vec!["SIG".to_owned()]);
        assert!(report.columns <= MAX_AXIS_CELLS as u32);
        assert!(report.rows <= MAX_AXIS_CELLS as u32);
        assert_eq!(report.unresolved_nets, ["SIG"]);
        assert!(report.cells.iter().any(|cell| cell.segment_count > 0));
        let estimated_length: f64 = report.cells.iter().map(|cell| cell.track_length_mm).sum();
        assert!((estimated_length - 38.0_f64.hypot(38.0)).abs() < 0.001);
    }

    #[test]
    fn grid_dimensions_are_capped_for_large_boards() {
        let source = r#"(kicad_pcb (version 20260206)
          (layers (0 "F.Cu" signal) (44 "Edge.Cuts" user))
          (gr_line (start 0 0) (end 10000 0) (layer "Edge.Cuts") (width 0.1))
          (gr_line (start 10000 0) (end 10000 8000) (layer "Edge.Cuts") (width 0.1))
          (gr_line (start 10000 8000) (end 0 8000) (layer "Edge.Cuts") (width 0.1))
          (gr_line (start 0 8000) (end 0 0) (layer "Edge.Cuts") (width 0.1)))"#;
        let board = PcbBoard::parse(source).expect("large board parses");
        let report = map(&board, Vec::new());
        assert_eq!(report.columns, MAX_AXIS_CELLS as u32);
        assert_eq!(report.rows, MAX_AXIS_CELLS as u32);
        assert!(report.cells.is_empty());
    }
}
