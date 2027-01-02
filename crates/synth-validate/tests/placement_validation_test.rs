// SPDX-License-Identifier: Apache-2.0

use std::path::{Path, PathBuf};
use synth_ir::Board;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn load_board(rel: &str) -> Board {
    let path = workspace_root().join(rel);
    let source = std::fs::read_to_string(&path).expect("read fixture");
    let file = path.display().to_string();
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse.ast.as_ref().expect("parse ok");
    let registry_dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&registry_dir).expect("registry loads");
    let loader = synth_ir::FsImportLoader {
        root: workspace_root(),
    };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    lowered.board.expect("board lowered")
}

#[test]
fn reference_designs_pass_independent_placement_validation() {
    let designs = [
        "examples/sensor_logger/sensor_logger.synth",
        "fixtures/designs/secure_tracker.synth",
        "fixtures/designs/feather_m4_express.synth",
    ];

    for design in &designs {
        let board = load_board(design);
        let placement = synth_place::place(&board).expect("placement succeeds");
        let diagnostics = synth_validate::validate_placement(&board, &placement, design);

        let errors: Vec<_> = diagnostics
            .iter()
            .filter(|d| matches!(d.severity, synth_diagnostics::Severity::Error))
            .collect();

        assert!(
            errors.is_empty(),
            "design {design} failed placement validation with errors: {errors:?}"
        );
    }
}

/// A courtyard that reaches into a keepout circle is reported even when its
/// centre is outside the circle: the pads can still hang into the no-route zone.
#[test]
fn a_courtyard_reaching_into_a_keepout_is_reported() {
    let source = r#"board "keepout" { layers 2
        keepout R1 { radius 5mm }
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
        connect R1.p2 -> R2.p1
    }"#;
    let file = "keepout.synth".to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");

    let mut placement = synth_place::place(&board).expect("placement succeeds");
    let centre_of = |refdes: &str| {
        let id = board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .expect("component")
            .id;
        (
            id,
            placement
                .components
                .iter()
                .find(|p| p.id == id)
                .expect("placed")
                .center,
        )
    };
    let (r1_id, r1_centre) = centre_of("R1");
    let (r2_id, _) = centre_of("R2");
    assert_ne!(r1_id, r2_id);
    // 5.4 mm from R1: outside the 5 mm circle by centre, inside it by courtyard.
    let r2 = placement
        .components
        .iter_mut()
        .find(|p| p.id == r2_id)
        .expect("R2 placed");
    r2.center = synth_geometry::Point::new(
        r1_centre.x_nm + synth_geometry::mm_to_nm(5.4),
        r1_centre.y_nm,
    );

    let diagnostics = synth_validate::validate_placement(&board, &placement, "keepout.synth");
    assert!(
        diagnostics.iter().any(|d| d.code == "E-SYNTH-PLACE-004"),
        "no keepout diagnostic: {diagnostics:?}"
    );
}

/// BUG-021: the zone is where the declaration says it is, so a courtyard
/// inside `at` must be reported.
#[test]
fn an_explicit_at_keepout_is_validated_where_it_is_declared() {
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let file = "keepout.synth".to_string();
    let parse = synth_parser::parse(
        r#"board "at" { layers 2
            component R1: resistor "r_generic_0603" value "10k"
            component R2: resistor "r_generic_0603" value "10k"
            keepout z { radius 3mm at 10mm 10mm }
        }"#,
        file.clone(),
    );
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");
    let placed = |refdes: &str, x_mm: f64, y_mm: f64| ComponentPlacement {
        id: board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id,
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(y_mm)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(30.0))),
        components: vec![placed("R1", 10.0, 10.0), placed("R2", 20.0, 20.0)],
    };

    let diagnostics = synth_validate::validate_placement(&board, &placement, &file);
    let hits: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "E-SYNTH-PLACE-004")
        .collect();
    assert_eq!(hits.len(), 1, "only R1 is inside the zone: {diagnostics:?}");
    assert!(
        hits[0].title.contains("R1"),
        "the diagnostic must name R1: {:?}",
        hits[0]
    );
}

