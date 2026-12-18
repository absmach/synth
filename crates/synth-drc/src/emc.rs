// SPDX-License-Identifier: Apache-2.0

//! Electromagnetic-compatibility placement rules.
//!
//! Geometry `kicad-cli` does not judge: how far a noise-sensitive part is from
//! what it talks to, and whether a switching converter's input loop is closed.
//! Advisory warnings, evaluated on the placement the export chose, so the
//! candidate selection prefers a placement that satisfies them.

use synth_geometry::{Point, nm_to_mm};
use synth_ir::{Board, Component, ComponentId};
use synth_place::Placement;
use synth_place::roles::{is_crystal, is_switching_converter};

use crate::Violation;

/// A crystal or oscillator beyond this from the part it drives is far enough
/// that its loop is long and its edges radiate. Millimetres.
const CRYSTAL_MAX_MM: f64 = 20.0;

/// A switching converter's input capacitor should sit within this of it, so the
/// hot loop (input cap -> switch -> ground) is small. Millimetres.
const SWITCHING_INPUT_CAP_MAX_MM: f64 = 12.0;

fn is_capacitor(component: &Component) -> bool {
    component.kind.as_str() == "capacitor"
}

fn position(placement: &Placement, id: ComponentId) -> Option<Point> {
    placement
        .components
        .iter()
        .find(|placed| placed.id == id)
        .map(|placed| placed.center)
}

/// Chebyshev distance in nanometres — the larger axis gap, so a part is far
/// only when it is far on both axes in the easy sense.
fn distance_nm(a: Point, b: Point) -> i64 {
    (a.x_nm - b.x_nm).abs().max((a.y_nm - b.y_nm).abs())
}

fn refdes(board: &Board, id: ComponentId) -> String {
    board.component(id).map_or_else(
        || format!("U{}", id.0),
        |component| component.refdes.clone(),
    )
}

/// EMC placement findings. Codes: `W-SYNTH-DRC-021` for the crystal and
/// switching-converter loops, and `W-SYNTH-DRC-026/027/028` for a noisy,
/// hot or stress-sensitive part inside its guide distance.
///
/// Advisory, and silent on a board with no such part.
#[must_use]
pub fn check_emc_placement(board: &Board, placement: &Placement) -> Vec<Violation> {
    let mut out = Vec::new();

    for component in &board.components {
        let Some(here) = position(placement, component.id) else {
            continue;
        };

        if is_crystal(component) {
            let nearest = nearest_partner(board, placement, component.id);
            if let Some((distance_mm, other)) = nearest
                && distance_mm > CRYSTAL_MAX_MM
            {
                out.push(Violation {
                    code: "W-SYNTH-DRC-021".to_string(),
                    message: format!(
                        "crystal/oscillator {} is {distance_mm:.1} mm from {}, beyond the \
                             {CRYSTAL_MAX_MM:.0} mm at which its loop stops being compact",
                        component.refdes, other
                    ),
                    witness: vec![here],
                    nets: Vec::new(),
                    components: vec![component.refdes.clone(), other],
                    pos_mm: Some((nm_to_mm(here.x_nm), nm_to_mm(here.y_nm))),
                    suggested_override: None,
                });
            }
        }

        if is_switching_converter(component) {
            let has_near_input_cap = nearest_input_cap(board, placement, component.id)
                .is_some_and(|distance_mm| distance_mm <= SWITCHING_INPUT_CAP_MAX_MM);
            if !has_near_input_cap {
                out.push(Violation {
                    code: "W-SYNTH-DRC-021".to_string(),
                    message: format!(
                        "switching converter {} has no input capacitor within \
                         {SWITCHING_INPUT_CAP_MAX_MM:.0} mm, so its hot loop is large and \
                         radiates",
                        component.refdes
                    ),
                    witness: vec![here],
                    nets: Vec::new(),
                    components: vec![component.refdes.clone()],
                    pos_mm: Some((nm_to_mm(here.x_nm), nm_to_mm(here.y_nm))),
                    suggested_override: None,
                });
            }
        }
    }
    out.extend(crate::power_layout::check_power_placement(board, placement));
    out.extend(crate::board_balance::check_board_balance(board, placement));
    for warning in synth_place::roles::role_warnings(board, placement) {
        out.push(Violation {
            code: warning.code.to_string(),
            message: warning.message,
            witness: warning.position.into_iter().collect(),
            nets: Vec::new(),
            components: warning
                .components
                .iter()
                .map(|id| refdes(board, *id))
                .collect(),
            pos_mm: warning
                .position
                .map(|point| (nm_to_mm(point.x_nm), nm_to_mm(point.y_nm))),
            suggested_override: None,
        });
    }
    out
}

/// The nearest component sharing a net with `id`, as `(distance_mm, refdes)`.
fn nearest_partner(board: &Board, placement: &Placement, id: ComponentId) -> Option<(f64, String)> {
    let here = position(placement, id)?;
    let mut nearest: Option<(f64, String)> = None;
    for net in &board.nets {
        if !net
            .endpoints
            .iter()
            .any(|endpoint| endpoint.component == id)
        {
            continue;
        }
        for endpoint in &net.endpoints {
            if endpoint.component == id {
                continue;
            }
            let Some(there) = position(placement, endpoint.component) else {
                continue;
            };
            let distance_mm = nm_to_mm(distance_nm(here, there));
            if nearest.as_ref().is_none_or(|(best, _)| distance_mm < *best) {
                nearest = Some((distance_mm, refdes(board, endpoint.component)));
            }
        }
    }
    nearest
}

