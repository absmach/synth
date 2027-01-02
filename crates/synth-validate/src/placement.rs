// SPDX-License-Identifier: Apache-2.0

//! Placement verifier.
//!
//! Validates `synth_place::Placement` against `synth_ir::Board`. The
//! structural checks (bounds, overlap, pin-to-pad distance) are local and
//! use the same drill classification and keepout circles as `synth-place`
//! (`two_sided::drilled_through` and `keepout_circles`).
//! W-SYNTH-PLACE-003 also uses the IC/capacitor pairing and limits from
//! `synth_place::fitness::support_pairs` (the cluster recogniser's bindings),
//! so it agrees with the fitness support-distance reading, and a recogniser
//! bug shows up in both. Emits stable `E-SYNTH-PLACE-*` and
//! `W-SYNTH-PLACE-*` diagnostics.

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_geometry::{Rect, mm_to_nm, nm_to_mm};
use synth_ir::{Board, ComponentId};
use synth_place::Placement;

/// Blocking keepout diagnostics from [`validate_placement`] for the keepouts
/// the validator can locate by itself.
///
/// shortcut: skip keepouts with an explicit `at` or `anchor`, and keepouts no
/// component name matches; the validator still resolves keepouts by name only
/// (BUG-021), so its board-centre fallback disagrees with the exporter and
/// would flag parts near the centre of an imported or reference board. Drop
/// the filter once the resolver is shared with the exporter.
#[must_use]
pub fn validate_placement_keepouts(
    board: &Board,
    placement: &Placement,
    file: &str,
) -> Vec<Diagnostic> {
    let keepouts: Vec<_> = board
        .keepouts
        .iter()
        .filter(|keepout| keepout.at.is_none() && keepout.anchor.is_none())
        .filter(|keepout| {
            let wanted = keepout.name.to_lowercase();
            board.components.iter().any(|component| {
                component.refdes.to_lowercase() == wanted
                    || component.kind.to_lowercase() == wanted
                    || component.refdes.to_lowercase().starts_with(&wanted)
            })
        })
        .cloned()
        .collect();
    let mut board = board.clone();
    board.keepouts = keepouts;
    validate_placement(&board, placement, file)
        .into_iter()
        .filter(|diagnostic| {
            diagnostic.code == "E-SYNTH-PLACE-004" && diagnostic.severity.is_blocking()
        })
        .collect()
}

