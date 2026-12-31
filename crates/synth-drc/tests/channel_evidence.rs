//! End-to-end channel evidence from a parsed Synth design through routed
//! copper and the public DRC report contract.

use std::path::Path;

use synth_drc::{ManufacturerProfile, StackupProfile, channels};
use synth_geometry::{Layer, Point};
use synth_pcb::{Routing, Segment, Via};

fn board() -> synth_ir::Board {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("examples/placement_and_diff_pair/placement_and_diff_pair.synth");
    let source = std::fs::read_to_string(&path).expect("example source");
    let parse = synth_parser::parse(&source, path.display().to_string());
    let registry = synth_registry::load_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("registry/parts"),
    )
    .expect("registry loads");
    synth_ir::lower(
        parse.ast.as_ref().expect("example parses"),
        &registry,
        &path.display().to_string(),
    )
    .board
    .expect("example lowers")
}

fn routed_pair() -> (synth_ir::Board, Routing, String, String) {
    let mut board = board();
    board.diff_pairs[0].max_skew = Some(synth_ir::Length::from_mm(0.5));
    let pair = &board.diff_pairs[0];
    let [(_, Some(pos)), (_, Some(neg))] = board.diff_pair_legs(pair) else {
        panic!("example pair resolves");
    };
    let positive = pos.name.clone();
    let negative = neg.name.clone();
    let routing = Routing {
        segments: vec![
            Segment {
                net: pos.id,
                layer: Layer::Top,
                start: Point::new(0, 0),
                end: Point::new(10_000_000, 0),
                width_nm: 200_000,
            },
            Segment {
                net: neg.id,
                layer: Layer::Top,
                start: Point::new(0, 1_000_000),
                end: Point::new(11_000_000, 1_000_000),
                width_nm: 200_000,
            },
        ],
        vias: vec![Via {
            net: pos.id,
            at: Point::new(5_000_000, 0),
            drill_nm: 300_000,
            pad_diameter_nm: 600_000,
        }],
        ..Routing::default()
    };
    (board, routing, positive, negative)
}

fn kicad_pair(positive: &str, negative: &str) -> String {
    format!(
        r#"(kicad_pcb
          (version 20260206)
          (layers (0 "F.Cu" signal) (44 "Edge.Cuts" user))
          (net 1 "{positive}") (net 2 "{negative}")
          (segment (start 0 0) (end 10 0) (width 0.2) (layer "F.Cu") (net 1))
          (segment (start 0 1) (end 11 1) (width 0.2) (layer "F.Cu") (net 2))
          (via (at 5 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))
        )"#
    )
}

fn kicad_pair_with_deep_inner_trace(positive: &str, negative: &str) -> String {
    kicad_pair(positive, negative).replace(
        "(layers (0 \"F.Cu\" signal) (44 \"Edge.Cuts\" user))",
        "(layers (0 \"F.Cu\" signal) (7 \"In7.Cu\" signal) (44 \"Edge.Cuts\" user))",
    ).replace(
        "(via (at 5 0)",
        "(segment (start 2 2) (end 3 2) (width 0.2) (layer \"In7.Cu\") (net 1))\n          (via (at 5 0)",
    )
}

fn add_intended_stackup(board: &mut synth_ir::Board) {
    board.stackup = Some(synth_ir::Stackup {
        layers: vec![
            synth_ir::StackupLayer::Copper {
                thickness: synth_ir::Length::from_mm(0.035),
                source_span: synth_diagnostics::Span::new(0, 0),
            },
            synth_ir::StackupLayer::Insulator {
                thickness: synth_ir::Length::from_mm(0.2),
                er: synth_ir::DielectricConstant::parse("4.2").expect("valid dielectric"),
                material: Some("FR4".into()),
                loss_tangent: None,
                source_span: synth_diagnostics::Span::new(0, 0),
            },
            synth_ir::StackupLayer::Copper {
                thickness: synth_ir::Length::from_mm(0.035),
                source_span: synth_diagnostics::Span::new(0, 0),
            },
        ],
        source_span: synth_diagnostics::Span::new(0, 0),
    });
}

#[test]
fn routed_pair_report_keeps_unmodeled_data_unknown() {
    let (board, routing, _, _) = routed_pair();
    let report = channels::report(&board, &routing, None, "test-profile-v1");
    let channel = &report.channels[0];
    assert_eq!(report.model_version, "synth-channel-v1");
    assert_eq!(channel.endpoints.len(), 4);
    assert_eq!(channel.routed_length_mm, vec![10.0, 11.0]);
    assert_eq!(channel.skew_mm, Some(1.0));
    assert!(channel.skew_margin_mm.is_some_and(|margin| margin < 0.0));
    assert_eq!(channel.via_count, 1);
    assert_eq!(channel.estimated_delay_ps, vec![None, None]);
    assert!(
        channel
            .unknowns
            .iter()
            .any(|item| item.contains("dielectric stackup omitted"))
    );
    assert!(
        report
            .external_analysis_required
            .iter()
            .any(|item| item.contains("3D electromagnetic"))
    );
}