/// The nearest capacitor sharing a net with `id`, as a distance in mm.
fn nearest_input_cap(board: &Board, placement: &Placement, id: ComponentId) -> Option<f64> {
    let here = position(placement, id)?;
    let mut nearest: Option<f64> = None;
    for net in &board.nets {
        if !net
            .endpoints
            .iter()
            .any(|endpoint| endpoint.component == id)
        {
            continue;
        }
        for endpoint in &net.endpoints {
            if endpoint.component == id {
                continue;
            }
            let Some(other) = board.component(endpoint.component) else {
                continue;
            };
            if !is_capacitor(other) {
                continue;
            }
            let Some(there) = position(placement, endpoint.component) else {
                continue;
            };
            let distance_mm = nm_to_mm(distance_nm(here, there));
            if nearest.is_none_or(|best| distance_mm < best) {
                nearest = Some(distance_mm);
            }
        }
    }
    nearest
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_geometry::{Layer, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    fn board_from_source(source: &str) -> Board {
        let file = "emc_roles.synth".to_string();
        let parse = synth_parser::parse(source, file.clone());
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry loads");
        synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
            .board
            .expect("board lowered")
    }

    fn two_part_placement(board: &Board, first: &str, second: &str) -> Placement {
        let centre = |refdes: &str| {
            board
                .components
                .iter()
                .find(|component| component.refdes == refdes)
                .expect("component")
                .id
        };
        let placed = |id, x_mm: f64| ComponentPlacement {
            id,
            center: synth_geometry::Point::new(mm_to_nm(x_mm), mm_to_nm(10.0)),
            rotation: Rotation::Zero,
            layer: Layer::Top,
        };
        Placement {
            board_outline: Rect::new(
                synth_geometry::Point::new(0, 0),
                synth_geometry::Point::new(mm_to_nm(40.0), mm_to_nm(40.0)),
            ),
            components: vec![placed(centre(first), 10.0), placed(centre(second), 11.0)],
        }
    }

    #[test]
    fn a_crystal_one_mm_from_a_mounting_hole_is_a_stress_warning() {
        let board = board_from_source(
            r#"board "stress" { layers 2
                component Y1: crystal "xtal_generic"
                component H1: mounting_hole "mounting_hole_m2_5"
            }"#,
        );
        let placement = two_part_placement(&board, "Y1", "H1");

        let violations = check_emc_placement(&board, &placement);

        let stress: Vec<_> = violations
            .iter()
            .filter(|violation| violation.code == "W-SYNTH-DRC-028")
            .collect();
        assert_eq!(stress.len(), 1, "{violations:?}");
        assert!(
            stress[0].message.contains("by kind"),
            "{}",
            stress[0].message
        );
        assert!(
            stress[0].message.contains("1.0 mm"),
            "{}",
            stress[0].message
        );
        assert!(
            stress[0].message.contains("centre"),
            "{}",
            stress[0].message
        );
    }

    #[test]
    fn a_buck_one_mm_from_an_opamp_is_a_noise_warning() {
        let board = board_from_source(
            r#"board "noise" { layers 2
                group "POWER" {
                    component U1: regulator "lmr38010"
                }
                group "AFE" {
                    component U2: opamp "tl072_dual"
                }
            }"#,
        );
        let placement = two_part_placement(&board, "U1", "U2");

        let violations = check_emc_placement(&board, &placement);

        let noise: Vec<_> = violations
            .iter()
            .filter(|violation| violation.code == "W-SYNTH-DRC-026")
            .collect();
        assert_eq!(noise.len(), 1, "{violations:?}");
        assert!(noise[0].message.contains("by pin"), "{}", noise[0].message);
        assert!(noise[0].message.contains("by kind"), "{}", noise[0].message);
    }

    const LDO_NEXT_TO_SENSOR: &str = r#"board "thermal" { layers 2
        group "POWER" {
            component U1: regulator "ams1117_3v3"
            component U3: mcu "stm32g030f6p6"
        }
        group "SENSE" {
            component U2: sensor "tmp117_temperature"
        }
        power "+5V" 5v { U1.vin }
        power "+3V3" 3.3v { U1.vout U3.vdd }
    }"#;

    fn ldo_next_to_sensor(load_ma: Option<f64>) -> Vec<Violation> {
        let mut board = board_from_source(LDO_NEXT_TO_SENSOR);
        board
            .components
            .iter_mut()
            .find(|component| component.refdes == "U3")
            .and_then(|component| component.part.as_mut())
            .expect("load part")
            .operating_conditions =
            load_ma.map(|max_current_ma| synth_registry::OperatingConditions {
                max_current_ma: Some(max_current_ma),
                ..Default::default()
            });
        let placement = two_part_placement(&board, "U1", "U2");
        check_emc_placement(&board, &placement)
    }

    #[test]
    fn a_loaded_regulator_one_mm_from_a_temperature_sensor_is_a_thermal_warning() {
        let violations = ldo_next_to_sensor(Some(1000.0));

        let thermal: Vec<_> = violations
            .iter()
            .filter(|violation| violation.code == "W-SYNTH-DRC-027")
            .collect();
        assert_eq!(thermal.len(), 1, "{violations:?}");
        assert!(
            thermal[0].message.contains("by load"),
            "{}",
            thermal[0].message
        );
    }

    #[test]
    fn a_lightly_loaded_regulator_beside_a_temperature_sensor_is_not_a_thermal_warning() {
        let violations = ldo_next_to_sensor(Some(10.0));

        assert!(
            violations
                .iter()
                .all(|violation| violation.code != "W-SYNTH-DRC-027"),
            "{violations:?}"
        );
    }
}
