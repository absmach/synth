// SPDX-License-Identifier: Apache-2.0

use synth_diagnostics::Span;
use synth_geometry::{Point, Rect};
use synth_ir::{Board, Component, ComponentId, Net, NetEndpoint, PinId};
use synth_place::cem::cem_region_assign;

fn create_test_board() -> Board {
    let dummy_span = Span::new(0, 0);

    let c1 = Component {
        id: ComponentId(1),
        refdes: "U1".to_string(),
        kind: "mcu".to_string(),
        part: None,
        value: Some("RP2350".to_string()),
        dnp: false,
        properties: std::collections::BTreeMap::new(),
        placement_hint: None,
        escape: None,
        group: None,
        sheet: None,
        source_span: dummy_span,
    };
    let c2 = Component {
        id: ComponentId(2),
        refdes: "J1".to_string(),
        kind: "connector".to_string(),
        part: None,
        value: Some("USB-C".to_string()),
        dnp: false,
        properties: std::collections::BTreeMap::new(),
        placement_hint: None,
        escape: None,
        group: None,
        sheet: None,
        source_span: dummy_span,
    };
    let c3 = Component {
        id: ComponentId(3),
        refdes: "U2".to_string(),
        kind: "regulator".to_string(),
        part: None,
        value: Some("LDO".to_string()),
        dnp: false,
        properties: std::collections::BTreeMap::new(),
        placement_hint: None,
        escape: None,
        group: None,
        sheet: None,
        source_span: dummy_span,
    };

    let net1 = Net {
        id: synth_ir::NetId(1),
        name: "VBUS".to_string(),
        auto_named: false,
        endpoints: vec![
            NetEndpoint {
                component: ComponentId(2),
                pin: PinId(1),
                source_span: dummy_span,
            },
            NetEndpoint {
                component: ComponentId(3),
                pin: PinId(1),
                source_span: dummy_span,
            },
        ],
        netclass: None,
        voltage: None,
    };

    Board {
        outline: None,
        schematic_overflow: None,
        placement_spacing_nm: None,
        minimum: synth_ir::DesignMinimum::default(),
        limits: synth_ir::DesignLimits::default(),
        manufacturer_defs: Vec::new(),
        areas: Vec::new(),
        signal_layers: Vec::new(),
        schematic_paper: None,
        groups: Vec::new(),
        legends: false,
        labels: true,
        name: "cem_test_board".to_string(),
        layers: 2,
        manufacturer: None,
        revision: None,
        company: None,
        waivers: Vec::new(),
        claims: Vec::new(),
        components: vec![c1, c2, c3],
        nets: vec![net1],
        diff_pairs: vec![],
        notes: vec![],
        keepouts: vec![],
        no_connects: Vec::new(),
        ground_domains: Vec::new(),
        pours: Vec::new(),
        stackup: None,
        netclasses: vec![],
        buses: vec![],
        modules: vec![],
        variants: vec![],
        required_processes: std::collections::BTreeSet::new(),
        requirements: None,
        source_span: dummy_span,
    }
}

#[test]
fn test_cem_assigns_hints_within_usable_bounds() {
    let board = create_test_board();
    let usable = Rect::new(
        Point::new(5_000_000, 5_000_000),
        Point::new(95_000_000, 75_000_000),
    );
    let assign = cem_region_assign(&board, usable);

    assert_eq!(assign.hints.len(), 3);
    for (&id, &pt) in &assign.hints {
        assert!(
            pt.x_nm >= usable.min.x_nm && pt.x_nm <= usable.max.x_nm,
            "x out of bounds for {id:?}"
        );
        assert!(
            pt.y_nm >= usable.min.y_nm && pt.y_nm <= usable.max.y_nm,
            "y out of bounds for {id:?}"
        );
    }
}

#[test]
fn test_cem_determinism() {
    let board = create_test_board();
    let usable = Rect::new(
        Point::new(5_000_000, 5_000_000),
        Point::new(95_000_000, 75_000_000),
    );

    let assign1 = cem_region_assign(&board, usable);
    let assign2 = cem_region_assign(&board, usable);

    assert_eq!(assign1, assign2);
}

fn board_from_source(source: &str, file: &str) -> Board {
    let file = file.to_string();
    let parse = synth_parser::parse(source, file.clone());
    let registry =
        synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
            .expect("registry loads");
    synth_ir::lower(parse.ast.as_ref().expect("parse ok"), &registry, &file)
        .board
        .expect("board lowered")
}

/// A buck and a temperature sensor in different groups, pulled together by
/// twenty two-pin nets so wirelength outweighs the generic macro separation
/// and the unweighted CEM stacks them.
fn aggressor_victim_board() -> Board {
    let mut board = board_from_source(
        r#"board "cem_roles" { layers 2
            group "POWER" {
                component U1: regulator "lmr38010"
            }
            group "SENSE" {
                component U2: sensor "tmp117_temperature"
            }
            connect U1.vin -> U2.vdd as "PULL"
        }"#,
        "cem_roles.synth",
    );
    let pull = board.nets[0].clone();
    for index in 1..20 {
        let mut net = pull.clone();
        net.name = format!("PULL{index}");
        board.nets.push(net);
    }
    board
}

#[test]
fn the_role_penalty_moves_a_buck_and_a_sensor_ten_mm_apart() {
    let board = aggressor_victim_board();
    let usable = Rect::new(Point::new(0, 0), Point::new(16_000_000, 10_000_000));
    let id = |refdes: &str| {
        board
            .components
            .iter()
            .find(|component| component.refdes == refdes)
            .expect("component")
            .id
    };
    let distance_mm = |assign: &synth_place::cem::RegionAssignment| {
        let a = assign.hints[&id("U1")];
        let b = assign.hints[&id("U2")];
        let dx = synth_geometry::nm_to_mm(a.x_nm - b.x_nm);
        let dy = synth_geometry::nm_to_mm(a.y_nm - b.y_nm);
        (dx * dx + dy * dy).sqrt()
    };

    let off = synth_place::cem::cem_region_assign_with(&board, usable, false);
    let on = synth_place::cem::cem_region_assign_with(&board, usable, true);

    assert!(
        distance_mm(&off) < 10.0,
        "without the cost wirelength stacks the pair: {} mm",
        distance_mm(&off)
    );
    assert!(
        distance_mm(&on) >= 10.0,
        "with the cost the pair clears 10 mm: {} mm",
        distance_mm(&on)
    );
    // The default wrapper reads the process environment. Only assert the
    // default in a shell that has not set the flag; the parsing itself is
    // covered by the unit test in cem.rs.
    if std::env::var_os("SYNTH_PLACE_CEM_ROLE_SEPARATION").is_none() {
        assert_eq!(
            synth_place::cem::cem_region_assign(&board, usable),
            off,
            "the flag is off by default"
        );
    }
}
