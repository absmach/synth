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

/// Six layers, so that `In2.Cu` and `In3.Cu` are signal layers unless
/// something makes them planes. The helper's board is 50 mm square, centred
/// on the origin.
const REGIONS: &str = r#"board "b" {
  layers 6
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  component R3: resistor "r_generic_0603" value "10k"
  connect R1.p2 -> R2.p1 as "HI"
  connect R1.p1 -> R3.p1 as "LO"
  connect R2.p2 -> R3.p2 as "RET"
  pour "HI" {
    polygon (-24mm, -24mm) (10.5mm, -24mm) (10.5mm, 24mm) (-24mm, 24mm)
    layers "In2.Cu"
  }
  pour "LO" {
    polygon (-4mm, -3mm) (6mm, -3mm) (6mm, 3mm) (1mm, 5.25mm) (-4mm, 3mm)
    layers "In2.Cu", "In3.Cu"
  }
}"#;

/// A zone's polygon vertices, in millimetres.
fn vertices(zone: &str) -> Vec<(f64, f64)> {
    zone.split("(xy ")
        .skip(1)
        .map(|s| {
            let mut numbers = s
                .split(|c: char| c.is_whitespace() || c == ')')
                .filter(|token| !token.is_empty())
                .map(|token| token.parse::<f64>().unwrap());
            (numbers.next().unwrap(), numbers.next().unwrap())
        })
        .collect()
}

/// The number after `(priority ` in a zone.
fn priority(zone: &str) -> u32 {
    zone.split("(priority ")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .and_then(|number| number.trim().parse().ok())
        .unwrap_or_else(|| panic!("no priority in {zone}"))
}

/// The zone on `net` and `layer`.
fn zone_on(text: &str, net: &str, layer: &str) -> String {
    let zones: Vec<String> = zones_on(text, net)
        .into_iter()
        .filter(|zone| zone.contains(&format!("(layer \"{layer}\")")))
        .collect();
    assert_eq!(zones.len(), 1, "one {net} zone on {layer}: {zones:?}");
    zones.into_iter().next().unwrap()
}

/// How the layer table types `layer`: `signal` or `power`.
fn layer_kind(text: &str, layer: &str) -> String {
    let line = text
        .lines()
        .find(|line| line.contains(&format!("\"{layer}\" ")) && !line.contains("(layer "))
        .unwrap_or_else(|| panic!("{layer} is not in the layer table"));
    line.split_whitespace()
        .nth(2)
        .unwrap()
        .trim_end_matches(')')
        .to_string()
}

#[test]
fn a_polygon_pour_is_a_zone_with_that_outline_on_its_layer_and_net() {
    let text = exported(REGIONS);
    let zone = zone_on(&text, "LO", "In3.Cu");
    // The vertices as written, in board coordinates: not moved to the board's
    // corner, not grown by a margin, not clipped.
    assert_eq!(
        vertices(&zone),
        [
            (-4.0, -3.0),
            (6.0, -3.0),
            (6.0, 3.0),
            (1.0, 5.25),
            (-4.0, 3.0)
        ],
        "{zone}"
    );
    let flat = zone.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("(fill yes"), "{zone}");
    // A region of a supply meets its pads as a plane does.
    assert!(flat.contains("(connect_pads thru_hole_only"), "{zone}");
    // One zone for each layer the statement lists.
    assert_eq!(zones_on(&text, "LO").len(), 2, "{text}");
    assert_eq!(zones_on(&text, "HI").len(), 1, "{text}");
}

#[test]
fn a_polygon_pour_adds_no_track_and_no_via() {
    let with = exported(REGIONS);
    let without = exported(&(REGIONS.split("  pour \"HI\"").next().unwrap().to_string() + "}"));
    for item in ["(segment", "(via", "(arc"] {
        assert_eq!(
            with.matches(item).count(),
            without.matches(item).count(),
            "a pour draws zones only: {item}"
        );
    }
}