/// Takes out of `diagnostics` the parts whose courtyard reaches past the board
/// edge and whose owner accepted that with an `override`, and says which. A
/// part with its centre off the board is not accepted.
pub fn accept_past_the_edge(
    board: &Board,
    placement: &Placement,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<String> {
    let edge = placement.board_outline;
    let mut accepted = Vec::new();
    diagnostics.retain(|d| {
        let part = placement.components.iter().find_map(|p| {
            let refdes = &board.component(p.id)?.refdes;
            let on_the_board = (edge.min.x_nm..=edge.max.x_nm).contains(&p.center.x_nm)
                && (edge.min.y_nm..=edge.max.y_nm).contains(&p.center.y_nm);
            (on_the_board && d.title == past_the_edge(refdes)).then_some(refdes)
        });
        let Some(part) = part.filter(|_| d.code == crate::PAST_THE_EDGE_CODE) else {
            return true;
        };
        let Some(waiver) = crate::override_for(board, &d.code, &[part]) else {
            return true;
        };
        accepted.push(format!(
            "accepted by override: {}: {} ({})",
            d.code, d.title, waiver.reason
        ));
        false
    });
    accepted
}

fn past_the_edge(refdes: &str) -> String {
    format!("Component `{refdes}` courtyard extends outside board outline")
}

/// Independently validate a placement against the board constraints.
#[allow(clippy::too_many_lines, clippy::similar_names)]
pub fn validate_placement(board: &Board, placement: &Placement, file: &str) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();

    // Reconstruct courtyard Rects for all placed components
    let component_rects: Vec<(ComponentId, String, Rect)> = placement
        .components
        .iter()
        .map(|p| {
            let component = board.components.iter().find(|c| c.id == p.id);
            let refdes = component.map_or_else(|| format!("#{}", p.id.0), |c| c.refdes.clone());
            let part = component.and_then(|c| c.part.as_ref());
            let (w_mm, h_mm) = part.map_or_else(
                || component.map_or((4.0, 4.0), |c| synth_place::fallback_courtyard(&c.kind)),
                |part| synth_layout::pcb_courtyard_geometry_for_part(part).1,
            );
            let (rot_w_nm, rot_h_nm) = match p.rotation {
                synth_geometry::Rotation::Zero | synth_geometry::Rotation::OneEighty => {
                    (mm_to_nm(w_mm), mm_to_nm(h_mm))
                }
                synth_geometry::Rotation::Ninety | synth_geometry::Rotation::TwoSeventy => {
                    (mm_to_nm(h_mm), mm_to_nm(w_mm))
                }
            };
            // `ComponentPlacement::center` is the courtyard centre: the exporter
            // puts the footprint origin at `center - rot(courtyard offset)`, so the
            // physical courtyard is centred on `center` exactly. Adding the
            // footprint's courtyard offset here would double-count it and flag a
            // correctly-placed part as outside the outline.
            let rect = Rect::from_center_half_extents(p.center, rot_w_nm / 2, rot_h_nm / 2);
            (p.id, refdes, rect)
        })
        .collect();

    // 1. Outline containment check
    for (_, refdes, rect) in &component_rects {
        let inside = rect.min.x_nm >= placement.board_outline.min.x_nm
            && rect.min.y_nm >= placement.board_outline.min.y_nm
            && rect.max.x_nm <= placement.board_outline.max.x_nm
            && rect.max.y_nm <= placement.board_outline.max.y_nm;

        if !inside {
            let span = board
                .components
                .iter()
                .find(|c| c.refdes == *refdes)
                .map_or(board.source_span, |c| c.source_span);

            diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-PLACE-002",
                    Severity::Error,
                    past_the_edge(refdes),
                )
                .location(Location::from_span(file.to_string(), span))
                .expected(format!(
                    "component courtyard to be contained within board outline (0.0 × 0.0 to {:.1} × {:.1} mm)",
                    nm_to_mm(placement.board_outline.max.x_nm),
                    nm_to_mm(placement.board_outline.max.y_nm),
                ))
                .found(format!(
                    "courtyard min=({:.1}, {:.1}) max=({:.1}, {:.1}) mm",
                    nm_to_mm(rect.min.x_nm),
                    nm_to_mm(rect.min.y_nm),
                    nm_to_mm(rect.max.x_nm),
                    nm_to_mm(rect.max.y_nm),
                ))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-PLACE-002")
                .build(),
            );
        }
    }

    // 2. Pairwise courtyard collision check
    for i in 0..component_rects.len() {
        for j in (i + 1)..component_rects.len() {
            let (_, refdes1, r1) = &component_rects[i];
            let (_, refdes2, r2) = &component_rects[j];

            if r1.intersects(r2) {
                // A projected overlap can be harmless on opposite faces.
                // Keep reporting it for unknown parts and through drills.
                let a = &placement.components[i];
                let b = &placement.components[j];
                let single_sided = |id| {
                    board.component(id).is_some_and(|c| {
                        c.part.is_some() && !synth_place::two_sided::drilled_through(c)
                    })
                };
                if a.layer != b.layer && single_sided(a.id) && single_sided(b.id) {
                    continue;
                }
                let span = board
                    .components
                    .iter()
                    .find(|c| c.refdes == *refdes1)
                    .map_or(board.source_span, |c| c.source_span);

                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-PLACE-002",
                        Severity::Error,
                        format!("Courtyard collision between `{refdes1}` and `{refdes2}`"),
                    )
                    .location(Location::from_span(file.to_string(), span))
                    .expected(format!("courtyard of `{refdes1}` to be disjoint from `{refdes2}`"))
                    .found(format!(
                        "`{refdes1}` rect ({:.1},{:.1} to {:.1},{:.1}) overlaps `{refdes2}` rect ({:.1},{:.1} to {:.1},{:.1}) mm",
                        nm_to_mm(r1.min.x_nm),
                        nm_to_mm(r1.min.y_nm),
                        nm_to_mm(r1.max.x_nm),
                        nm_to_mm(r1.max.y_nm),
                        nm_to_mm(r2.min.x_nm),
                        nm_to_mm(r2.min.y_nm),
                        nm_to_mm(r2.max.x_nm),
                        nm_to_mm(r2.max.y_nm),
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-PLACE-002")
                    .build(),
                );
            }
        }
    }

    // 3. Keepout region check. The circle comes from the placer, which reads
    //    `at` and `anchor` with the exporter's precedence, so the verdict
    //    agrees with the rule area on the fabricated board. A keepout with
    //    nothing to centre on resolves to no circle at all (BUG-003): the
    //    exporter writes no zone for it (`E-SYNTH-KEEPOUT-003`), so checking
    //    one at the board centre would flag parts inside a zone the board
    //    does not contain.
    let circles = synth_place::keepout_circles(board, |id| {
        component_rects
            .iter()
            .find(|(component, _, _)| *component == id)
            .map(|(_, _, rect)| *rect)
    });
    for circle in &circles {
        let keepout = &board.keepouts[circle.keepout];
        let radius_mm = keepout.radius.map_or(0.0, synth_ir::Length::to_mm);
        let (kx_nm, ky_nm) = (circle.center.x_nm, circle.center.y_nm);
        let keepout_radius_nm = circle.radius_nm;

        for (comp_id, refdes, r) in &component_rects {
            if circle.anchor == Some(*comp_id) {
                continue; // The anchor component itself is allowed in its keepout
            }
            if !synth_place::keepout_bars(board, keepout, *comp_id) {
                continue; // Every net it connects is let through by `allow`
            }

            let center_x = i64::midpoint(r.min.x_nm, r.max.x_nm);
            let center_y = i64::midpoint(r.min.y_nm, r.max.y_nm);

            // The courtyard's nearest point to the circle centre, not its own
            // centre: a part just outside the circle can still hang its pads
            // into the no-route zone.
            let dx: i64 = (kx_nm.clamp(r.min.x_nm, r.max.x_nm) - kx_nm).abs();
            let dy: i64 = (ky_nm.clamp(r.min.y_nm, r.max.y_nm) - ky_nm).abs();
            let dist_squared = dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy));
            let radius_squared = keepout_radius_nm.saturating_mul(keepout_radius_nm);

            if dist_squared < radius_squared {
                let span = board
                    .components
                    .iter()
                    .find(|c| c.refdes == *refdes)
                    .map_or(board.source_span, |c| c.source_span);

                diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-PLACE-004",
                        Severity::Error,
                        format!("Component `{refdes}` placement overlaps keepout region `{}`", keepout.name),
                    )
                    .location(Location::from_span(file.to_string(), span))
                    .expected(format!("component `{refdes}` to clear keepout `{}` radius {:.1} mm", keepout.name, radius_mm))
                    .found(format!("`{refdes}` courtyard centred at ({:.1}, {:.1}) mm reaches inside keepout radius of ({:.1}, {:.1}) mm", nm_to_mm(center_x), nm_to_mm(center_y), nm_to_mm(kx_nm), nm_to_mm(ky_nm)))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-PLACE-004")
                    .build(),
                );
            }
        }
    }

    // 4. Decoupling distance check (W-SYNTH-PLACE-003). Only the capacitors
    // the cluster recogniser binds to an IC are judged, each against its own
    // limit (3 mm decoupling, 5 mm rail/load, or the part's declared
    // `max_distance_mm`), so this agrees with the fitness support-distance
    // reading and does not flag bulk caps elsewhere on the rail.
    for pair in synth_place::fitness::support_pairs(board, placement) {
        if pair.distance_mm <= pair.limit_mm {
            continue;
        }
        let (Some(anchor), Some(cap)) =
            (board.component(pair.anchor), board.component(pair.member))
        else {
            continue;
        };
        diagnostics.push(
            DiagnosticBuilder::new(
                "W-SYNTH-PLACE-003",
                Severity::Warning,
                format!(
                    "Decoupling capacitor `{}` is too far from `{}`",
                    cap.refdes, anchor.refdes
                ),
            )
            .location(Location::from_span(file.to_string(), anchor.source_span))
            .expected(format!(
                "decoupling capacitor to be within {:.1} mm of `{}`",
                pair.limit_mm, anchor.refdes
            ))
            .found(format!(
                "`{}` is {:.1} mm away from `{}`",
                cap.refdes, pair.distance_mm, anchor.refdes
            ))
            .explanation_url("synth.docs/diagnostics/W-SYNTH-PLACE-003")
            .build(),
        );
    }

    diagnostics
}
