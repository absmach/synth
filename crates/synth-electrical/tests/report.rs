// SPDX-License-Identifier: Apache-2.0

//! The whole report on representative designs compiled against the shipped
//! registry: a power board, an MCU and sensor board and a mixed-signal
//! board. Also the validation, routed and simulation evidence it carries,
//! and the hashes that make old evidence stale.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use synth_electrical::report::Model;
use synth_electrical::{
    Category, Evidence, FileHash, Inputs, Report, ReportState, Routed, Simulation, State, build,
    file_hash,
};
use synth_ir::Board;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn compile(path: &Path) -> (Board, String, String) {
    let source = std::fs::read_to_string(path).expect("source");
    let file = path.display().to_string();
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse.ast.as_ref().expect("parse");
    let registry = synth_registry::load_dir(&root().join("registry/parts")).expect("registry");
    let loader = synth_ir::FsImportLoader {
        root: path.parent().unwrap().to_path_buf(),
    };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    assert!(
        !lowered.diagnostics.iter().any(|d| d.severity.is_blocking()),
        "{:?}",
        lowered.diagnostics
    );
    (lowered.board.expect("board"), source, file)
}

fn report_for(path: &Path, simulation: Simulation, routed: Option<Routed>) -> Report {
    let (board, source, file) = compile(path);
    let diagnostics = synth_validate::run_erc(&board, &file);
    build(Inputs {
        board: &board,
        source: &source,
        file: &file,
        diagnostics: &diagnostics,
        simulation,
        routed,
        placement: BTreeMap::new(),
        registry_dirs: vec![root().join("registry/parts")],
        erc_config: None,
    })
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn check<'a>(report: &'a Report, title: &str, subject: &str) -> &'a synth_electrical::Check {
    report
        .checks
        .iter()
        .find(|c| c.title == title && c.subject.component.as_deref() == Some(subject))
        .unwrap_or_else(|| panic!("no {title} for {subject}"))
}

/// What every report owes its reader, whatever the design.
fn well_formed(report: &Report) {
    assert_eq!(report.format, "synth-electrical-report/1");
    let (counts, state) = Report::verdict(&report.checks);
    assert_eq!((counts, state), (report.counts, report.state));
    let mut ids = std::collections::BTreeSet::new();
    for c in &report.checks {
        assert!(ids.insert(c.id.clone()), "duplicate id {}", c.id);
        assert!(!c.source.rule.is_empty(), "{} has no rule", c.id);
        assert!(!c.detail.is_empty(), "{} has no detail", c.id);
        if c.state == State::Unknown {
            assert!(
                !c.missing.is_empty(),
                "{} is unknown and says nothing is missing",
                c.id
            );
        }
        if c.state == State::Pass && c.waived.is_none() && c.source.code.is_none() {
            assert!(
                c.value.is_some() && c.limit.is_some() && c.margin.is_some(),
                "{}",
                c.id
            );
        }
        if c.category == Category::Simulation {
            assert_eq!(c.evidence, Evidence::Simulation, "{}", c.id);
        } else {
            assert_eq!(c.evidence, Evidence::Rule, "{}", c.id);
        }
    }
    assert_eq!(report.coverage.len(), 4);
    for coverage in &report.coverage {
        assert!(!coverage.supported.is_empty() && !coverage.not_supported.is_empty());
        assert!(!coverage.needs.is_empty());
    }
    let json = serde_json::to_value(report).unwrap();
    let back: Report = serde_json::from_value(json).unwrap();
    assert_eq!(&back, report);
}

