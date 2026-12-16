// SPDX-License-Identifier: Apache-2.0

//! `outline 60mm x 30mm` lowering: a fixed board rectangle, or none.

fn lower(src: &str) -> (Option<synth_ir::Board>, Vec<String>) {
    let parse = synth_parser::parse(src, "outline.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    let ast = parse.ast.expect("clean parse yields an ast");
    let lowered = synth_ir::lower(&ast, &synth_registry::Registry::default(), "outline.synth");
    (
        lowered.board,
        lowered.diagnostics.iter().map(|d| d.code.clone()).collect(),
    )
}

#[test]
fn an_outline_lowers_to_a_fixed_rectangle() {
    let (board, codes) = lower("board \"b\" {\n layers 4\n outline 60mm x 30mm\n}");
    assert!(codes.is_empty(), "{codes:?}");
    let outline = board.unwrap().outline.expect("outline declared");
    assert_eq!(outline.width, synth_ir::Length(60_000_000));
    assert_eq!(outline.height, synth_ir::Length(30_000_000));
}

#[test]
fn a_design_without_an_outline_has_none() {
    let (board, codes) = lower("board \"b\" {\n layers 2\n}");
    assert!(codes.is_empty(), "{codes:?}");
    assert!(board.unwrap().outline.is_none());
}

#[test]
fn an_outline_with_a_wrong_unit_is_rejected() {
    let (board, codes) = lower("board \"b\" {\n outline 60ohm x 30mm\n}");
    assert!(
        codes.iter().any(|code| code == "E-SYNTH-UNIT-001"),
        "{codes:?}"
    );
    assert!(board.unwrap().outline.is_none());
}

#[test]
fn a_second_outline_is_an_error_and_the_first_stands() {
    let (board, codes) =
        lower("board \"b\" {\n layers 2\n outline 60mm x 30mm\n outline 80mm x 40mm\n}");
    assert!(
        codes.iter().any(|code| code == "E-SYNTH-BOARD-003"),
        "{codes:?}"
    );
    let outline = board.unwrap().outline.expect("the first outline stands");
    assert_eq!(outline.width, synth_ir::Length(60_000_000));
    assert_eq!(outline.height, synth_ir::Length(30_000_000));
}

#[test]
fn a_failing_second_outline_does_not_undo_the_first() {
    let (board, codes) =
        lower("board \"b\" {\n layers 2\n outline 60mm x 30mm\n outline 80ohm x 40mm\n}");
    assert!(
        codes.iter().any(|code| code == "E-SYNTH-UNIT-001"),
        "{codes:?}"
    );
    let outline = board.unwrap().outline.expect("the first outline stands");
    assert_eq!(outline.width, synth_ir::Length(60_000_000));
    assert_eq!(outline.height, synth_ir::Length(30_000_000));
}

#[test]
fn an_outline_reason_lowers_with_the_rectangle() {
    let (board, codes) =
        lower("board \"b\" {\n layers 4\n outline 60mm x 30mm reason \"fits the enclosure\"\n}");
    assert!(codes.is_empty(), "{codes:?}");
    let outline = board.unwrap().outline.expect("outline declared");
    assert_eq!(outline.width, synth_ir::Length(60_000_000));
    assert_eq!(outline.height, synth_ir::Length(30_000_000));
    assert_eq!(outline.reason.as_deref(), Some("fits the enclosure"));
}

#[test]
fn a_circle_outline_lowers_with_a_square_bounding_box() {
    let (board, codes) =
        lower("board \"b\" {\n layers 2\n outline circle 25mm reason \"fits the watch case\"\n}");
    assert!(codes.is_empty(), "{codes:?}");
    let outline = board.unwrap().outline.expect("outline declared");
    assert_eq!(outline.width, synth_ir::Length(25_000_000));
    assert_eq!(outline.height, synth_ir::Length(25_000_000));
    assert!(matches!(
        outline.shape,
        synth_ir::BoardOutlineShape::Circle { .. }
    ));
    assert_eq!(outline.reason.as_deref(), Some("fits the watch case"));
    // The disc's corners are outside it; its edge midpoints are inside.
    assert!(!outline.contains_point_mm(0.5, 0.5, 0.0));
    assert!(outline.contains_point_mm(12.5, 0.5, 0.0));
    assert!(outline.contains_point_mm(12.5, 12.5, 0.0));
    assert!(!outline.contains_point_mm(12.5, 0.2, 0.5));
}

#[test]
fn a_polygon_outline_lowers_with_its_bounding_box() {
    let (board, codes) = lower(
        "board \"b\" {\n layers 4\n outline polygon (0mm, 0mm) (40mm, 0mm) \
         (40mm, 20mm) (20mm, 20mm) (20mm, 40mm) (0mm, 40mm)\n}",
    );
    assert!(codes.is_empty(), "{codes:?}");
    let outline = board.unwrap().outline.expect("outline declared");
    assert_eq!(outline.width, synth_ir::Length(40_000_000));
    assert_eq!(outline.height, synth_ir::Length(40_000_000));
    assert!(matches!(
        outline.shape,
        synth_ir::BoardOutlineShape::Polygon { .. }
    ));
    // The notch quarter is outside; the L's arms are inside.
    assert!(!outline.contains_point_mm(30.0, 30.0, 0.0));
    assert!(outline.contains_point_mm(30.0, 10.0, 0.0));
    assert!(outline.contains_point_mm(10.0, 30.0, 0.0));
}

#[test]
fn a_degenerate_polygon_outline_is_rejected() {
    let (board, codes) =
        lower("board \"b\" {\n layers 2\n outline polygon (0mm, 0mm) (10mm, 0mm) (20mm, 0mm)\n}");
    assert!(codes.iter().any(|c| c == "E-SYNTH-BOARD-012"), "{codes:?}");
    assert!(board.unwrap().outline.is_none());
}

#[test]
fn a_rounded_rect_outline_lowers() {
    let (board, codes) =
        lower("board \"b\" {\n layers 2\n outline rounded_rect 60mm x 30mm radius 3mm\n}");
    assert!(codes.is_empty(), "{codes:?}");
    let outline = board.unwrap().outline.expect("outline declared");
    assert!(matches!(
        outline.shape,
        synth_ir::BoardOutlineShape::RoundedRect { .. }
    ));
    assert_eq!(outline.width, synth_ir::Length(60_000_000));
    assert!(!outline.contains_point_mm(0.2, 0.2, 0.0));
    assert!(outline.contains_point_mm(0.2, 15.0, 0.0));
}

#[test]
fn an_oversized_corner_radius_is_rejected() {
    let (board, codes) =
        lower("board \"b\" {\n layers 2\n outline rounded_rect 60mm x 30mm radius 20mm\n}");
    assert!(codes.iter().any(|c| c == "E-SYNTH-BOARD-011"), "{codes:?}");
    assert!(board.unwrap().outline.is_none());
}

#[test]
fn an_outline_without_a_reason_carries_none() {
    let (board, codes) = lower("board \"b\" {\n layers 2\n outline 60mm x 30mm\n}");
    assert!(codes.is_empty(), "{codes:?}");
    assert!(board.unwrap().outline.unwrap().reason.is_none());
}
