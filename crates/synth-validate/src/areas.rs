//! Areas with limits of their own (`area "NAME" { polygon …  limits { … } }`).
//!
//! Inside an area each limit it states replaces the board's, looser or
//! stricter. Two codes:
//!
//! - `E-SYNTH-AREA-001` (error): the area names a layer the board does not
//!   have as copper, or its polygon encloses nothing. The exporter could not
//!   draw it, and a rule would name an area that is not on the board.
//! - `E-SYNTH-AREA-002` (error): the board names a manufacturer and the area
//!   states a limit looser than that manufacturer's. A named manufacturer is
//!   never undercut: what it cannot make on the board it cannot make in a
//!   corner of it. On a board held to its own `limits`, or to the default
//!   profile, the area is the owner's statement and stands.

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_ir::{Board, LimitArea};

use crate::{ErcCategory, ErcRule};

const CANNOT_BE_DRAWN: &str = "E-SYNTH-AREA-001";
const UNDER_MANUFACTURER: &str = "E-SYNTH-AREA-002";

/// `E-SYNTH-AREA-001` in the ERC registry.
#[derive(Debug)]
pub struct AreaShapeRule;

impl ErcRule for AreaShapeRule {
    fn code(&self) -> &'static str {
        CANNOT_BE_DRAWN
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let copper = copper_layer_names(board.layers);
        for area in &board.areas {
            let mut report = |title: &str, found: String, expected: String| {
                out.push(
                    DiagnosticBuilder::new(CANNOT_BE_DRAWN, Severity::Error, title)
                        .location(Location::from_span(file.to_string(), area.source_span))
                        .expected(expected)
                        .found(found)
                        .explanation_url(format!("synth.docs/diagnostics/{CANNOT_BE_DRAWN}"))
                        .build(),
                );
            };
            for layer in &area.layers {
                if !copper.iter().any(|name| name == layer) {
                    report(
                        "area names a layer that is not copper on this board",
                        format!(
                            "`{layer}` in area `{}` on a {}-layer board",
                            area.name, board.layers
                        ),
                        format!("one of {}", copper.join(", ")),
                    );
                }
            }
            if encloses_nothing(area) {
                report(
                    "area polygon encloses nothing",
                    format!("the vertices of area `{}` lie on one line", area.name),
                    "at least three vertices that are not on one line".to_string(),
                );
            }
        }
        out
    }
}

/// Whether the polygon has no surface: its vertices are on one line.
fn encloses_nothing(area: &LimitArea) -> bool {
    let twice_area: i128 = (0..area.polygon.len())
        .map(|index| {
            let (ax, ay) = area.polygon[index];
            let (bx, by) = area.polygon[(index + 1) % area.polygon.len()];
            i128::from(ax.0) * i128::from(by.0) - i128::from(bx.0) * i128::from(ay.0)
        })
        .sum();
    twice_area == 0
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

/// `E-SYNTH-AREA-002` in the ERC registry.
#[derive(Debug)]
pub struct AreaUnderManufacturerRule;

impl ErcRule for AreaUnderManufacturerRule {
    fn code(&self) -> &'static str {
        UNDER_MANUFACTURER
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let Some(declared) = board.manufacturer.as_deref() else {
            return Vec::new();
        };
        if board.areas.iter().all(|area| area.limits.is_empty()) {
            return Vec::new();
        }
        let held = synth_drc::ManufacturerProfile::for_board(board).stated_limits_nm();
        let mut out = Vec::new();
        for area in &board.areas {
            let looser: Vec<String> = area
                .limits
                .entries()
                .iter()
                .zip(held)
                .filter_map(|((name, stated), (_, held_nm))| {
                    let stated = (*stated)?;
                    (stated.0 < held_nm).then(|| {
                        format!(
                            "{name} {:.3} mm (manufacturer {:.3} mm)",
                            stated.to_mm(),
                            synth_ir::Length(held_nm).to_mm()
                        )
                    })
                })
                .collect();
            if looser.is_empty() {
                continue;
            }
            out.push(
                DiagnosticBuilder::new(
                    UNDER_MANUFACTURER,
                    Severity::Error,
                    "an area states a limit looser than the manufacturer the board names",
                )
                .location(Location::from_span(file.to_string(), area.source_span))
                .expected(format!(
                    "limits in area `{}` no looser than those of `manufacturer \"{declared}\"`",
                    area.name
                ))
                .found(format!(
                    "looser than the manufacturer's: {}",
                    looser.join(", ")
                ))
                .explanation_url(format!("synth.docs/diagnostics/{UNDER_MANUFACTURER}"))
                .build(),
            );
        }
        out
    }
}