#[test]
fn a_power_board_reports_value_limit_and_margin_for_its_regulator() {
    let report = report_for(&fixture("power_board.synth"), Simulation::NoTestbench, None);
    well_formed(&report);
    assert_eq!(report.design.name, "power_board");
    assert_eq!(report.design.revision.as_deref(), Some("A"));

    // 100 mA for the MCU plus (3.3 - 2.0) V / 1 kohm for the LED.
    let load = 0.1 + 1.3 / 1000.0;
    let current = check(&report, "Regulator load current", "U1");
    assert_eq!(current.state, State::Pass);
    assert!((current.value.unwrap() - load).abs() < 1e-6);
    assert_eq!(current.limit, Some(0.64));
    assert!(current.location.is_some_and(|l| l.line_start > 1));

    let heat = check(&report, "Regulator heat", "U1");
    assert_eq!(heat.state, State::Pass);
    assert!((heat.value.unwrap() - (12.0 - 3.3) * load).abs() < 1e-5);
    assert_eq!(
        heat.source.datasheet.as_ref().unwrap().field,
        "max_power_mw"
    );

    // A fuse, a TVS behind it and a series Schottky.
    assert_eq!(check(&report, "ESD protection", "J1").state, State::Pass);
    let polarity = check(&report, "Reverse-polarity protection", "J1");
    assert_eq!(polarity.state, State::Pass);
    assert!(polarity.detail.contains("D2 (SS36, a series diode)"));

    // 12 V on a 25 V X7R is 48 %: inside the 50 % rule by 0.5 V.
    let c1 = check(&report, "Ceramic capacitor voltage", "C1");
    assert_eq!(
        (c1.state, c1.value, c1.limit, c1.margin),
        (State::Pass, Some(12.0), Some(12.5), Some(0.5))
    );

    // The thermal estimate of synth validate is carried as a warning to judge.
    let thermal = report
        .checks
        .iter()
        .find(|c| c.source.code.as_deref() == Some("W-SYNTH-THERMAL-001"))
        .expect("the junction estimate");
    assert_eq!(thermal.state, State::Unknown);

    // The board has no reset pull-up and no programming header: synth
    // validate refuses it, so the report does too, as ERC findings.
    for code in ["E-SYNTH-RESET-001", "E-SYNTH-PROG-001"] {
        let finding = report
            .checks
            .iter()
            .find(|c| c.source.code.as_deref() == Some(code))
            .unwrap_or_else(|| panic!("{code} is carried"));
        assert_eq!(
            (finding.state, finding.title.as_str()),
            (State::Fail, "ERC finding")
        );
    }
    assert_eq!(report.state, ReportState::Issues);
}

#[test]
fn an_mcu_and_sensor_board_names_the_data_it_lacks() {
    let report = report_for(
        &root().join("examples/sensor_logger/sensor_logger.synth"),
        Simulation::NoTestbench,
        None,
    );
    well_formed(&report);
    // The regulator's input is the USB VBUS rail, 5 V by inference: said so.
    let input = check(&report, "Regulator input voltage", "U1");
    assert_eq!((input.state, input.value), (State::Pass, Some(5.0)));
    assert!(
        input
            .assumptions
            .iter()
            .any(|a| a.contains("which Synth infers"))
    );
    // No capacitor has a voltage rating in the source.
    let c1 = check(&report, "Ceramic capacitor voltage", "C1");
    assert_eq!(c1.state, State::Unknown);
    assert!(c1.missing[0].contains("voltage \"10V\""));
    // The USB data lines have their ESD parts; VBUS and CC do not.
    let esd = check(&report, "ESD protection", "J1");
    assert_eq!(esd.state, State::Fail);
    assert!(esd.detail.contains("(D1)") && esd.detail.contains("(D2)"));
    assert_eq!(report.state, ReportState::Issues);
    assert!(report.power_budget.total_w.is_none());
    assert!(!report.power_budget.missing.is_empty());
}