/// BUG-021: `anchor "U2"` puts the circle on U2. A part there is reported and
/// a part at the old board-centre fallback is not.
#[test]
fn an_anchored_keepout_is_validated_at_its_anchor() {
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let file = "keepout.synth".to_string();
    let parse = synth_parser::parse(
        r#"board "anchor" { layers 2
            component U1: mcu "rp2350"
            component U2: connector "header_1x4"
            component R1: resistor "r_generic_0603" value "10k"
            keepout z { radius 8mm anchor "U2" }
        }"#,
        file.clone(),
    );
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");
    let placed = |refdes: &str, x_mm: f64, y_mm: f64| ComponentPlacement {
        id: board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id,
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(y_mm)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    // U2 anchors the zone at (20, 15); U1 seven mm away reaches into its
    // courtyard. R1 sits on (30, 15), the board centre, which is not the
    // anchor and must stay clean.
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(60.0), mm_to_nm(30.0))),
        components: vec![
            placed("U1", 25.0, 10.0),
            placed("U2", 20.0, 15.0),
            placed("R1", 30.0, 15.0),
        ],
    };

    let diagnostics = synth_validate::validate_placement(&board, &placement, &file);
    let hits: Vec<_> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "E-SYNTH-PLACE-004")
        .collect();
    assert_eq!(hits.len(), 1, "only U1 is inside the zone: {diagnostics:?}");
    assert!(
        hits[0].title.contains("U1"),
        "the diagnostic must name U1, not the board centre: {:?}",
        hits[0]
    );
}

#[test]
fn placement_preflight_reports_a_keepout_overlap() {
    let source = r#"board "keepout_preflight" {
        layers 2
        outline 60mm x 30mm
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
        keepout R1 { radius 5mm }
    }"#;
    let file = "keepout_preflight.synth".to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");

    let dir = std::env::temp_dir().join(format!(
        "synth_validate_preflight_keepout_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let design = dir.join("keepout_preflight.synth");
    std::fs::write(&design, source).expect("write design");
    std::fs::write(
        dir.join("keepout_preflight.placement.layout.toml"),
        "schema_version = 2\n\n[components.R1]\nx = 20.0\ny = 15.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n\n[components.R2]\nx = 23.5\ny = 15.0\nrotation = 0\nsource = \"human_drag\"\npriority = \"hard\"\n",
    )
    .expect("write sidecar");

    let diagnostics = synth_validate::placement_preflight(
        &board,
        &file,
        &design,
        &synth_validate::PreflightOptions::default(),
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-PLACE-004" && d.severity.is_blocking()),
        "preflight missed the keepout overlap: {diagnostics:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// BUG-003: an unanchored keepout has no location of its own. The exporter
/// writes no zone for it (`E-SYNTH-KEEPOUT-003`), so the validator must not
/// invent one at the board centre and flag the part sitting there. The placer
/// and the validator have to agree on which zones exist.
#[test]
fn an_unanchored_keepout_is_not_checked_at_the_board_centre() {
    let source = r#"board "keepout_min" {
        layers 2
        component U1: mcu "rp2350"
        keepout z { radius 5mm }
    }"#;
    let file = "keepout_min.synth".to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");
    let placement = synth_place::place(&board).expect("placement succeeds");

    let diagnostics = synth_validate::validate_placement(&board, &placement, "keepout_min.synth");
    assert!(
        !diagnostics.iter().any(|d| d.code == "E-SYNTH-PLACE-004"),
        "the validator invented a zone at the board centre: {diagnostics:?}"
    );
}

/// The decoupling warning uses the fitness pad-to-pad limit (3 mm), not the
/// old 15 mm centre-to-centre default: a capacitor 8 mm away must warn.
#[test]
fn a_decoupling_capacitor_eight_mm_away_warns() {
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let source = r#"board "decoupling" { layers 2
        component U1: mcu "atmega328p"
        component C1: capacitor "c_generic_0603" value "100nF"
        connect U1.vcc -> C1.p1 as "VCC"
        connect U1.gnd -> C1.p2 as "GND"
    }"#;
    let file = "decoupling.synth".to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered");
    let id = |refdes: &str| {
        board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id
    };
    let placed = |refdes: &str, x_mm: f64| ComponentPlacement {
        id: id(refdes),
        center: Point::new(mm_to_nm(x_mm), mm_to_nm(10.0)),
        rotation: Rotation::Zero,
        layer: Layer::Top,
    };
    let placement = Placement {
        board_outline: Rect::new(Point::new(0, 0), Point::new(mm_to_nm(40.0), mm_to_nm(30.0))),
        components: vec![placed("U1", 10.0), placed("C1", 18.0)],
    };

    let diagnostics = synth_validate::validate_placement(&board, &placement, &file);

    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "W-SYNTH-PLACE-003"),
        "{diagnostics:?}"
    );
}

