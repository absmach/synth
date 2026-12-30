//! Where a board may be routed at the fabricator's minimum clearance.
//!
//! A design is routed at its classes' clearance, which is wider than the
//! fabricator's minimum on purpose. Under a fine-pitch grid package that is
//! not always possible: the vias that take the inner balls to another layer
//! stand one pitch apart, and a track that has to pass between two of them
//! may not have the room. JLCPCB's capabilities page says of its own
//! multilayer spacing that the minimum is for exactly this place ("Min.
//! 0.09 mm locally for BGA pads"), and KiCad's own example of a custom rule
//! is this one.
//!
//! So the export marks the place and writes the rule for it: a named area
//! over the pads of each package that needs it, and one custom rule that
//! lets copper meeting that area stand at the fabricator's minimum. The
//! area is the package's own and not its courtyard, which a footprint need
//! not draw. A package a track escapes from at the ordinary clearance gets
//! neither.

// Board coordinates are nanometres well inside what an f64 holds exactly, and
// the distances rounded back are sums of such coordinates.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "nanometre board coordinates fit an f64 exactly"
)]

use synth_drc::ManufacturerProfile;
use synth_drc::pcb_read::{Footprint, Pad, PcbBoard};

/// Pads a package needs before it can be a grid with inner pads.
const MIN_PADS: usize = 9;
/// Rows and columns a lattice needs before it has a pad that is not on its
/// rim.
const MIN_LINES: usize = 3;
/// Pad centres within this distance share a row or a column.
const LINE_EPS_NM: i64 = 50_000;

/// What the fan-outs of a board add to its files.
pub struct FanOut {
    /// The board, with a named area over each package that needs one.
    pub pcb: String,
    /// The custom rules that let copper meeting those areas stand closer.
    pub rules: String,
}

