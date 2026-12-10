// SPDX-License-Identifier: Apache-2.0

//! Pad-to-zone connection style (`W-SYNTH-DRC-030`).
//!
//! A thermal relief is the right connection for a pad that is soldered by
//! hand or reflowed onto a big pour: it keeps the pad from sinking heat. It is
//! the wrong connection for an RF ground pad, where the relief spokes add
//! inductance between the pad and its plane, and for an exposed pad that is
//! reflowed, where a large solid copper area under the part is what the
//! paste aperture is split to manage.
//!
//! The rule reads the connection KiCad actually wrote — the zone's
//! `(connect_pads …)` default and the pad's `(zone_connect …)` override — and
//! reports the pairs that disagree with the practice:
//!
//! - an RF part's ground pad on a relief: a warning (`W-SYNTH-DRC-030`);
//! - a large exposed pad solid to a pour with one paste aperture: a note, not
//!   a warning, because the fix is in the stencil, not the copper.
//!
//! The part's RF role comes from [`synth_place::roles`], so the classifier and
//! its evidence (`by pin`, `by kind`) are the same ones the placement rules
//! use.

// Board coordinates are far below f64's mantissa; see `dfm.rs`.
#![allow(clippy::cast_precision_loss)]

use std::collections::BTreeSet;

use synth_geometry::nm_to_mm;
use synth_ir::Board;

use crate::pcb_read::{Pad, PadConnect, PcbBoard, Zone};
use crate::plane_split::{contains, net_name, reference_nets};
use crate::signal_integrity::ground_net_names;
use crate::{Findings, Violation};

/// Rule code.
pub const CODE: &str = "W-SYNTH-DRC-030";

/// An exposed pad this large is hard to hand-solder when it is solid to a
/// pour, and its paste aperture wants splitting. Square millimetres × 1e12 nm².
const LARGE_PAD_NM2: i64 = 4_000_000_000_000;

/// The pour a pad sits on, and the layer it does so through.
#[derive(Debug, Clone, Copy)]
struct Pour<'a> {
    zone: &'a Zone,
    layer: &'a str,
}

/// Each zone the pad joins on a layer it has copper on, with the same net.
///
/// A pad is on a pour when its centre lies in the poured copper (or, before a
/// refill, the declared outline). A pad that only sits near the zone is not a
/// connection and has nothing to judge.
fn pours_on<'a>(pad: &Pad, net: &str, pcb: &'a PcbBoard) -> Vec<Pour<'a>> {
    let mut pours = Vec::new();
    for zone in pcb.zones.iter().filter(|zone| !zone.rule_area) {
        let Some(zone_net) = net_name(pcb, zone.net, zone.net_name.as_ref()) else {
            continue;
        };
        if zone_net != net {
            continue;
        }
        let layers: BTreeSet<&str> = zone
            .fills
            .iter()
            .filter(|(_, polygons)| !polygons.is_empty())
            .map(|(layer, _)| layer.as_str())
            .chain(zone.outlines.iter().map(|(layer, _)| layer.as_str()))
            .collect();
        for layer in layers {
            if !pad.copper_on(layer) {
                continue;
            }
            let poured = zone
                .fills
                .iter()
                .any(|(pour_layer, polygons)| pour_layer == layer && !polygons.is_empty());
            let inside = if poured {
                zone.fills.iter().any(|(pour_layer, polygons)| {
                    pour_layer == layer
                        && polygons
                            .iter()
                            .any(|polygon| polygon.len() >= 3 && contains(polygon, pad.at))
                })
            } else {
                // Before a refill there is no poured copper to test, so the
                // declared outline is the best evidence of the connection.
                zone.outlines.iter().any(|(outline_layer, outline)| {
                    outline_layer == layer && outline.len() >= 3 && contains(outline, pad.at)
                })
            };
            if inside {
                pours.push(Pour { zone, layer });
            }
        }
    }
    pours
}