#[test]
fn a_mixed_signal_board_computes_its_divider_and_flags_an_overstressed_capacitor() {
    let report = report_for(
        &fixture("mixed_signal.synth"),
        Simulation::NoTestbench,
        None,
    );
    well_formed(&report);
    // 6.3 V X5R on 3.3 V is 52 %, over the 50 % rule.
    let c2 = check(&report, "Ceramic capacitor voltage", "C2");
    assert_eq!(c2.state, State::Fail);
    assert!((c2.margin.unwrap() + 0.15).abs() < 1e-9);
    // The analog rail behind the ferrite has no declared voltage.
    let c4 = check(&report, "Ceramic capacitor voltage", "C4");
    assert_eq!(c4.state, State::Unknown);
    assert!(c4.missing[0].contains("+3V3A"));
    // The sensor divider feeds only an op-amp input: its current is known.
    let r1 = check(&report, "Resistor power", "R1");
    let amps = 3.3 / 14_700.0;
    assert!((r1.value.unwrap() - amps * amps * 10_000.0).abs() < 1e-6);
    // The validate warning on C2 is carried with its code.
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.source.code.as_deref() == Some("E-SYNTH-CAP-001")
                && c.subject.component.as_deref() == Some("C2"))
    );
    assert_eq!(report.state, ReportState::Issues);
}

#[test]
fn changing_the_design_the_registry_or_the_testbench_changes_the_evidence_hash() {
    let (board, source, file) = compile(&fixture("power_board.synth"));
    let make_with = |board: &Board, source: &str, simulation: Simulation, erc: Option<FileHash>| {
        build(Inputs {
            board,
            source,
            file: &file,
            diagnostics: &[],
            simulation,
            routed: None,
            placement: BTreeMap::new(),
            registry_dirs: Vec::new(),
            erc_config: erc,
        })
        .design
    };
    let make = |board: &Board, source: &str, simulation: Simulation| {
        make_with(board, source, simulation, None)
    };
    let bench = |text: &str| Simulation::NotRun {
        testbench: file_hash(Path::new("power_board.sim.toml"), text.as_bytes()),
    };
    let base = make(&board, &source, bench("dc = 12.0"));

    // The source.
    let edited = source.replace("value \"1k\"", "value \"1.2k\"");
    let changed = make(&board, &edited, bench("dc = 12.0"));
    assert_ne!(changed.source_sha256, base.source_sha256);
    assert_ne!(changed.evidence_sha256, base.evidence_sha256);

    // A registry model: the LDO's power limit.
    let mut other = board.clone();
    let ldo = other
        .components
        .iter_mut()
        .find(|c| c.refdes == "U1")
        .unwrap();
    ldo.part
        .as_mut()
        .unwrap()
        .operating_conditions
        .as_mut()
        .unwrap()
        .max_power_mw = Some(1000.0);
    let changed = make(&other, &source, bench("dc = 12.0"));
    assert_eq!(changed.source_sha256, base.source_sha256);
    assert_ne!(changed.registry_sha256, base.registry_sha256);
    let ams = |d: &synth_electrical::Design| {
        d.parts
            .iter()
            .find(|p| p.part == "ams1117_3v3")
            .unwrap()
            .sha256
            .clone()
    };
    assert_ne!(ams(&changed), ams(&base));
    assert_ne!(changed.evidence_sha256, base.evidence_sha256);

    // The testbench.
    let changed = make(&board, &source, bench("dc = 11.0"));
    assert_ne!(changed.testbench, base.testbench);
    assert_ne!(changed.evidence_sha256, base.evidence_sha256);

    // The ERC configuration the findings were run with.
    let erc = |text: &str| {
        Some(file_hash(
            Path::new("power_board.synth.erc.toml"),
            text.as_bytes(),
        ))
    };
    let with_erc = make_with(&board, &source, bench("dc = 12.0"), erc("[rules]\n"));
    assert_eq!(
        with_erc.erc_config.as_ref().unwrap().path,
        "power_board.synth.erc.toml"
    );
    assert_ne!(with_erc.evidence_sha256, base.evidence_sha256);
    let other_erc = make_with(&board, &source, bench("dc = 12.0"), erc("[rules]\nx = 1\n"));
    assert_ne!(other_erc.evidence_sha256, with_erc.evidence_sha256);

    // Nothing changed: the same hashes.
    assert_eq!(make(&board, &source, bench("dc = 12.0")), base);
}

