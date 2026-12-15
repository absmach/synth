// SPDX-License-Identifier: Apache-2.0

//! A declared keepout is a real KiCad rule area, on the declared layers and at
//! the declared anchor (#142, #449).

use std::path::Path;

use synth_geometry::{Point, Rect, mm_to_nm};

fn board(src: &str) -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
    let parse = synth_parser::parse(src, "keepout.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    synth_ir::lower(&parse.ast.unwrap(), &registry, "keepout.synth")
        .board
        .expect("a board")
}

#[test]
fn a_keepout_with_an_at_and_layers_is_exported() {
    let board = board(
        r#"board "b" {
  layers 4
  keepout antenna { radius 5mm at 10mm 12mm layers "F.Cu", "B.Cu" }
}"#,
    );
    let placement = synth_place::Placement {
        board_outline: Rect::from_center_half_extents(
            Point::new(0, 0),
            mm_to_nm(25.0),
            mm_to_nm(25.0),
        ),
        components: vec![],
    };
    let text = synth_kicad::build_pcb(
        &board,
        &placement,
        &synth_pcb::Routing::default(),
        &uuid::Uuid::nil(),
        &std::collections::HashMap::new(),
        &[],
        &[],
    )
    .expect("plane fanout")
    .to_string_pretty();
    assert!(text.contains("(name \"antenna keepout\")"), "{text}");
    assert!(text.contains("(tracks not_allowed)"), "{text}");
    assert!(text.contains("\"F.Cu\""), "{text}");
    assert!(text.contains("\"B.Cu\""), "{text}");
    // Centred on the declared coordinate, not the board centre.
    assert!(
        text.contains("(xy 15 "),
        "the 5 mm radius reaches x=15: {text}"
    );
}

#[test]
fn a_keepout_anchored_to_no_component_is_an_error() {
    let board = board(
        r#"board "b" {
  layers 4
  keepout hot_zone { radius 5mm anchor "U9" }
}"#,
    );
    let placement = synth_place::Placement {
        board_outline: Rect::from_center_half_extents(
            Point::new(0, 0),
            mm_to_nm(25.0),
            mm_to_nm(25.0),
        ),
        components: vec![],
    };
    let error = synth_kicad::build_pcb(
        &board,
        &placement,
        &synth_pcb::Routing::default(),
        &uuid::Uuid::nil(),
        &std::collections::HashMap::new(),
        &[],
        &[],
    )
    .expect_err("an anchor that names no component is refused");
    match error {
        synth_kicad::PcbBuildError::Keepout(ref e) => {
            assert_eq!(e.name, "hot_zone");
            assert!(e.detail.contains("U9"), "{e:?}");
        }
        synth_kicad::PcbBuildError::PlaneFanout(e) => {
            panic!("a keepout error, not a plane-fanout one: {e:?}")
        }
        synth_kicad::PcbBuildError::UnsupportedLayers(count) => {
            panic!("a keepout error, not layers {count}")
        }
    }
}

fn two_resistors_with_keepout() -> synth_ir::Board {
    board(
        r#"board "keepout_gate" {
  layers 2
  outline 60mm x 30mm
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  keepout R1 { radius 5mm }
}"#,
    )
}

fn two_resistor_placement(board: &synth_ir::Board, r2_xy_mm: (f64, f64)) -> synth_place::Placement {
    let center = |refdes: &str, (x, y): (f64, f64)| {
        let component = board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .expect("component");
        synth_place::ComponentPlacement {
            id: component.id,
            center: Point::new(mm_to_nm(x), mm_to_nm(y)),
            rotation: synth_geometry::Rotation::Zero,
            layer: synth_geometry::Layer::Top,
        }
    };
    synth_place::Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0))),
        components: vec![center("R1", (20.0, 15.0)), center("R2", r2_xy_mm)],
    }
}

#[test]
fn an_export_refuses_a_placement_inside_a_keepout() {
    let board = two_resistors_with_keepout();
    let placement = two_resistor_placement(&board, (23.5, 15.0));
    let dir = tempfile::tempdir().expect("tempdir");
    let error = synth_kicad::export_with_placement(
        &board,
        dir.path(),
        &synth_kicad::Sidecars::default(),
        &placement,
        false,
    )
    .expect_err("a courtyard inside a keepout must not export");
    match error {
        synth_kicad::ExportError::PlacementValidation { diagnostics } => {
            assert!(
                diagnostics.iter().any(|d| d.code == "E-SYNTH-PLACE-004"),
                "missing keepout diagnostic: {diagnostics:?}"
            );
        }
        other => panic!("a placement validation error, not {other:?}"),
    }
    assert!(
        !dir.path().join("keepout_gate.kicad_pcb").exists(),
        "the refused export must not write a PCB"
    );
}

#[test]
fn an_export_with_a_clear_keepout_still_writes_the_pcb() {
    let board = two_resistors_with_keepout();
    let placement = two_resistor_placement(&board, (30.0, 15.0));
    let dir = tempfile::tempdir().expect("tempdir");
    synth_kicad::export_with_placement(
        &board,
        dir.path(),
        &synth_kicad::Sidecars::default(),
        &placement,
        false,
    )
    .expect("a placement clear of the keepout exports");
    assert!(dir.path().join("keepout_gate.kicad_pcb").is_file());
}

#[test]
fn a_keepout_with_an_unknown_layer_is_an_error() {
    let board = board(
        r#"board "b" {
  layers 2
  keepout antenna { radius 5mm at 10mm 12mm layers "F.Cu", "In4.Cu" }
}"#,
    );
    let placement = synth_place::Placement {
        board_outline: Rect::from_center_half_extents(
            Point::new(0, 0),
            mm_to_nm(25.0),
            mm_to_nm(25.0),
        ),
        components: vec![],
    };
    let error = synth_kicad::build_pcb(
        &board,
        &placement,
        &synth_pcb::Routing::default(),
        &uuid::Uuid::nil(),
        &std::collections::HashMap::new(),
        &[],
        &[],
    )
    .expect_err("a layer the board does not have is refused");
    match error {
        synth_kicad::PcbBuildError::Keepout(ref e) => {
            assert_eq!(e.name, "antenna");
            assert!(e.detail.contains("In4.Cu"), "{e:?}");
        }
        synth_kicad::PcbBuildError::PlaneFanout(e) => {
            panic!("a keepout error, not a plane-fanout one: {e:?}")
        }
        synth_kicad::PcbBuildError::UnsupportedLayers(count) => {
            panic!("a keepout error, not layers {count}")
        }
    }
}