/// The connection actually used for a pad on a zone: the pad's override, or
/// the zone's default. A zone default of `ThtOnly` gives a plated hole a
/// relief and an SMD pad solid copper; an SMD pad therefore has no relief to
/// warn about.
fn effective(pad: &Pad, pour: &Pour<'_>) -> PadConnect {
    if let Some(connection) = pad.zone_connection() {
        return connection;
    }
    match pour.zone.connect_pads {
        PadConnect::ThtOnly if pad.kind == "thru_hole" || pad.kind == "np_thru_hole" => {
            PadConnect::Relief
        }
        PadConnect::ThtOnly => PadConnect::Solid,
        mode => mode,
    }
}

fn show(mode: PadConnect) -> &'static str {
    match mode {
        PadConnect::None => "no connection",
        PadConnect::Relief => "a thermal relief",
        PadConnect::Solid => "a solid connection",
        PadConnect::ThtOnly => "a relief on through-hole pads only",
    }
}

/// Where the connection came from, for the message.
fn source(pad: &Pad, pour: &Pour<'_>) -> String {
    if pad.zone_connection().is_some() {
        return format!(
            "pad override (zone_connect {})",
            pad.zone_connect.unwrap_or_default()
        );
    }
    if pour.zone.connect_pads == PadConnect::ThtOnly {
        return "zone default (thru-hole only)".to_string();
    }
    "zone default".to_string()
}

fn pad_label(pad: &Pad) -> String {
    if pad.number.is_empty() {
        "an unnamed pad".to_string()
    } else {
        format!("pad {}", pad.number)
    }
}

/// RF ground pads on a thermal relief (`W-SYNTH-DRC-030`, a warning), and
/// large exposed pads solid to a pour with one paste aperture (a note).
///
/// Advisory: the connection style is the design's answer to how the board is
/// soldered, and a part that is not built as an RF front end is never judged.
#[allow(clippy::too_many_lines)]
pub fn check_thermal_reliefs(board: &Board, pcb: &PcbBoard) -> Findings {
    let mut findings = Findings::default();
    let ground: BTreeSet<String> = ground_net_names(board).into_iter().collect();
    let reference = reference_nets(board);
    let roles = synth_place::roles::classify(board);
    let mut warned: BTreeSet<String> = BTreeSet::new();
    for footprint in &pcb.footprints {
        let Some(component) = board
            .components
            .iter()
            .find(|component| component.refdes == footprint.reference)
        else {
            continue;
        };
        let rf = roles.has(component.id, synth_place::roles::PartRole::Rf);
        let evidence = roles
            .evidence(component.id, synth_place::roles::PartRole::Rf)
            .map_or("kind", |evidence| match evidence {
                synth_place::roles::RoleEvidence::ByPin => "pin",
                synth_place::roles::RoleEvidence::ByKind => "kind",
                synth_place::roles::RoleEvidence::ByLoad => "load",
            });
        for pad in &footprint.pads {
            if pad.kind == "np_thru_hole" {
                continue;
            }
            let Some(net) = net_name(pcb, pad.net, pad.net_name.as_ref()) else {
                continue;
            };
            let pours = pours_on(pad, &net, pcb);
            if pours.is_empty() {
                continue;
            }
            let Some(pour) = pours
                .iter()
                .find(|pour| effective(pad, pour) != PadConnect::Solid)
                .or_else(|| pours.first())
            else {
                continue;
            };
            let mode = effective(pad, pour);

            // Rule 1: an RF ground pad on a relief. The pad must be on a
            // ground net of a part classified RF; an RF signal pad is out of
            // scope, and so is a part that is only noisy or only sensitive.
            if rf
                && ground.contains(&net)
                && mode == PadConnect::Relief
                && warned.insert(pad_key(pad))
            {
                findings.violations.push(Violation {
                    code: CODE.to_string(),
                    message: format!(
                        "{} is RF by {evidence} and its {} ({net}) joins the {net} pour on {} \
                         with {} from the {source}, which adds inductance to its RF return; \
                         use a solid connection (zone_connect 2)",
                        component.refdes,
                        pad_label(pad),
                        pour.layer,
                        show(mode),
                        source = source(pad, pour),
                    ),
                    witness: vec![synth_geometry::Point::new(pad.at.x_nm, pad.at.y_nm)],
                    nets: board
                        .nets
                        .iter()
                        .find(|candidate| candidate.name == net)
                        .map(|candidate| candidate.id)
                        .into_iter()
                        .collect(),
                    components: vec![component.refdes.clone()],
                    pos_mm: Some((nm_to_mm(pad.at.x_nm), nm_to_mm(pad.at.y_nm))),
                    suggested_override: None,
                });
                continue;
            }

            // Rule 2: a large exposed pad (declared `footprint_only` by the
            // part) or a large pad on a power rail, solid to a pour with one
            // paste aperture. Soldering heat sinks into the plane; the fix is
            // a windowed stencil, so this is an informational note. A large
            // ground tab is a heat sink too, but it is also the return path,
            // and the part did not declare it as an exposed pad.
            let area_nm2 = pad.size_nm.0.saturating_mul(pad.size_nm.1);
            let exposed = component.part.as_ref().is_some_and(|part| {
                part.pins
                    .iter()
                    .any(|pin| pin.footprint_only && pin.number.0 == pad.number)
            });
            let power_pad = !ground.contains(&net);
            if mode == PadConnect::Solid
                && pad.kind == "smd"
                && area_nm2 > LARGE_PAD_NM2
                && footprint.paste_shapes == 0
                && reference.contains(&net)
                && (exposed || power_pad)
            {
                findings.notes.push(format!(
                    "{} {} ({net}) is an {} solid to the {net} pour on {} with one paste \
                     aperture, and at {:.1} mm2 it sinks heat while it is soldered; split the \
                     paste aperture if the part is reflowed or hand-soldered",
                    component.refdes,
                    pad_label(pad),
                    if exposed {
                        "exposed pad"
                    } else {
                        "large power pad"
                    },
                    pour.layer,
                    area_nm2 as f64 / 1e12,
                ));
            }
        }
    }
    findings
        .violations
        .sort_by(|a, b| a.message.cmp(&b.message));
    findings
}

