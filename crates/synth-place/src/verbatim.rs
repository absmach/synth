// SPDX-License-Identifier: Apache-2.0

//! Warnings for a placement taken verbatim from a sidecar.
//!
//! A sidecar with `keep_placement = true` is not repaired: a part that
//! overlaps another or hangs over the board edge stays where the author put
//! it, and the export says so instead. The findings are warnings, never
//! errors, so an edit in progress can be saved, undone and fixed later.

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_ir::Board;

use crate::{Placement, sidecar_courtyard_rect};

/// Two courtyards on the same side of the board overlap.
pub const COURTYARD_OVERLAP_CODE: &str = "W-SYNTH-PLACE-010";
/// A courtyard reaches past the board outline.
pub const OUTSIDE_BOARD_CODE: &str = "W-SYNTH-PLACE-011";

/// The warnings a verbatim `placement` earns: one for every overlapping pair
/// and one naming every part outside the outline. Empty for a clean layout.
/// `file` is the location's file.
#[must_use]
pub fn verbatim_placement_diagnostics(
    board: &Board,
    placement: &Placement,
    file: &str,
) -> Vec<Diagnostic> {
    let rects: Vec<(String, synth_geometry::Layer, synth_geometry::Rect)> = placement
        .components
        .iter()
        .filter_map(|placed| {
            let component = board.component(placed.id)?;
            Some((
                component.refdes.clone(),
                placed.layer,
                sidecar_courtyard_rect(board, component, placed),
            ))
        })
        .collect();

    let mut overlaps: Vec<String> = Vec::new();
    for (i, (a, layer_a, rect_a)) in rects.iter().enumerate() {
        for (b, layer_b, rect_b) in &rects[i + 1..] {
            // Strictly inside each other: courtyards that only touch are legal.
            let overlap = layer_a == layer_b
                && rect_a.min.x_nm < rect_b.max.x_nm
                && rect_b.min.x_nm < rect_a.max.x_nm
                && rect_a.min.y_nm < rect_b.max.y_nm
                && rect_b.min.y_nm < rect_a.max.y_nm;
            if overlap {
                overlaps.push(if a <= b {
                    format!("`{a}` and `{b}`")
                } else {
                    format!("`{b}` and `{a}`")
                });
            }
        }
    }
    overlaps.sort();

    let frame = placement.board_outline;
    let mut outside: Vec<&str> = rects
        .iter()
        .filter(|(_, _, rect)| {
            rect.min.x_nm < frame.min.x_nm
                || rect.min.y_nm < frame.min.y_nm
                || rect.max.x_nm > frame.max.x_nm
                || rect.max.y_nm > frame.max.y_nm
        })
        .map(|(refdes, ..)| refdes.as_str())
        .collect();
    outside.sort_unstable();

    let location = || Location::from_span(file.to_string(), board.source_span);
    let mut found = Vec::new();
    if !overlaps.is_empty() {
        found.push(
            DiagnosticBuilder::new(
                COURTYARD_OVERLAP_CODE,
                Severity::Warning,
                "courtyards overlap in the kept placement",
            )
            .location(location())
            .message(format!(
                "the placement sidecar keeps parts where they are, and {} overlap: {}",
                if overlaps.len() == 1 {
                    "this pair does"
                } else {
                    "these pairs do"
                },
                overlaps.join(", "),
            ))
            .expected("no two courtyards on one side of the board overlap")
            .found(format!("{} overlapping pair(s)", overlaps.len()))
            .explanation_url(format!("synth.docs/diagnostics/{COURTYARD_OVERLAP_CODE}"))
            .build(),
        );
    }
    if !outside.is_empty() {
        found.push(
            DiagnosticBuilder::new(
                OUTSIDE_BOARD_CODE,
                Severity::Warning,
                "part outside the board outline in the kept placement",
            )
            .location(location())
            .message(format!(
                "the placement sidecar keeps parts where they are, and {} reach past the board \
                 outline: {}",
                if outside.len() == 1 {
                    "this part does"
                } else {
                    "these parts do"
                },
                outside
                    .iter()
                    .map(|refdes| format!("`{refdes}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
            ))
            .expected("every courtyard inside the board outline")
            .found(format!("{} part(s) outside", outside.len()))
            .explanation_url(format!("synth.docs/diagnostics/{OUTSIDE_BOARD_CODE}"))
            .build(),
        );
    }
    found
}
