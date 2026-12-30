// SPDX-License-Identifier: Apache-2.0

//! `limits { … }` and `manufacturer "…" { … }`: the manufacturing limits a
//! design states, inline or as a named definition, in its own file or in one
//! it imports.

use synth_ir::{Board, MemoryImportLoader};

/// Lower `main`, resolving its imports against `files`. Returns the board and
/// every diagnostic code, parse to lowering.
fn lower_with(main: &str, files: &[(&str, &str)]) -> (Board, Vec<String>) {
    let parse = synth_parser::parse(main, "main.synth");
    let mut codes: Vec<String> = parse.diagnostics.iter().map(|d| d.code.clone()).collect();
    let mut loader = MemoryImportLoader::new();
    for (path, content) in files {
        loader.insert(*path, *content);
    }
    let resolved = synth_ir::resolve_imports(
        &parse.ast.expect("the source parses to an ast"),
        &loader,
        "main.synth",
    );
    codes.extend(resolved.diagnostics.iter().map(|d| d.code.clone()));
    let lowered = synth_ir::lower(
        &resolved.program,
        &synth_registry::Registry::default(),
        "main.synth",
    );
    codes.extend(lowered.diagnostics.iter().map(|d| d.code.clone()));
    (lowered.board.expect("a board"), codes)
}

fn lower(body: &str) -> (Board, Vec<String>) {
    lower_with(&format!("board \"m\" {{\n  layers 4\n{body}\n}}\n"), &[])
}

fn nm(length: Option<synth_ir::Length>) -> Option<i64> {
    length.map(|l| l.0)
}

#[test]
fn stated_limits_reach_the_board_and_the_rest_stay_open() {
    let (board, codes) = lower(
        "limits { min_trace_width 0.1mm min_clearance 0.125mm min_via_diameter 0.4mm min_drill 0.3mm min_annular_ring 0.1mm }",
    );
    assert!(codes.is_empty(), "{codes:?}");
    let limits = board.limits;
    assert_eq!(nm(limits.min_trace_width), Some(100_000));
    assert_eq!(nm(limits.min_clearance), Some(125_000));
    assert_eq!(nm(limits.min_via_diameter), Some(400_000));
    assert_eq!(nm(limits.min_drill), Some(300_000));
    assert_eq!(nm(limits.min_annular_ring), Some(100_000));
    assert_eq!(limits.min_pth_annular_ring, None);
    assert_eq!(limits.min_hole_clearance, None);
    assert_eq!(limits.min_edge_clearance, None);
    assert_eq!(board.manufacturer, None);
    assert!(board.manufacturer_defs.is_empty());
}

#[test]
fn a_limit_takes_any_length_unit() {
    let (board, codes) = lower("limits { min_via_diameter 16mil }");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(nm(board.limits.min_via_diameter), Some(406_400));
}

#[test]
fn a_second_limits_block_is_an_error_and_the_first_stands() {
    let (board, codes) = lower("limits { min_drill 0.3mm }\nlimits { min_drill 0.2mm }");
    assert_eq!(codes, ["E-SYNTH-BOARD-015"]);
    assert_eq!(nm(board.limits.min_drill), Some(300_000));
}

#[test]
fn a_limit_that_is_not_a_length_or_is_zero_is_refused_and_left_out() {
    let (board, codes) = lower("limits { min_drill 3v min_clearance 0.1mm }");
    assert_eq!(codes.len(), 1, "{codes:?}");
    assert!(codes[0].starts_with("E-SYNTH-UNIT-"), "{codes:?}");
    assert_eq!(board.limits.min_drill, None);
    assert_eq!(nm(board.limits.min_clearance), Some(100_000));

    let (board, codes) = lower("manufacturer \"MyFab\" { min_drill 0mm }");
    assert_eq!(codes, ["E-SYNTH-BOARD-017"]);
    assert_eq!(board.manufacturer_defs[0].limits.min_drill, None);
}