#[test]
fn the_evidence_hash_covers_the_compiler_version() {
    let (board, source, file) = compile(&fixture("power_board.synth"));
    let design = build(Inputs {
        board: &board,
        source: &source,
        file: &file,
        diagnostics: &[],
        simulation: Simulation::NoTestbench,
        routed: None,
        placement: BTreeMap::new(),
        registry_dirs: Vec::new(),
        erc_config: None,
    })
    .design;
    let mut all = format!(
        "compiler {}\nsource {}\nnetlist {}\nregistry {}\n",
        env!("CARGO_PKG_VERSION"),
        design.source_sha256,
        design.netlist_sha256,
        design.registry_sha256
    );
    for model in &design.models {
        let _ = writeln!(
            all,
            "model {} {} {}",
            model.part,
            model.file,
            model.sha256.as_deref().unwrap_or("-")
        );
    }
    assert_eq!(
        design.evidence_sha256,
        synth_electrical::sha256(all.as_bytes())
    );
}

#[test]
fn a_spice_model_file_is_hashed_from_the_registry() {
    let report = report_for(&fixture("power_board.synth"), Simulation::NoTestbench, None);
    let model = report
        .design
        .models
        .iter()
        .find(|m| m.part == "ams1117_3v3")
        .expect("the LDO names a SPICE model");
    let bytes = std::fs::read(root().join("registry/parts").join(&model.file)).unwrap();
    assert_eq!(
        model.sha256.as_deref(),
        Some(synth_electrical::sha256(&bytes).as_str())
    );
}

fn testbench() -> FileHash {
    file_hash(Path::new("led.sim.toml"), b"[analysis]\nop = true\n")
}

fn measure(name: &str, value: f64, min: Option<f64>, max: Option<f64>) -> synth_sim::MeasureResult {
    synth_sim::MeasureResult {
        name: name.to_string(),
        value,
        min,
        max,
        unit: "A",
    }
}

#[test]
fn simulation_measures_are_simulation_evidence_bound_to_the_testbench() {
    let led_design = root().join("examples/led/led.synth");
    let report = report_for(
        &led_design,
        Simulation::Ran {
            testbench: testbench(),
            report: synth_sim::SimReport {
                measures: vec![
                    measure("iled", 0.0199, Some(0.019), Some(0.021)),
                    measure("ihigh", 0.03, None, Some(0.021)),
                    measure("vmid", 2.0, None, None),
                ],
                diagnostics: Vec::new(),
                coverage: synth_sim::SimCoverage {
                    modelled: vec!["R1".into(), "LED1".into()],
                    ..Default::default()
                },
            },
        },
        None,
    );
    well_formed(&report);
    let sim: Vec<_> = report
        .checks
        .iter()
        .filter(|c| c.category == Category::Simulation)
        .collect();
    assert_eq!(sim.len(), 3);
    let iled = sim.iter().find(|c| c.title == "Simulated iled").unwrap();
    assert_eq!((iled.state, iled.limit), (State::Pass, Some(0.019)));
    assert!((iled.margin.unwrap() - 0.0009).abs() < 1e-9);
    let model: &Model = iled.source.model.as_ref().unwrap();
    assert_eq!(model.sha256.as_deref(), Some(testbench().sha256.as_str()));
    let high = sim.iter().find(|c| c.title == "Simulated ihigh").unwrap();
    assert_eq!(high.state, State::Fail);
    assert!(high.margin.unwrap() < 0.0);
    let vmid = sim.iter().find(|c| c.title == "Simulated vmid").unwrap();
    assert_eq!(vmid.state, State::Unknown);
    assert_eq!(report.design.testbench, Some(testbench()));
}

