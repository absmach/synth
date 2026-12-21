// SPDX-License-Identifier: Apache-2.0

//! A declared `pour` is a KiCad copper zone on its net, covering the named
//! parts' pads on that net and nothing else of theirs, above the ground pours.

use std::path::Path;

use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};

fn board(src: &str) -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
    let parse = synth_parser::parse(src, "pour.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    synth_ir::lower(&parse.ast.unwrap(), &registry, "pour.synth")
        .board
        .expect("a board")
}

const SOURCE: &str = r#"board "b" {
  layers 4
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  component R3: resistor "r_generic_0603" value "10k"
  connect R1.p2 -> R2.p1 as "HI"
  connect R1.p1 -> R3.p1 as "LO"
  connect R2.p2 -> R3.p2 as "RET"
  pour "HI" {
    around R1, R2
    layers "F.Cu", "B.Cu"
    margin 0.5mm
  }
}"#;

fn exported(source: &str) -> String {
    let board = board(source);
    let at = |refdes: &str, x_mm: f64| synth_place::ComponentPlacement {
        id: board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .expect("component")
            .id,
        center: Point::new(mm_to_nm(x_mm), 0),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let placement = synth_place::Placement {
        board_outline: Rect::from_center_half_extents(
            Point::new(0, 0),
            mm_to_nm(25.0),
            mm_to_nm(25.0),
        ),
        components: vec![at("R1", 0.0), at("R2", 5.0), at("R3", 10.0)],
    };
    synth_kicad::build_pcb(
        &board,
        &placement,
        &synth_pcb::Routing::default(),
        &uuid::Uuid::nil(),
        &std::collections::HashMap::new(),
        &[],
        &[],
    )
    .expect("pcb")
    .to_string_pretty()
}

/// The `(zone …)` blocks on `net`, as text.
fn zones_on(text: &str, net: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("(zone") {
        let block = &rest[start..];
        let mut depth = 0i32;
        let mut end = block.len();
        for (i, ch) in block.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let zone = &block[..end];
        if zone.contains(&format!("(net_name \"{net}\")")) {
            out.push(zone.to_string());
        }
        rest = &block[end..];
    }
    out
}

/// The x coordinates of a zone's polygon, in millimetres.
fn xs(zone: &str) -> Vec<f64> {
    zone.split("(xy ")
        .skip(1)
        .map(|s| s.split_whitespace().next().unwrap().parse().unwrap())
        .collect()
}

#[test]
fn a_pour_is_a_zone_on_its_net_on_each_layer_above_ground() {
    let text = exported(SOURCE);
    let zones = zones_on(&text, "HI");
    assert_eq!(zones.len(), 2, "one zone per listed layer: {text}");
    assert!(zones.iter().any(|z| z.contains("\"F.Cu\"")), "{zones:?}");
    assert!(zones.iter().any(|z| z.contains("\"B.Cu\"")), "{zones:?}");
    for zone in &zones {
        let flat = zone.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("(priority 100)"), "{zone}");
        assert!(flat.contains("(fill yes"), "{zone}");
        assert!(
            flat.contains("(connect_pads yes"),
            "solid, not thermal: {zone}"
        );
    }
}

#[test]
fn a_pour_covers_the_nets_pads_and_not_the_parts_other_pads() {
    let text = exported(SOURCE);
    let zone = &zones_on(&text, "HI")[0];
    let x = xs(zone);
    let (min, max) = (
        x.iter().copied().fold(f64::MAX, f64::min),
        x.iter().copied().fold(f64::MIN, f64::max),
    );
    // R1.p2 sits right of R1's centre and R2.p1 left of R2's: the fill spans
    // the gap between them, not R1.p1 on the left or R2.p2 on the right.
    assert!(min > -0.5 && min < 0.5, "fill starts at R1.p2: {min}");
    assert!(max > 4.5 && max < 5.5, "fill ends at R2.p1: {max}");
}

#[test]
fn a_pour_with_no_layers_fills_the_top_copper() {
    let text = exported(&SOURCE.replace("    layers \"F.Cu\", \"B.Cu\"\n", ""));
    let zones = zones_on(&text, "HI");
    assert_eq!(zones.len(), 1, "{zones:?}");
    assert!(zones[0].contains("\"F.Cu\""), "{}", zones[0]);
}

#[test]
fn a_board_without_a_pour_has_no_zone_on_that_net() {
    let source = SOURCE.split("  pour \"HI\"").next().unwrap().to_string() + "}";
    assert!(zones_on(&exported(&source), "HI").is_empty());
}

/// A plane joins a surface-mount pad solidly and a plated hole by spokes: a
/// solid plane on every layer draws the heat out of a pin being soldered.
#[test]
fn a_ground_plane_gives_plated_holes_spokes() {
    let text = exported(
        r#"board "b" {
  layers 4
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  component R3: resistor "r_generic_0603" value "10k"
  connect R1.p1 -> R2.p1 as "GND"
  connect R2.p1 -> R3.p1 as "GND"
  connect R1.p2 -> R2.p2 as "HI"
  connect R2.p2 -> R3.p2 as "HI"
}"#,
    );
    let zones = zones_on(&text, "GND");
    assert!(!zones.is_empty(), "{text}");
    for zone in &zones {
        let flat = zone.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("(connect_pads thru_hole_only"), "{zone}");
        assert!(flat.contains("(thermal_bridge_width 0.5)"), "{zone}");
    }
}