#[test]
fn diagonal_trace_delay_uses_euclidean_routed_length() {
    let (board, mut routing, _, _) = routed_pair();
    routing.segments[0].end = Point::new(3_000_000, 4_000_000);
    let stackup = StackupProfile::default_for_layers(4);
    let report = channels::report(&board, &routing, Some(&stackup), "test-profile-v1");
    let channel = &report.channels[0];
    assert_eq!(channel.routed_length_mm[0], 5.0);
    let geometry = stackup.geometry(Layer::Top).expect("top layer geometry");
    #[allow(clippy::cast_precision_loss)]
    let er = geometry.er.0 as f64 / 1_000_000.0;
    let effective_er = match geometry.trace_model {
        synth_geometry::TraceModel::Microstrip => f64::midpoint(er, 1.0),
        synth_geometry::TraceModel::Stripline => er,
    };
    let expected_delay = 5.0 * 3.336 * effective_er.sqrt();
    assert!((channel.estimated_delay_ps[0].expect("delay estimate") - expected_delay).abs() < 1e-6);
}

#[test]
fn kicad_readback_reproduces_geometry_and_qualifies_declared_stackup() {
    let (mut board, mut routing, positive, negative) = routed_pair();
    let expected = channels::report(&board, &routing, None, "test-profile-v1");
    let channel = &expected.channels[0];
    let pcb_text = kicad_pair(&positive, &negative);
    let pcb = synth_drc::pcb_read::PcbBoard::parse(&pcb_text).expect("KiCad fixture parses");
    let imported = channels::report_from_kicad(&board, &pcb, "test-profile-v1")
        .expect("all routed copper maps to declared nets");
    assert_eq!(
        imported.channels[0].routed_length_mm,
        channel.routed_length_mm
    );
    assert_eq!(imported.channels[0].via_count, channel.via_count);
    assert_eq!(imported.channels[0].skew_margin_mm, channel.skew_margin_mm);

    add_intended_stackup(&mut board);
    let imported_stackup = channels::stackup_from_kicad(&pcb);
    assert!(
        imported_stackup.is_none(),
        "KiCad omitted all dielectric data"
    );
    let readback_findings = synth_drc::check_signal_integrity(
        &board,
        &routing,
        &synth_drc::ManufacturerProfile::jlc_standard(),
        imported_stackup.as_ref(),
    );
    let missing_dielectric = readback_findings
        .iter()
        .find(|finding| finding.code == "E-SYNTH-DRC-033")
        .expect("a KiCad stackup omission blocks the controlled channel");
    assert!(missing_dielectric.message.contains("endpoints ["));
    routing.segments[1].start.y_nm = 300_000;
    routing.segments[1].end.y_nm = 300_000;
    let estimated_findings = synth_drc::check_signal_integrity(
        &board,
        &routing,
        &synth_drc::ManufacturerProfile::jlc_standard(),
        imported_stackup.as_ref(),
    );
    assert!(
        estimated_findings
            .iter()
            .any(|finding| finding.code == "W-SYNTH-DRC-013"),
        "estimated stackup must retain edge-coupling checks"
    );
    assert!(
        !estimated_findings
            .iter()
            .any(|finding| finding.code == "E-SYNTH-DRC-012"),
        "an omitted routed stackup cannot qualify controlled impedance"
    );

    let with_stackup = pcb_text.replace(
        "(net 1",
        r#"(setup (stackup
          (layer "F.Cu" (type "copper") (thickness 0.035))
          (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.2) (material "FR4"))
          (layer "B.Cu" (type "copper") (thickness 0.035))))
          (net 1"#,
    );
    let pcb = synth_drc::pcb_read::PcbBoard::parse(&with_stackup).expect("stackup board parses");
    let imported = channels::report_from_kicad(&board, &pcb, "test-profile-v1")
        .expect("stackup board readback succeeds");
    assert_eq!(
        imported.stackup_source,
        Some(synth_geometry::StackupSource::Declared)
    );
    assert!(imported.channels[0].estimated_delay_ps[0].is_some());
}

#[test]
fn kicad_readback_accepts_copper_layers_beyond_in6() {
    let (board, _, positive, negative) = routed_pair();
    let pcb = synth_drc::pcb_read::PcbBoard::parse(&kicad_pair_with_deep_inner_trace(
        &positive, &negative,
    ))
    .expect("deep inner layer fixture parses");
    let imported = channels::report_from_kicad(&board, &pcb, "test-profile-v1")
        .expect("all supported copper layers map into the routing model");
    assert!(imported.channels[0].evidence[0].contains("2 routed copper layer(s)"));
}