#[test]
fn an_unmodelled_part_or_a_failed_run_is_unknown_and_a_testbench_not_run_too() {
    let led_design = root().join("examples/led/led.synth");
    let unmodelled = report_for(
        &led_design,
        Simulation::Ran {
            testbench: testbench(),
            report: synth_sim::SimReport {
                measures: vec![measure("iled", 0.02, Some(0.019), Some(0.021))],
                diagnostics: Vec::new(),
                coverage: synth_sim::SimCoverage {
                    unmodelled: vec!["U9".into()],
                    ..Default::default()
                },
            },
        },
        None,
    );
    let iled = unmodelled
        .checks
        .iter()
        .find(|c| c.title == "Simulated iled")
        .unwrap();
    assert_eq!(iled.state, State::Unknown);
    assert!(iled.missing[0].contains("U9"));

    let no_ngspice = report_for(
        &led_design,
        Simulation::Ran {
            testbench: testbench(),
            report: synth_sim::SimReport {
                measures: Vec::new(),
                diagnostics: vec![
                    synth_diagnostics::DiagnosticBuilder::new(
                        "E-SYNTH-SIM-001",
                        synth_diagnostics::Severity::Error,
                        "ngspice not found",
                    )
                    .build(),
                ],
                coverage: synth_sim::SimCoverage::default(),
            },
        },
        None,
    );
    let run = no_ngspice
        .checks
        .iter()
        .find(|c| c.id == "simulation:run")
        .unwrap();
    assert_eq!(run.state, State::Unknown);
    assert!(run.detail.contains("E-SYNTH-SIM-001"));

    let not_run = report_for(
        &led_design,
        Simulation::NotRun {
            testbench: testbench(),
        },
        None,
    );
    let c = not_run
        .checks
        .iter()
        .find(|c| c.id == "simulation:not-run")
        .unwrap();
    assert_eq!(
        (c.state, c.evidence),
        (State::Unknown, Evidence::Simulation)
    );
    assert!(c.missing[0].contains("--simulate"));
}

fn violation(code: &str, nets: Vec<synth_ir::NetId>) -> synth_drc::Violation {
    synth_drc::Violation {
        code: code.to_string(),
        message: format!("{code} found"),
        witness: Vec::new(),
        nets,
        components: Vec::new(),
        pos_mm: Some((1.0, 2.0)),
        suggested_override: None,
    }
}

fn hv_board() -> PathBuf {
    fixture("high_voltage.synth")
}

#[test]
fn routed_rules_fail_on_a_blocking_finding_pass_in_scope_and_stay_unknown_unrun() {
    let path = hv_board();
    let (board, _, _) = compile(&path);
    let rail = board.nets.iter().find(|n| n.name == "+48V").unwrap().id;
    let routed = |violations| {
        Some(Routed {
            board: file_hash(Path::new("hv.kicad_pcb"), b"(kicad_pcb)"),
            violations,
        })
    };

    // Without a board: the design states routed requirements, so unknown.
    let unrouted = report_for(&path, Simulation::NoTestbench, None);
    let not_run = unrouted
        .checks
        .iter()
        .find(|c| c.id == "routed:not-run")
        .unwrap();
    assert_eq!(not_run.state, State::Unknown);
    assert!(not_run.detail.contains("Trace current capacity"));
    assert!(not_run.detail.contains("Voltage clearance"));

    // A blocking ampacity finding fails, an advisory IR drop is for a person.
    let report = report_for(
        &path,
        Simulation::NoTestbench,
        routed(vec![
            violation("E-SYNTH-DRC-015", vec![rail]),
            violation("W-SYNTH-DRC-017", vec![rail]),
        ]),
    );
    well_formed(&report);
    let amp = report
        .checks
        .iter()
        .find(|c| c.source.code.as_deref() == Some("E-SYNTH-DRC-015"))
        .unwrap();
    assert_eq!((amp.state, amp.category), (State::Fail, Category::Power));
    assert_eq!(amp.subject.net.as_deref(), Some("+48V"));
    assert!(amp.assumptions[0].contains("IPC-2221"));
    let ir = report
        .checks
        .iter()
        .find(|c| c.source.code.as_deref() == Some("W-SYNTH-DRC-017"))
        .unwrap();
    assert_eq!(ir.state, State::Unknown);
    // Voltage clearance had nothing to say: it passes, as an estimate.
    let clearance = report
        .checks
        .iter()
        .find(|c| c.id == "routed:voltage-clearance")
        .unwrap();
    assert_eq!(clearance.state, State::Pass);
    assert!(
        clearance
            .assumptions
            .iter()
            .any(|a| a.contains("not a field-solver"))
    );
    assert!(report.design.board.is_some());

    // An unreadable board leaves every routed rule unknown.
    let unreadable = report_for(
        &path,
        Simulation::NoTestbench,
        routed(vec![violation("E-SYNTH-DRC-022", Vec::new())]),
    );
    let routed: Vec<_> = unreadable
        .checks
        .iter()
        .filter(|c| c.id.starts_with("routed:"))
        .collect();
    assert_eq!(routed.len(), 1);
    assert_eq!(routed[0].state, State::Unknown);
}