/// The areas and rules that let the fan-out of each fine-pitch grid package
/// on the exported board use the fabricator's minimum clearance. `None` when
/// no package needs it, or the board cannot be read.
///
/// `areas` are the board's own (`area "…" { … }`). Where one that states a
/// clearance reaches a package's grid, the owner has said what holds there,
/// looser or stricter than the fabricator's minimum, and the package gets no
/// rule of this kind: KiCad takes the last rule that matches, and this one
/// would be it.
#[must_use]
pub fn apply(
    pcb_text: &str,
    profile: &ManufacturerProfile,
    project: &uuid::Uuid,
    areas: &[synth_ir::LimitArea],
) -> Option<FanOut> {
    use std::fmt::Write as _;
    let board = PcbBoard::parse(pcb_text).ok()?;
    let floor = synth_geometry::nm_to_mm(profile.min_copper_clearance_nm);
    let layers = board
        .copper_layers()
        .iter()
        .map(|layer| format!("\"{layer}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let mut found: Vec<(&str, [i64; 4])> = board
        .footprints
        .iter()
        .filter(|footprint| {
            let name = &footprint.reference;
            !name.is_empty() && !name.contains(['\'', '"', '\\'])
        })
        .filter_map(|footprint| Some((footprint.reference.as_str(), area_nm(footprint, profile)?)))
        .filter(|(_, grid)| !areas.iter().any(|area| states_clearance_over(area, *grid)))
        .collect();
    found.sort_unstable();
    found.dedup_by(|a, b| a.0 == b.0);
    if found.is_empty() {
        return None;
    }
    let (mut zones, mut rules) = (String::new(), String::new());
    for (part, [x1, y1, x2, y2]) in found {
        let name = format!("fan-out {part}");
        let uuid = crate::uuid_v5::derive_entity_uuid(project, "fan-out-rule-area", part);
        let mm = synth_geometry::nm_to_mm;
        let (x1, y1, x2, y2) = (mm(x1), mm(y1), mm(x2), mm(y2));
        let _ = writeln!(
            zones,
            "\t(zone (net 0) (net_name \"\") (layers {layers}) (uuid \"{uuid}\") (name \"{name}\") (hatch edge 0.5)\n\t\t(keepout (tracks allowed) (vias allowed) (pads allowed) (copperpour allowed) (footprints allowed))\n\t\t(polygon (pts (xy {x1} {y1}) (xy {x2} {y1}) (xy {x2} {y2}) (xy {x1} {y2})))\n\t)"
        );
        let _ = writeln!(
            rules,
            "(rule \"{name}\"\n  (constraint clearance (min {floor}mm))\n  (condition \"A.intersectsArea('{name}') || B.intersectsArea('{name}')\"))"
        );
    }
    // The areas go in as the board's last items, before its closing bracket.
    let close = pcb_text.trim_end().rfind(')')?;
    let mut pcb = pcb_text[..close].trim_end().to_string();
    pcb.push('\n');
    pcb.push_str(&zones);
    pcb.push_str(")\n");
    Some(FanOut { pcb, rules })
}

/// Whether the area states a clearance and has any part in the box.
fn states_clearance_over(area: &synth_ir::LimitArea, [x1, y1, x2, y2]: [i64; 4]) -> bool {
    if area.limits.min_clearance.is_none() {
        return false;
    }
    let corners = [(x1, y1), (x2, y1), (x2, y2), (x1, y2)];
    (0..4).any(|side| area.meets(corners[side], corners[(side + 1) % 4], 0))
        || area
            .polygon
            .first()
            .is_some_and(|(x, y)| (x1..=x2).contains(&x.0) && (y1..=y2).contains(&y.0))
}

/// The box round the grid of a package that needs the minimum, in board
/// nanometres: its pads and half a pitch beyond, where the vias of the outer
/// rows stand.
fn area_nm(footprint: &Footprint, profile: &ManufacturerProfile) -> Option<[i64; 4]> {
    if !needs_the_minimum(footprint, profile) {
        return None;
    }
    let reach = lattice_pitch_nm(footprint)? / 2;
    let pads = footprint.pads.iter().filter(|pad| pad.drill_nm == (0, 0));
    let mut area = [i64::MAX, i64::MAX, i64::MIN, i64::MIN];
    for pad in pads {
        area[0] = area[0].min(pad.at.x_nm - pad.size_nm.0 / 2 - reach);
        area[1] = area[1].min(pad.at.y_nm - pad.size_nm.1 / 2 - reach);
        area[2] = area[2].max(pad.at.x_nm + pad.size_nm.0 / 2 + reach);
        area[3] = area[3].max(pad.at.y_nm + pad.size_nm.1 / 2 + reach);
    }
    (area[0] < area[2]).then_some(area)
}

/// Whether a track cannot leave this package between two of its escape vias
/// at the ordinary clearance, and can at the fabricator's minimum.
fn needs_the_minimum(footprint: &Footprint, profile: &ManufacturerProfile) -> bool {
    let Some(pitch_nm) = lattice_pitch_nm(footprint) else {
        return false;
    };
    // Two escape vias stand one pitch apart; the track between them needs
    // its own width and a clearance on each side.
    let between = pitch_nm - profile.min_via_diameter_nm();
    let track = profile.routing_trace_width_nm();
    let usual = track + 2 * profile.routing_clearance_nm();
    let least = track + 2 * profile.min_copper_clearance_nm;
    between < usual && between >= least
}

/// The pitch of a package whose pads form a lattice with inner pads, in
/// nanometres.
fn lattice_pitch_nm(footprint: &Footprint) -> Option<i64> {
    let copper: Vec<&Pad> = footprint
        .pads
        .iter()
        .filter(|pad| pad.drill_nm == (0, 0) && pad.layers.iter().any(|l| l.ends_with(".Cu")))
        .collect();
    if copper.len() < MIN_PADS {
        return None;
    }
    let distance =
        |a: &Pad, b: &Pad| ((a.at.x_nm - b.at.x_nm) as f64).hypot((a.at.y_nm - b.at.y_nm) as f64);
    let mut pitch = f64::INFINITY;
    for (i, a) in copper.iter().enumerate() {
        for b in &copper[i + 1..] {
            let d = distance(a, b);
            if d > LINE_EPS_NM as f64 {
                pitch = pitch.min(d);
            }
        }
    }
    if !pitch.is_finite() {
        return None;
    }
    // The lattice is the pads with a neighbour one pitch away, counted in
    // the package's own frame so a turned part is the same lattice.
    let turn = footprint.rotation_deg.to_radians();
    let (sin, cos) = turn.sin_cos();
    let local = |pad: &Pad| {
        let (x, y) = (
            (pad.at.x_nm - footprint.at.x_nm) as f64,
            (pad.at.y_nm - footprint.at.y_nm) as f64,
        );
        (
            (x * cos - y * sin).round() as i64,
            (x * sin + y * cos).round() as i64,
        )
    };
    let on_pitch: Vec<(i64, i64)> = copper
        .iter()
        .filter(|pad| {
            copper.iter().any(|other| {
                let d = distance(pad, other);
                d > LINE_EPS_NM as f64 && d <= pitch + LINE_EPS_NM as f64
            })
        })
        .map(|pad| local(pad))
        .collect();
    let lines = |mut values: Vec<i64>| {
        values.sort_unstable();
        values.dedup_by(|a, b| (*a - *b).abs() <= LINE_EPS_NM);
        values.len()
    };
    let rows = lines(on_pitch.iter().map(|p| p.1).collect());
    let columns = lines(on_pitch.iter().map(|p| p.0).collect());
    (rows >= MIN_LINES && columns >= MIN_LINES).then_some(pitch.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(pcb: &str, profile: &ManufacturerProfile) -> String {
        apply(pcb, profile, &uuid::Uuid::nil(), &[]).map_or_else(String::new, |fan| fan.rules)
    }

    /// A board with one grid package of `side` by `side` round pads.
    fn board(pitch_mm: f64, side: usize, turned: f64) -> String {
        use std::fmt::Write as _;
        let mut pads = String::new();
        for row in 0..side {
            for column in 0..side {
                let (x, y) = (column as f64 * pitch_mm, row as f64 * pitch_mm);
                let _ = writeln!(
                    pads,
                    "(pad \"{row}_{column}\" smd circle (at {x} {y} {turned}) (size 0.4 0.4) (layers \"F.Cu\" \"F.Mask\"))"
                );
            }
        }
        format!(
            "(kicad_pcb (version 20240108) (generator \"test\")\n(layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n(footprint \"lib:BGA\" (layer \"F.Cu\") (at 50 50 {turned})\n(property \"Reference\" \"U1\" (at 0 0) (layer \"F.SilkS\"))\n{pads}))"
        )
    }

    /// A 0.8 mm grid: 0.35 mm between two 0.45 mm vias, where a 0.127 mm
    /// track needs 0.381 mm at the ordinary clearance and 0.307 mm at the
    /// multilayer minimum. It gets the rule, by name, at the minimum.
    #[test]
    fn a_grid_a_track_cannot_leave_at_the_ordinary_clearance_gets_the_minimum() {
        let profile = ManufacturerProfile::for_layers("", 4);
        for turned in [0.0, 90.0, 45.0] {
            let rules = rules(&board(0.8, 5, turned), &profile);
            assert!(rules.contains("(rule \"fan-out U1\""), "{turned}: {rules}");
            assert!(
                rules.contains("(constraint clearance (min 0.09mm))"),
                "{rules}"
            );
            assert!(rules.contains("A.intersectsArea('fan-out U1')"), "{rules}");
        }
    }

    /// The area the rule names is on the board, on every copper layer, over
    /// the pads and half a pitch beyond, and the board still reads.
    #[test]
    fn the_area_the_rule_names_is_on_the_board() {
        let profile = ManufacturerProfile::for_layers("", 4);
        let fan = apply(&board(0.8, 5, 0.0), &profile, &uuid::Uuid::nil(), &[]).expect("a fan-out");
        assert!(fan.pcb.contains("(name \"fan-out U1\")"), "{}", fan.pcb);
        assert!(
            fan.pcb.contains("(layers \"F.Cu\" \"B.Cu\")"),
            "{}",
            fan.pcb
        );
        // Pads from 50 to 53.2 mm, 0.4 mm across, and 0.4 mm of reach.
        assert!(fan.pcb.contains("(xy 49.4 49.4)"), "{}", fan.pcb);
        assert!(fan.pcb.contains("(xy 53.8 53.8)"), "{}", fan.pcb);
        let read = PcbBoard::parse(&fan.pcb).expect("the board still reads");
        assert_eq!(read.footprints.len(), 1);
    }

    /// Where an area of the board's own states a clearance over the grid,
    /// that is what holds there: the package gets no rule of this kind,
    /// which KiCad would take over the area's. An area elsewhere, or one
    /// that states no clearance, leaves the fan-out as it was.
    #[test]
    fn a_grid_under_an_area_that_states_a_clearance_gets_no_fan_out_rule() {
        let profile = ManufacturerProfile::for_layers("", 4);
        let area = |x1: i64, x2: i64, clearance: Option<i64>| {
            let mm = |v: i64| synth_ir::Length(v * 1_000_000);
            synth_ir::LimitArea {
                name: "underBGA".to_string(),
                polygon: vec![
                    (mm(x1), mm(40)),
                    (mm(x2), mm(40)),
                    (mm(x2), mm(60)),
                    (mm(x1), mm(60)),
                ],
                layers: Vec::new(),
                limits: synth_ir::DesignLimits {
                    min_clearance: clearance.map(synth_ir::Length),
                    min_drill: Some(synth_ir::Length(200_000)),
                    ..Default::default()
                },
                source_span: synth_diagnostics::Span::new(0, 0),
            }
        };
        let fan = |areas: &[synth_ir::LimitArea]| {
            apply(&board(0.8, 5, 0.0), &profile, &uuid::Uuid::nil(), areas)
        };
        // The grid is from 50 to 53.2 mm. Over all of it, and over a part.
        assert!(fan(&[area(40, 60, Some(100_000))]).is_none());
        assert!(fan(&[area(40, 51, Some(150_000))]).is_none());
        // Wholly inside the grid's box.
        let mut inside = area(51, 52, Some(100_000));
        for (_, y) in &mut inside.polygon {
            y.0 = if y.0 == 40_000_000 {
                51_000_000
            } else {
                52_000_000
            };
        }
        assert!(fan(&[inside]).is_none());
        // Beside it, or stating no clearance.
        assert!(fan(&[area(10, 40, Some(100_000))]).is_some());
        assert!(fan(&[area(40, 60, None)]).is_some());
    }

    /// A 1.0 mm grid leaves 0.55 mm between the vias: the ordinary clearance
    /// fits, and the board keeps it.
    #[test]
    fn a_grid_with_room_keeps_the_ordinary_clearance() {
        let profile = ManufacturerProfile::for_layers("", 4);
        assert_eq!(rules(&board(1.0, 5, 0.0), &profile), "");
    }

    /// A 0.5 mm grid leaves 0.05 mm: not even the minimum fits, so the rule
    /// would promise room that is not there. That package needs another
    /// process, which is said elsewhere.
    #[test]
    fn a_grid_too_fine_for_the_minimum_gets_no_rule() {
        let profile = ManufacturerProfile::for_layers("", 4);
        assert_eq!(rules(&board(0.5, 5, 0.0), &profile), "");
    }

    /// Two rows of pads are a connector or a small package: every pad is on
    /// the rim and leaves on its own layer.
    #[test]
    fn two_rows_of_pads_are_not_a_grid() {
        let profile = ManufacturerProfile::for_layers("", 4);
        let two_rows = board(0.8, 5, 0.0)
            .lines()
            .filter(|line| {
                !line.contains("(pad \"2_")
                    && !line.contains("(pad \"3_")
                    && !line.contains("(pad \"4_")
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(rules(&two_rows, &profile), "");
    }
}
