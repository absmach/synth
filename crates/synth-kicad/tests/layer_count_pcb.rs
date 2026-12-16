// SPDX-License-Identifier: Apache-2.0

//! The exported board carries the layer count the source declares, or the
//! export refuses. A count the layer table cannot represent must never be
//! silently collapsed onto another stackup (BUG-008).

use std::path::Path;

use synth_geometry::{Point, Rect, mm_to_nm};

fn board(layers: u32) -> synth_ir::Board {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
    let src = format!("board \"layers\" {{\n  layers {layers}\n}}\n");
    let parse = synth_parser::parse(&src, "layers.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    synth_ir::lower(&parse.ast.unwrap(), &registry, "layers.synth")
        .board
        .expect("a board")
}

fn placement() -> synth_place::Placement {
    synth_place::Placement {
        board_outline: Rect::from_center_half_extents(
            Point::new(0, 0),
            mm_to_nm(25.0),
            mm_to_nm(25.0),
        ),
        components: vec![],
    }
}

fn copper_layers(text: &str) -> usize {
    text.split_once("(layers")
        .and_then(|(_, rest)| rest.split_once("(setup"))
        .map(|(table, _)| table.match_indices(".Cu\"").count())
        .expect("layer table before setup")
}

#[test]
fn a_supported_layer_count_is_written_unchanged() {
    for layers in (2..=32).step_by(2) {
        let text = synth_kicad::build_pcb(
            &board(layers),
            &placement(),
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .unwrap_or_else(|error| panic!("layers {layers} is supported: {error:?}"))
        .to_string_pretty();
        assert_eq!(copper_layers(&text), layers as usize, "layers {layers}");
    }
}

#[test]
fn a_layer_count_the_exporter_cannot_write_is_refused() {
    for layers in [1, 3, 5, 7, 9, 11, 31, 33, 34, 64] {
        let error = synth_kicad::build_pcb(
            &board(layers),
            &placement(),
            &synth_pcb::Routing::default(),
            &uuid::Uuid::nil(),
            &std::collections::HashMap::new(),
            &[],
            &[],
        )
        .unwrap_err();
        assert!(
            matches!(error, synth_kicad::PcbBuildError::UnsupportedLayers(n) if n == layers),
            "layers {layers}: {error:?}"
        );
    }
}