#[test]
fn a_definition_selects_nothing_and_a_selection_finds_it() {
    let (board, codes) = lower("manufacturer \"MyFab\" { min_via_diameter 0.4mm }");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(board.manufacturer, None);
    assert_eq!(board.manufacturer_defs.len(), 1);
    assert!(board.manufacturer_def().is_none());

    // The selection may come first, and names compare without case.
    let (board, codes) =
        lower("manufacturer \"myfab\"\nmanufacturer \"MyFab\" { min_via_diameter 0.4mm }");
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(board.manufacturer.as_deref(), Some("myfab"));
    let def = board.manufacturer_def().expect("the definition it names");
    assert_eq!(def.name, "MyFab");
    assert_eq!(nm(def.limits.min_via_diameter), Some(400_000));
}

#[test]
fn two_definitions_of_one_name_are_an_error_and_the_first_stands() {
    let (board, codes) = lower(
        "manufacturer \"MyFab\" { min_drill 0.3mm }\nmanufacturer \"MYFAB\" { min_drill 0.2mm }\nmanufacturer \"MyFab\"",
    );
    assert_eq!(codes, ["E-SYNTH-BOARD-016"]);
    assert_eq!(board.manufacturer_defs.len(), 1);
    assert_eq!(
        nm(board.manufacturer_def().expect("defined").limits.min_drill),
        Some(300_000)
    );
    // Two selections are still the duplicate statement they always were.
    let (_, codes) = lower("manufacturer \"a\"\nmanufacturer \"b\"");
    assert_eq!(codes, ["E-SYNTH-BOARD-008"]);
}

const FABS: &str = r#"board "fabs" {
  manufacturer "MyFab" { min_via_diameter 0.4mm min_drill 0.2mm min_annular_ring 0.1mm }
  manufacturer "OtherFab" { min_via_diameter 0.6mm }
}"#;

#[test]
fn a_definition_in_an_imported_file_is_in_scope() {
    let (board, codes) = lower_with(
        "import \"fabs.synth\"\nboard \"main\" {\n  layers 4\n  manufacturer \"MyFab\"\n}\n",
        &[("fabs.synth", FABS)],
    );
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(board.manufacturer_defs.len(), 2);
    let def = board.manufacturer_def().expect("the imported definition");
    assert_eq!(def.name, "MyFab");
    assert_eq!(nm(def.limits.min_drill), Some(200_000));
}

#[test]
fn a_definition_reached_along_two_import_paths_is_one_definition() {
    // main -> a -> fabs and main -> b -> fabs: no cycle, and `fabs` is read
    // once, so its definitions are not duplicates of themselves.
    let (board, codes) = lower_with(
        "import \"a.synth\"\nimport \"b.synth\"\nboard \"main\" {\n  layers 4\n  manufacturer \"OtherFab\"\n}\n",
        &[
            ("a.synth", "import \"fabs.synth\"\nboard \"a\" {}"),
            ("b.synth", "import \"fabs.synth\"\nboard \"b\" {}"),
            ("fabs.synth", FABS),
        ],
    );
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(board.manufacturer_defs.len(), 2);
    assert_eq!(
        nm(board
            .manufacturer_def()
            .expect("defined")
            .limits
            .min_via_diameter),
        Some(600_000)
    );
}

#[test]
fn the_same_name_defined_in_two_imported_files_is_an_error() {
    let (_, codes) = lower_with(
        "import \"fabs.synth\"\nimport \"more.synth\"\nboard \"main\" {\n  layers 4\n}\n",
        &[
            ("fabs.synth", FABS),
            (
                "more.synth",
                "board \"more\" { manufacturer \"MyFab\" { min_drill 0.3mm } }",
            ),
        ],
    );
    assert_eq!(codes, ["E-SYNTH-BOARD-016"]);
}

#[test]
fn an_imported_limits_block_is_the_boards() {
    let (board, codes) = lower_with(
        "import \"own.synth\"\nboard \"main\" {\n  layers 4\n}\n",
        &[(
            "own.synth",
            "board \"own\" { limits { min_via_diameter 0.4mm } }",
        )],
    );
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(nm(board.limits.min_via_diameter), Some(400_000));
}