#[test]
fn the_smaller_of_two_regions_on_a_layer_is_on_top() {
    let text = exported(REGIONS);
    let large = priority(&zone_on(&text, "HI", "In2.Cu"));
    let small = priority(&zone_on(&text, "LO", "In2.Cu"));
    assert!(small > large, "LO {small} is inside HI {large}");
    // Both above every plane and ground pour, and below a pour round parts.
    let grounds = text
        .split("(zone")
        .skip(1)
        .filter(|zone| !zone.contains("\"HI\"") && !zone.contains("\"LO\""))
        .filter(|zone| zone.contains("(priority "))
        .map(priority)
        .max()
        .unwrap_or(0);
    assert!(large > grounds, "{large} against the planes' {grounds}");
    assert!(small < 100, "{small}");
    // The order of the statements does not decide it: the area does.
    let head = REGIONS.split("  pour \"HI\"").next().unwrap();
    let swapped = format!(
        r#"{head}  pour "LO" {{
    polygon (-4mm, -3mm) (6mm, -3mm) (6mm, 3mm) (1mm, 5.25mm) (-4mm, 3mm)
    layers "In2.Cu"
  }}
  pour "HI" {{
    polygon (-24mm, -24mm) (10.5mm, -24mm) (10.5mm, 24mm) (-24mm, 24mm)
    layers "In2.Cu"
  }}
}}"#
    );
    let text = exported(&swapped);
    assert!(
        priority(&zone_on(&text, "LO", "In2.Cu")) > priority(&zone_on(&text, "HI", "In2.Cu")),
        "{swapped}"
    );
}

#[test]
fn regions_over_half_an_inner_layer_make_it_a_plane_layer() {
    let text = exported(REGIONS);
    // HI covers 34.5 mm of the board's 50 mm width on In2.Cu.
    assert_eq!(layer_kind(&text, "In2.Cu"), "power");
    // LO alone is a small local fill on In3.Cu.
    assert_eq!(layer_kind(&text, "In3.Cu"), "signal");
    // Without the pours neither is a plane.
    let bare = exported(&(REGIONS.split("  pour \"HI\"").next().unwrap().to_string() + "}"));
    assert_eq!(layer_kind(&bare, "In2.Cu"), "signal");
}

#[test]
fn copper_drawn_past_the_board_edge_does_not_make_a_plane_layer() {
    // 60 mm by 50 mm, but only a 5 mm strip of it is on the board.
    let source = REGIONS.replace(
        "polygon (-24mm, -24mm) (10.5mm, -24mm) (10.5mm, 24mm) (-24mm, 24mm)",
        "polygon (20mm, -25mm) (80mm, -25mm) (80mm, 25mm) (20mm, 25mm)",
    );
    assert_eq!(layer_kind(&exported(&source), "In2.Cu"), "signal");
}

/// The imported fixture: its source, and the paths an export needs.
struct Imported {
    _dir: tempfile::TempDir,
    design: std::path::PathBuf,
    out: std::path::PathBuf,
    source: String,
    report: synth_kicad::ImportReport,
    board: synth_ir::Board,
}

/// Import `fixtures/kicad-import/split_layer.kicad_pcb`: a four-layer board
/// 40 mm by 30 mm whose corner is at (100, 80), with `In2.Cu` split between
/// two supplies, a local fill on `F.Cu`, one outline on both faces, and a
/// local ground fill with a cutout.
fn imported_split_layer() -> Imported {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
    let dir = tempfile::tempdir().expect("tempdir");
    let project = dir.path().join("project");
    let parts = dir.path().join("parts");
    let report = synth_kicad::import_kicad_project(&synth_kicad::ProjectImportRequest {
        board: &root.join("fixtures/kicad-import/split_layer.kicad_pcb"),
        schematic: None,
        out_dir: &project,
        registry: &registry,
        user_registry: Some(&parts),
    })
    .expect("the board imports");
    let design = project.join("split_layer.synth");
    let source = std::fs::read_to_string(&design).expect("the source reads");
    let parse = synth_parser::parse(&source, "split_layer.synth");
    assert!(!parse.has_errors(), "{:?}\n{source}", parse.diagnostics);
    let lowered = synth_ir::lower(&parse.ast.unwrap(), &registry, "split_layer.synth");
    let board = lowered
        .board
        .unwrap_or_else(|| panic!("{:?}", lowered.diagnostics));
    Imported {
        out: dir.path().join("out"),
        _dir: dir,
        design,
        source,
        report,
        board,
    }
}

