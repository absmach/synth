// SPDX-License-Identifier: Apache-2.0

//! Single-valued board statements: a second `layers` or `manufacturer` is a
//! duplicate diagnostic and the first declaration stands. What `layers` may name
//! as a signal layer is here too.

use synth_diagnostics::{Diagnostic, Severity, Span};

fn lower(src: &str) -> (Option<synth_ir::Board>, Vec<Diagnostic>) {
    let parse = synth_parser::parse(src, "duplicate.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    let ast = parse.ast.expect("clean parse yields an ast");
    let lowered = synth_ir::lower(
        &ast,
        &synth_registry::Registry::default(),
        "duplicate.synth",
    );
    (lowered.board, lowered.diagnostics)
}

fn span_of(src: &str, needle: &str, occurrence: usize) -> Span {
    let start = src.match_indices(needle).nth(occurrence).map_or_else(
        || panic!("`{needle}` occurrence {occurrence} not in source"),
        |(at, _)| at,
    );
    Span::from(start..start + needle.len())
}

#[test]
fn a_second_layers_statement_is_an_error_at_its_span_and_the_first_stands() {
    let src = "board \"dup\" {\n  layers 2\n  layers 4\n}\n";
    let (board, diagnostics) = lower(src);
    assert_eq!(board.unwrap().layers, 2, "the first layer count stands");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic.code, "E-SYNTH-BOARD-007");
    assert_eq!(diagnostic.severity, Severity::Error);
    assert_eq!(diagnostic.title, "duplicate layers statement");
    assert_eq!(
        diagnostic.location.as_ref().expect("location").span,
        span_of(src, "layers 4", 0)
    );
    assert_eq!(
        diagnostic.expected.as_deref(),
        Some("a board declares one `layers` statement at most")
    );
    assert_eq!(
        diagnostic.explanation_url.as_deref(),
        Some("synth.docs/diagnostics/E-SYNTH-BOARD-007")
    );
}

#[test]
fn a_second_manufacturer_statement_is_an_error_at_its_span_and_the_first_stands() {
    let src = "board \"dup\" {\n  manufacturer \"oshpark\"\n  manufacturer \"jlc-standard\"\n}\n";
    let (board, diagnostics) = lower(src);
    assert_eq!(
        board.unwrap().manufacturer.as_deref(),
        Some("oshpark"),
        "the first manufacturer stands"
    );
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic.code, "E-SYNTH-BOARD-008");
    assert_eq!(diagnostic.severity, Severity::Error);
    assert_eq!(diagnostic.title, "duplicate manufacturer statement");
    assert_eq!(
        diagnostic.location.as_ref().expect("location").span,
        span_of(src, "manufacturer \"jlc-standard\"", 0)
    );
    assert_eq!(
        diagnostic.expected.as_deref(),
        Some("a board declares one `manufacturer` statement at most")
    );
    assert_eq!(
        diagnostic.explanation_url.as_deref(),
        Some("synth.docs/diagnostics/E-SYNTH-BOARD-008")
    );
}

#[test]
fn single_and_distinct_layers_and_manufacturer_statements_are_unchanged() {
    let (board, diagnostics) =
        lower("board \"one\" {\n  layers 4\n  manufacturer \"oshpark\"\n}\n");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let board = board.unwrap();
    assert_eq!(board.layers, 4);
    assert_eq!(board.manufacturer.as_deref(), Some("oshpark"));

    let (board, diagnostics) = lower("board \"layers_only\" {\n  layers 2\n}\n");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(board.unwrap().layers, 2);

    let (board, diagnostics) =
        lower("board \"manufacturer_only\" {\n  manufacturer \"jlcpcb\"\n}\n");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(board.unwrap().manufacturer.as_deref(), Some("jlcpcb"));
}

#[test]
fn a_duplicate_across_an_import_is_diagnosed_and_the_imported_declaration_stands() {
    let main_src = "import \"lib.synth\"\nboard \"main\" {\n  layers 2\n}\n";
    let parse = synth_parser::parse(main_src, "main.synth");
    assert!(!parse.has_errors(), "{:?}", parse.diagnostics);
    let ast = parse.ast.expect("clean parse yields an ast");
    let mut loader = synth_ir::MemoryImportLoader::new();
    loader.insert("lib.synth", "board \"lib\" {\n  layers 4\n}\n");
    let resolved = synth_ir::resolve_imports(&ast, &loader, "main.synth");
    assert!(
        resolved.diagnostics.is_empty(),
        "{:?}",
        resolved.diagnostics
    );

    let lowered = synth_ir::lower(
        &resolved.program,
        &synth_registry::Registry::default(),
        "main.synth",
    );
    assert_eq!(
        lowered.board.unwrap().layers,
        4,
        "the imported first declaration stands"
    );
    let diagnostic = lowered
        .diagnostics
        .iter()
        .find(|d| d.code == "E-SYNTH-BOARD-007")
        .expect("the duplicate across the import is diagnosed");
    assert_eq!(
        diagnostic.location.as_ref().expect("location").span,
        span_of(main_src, "layers 2", 0)
    );
}

#[test]
fn a_signal_layer_is_an_inner_layer_of_the_board() {
    let (board, diagnostics) = lower("board \"b\" {\n  layers 4 signal \"In2.Cu\"\n}\n");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(board.expect("a board").signal_layers, ["In2.Cu"]);

    // In3.Cu needs six layers, and the faces are signal layers as it is.
    for name in ["In3.Cu", "F.Cu", "copper"] {
        let (_, diagnostics) = lower(&format!(
            "board \"b\" {{\n  layers 4 signal \"{name}\"\n}}\n"
        ));
        assert_eq!(diagnostics.len(), 1, "{name}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, "E-SYNTH-BOARD-009");
        assert_eq!(diagnostics[0].severity, Severity::Error);
        assert_eq!(
            diagnostics[0].expected.as_deref(),
            Some("one of: In1.Cu, In2.Cu")
        );
    }
}