fn pad_key(pad: &Pad) -> String {
    format!("{}.{}", pad.footprint, pad.number)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD_SOURCE: &str = r#"board "rf" { layers 4
        component BAL1: balun "balun_2g4"
        component U1: mcu "stm32g030f6p6"
        component U3: sensor "tmp117_temperature"
        component R1: resistor "r_generic_0603" value "10k"
        power "+5V" 5v { U1.vdd }
        net "GND" { BAL1.gnd BAL1.gnd_2 BAL1.gnd_3 U1.vss U3.gnd }
        net "RF_FEED" { BAL1.unbal R1.p1 }
    }"#;

    fn board() -> Board {
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry loads");
        let parse = synth_parser::parse(BOARD_SOURCE, "rf.synth".to_string());
        synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, "rf.synth")
            .board
            .expect("board lowered")
    }

    const FOUR_LAYERS: &str = r#"(layers
        (0 "F.Cu" signal) (4 "In1.Cu" power) (6 "In2.Cu" power) (2 "B.Cu" signal)
        (35 "F.Paste" user) (44 "Edge.Cuts" user))"#;

    /// A board with one footprint and one zone on F.Cu of the GND net.
    /// `connect` is the zone's `(connect_pads …)` body, `footprint_extra` is
    /// inserted into the footprint, and `zone_graphics` goes after the pour.
    fn pcb(
        reference: &str,
        pad: &str,
        connect: &str,
        footprint_extra: &str,
        zone_layer: &str,
    ) -> PcbBoard {
        let text = format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "test")
  {FOUR_LAYERS}
  (net 0 "")
  (net 1 "GND")
  (net 2 "RF_FEED")
  (footprint "test:{reference}" (layer "F.Cu") (at 10 10)
    (property "Reference" "{reference}" (at 0 -2) (layer "F.SilkS"))
    {pad}
    {footprint_extra})
  (zone (net 1) (net_name "GND") (layer "{zone_layer}")
    (connect_pads {connect})
    (fill yes)
    (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
    (filled_polygon (layer "{zone_layer}")
      (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40))))
)"#
        );
        PcbBoard::parse(&text).expect("board parses")
    }

    fn pad(kind: &str, number: &str, x: f64, y: f64, size: (f64, f64), extra: &str) -> String {
        format!(
            r#"(pad "{number}" {kind} rect (at {x} {y}) (size {} {}) (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND") {extra})"#,
            size.0, size.1
        )
    }

    /// A board with one footprint at `at`, on `footprint_layer`, one pad, and
    /// one GND pour over `zone_polygon` (a `(pts …)` body).
    #[allow(clippy::too_many_arguments)]
    fn pcb_on(
        reference: &str,
        at: &str,
        footprint_layer: &str,
        pad: &str,
        connect: &str,
        net: &str,
        zone_layer: &str,
        zone_polygon: &str,
        footprint_extra: &str,
    ) -> PcbBoard {
        let text = format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "test")
  {FOUR_LAYERS}
  (net 0 "")
  (net 1 "{net}")
  (net 2 "RF_FEED")
  (footprint "test:{reference}" (layer "{footprint_layer}") (at {at})
    (property "Reference" "{reference}" (at 0 -2) (layer "F.SilkS"))
    {pad}
    {footprint_extra})
  (zone (net 1) (net_name "{net}") (layer "{zone_layer}")
    (connect_pads {connect})
    (fill yes)
    (polygon (pts {zone_polygon}))
    (filled_polygon (layer "{zone_layer}")
      (pts {zone_polygon})))
)"#
        );
        PcbBoard::parse(&text).expect("board parses")
    }

    fn full_board() -> &'static str {
        "(xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)"
    }

    #[test]
    fn a_rotated_footprint_pad_is_judged_at_its_board_position() {
        // The footprint is at 90 degrees, so its pad at local (2, 0) is at
        // (10, 8) on the board. The pour only covers y < 9.5.
        let pcb = pcb_on(
            "BAL1",
            "10 10 90",
            "F.Cu",
            r#"(pad "4" smd rect (at 2 0 90) (size 0.8 0.5)
                (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND"))"#,
            "(clearance 0.15)",
            "GND",
            "F.Cu",
            "(xy 0 0) (xy 40 0) (xy 40 9.5) (xy 0 9.5)",
            "",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
    }

    #[test]
    fn a_bottom_side_footprint_pad_is_judged_at_its_mirrored_position() {
        // KiCad stores a bottom-side footprint's pad offsets already mirrored:
        // local (-2, 0) is board (8, 10). The pour only covers x < 9.5.
        let pcb = pcb_on(
            "BAL1",
            "10 10",
            "B.Cu",
            r#"(pad "4" smd rect (at -2 0) (size 0.8 0.5)
                (layers "B.Cu" "B.Paste" "B.Mask") (net 1 "GND"))"#,
            "(clearance 0.15)",
            "GND",
            "B.Cu",
            "(xy 0 0) (xy 9.5 0) (xy 9.5 40) (xy 0 40)",
            "",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
    }

    #[test]
    fn a_through_hole_rf_ground_pad_on_a_relief_zone_warns() {
        let tht = r#"(pad "4" thru_hole circle (at 0 0) (size 1 1) (drill 0.5)
            (layers "*.Cu" "*.Mask") (net 1 "GND"))"#;
        let pcb = pcb_on(
            "BAL1",
            "10 10",
            "F.Cu",
            tht,
            "(clearance 0.15)",
            "GND",
            "F.Cu",
            full_board(),
            "",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
    }

    #[test]
    fn a_zone_with_no_pad_connection_does_not_warn() {
        // `(connect_pads no …)` means the pad is not connected to the pour at
        // all. There is no relief to add inductance, so no warning.
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), ""),
            "no (clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_pad_override_to_no_connection_does_not_warn() {
        // `(zone_connect 0)` on the pad overrides the relief zone with no
        // connection. It must not be read as "not solid, so warn".
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), "(zone_connect 0)"),
            "(clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_ground_net_without_the_word_gnd_still_warns() {
        // The net is ground because U1's pin is `vss`, not because of its
        // name: the classifier, not a literal "GND" match, decides.
        let board = {
            let source = BOARD_SOURCE.replace(
                r#"net "GND" { BAL1.gnd BAL1.gnd_2 BAL1.gnd_3 U1.vss U3.gnd }"#,
                r#"net "POWER_RETURN" { BAL1.gnd BAL1.gnd_2 BAL1.gnd_3 U1.vss U3.gnd }"#,
            );
            let registry = synth_registry::load_dir(
                &std::path::Path::new("../..").join("registry").join("parts"),
            )
            .expect("registry loads");
            let parse = synth_parser::parse(&source, "rf.synth".to_string());
            synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, "rf.synth")
                .board
                .expect("board lowered")
        };
        let pcb = pcb_on(
            "BAL1",
            "10 10",
            "F.Cu",
            r#"(pad "4" smd rect (at 0 0) (size 0.8 0.5)
                (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "POWER_RETURN"))"#,
            "(clearance 0.15)",
            "POWER_RETURN",
            "F.Cu",
            full_board(),
            "",
        );

        let findings = check_thermal_reliefs(&board, &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        assert!(
            findings.violations[0].message.contains("POWER_RETURN"),
            "{findings:?}"
        );
    }

    #[test]
    fn a_through_hole_only_zone_warns_on_a_through_hole_pad() {
        let tht = r#"(pad "4" thru_hole circle (at 0 0) (size 1 1) (drill 0.5)
            (layers "*.Cu" "*.Mask") (net 1 "GND"))"#;
        let pcb = pcb_on(
            "BAL1",
            "10 10",
            "F.Cu",
            tht,
            "thru_hole_only (clearance 0.15)",
            "GND",
            "F.Cu",
            full_board(),
            "",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        assert!(
            findings.violations[0].message.contains("thru-hole only"),
            "{findings:?}"
        );
    }

    #[test]
    fn an_smd_pad_in_a_through_hole_only_zone_is_solid_and_quiet() {
        // KiCad's `zone_connect 3` / `connect_pads thru_hole_only` means:
        // through-hole pads get a relief, surface-mount pads get solid fill.
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), ""),
            "thru_hole_only (clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    /// known_gap: KiCad's footprint-level `(zone_connect N)` (file format,
    /// footprint token) sets the default for every pad of the footprint, and
    /// a pad's own `(zone_connect …)` wins over it. The reader only reads the
    /// pad-level value, so a footprint declared solid is still judged by the
    /// zone default. Read the footprint token before trusting the warning.
    #[test]
    fn known_gap_a_footprint_level_zone_connect_is_not_read() {
        let pcb = pcb_on(
            "BAL1",
            "10 10",
            "F.Cu",
            r#"(pad "4" smd rect (at 0 0) (size 0.8 0.5)
                (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND"))"#,
            "(clearance 0.15)",
            "GND",
            "F.Cu",
            full_board(),
            "(zone_connect 2)",
        );
        assert_eq!(
            check_thermal_reliefs(&board(), &pcb).violations.len(),
            1,
            "the zone default is all the reader sees"
        );
    }

    #[test]
    fn an_rf_ground_pad_with_a_zone_default_relief_warns() {
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), ""),
            "(clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        let violation = &findings.violations[0];
        assert_eq!(violation.code, CODE);
        assert!(!violation.is_blocking());
        assert!(
            violation.message.contains("BAL1 is RF by kind"),
            "{violation:?}"
        );
        assert!(violation.message.contains("pad 4"), "{violation:?}");
        assert!(
            violation.message.contains("thermal relief"),
            "{violation:?}"
        );
        assert!(violation.message.contains("zone default"), "{violation:?}");
        assert!(
            violation.message.contains("solid connection"),
            "{violation:?}"
        );
    }

    #[test]
    fn a_pad_override_to_solid_on_a_relief_zone_does_not_warn() {
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), "(zone_connect 2)"),
            "(clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_pad_override_to_relief_on_a_solid_zone_warns() {
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), "(zone_connect 1)"),
            "yes (clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        assert!(
            findings.violations[0]
                .message
                .contains("pad override (zone_connect 1)"),
            "{findings:?}"
        );
    }

    #[test]
    fn an_rf_signal_pad_on_a_relief_is_out_of_scope() {
        let signal_pad = r#"(pad "1" smd rect (at 0 0) (size 0.8 0.5)
            (layers "F.Cu" "F.Paste" "F.Mask") (net 2 "RF_FEED") (zone_connect 1))"#;
        let pcb = pcb("BAL1", signal_pad, "(clearance 0.15)", "", "F.Cu");

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_non_rf_part_on_a_relief_does_not_warn() {
        let pcb = pcb(
            "U1",
            &pad("smd", "2", 0.0, 0.0, (0.8, 0.5), ""),
            "(clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_pad_off_the_pour_is_skipped() {
        // The zone only covers the right half of the board; the pad is on the
        // left and merely near it.
        let text = format!(
            r#"(kicad_pcb
  (version 20260206)
  (generator "test")
  {FOUR_LAYERS}
  (net 0 "")
  (net 1 "GND")
  (footprint "test:BAL1" (layer "F.Cu") (at 10 10)
    (property "Reference" "BAL1" (at 0 -2) (layer "F.SilkS"))
    {})
  (zone (net 1) (net_name "GND") (layer "F.Cu")
    (connect_pads (clearance 0.15))
    (fill yes)
    (polygon (pts (xy 20 0) (xy 40 0) (xy 40 40) (xy 20 40)))
    (filled_polygon (layer "F.Cu")
      (pts (xy 20 0) (xy 40 0) (xy 40 40) (xy 20 40))))
)"#,
            pad("smd", "4", 0.0, 0.0, (0.8, 0.5), "")
        );
        let pcb = PcbBoard::parse(&text).expect("board parses");

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_zone_on_another_layer_is_skipped() {
        let pcb = pcb(
            "BAL1",
            &pad("smd", "4", 0.0, 0.0, (0.8, 0.5), ""),
            "(clearance 0.15)",
            "",
            "In1.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
    }

    #[test]
    fn a_through_hole_pad_reads_relief_and_an_smd_pad_reads_solid_for_zone_connect_three() {
        let tht = r#"(pad "4" thru_hole circle (at 0 0) (size 1 1) (drill 0.5)
                (layers "*.Cu" "*.Mask") (net 1 "GND") (zone_connect 3))"#;
        let smd = pad("smd", "4", 0.0, 0.0, (0.8, 0.5), "(zone_connect 3)");

        let tht_findings = check_thermal_reliefs(
            &board(),
            &pcb("BAL1", tht, "yes (clearance 0.15)", "", "F.Cu"),
        );
        assert_eq!(tht_findings.violations.len(), 1, "{tht_findings:?}");

        let smd_findings =
            check_thermal_reliefs(&board(), &pcb("BAL1", &smd, "(clearance 0.15)", "", "F.Cu"));
        assert!(smd_findings.violations.is_empty(), "{smd_findings:?}");
    }

    #[test]
    fn a_large_exposed_pad_solid_to_a_pour_is_a_note_not_a_warning() {
        let pcb = pcb(
            "U3",
            &pad("smd", "7", 0.0, 0.0, (3.0, 3.0), ""),
            "yes (clearance 0.15)",
            "",
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.violations.is_empty(), "{findings:?}");
        assert_eq!(findings.notes.len(), 1, "{findings:?}");
        assert!(findings.notes[0].contains("U3 pad 7"), "{findings:?}");
        assert!(findings.notes[0].contains("exposed pad"), "{findings:?}");
        assert!(findings.notes[0].contains("9.0 mm2"), "{findings:?}");
        assert!(findings.notes[0].contains("paste"), "{findings:?}");
    }

    #[test]
    fn a_solid_exposed_pad_whose_paste_is_split_is_not_noted() {
        let pcb = pcb(
            "U3",
            &pad("smd", "7", 0.0, 0.0, (3.0, 3.0), ""),
            "yes (clearance 0.15)",
            r#"(fp_poly (pts (xy -1 -1) (xy 1 -1) (xy 1 1) (xy -1 1))
                (stroke (width 0) (type solid)) (fill yes) (layer "F.Paste"))"#,
            "F.Cu",
        );

        let findings = check_thermal_reliefs(&board(), &pcb);

        assert!(findings.notes.is_empty(), "{findings:?}");
    }
}