/// The `pour` statements of a source, each on one line with single spaces.
fn pour_statements(source: &str) -> Vec<String> {
    source
        .split("\n  pour ")
        .skip(1)
        .map(|rest| {
            let body = rest.split("\n  }").next().unwrap();
            format!("pour {body} }}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

#[test]
fn an_imported_board_keeps_its_split_layer_and_its_local_fills_as_pours() {
    let imported = imported_split_layer();
    let source = &imported.source;
    // Ground holds In1.Cu as a plane, so that zone is not written again.
    assert!(source.contains("plane \"In1.Cu\""), "{source}");
    // Sorted by net, then layers, then outline. Vertices are the board's own,
    // to the nanometre.
    assert_eq!(
        pour_statements(source),
        [
            r#"pour "GND" { polygon (102mm, 100mm) (112mm, 100mm) (112mm, 108mm) (102mm, 108mm) layers "B.Cu" }"#,
            r#"pour "P1V2" { polygon (100.5mm, 80.5mm) (119mm, 80.5mm) (119mm, 109.5mm) (100.5mm, 109.5mm) layers "In2.Cu" }"#,
            r#"pour "P3V3" { polygon (132mm, 100mm) (138mm, 100mm) (138mm, 106mm) (132mm, 106mm) layers "F.Cu", "B.Cu" }"#,
            r#"pour "P3V3" { polygon (119.500001mm, 80.5mm) (139.5mm, 80.5mm) (139.5mm, 109.5mm) (125mm, 109.5mm) (125mm, 100.25mm) (119.500001mm, 100.25mm) layers "In2.Cu" }"#,
            r#"pour "VREF" { polygon (118mm, 83mm) (126mm, 83mm) (126mm, 87mm) (118mm, 87mm) layers "F.Cu" }"#,
        ],
        "{source}"
    );
    assert_eq!(imported.report.pours, 5);
    // The cutout is not dropped without a word.
    let cutouts: Vec<&synth_diagnostics::Diagnostic> = imported
        .report
        .diagnostics
        .iter()
        .filter(|d| d.code == "W-SYNTH-KICAD-109")
        .collect();
    assert_eq!(cutouts.len(), 1, "{cutouts:?}");
    assert!(cutouts[0].title.contains("1 cutout(s)"), "{cutouts:?}");
    // The imported source passes the pour checks as written.
    let refused: Vec<_> = synth_validate::run_erc(&imported.board, "split_layer.synth")
        .into_iter()
        .filter(|d| d.code == "E-SYNTH-POUR-001")
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
}

#[test]
fn exporting_an_imported_board_writes_its_zones_where_they_were() {
    let imported = imported_split_layer();
    // The baseline a router starts from: no copper sidecar, so every zone is
    // drawn from the source.
    let result =
        synth_kicad::export_for_design(&imported.board, &imported.out, &imported.design, None)
            .expect("the board exports");
    let text = std::fs::read_to_string(&result.pcb_path).expect("the board reads");
    // The parts are where the board had them, so the zones below are in the
    // right place against the parts and not only in the file.
    for at in ["(at 110 95", "(at 130 95", "(at 120 85", "(at 124 85"] {
        assert!(text.contains(at), "a part moved from {at}: {text}");
    }
    assert_eq!(
        vertices(&zone_on(&text, "P1V2", "In2.Cu")),
        [(100.5, 80.5), (119.0, 80.5), (119.0, 109.5), (100.5, 109.5)]
    );
    // The source holds this outline to the nanometre (119.500001). The
    // exporter writes every coordinate of a board to a tenth of a micrometre,
    // so that is how close a zone lands to where it was.
    assert_eq!(
        vertices(&zone_on(&text, "P3V3", "In2.Cu")),
        [
            (119.5, 80.5),
            (139.5, 80.5),
            (139.5, 109.5),
            (125.0, 109.5),
            (125.0, 100.25),
            (119.5, 100.25)
        ]
    );
    assert_eq!(
        vertices(&zone_on(&text, "VREF", "F.Cu")),
        [(118.0, 83.0), (126.0, 83.0), (126.0, 87.0), (118.0, 87.0)]
    );
    for face in ["F.Cu", "B.Cu"] {
        assert_eq!(
            vertices(&zone_on(&text, "P3V3", face)),
            [
                (132.0, 100.0),
                (138.0, 100.0),
                (138.0, 106.0),
                (132.0, 106.0)
            ]
        );
    }
    // Neither supply holds half of In2.Cu, so neither is its plane; together
    // they cover it, and the layer is a plane layer all the same.
    assert_eq!(layer_kind(&text, "In2.Cu"), "power");
    assert!(!imported.source.contains("plane \"In2.Cu\""));
    // Ground still floods its own plane, under nothing of the supplies'.
    assert_eq!(zones_on(&text, "GND").len(), 2, "In1.Cu and the B.Cu fill");
}

#[test]
fn a_pour_gives_way_to_the_imported_zone_it_was_read_from() {
    let imported = imported_split_layer();
    // With the copper sidecar the board's own zones come back, filled, when
    // the sidecar is merged. The export must not draw a second, unfilled
    // zone on a net and layer the sidecar brings.
    let sidecars = synth_kicad::Sidecars::resolve_for(&imported.design);
    assert!(
        sidecars.copper.is_some(),
        "the import wrote a copper sidecar"
    );
    let result = synth_kicad::export_with_sidecars_and_routing_order(
        &imported.board,
        &imported.out,
        &sidecars,
        None,
        false,
    )
    .expect("the board exports");
    let text = std::fs::read_to_string(&result.pcb_path).expect("the board reads");
    for net in ["P1V2", "P3V3", "VREF", "GND"] {
        assert!(zones_on(&text, net).is_empty(), "{net}: {text}");
    }
}

#[test]
fn imported_zones_strip_corner_spikes_split_keyholes_and_skip_bow_ties() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap();
    let registry = synth_registry::load_dir(&root.join("registry").join("parts")).unwrap();
    let dir = tempfile::tempdir().expect("a scratch directory");
    let base = std::fs::read_to_string(root.join("fixtures/kicad-import/split_layer.kicad_pcb"))
        .expect("the fixture reads");
    // Three hand-drawn zone hazards on net 4 ("VREF") on F.Cu:
    // 1. A 10 nm closing-corner overshoot whisker.
    // 2. A keyhole-slit cutout bridging in and back out through (102, 93).
    // 3. A twisted bow-tie quad whose opposite edges cross.
    let extra_zones = r#"
  (zone (net 4) (net_name "VREF") (layer "F.Cu") (uuid "00000000-0000-0000-0000-000000000901")
    (connect_pads (clearance 0.2))
    (min_thickness 0.2)
    (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.3))
    (polygon (pts (xy 102 83) (xy 108 83) (xy 108 87) (xy 102 87) (xy 102 82.99999))))
  (zone (net 4) (net_name "VREF") (layer "F.Cu") (uuid "00000000-0000-0000-0000-000000000902")
    (connect_pads (clearance 0.2))
    (min_thickness 0.2)
    (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.3))
    (polygon (pts
      (xy 102 90) (xy 110 90) (xy 110 96) (xy 102 96)
      (xy 102 93) (xy 104 93) (xy 104 92) (xy 106 92)
      (xy 106 94) (xy 104 94) (xy 104 93) (xy 102 93))))
  (zone (net 4) (net_name "VREF") (layer "F.Cu") (uuid "00000000-0000-0000-0000-000000000903")
    (connect_pads (clearance 0.2))
    (min_thickness 0.2)
    (fill yes (thermal_gap 0.3) (thermal_bridge_width 0.3))
    (polygon (pts (xy 128 83) (xy 132 83) (xy 128 87) (xy 132 87))))
)"#;
    let trimmed = base.trim_end();
    let mutated = format!("{}{extra_zones}\n", &trimmed[..trimmed.len() - 1]);
    let board_path = dir.path().join("hazards.kicad_pcb");
    std::fs::write(&board_path, mutated).expect("the mutated board writes");

    let project = dir.path().join("project");
    let parts = dir.path().join("parts");
    let report = synth_kicad::import_kicad_project(&synth_kicad::ProjectImportRequest {
        board: &board_path,
        schematic: None,
        out_dir: &project,
        registry: &registry,
        user_registry: Some(&parts),
    })
    .expect("the board imports");
    let source = std::fs::read_to_string(project.join("hazards.synth")).expect("the source reads");
    assert!(
        source.contains(
            "  pour \"VREF\" {\n    polygon (102mm, 83mm) (108mm, 83mm) (108mm, 87mm) (102mm, 87mm)\n    layers \"F.Cu\"\n  }"
        ),
        "corner spike was not stripped:\n{source}"
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.code == "W-SYNTH-KICAD-109" && d.title.contains("crosses itself")),
        "bow-tie zone was not reported: {:?}",
        report.diagnostics
    );

    let parse = synth_parser::parse(&source, "hazards.synth");
    assert!(!parse.has_errors(), "{:?}\n{source}", parse.diagnostics);
    let lowered = synth_ir::lower(&parse.ast.unwrap(), &registry, "hazards.synth");
    let board = lowered
        .board
        .unwrap_or_else(|| panic!("{:?}", lowered.diagnostics));
    let refused: Vec<_> = synth_validate::run_erc(&board, "hazards.synth")
        .into_iter()
        .filter(|d| d.code == "E-SYNTH-POUR-001")
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
}