#[test]
fn courtyard_collisions_follow_the_occupied_faces_in_both_checks() {
    use synth_drc::finished::{FinishedPlacement, check_finished_placement};
    use synth_geometry::{Layer, Point, Rect, Rotation, mm_to_nm};
    use synth_place::{ComponentPlacement, Placement};

    let source = r#"board "faces" {
        layers 2
        requires double_sided_assembly
        component R1: resistor "r_generic_0603" value "10k"
        component R2: resistor "r_generic_0603" value "10k"
        component J1: connector "header_1x20"
    }"#;
    let file = "faces.synth";
    let parse = synth_parser::parse(source, file.to_owned());
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry loads");
    let board = synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, file)
        .board
        .expect("board lowered");
    let check = |other: &str, a: Layer, b: Layer, expected: bool| {
        let placed = |name: &str, layer, x| ComponentPlacement {
            id: board
                .components
                .iter()
                .find(|c| c.refdes == name)
                .expect("component")
                .id,
            center: Point::new(mm_to_nm(x), mm_to_nm(30.0)),
            rotation: Rotation::Zero,
            layer,
        };
        let placement = Placement {
            board_outline: Rect::new(
                Point::new(0, 0),
                Point::new(mm_to_nm(120.0), mm_to_nm(60.0)),
            ),
            components: vec![
                placed("R1", a, 30.0),
                placed(other, b, 30.0),
                placed(if other == "R2" { "J1" } else { "R2" }, Layer::Top, 90.0),
            ],
        };
        let independent = synth_validate::validate_placement(&board, &placement, file);
        let finished = FinishedPlacement {
            placement,
            off_quarter: Vec::new(),
        };
        let findings = check_finished_placement(&board, &finished);
        assert_eq!(
            independent
                .iter()
                .any(|d| d.title.starts_with("Courtyard collision")),
            expected,
            "{other} {a:?} {b:?}"
        );
        assert_eq!(
            findings.iter().any(|v| v.code == "E-SYNTH-DRC-008"),
            expected,
            "{other} {a:?} {b:?}"
        );
    };
    for (a, b) in [(Layer::Top, Layer::Bottom), (Layer::Bottom, Layer::Top)] {
        check("R2", a, a, true);
        check("R2", a, b, false);
        check("J1", a, b, true);
    }
}

/// A part past the board edge passes on its owner's word alone, and only
/// while the part itself is on the board.
#[test]
fn a_part_past_the_edge_is_accepted_only_by_name_and_on_the_board() {
    const DESIGN: &str = "examples/sensor_logger/sensor_logger.synth";
    let mut board = load_board(DESIGN);
    let mut placement = synth_place::place(&board).expect("placement succeeds");
    let part = placement.components[0].id;
    let refdes = board.component(part).expect("the part").refdes.clone();
    let judged = |board: &Board, placement: &synth_place::Placement| {
        let mut found = synth_validate::validate_placement(board, placement, DESIGN);
        found.retain(|d| {
            d.title == format!("Component `{refdes}` courtyard extends outside board outline")
        });
        assert_eq!(found.len(), 1);
        let accepted =
            synth_validate::placement::accept_past_the_edge(board, placement, &mut found);
        (accepted.len(), found.len())
    };
    let edge = placement.board_outline.min.x_nm;
    placement.components[0].center.x_nm = edge + 1;
    assert_eq!(judged(&board, &placement), (0, 1), "nobody accepted it");
    let mut owner = synth_ir::Waiver {
        code: "E-SYNTH-PLACE-002".to_string(),
        target: "NOT_THIS_ONE".to_string(),
        reason: "the socket opens over the edge".to_string(),
        overrides: true,
        source_span: board.source_span,
    };
    board.waivers = vec![owner.clone()];
    assert_eq!(
        judged(&board, &placement),
        (0, 1),
        "another part's override"
    );
    owner.target.clone_from(&refdes);
    board.waivers = vec![owner];
    assert_eq!(judged(&board, &placement), (1, 0));
    placement.components[0].center.x_nm = edge - 1;
    assert_eq!(
        judged(&board, &placement),
        (0, 1),
        "its centre is off the board"
    );
}