#[test]
fn channel_evidence_round_trips_through_json() {
    let (board, routing, _, _) = routed_pair();
    let report = channels::report(&board, &routing, None, "test-profile-v1");
    let encoded = serde_json::to_vec(&report).expect("report serializes");
    let decoded: channels::ChannelReport = serde_json::from_slice(&encoded).expect("report reads");
    assert_eq!(
        decoded, report,
        "channel evidence is stable across JSON readback"
    );
}

#[test]
fn stackup_estimate_is_available_without_claiming_signoff() {
    let board = board();
    let pair = &board.diff_pairs[0];
    let [(_, Some(pos)), (_, Some(_neg))] = board.diff_pair_legs(pair) else {
        panic!("example pair resolves");
    };
    let routing = Routing {
        segments: vec![Segment {
            net: pos.id,
            layer: Layer::Top,
            start: Point::new(0, 0),
            end: Point::new(10_000_000, 0),
            width_nm: 200_000,
        }],
        ..Routing::default()
    };
    let stackup = StackupProfile::default_for_layers(4);
    let report = channels::report(&board, &routing, Some(&stackup), "test-profile-v1");
    assert_eq!(
        report.stackup_source,
        Some(synth_geometry::StackupSource::Default)
    );
    assert_eq!(report.channels[0].estimated_delay_ps.len(), 2);
    assert!(report.channels[0].estimated_delay_ps[0].is_some());
    assert!(report.channels[0].estimated_delay_ps[1].is_none());
    assert!(
        report.channels[0]
            .unknowns
            .iter()
            .any(|item| item.contains("default estimate"))
    );
    assert_eq!(
        report.profile, "test-profile-v1",
        "reports retain the versioned fabrication profile identity"
    );
    let drc = synth_drc::check_with_stackup(
        &board,
        &synth_place::Placement {
            board_outline: synth_geometry::Rect::new(
                Point::new(0, 0),
                Point::new(20_000_000, 20_000_000),
            ),
            components: Vec::new(),
        },
        &routing,
        &ManufacturerProfile::jlc_standard(),
        &stackup,
    );
    assert!(
        drc.channels.is_some(),
        "the public DRC output carries the report"
    );
    let missing_stackup = drc
        .violations
        .iter()
        .find(|violation| violation.code == "E-SYNTH-DRC-033")
        .expect("default FR-4 is not fabrication evidence");
    assert!(missing_stackup.message.contains("endpoints ["));
    assert!(missing_stackup.message.contains("routed copper"));
}

#[test]
fn drc_omits_empty_channel_evidence() {
    let mut board = board();
    board.diff_pairs.clear();
    board.netclasses.clear();
    let report = synth_drc::check(
        &board,
        &synth_place::Placement {
            board_outline: synth_geometry::Rect::new(
                Point::new(0, 0),
                Point::new(20_000_000, 20_000_000),
            ),
            components: Vec::new(),
        },
        &Routing::default(),
        &ManufacturerProfile::jlc_standard(),
    );
    assert!(report.channels.is_none());
    let json = serde_json::to_value(report).expect("DRC report serializes");
    assert!(json.get("channels").is_none());
}

#[test]
fn missing_stackup_reports_a_pair_once_even_when_its_legs_have_a_netclass() {
    let (mut board, routing, _, _) = routed_pair();
    let class_name = "high_speed";
    for net in &mut board.nets {
        if board.diff_pairs[0].positive == net.name || board.diff_pairs[0].negative == net.name {
            net.netclass = Some(class_name.into());
        }
    }
    board.netclasses.push(synth_ir::NetClass {
        name: class_name.into(),
        trace_width: None,
        clearance: None,
        color: None,
        impedance: Some(synth_ir::Impedance(50_000_000)),
        current: None,
        via_diameter: None,
        via_drill: None,
        plane: false,
        plane_layers: Vec::new(),
        max_length: None,
        max_skew: None,
        edge_rate: None,
        layers: Vec::new(),
        voltage: None,
        protected: None,
        target_length: None,
        length_reference: None,
        source_span: synth_diagnostics::Span::new(0, 0),
    });
    let findings = synth_drc::check_signal_integrity(
        &board,
        &routing,
        &ManufacturerProfile::jlc_standard(),
        None,
    );
    assert_eq!(
        findings
            .iter()
            .filter(|finding| finding.code == "E-SYNTH-DRC-033")
            .count(),
        1,
        "the pair and its impedance netclass describe the same copper"
    );
}