#[test]
fn validate_findings_fail_when_blocking_wait_for_a_person_when_warnings_and_pass_when_waived() {
    let (board, source, file) = compile(&fixture("power_board.synth"));
    let error = synth_diagnostics::DiagnosticBuilder::new(
        "E-SYNTH-POWER-010",
        synth_diagnostics::Severity::Error,
        "rail load exceeds the regulator's current limit",
    )
    .expected("at most 800mA")
    .found("900mA")
    .entity(synth_diagnostics::EntityRef::Component { id: "U1".into() })
    .build();
    let warning = synth_diagnostics::DiagnosticBuilder::new(
        "W-SYNTH-DIVIDER-001",
        synth_diagnostics::Severity::Warning,
        "divider ratio",
    )
    .build();
    let waived = synth_diagnostics::DiagnosticBuilder::new(
        "E-SYNTH-ESD-001",
        synth_diagnostics::Severity::Warning,
        "connector protection",
    )
    .waived("J1", "bench supply only")
    .build();
    let unrelated = synth_diagnostics::DiagnosticBuilder::new(
        "E-SYNTH-RESET-001",
        synth_diagnostics::Severity::Error,
        "floating reset pin",
    )
    .build();
    let usb = synth_diagnostics::DiagnosticBuilder::new(
        "W-SYNTH-USB-002",
        synth_diagnostics::Severity::Warning,
        "usb pair",
    )
    .build();
    let report = build(Inputs {
        board: &board,
        source: &source,
        file: &file,
        diagnostics: &[error, warning, waived, unrelated, usb],
        simulation: Simulation::NoTestbench,
        routed: None,
        placement: BTreeMap::new(),
        registry_dirs: Vec::new(),
        erc_config: None,
    });
    let from = |code: &str| {
        report
            .checks
            .iter()
            .find(|c| c.source.code.as_deref() == Some(code))
    };
    let budget = from("E-SYNTH-POWER-010").unwrap();
    assert_eq!(
        (budget.state, budget.category),
        (State::Fail, Category::Power)
    );
    assert_eq!(budget.subject.component.as_deref(), Some("U1"));
    assert_eq!(budget.inputs["found"], "900mA");
    assert_eq!(from("W-SYNTH-DIVIDER-001").unwrap().state, State::Unknown);
    let esd = from("E-SYNTH-ESD-001").unwrap();
    assert_eq!(esd.state, State::Pass);
    assert_eq!(esd.waived.as_ref().unwrap().reason, "bench supply only");
    // A blocking code with no entry of its own still fails, as an ERC
    // finding: a design synth validate refuses never passes here.
    let reset = from("E-SYNTH-RESET-001").unwrap();
    assert_eq!(
        (reset.state, reset.category, reset.title.as_str()),
        (State::Fail, Category::Power, "ERC finding")
    );
    let usb = from("W-SYNTH-USB-002").unwrap();
    assert_eq!(
        (usb.state, usb.category, usb.title.as_str()),
        (State::Unknown, Category::Signal, "ERC finding")
    );
    assert_eq!(report.state, ReportState::Issues);
}

#[test]
fn a_report_with_nothing_checked_is_incomplete_not_a_pass() {
    assert_eq!(Report::verdict(&[]).1, ReportState::Incomplete);
}
