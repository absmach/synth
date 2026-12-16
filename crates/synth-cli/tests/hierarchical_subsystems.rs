// SPDX-License-Identifier: Apache-2.0

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCE: &str = include_str!("../../../fixtures/hierarchy/hierarchical_io.synth");
type Pins = BTreeSet<(String, String)>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn lower(source: &str) -> synth_ir::LowerResult {
    let parsed = synth_parser::parse(source, "hierarchical_io.synth");
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let registry = synth_registry::load_dir(&root().join("registry/parts")).unwrap();
    synth_ir::lower(&parsed.ast.unwrap(), &registry, "hierarchical_io.synth")
}

fn board(source: &str) -> synth_ir::Board {
    let lowered = lower(source);
    assert!(
        !lowered.diagnostics.iter().any(|d| d.severity.is_blocking()),
        "{:?}",
        lowered.diagnostics
    );
    lowered.board.unwrap()
}

fn net_sets(board: &synth_ir::Board) -> BTreeMap<String, Pins> {
    board
        .nets
        .iter()
        .map(|net| {
            let pins = net
                .endpoints
                .iter()
                .map(|e| {
                    let component = &board.components[e.component.0 as usize];
                    let pin = &component.part.as_ref().unwrap().pins[e.pin.0 as usize];
                    (component.refdes.clone(), pin.number.0.clone())
                })
                .collect();
            (net.name.clone(), pins)
        })
        .collect()
}

fn normalized(sets: impl IntoIterator<Item = Pins>) -> BTreeSet<Pins> {
    sets.into_iter().filter(|pins| !pins.is_empty()).collect()
}

#[test]
fn hierarchy_is_stable_and_faults_name_the_instance() {
    let original = board(SOURCE);
    assert_eq!(original.no_connects.len(), 6);
    assert_eq!(original.diff_pairs.len(), 2);
    let refs: BTreeMap<_, _> = original
        .modules
        .iter()
        .flat_map(|m| m.references.iter().map(|(a, b)| (a.clone(), b.clone())))
        .collect();
    assert_eq!(refs["A.INNER.R1"], "A_INNER_R1");
    assert_eq!(refs["B.INNER.R1"], "B_INNER_R1");
    let start = SOURCE.find("  use \"Channel\" as A").unwrap();
    let middle = SOURCE.find("  use \"Channel\" as B").unwrap();
    let end = SOURCE.rfind('}').unwrap();
    let reordered = format!(
        "{}{}{}{}",
        &SOURCE[..start],
        &SOURCE[middle..end],
        &SOURCE[start..middle],
        &SOURCE[end..]
    );
    assert_eq!(net_sets(&original), net_sets(&board(&reordered)));
    let reordered_wires = SOURCE.replace("    connect R5.p1 -> R6.p1\n", "").replace(
        "    connect R1.p1 -> data.l0",
        "    connect R5.p1 -> R6.p1\n    connect R1.p1 -> data.l0",
    );
    assert_eq!(net_sets(&original), net_sets(&board(&reordered_wires)));

    let unused_lane = SOURCE.replace("    connect R1.p2 -> data.l1", "");
    assert!(
        lower(&unused_lane)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-013"
                && d.found.as_deref().unwrap_or("").contains("A.INNER.data.l1"))
    );
    let mutations = [
        (
            SOURCE.replace("p -> \"B_TX_P\"", "p -> \"A_TX_N\""),
            "E-SYNTH-MODULE-011",
            "B",
        ),
        (
            SOURCE.replace("bus \"DATA\" (l0, l1)", "bus \"DATA\" (l0)"),
            "E-SYNTH-MODULE-013",
            "A",
        ),
        (
            SOURCE.replace("vdd -> \"VDD\"", "vdd -> \"GND\""),
            "E-SYNTH-MODULE-011",
            "A",
        ),
    ];
    for (source, code, path) in mutations {
        let result = lower(&source);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == code && d.found.as_deref().unwrap_or("").contains(path)),
            "{code} {path}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn recursive_and_duplicate_bindings_are_rejected() {
    let cycle = r#"board "cycle" {
      module "Loop" () { use "Loop" as AGAIN {} }
      use "Loop" as ROOT {}
    }"#;
    assert!(
        lower(cycle)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-005")
    );
    let duplicate = SOURCE.replace("data -> \"DATA\"", "data -> \"DATA\"\n    data -> \"DATA\"");
    assert!(
        lower(&duplicate)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-012")
    );
}

#[test]
fn exported_schematic_and_pcb_match_elaboration() {
    let board = board(SOURCE);
    let expected = normalized(net_sets(&board).into_values());
    let dir = std::env::temp_dir().join(format!("synth_hierarchy_export_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sch = synth_kicad::export_schematic_only(&board, &dir, None).unwrap();
    let pcb = synth_kicad::export_pcb_only(&board, &dir, &synth_kicad::Sidecars::default(), false)
        .unwrap();
    let pcb_text = std::fs::read_to_string(pcb.pcb_path).unwrap();
    let parsed = synth_drc::pcb_read::PcbBoard::parse(&pcb_text).unwrap();
    let mut pcb_nets: BTreeMap<u32, Pins> = BTreeMap::new();
    for pad in parsed.pads() {
        if let Some(net) = pad.net.filter(|n| *n != 0) {
            pcb_nets
                .entry(net)
                .or_default()
                .insert((pad.footprint.clone(), pad.number.clone()));
        }
    }
    assert_eq!(
        normalized(pcb_nets.into_values()),
        expected,
        "PCB net membership"
    );
    let bom = std::fs::read_to_string(dir.join("bom.csv")).unwrap();
    assert!(bom.lines().next().unwrap().ends_with(",hierarchy_path"));
    assert!(
        bom.lines()
            .any(|line| line.ends_with(",A.INNER.R1") && line.starts_with("A_INNER_R1,"))
    );
    for component in &board.components {
        assert!(
            bom.contains(&component.refdes),
            "missing {} in BOM",
            component.refdes
        );
    }
    // Independent KiCad readback is available in the KiCad qualification job.
    match Command::new("kicad-cli")
        .args(["sch", "export", "netlist", "-o"])
        .arg(dir.join("readback.net"))
        .arg(&sch.schematic_path)
        .output()
    {
        Ok(output) => {
            assert!(output.status.success(), "{output:?}");
            let text = std::fs::read_to_string(dir.join("readback.net")).unwrap();
            let tree = synth_drc::pcb_read::parse_sexpr(&text).unwrap();
            let nets = tree.find("nets").unwrap();
            let mut actual = Vec::new();
            for net in nets.find_all("net") {
                let pins = net
                    .find_all("node")
                    .map(|node| {
                        (
                            node.child_atom("ref").unwrap().to_string(),
                            node.child_atom("pin").unwrap().to_string(),
                        )
                    })
                    .collect();
                actual.push(pins);
            }
            // KiCad represents explicit no-connects as singleton nets.
            let no_connects: Pins = board
                .no_connects
                .iter()
                .map(|nc| {
                    let component = board
                        .components
                        .iter()
                        .find(|c| c.refdes == nc.refdes)
                        .unwrap();
                    let (_, pin) = component.find_pin(&nc.pin).unwrap();
                    (nc.refdes.clone(), pin.number.0.clone())
                })
                .collect();
            actual.retain(|pins: &Pins| !(pins.len() == 1 && pins.is_subset(&no_connects)));
            assert_eq!(
                normalized(actual),
                expected,
                "KiCad schematic net membership"
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("kicad-cli unavailable; independent schematic readback skipped");
        }
        Err(error) => panic!("kicad-cli: {error}"),
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn drivers_parameters_and_individual_lanes_are_checked() {
    let drivers = r#"board "drivers" {
      module "Clock" (clk: "clock_out") {
        component R1: resistor "r_generic_0603"
        connect R1.p1 -> clk
        no_connect R1.p2
      }
      use "Clock" as LEFT { clk -> "CLK" }
      use "Clock" as RIGHT { clk -> "CLK" }
    }"#;
    let result = lower(drivers);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-011"
                && d.found.as_deref().unwrap_or("").contains("LEFT.clk")
                && d.found.as_deref().unwrap_or("").contains("RIGHT.clk"))
    );

    let params = r#"board "params" {
      module "Load" () {
        param r: resistance = 10kohm
        component R1: resistor "r_generic_0603" value $r
      }
      use "Load" as A (r = 3v) {}
    }"#;
    assert!(
        lower(params)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-014")
    );

    let short = SOURCE.replace(
        "data -> \"DATA\"",
        "data.l0 -> \"DATA.l0\"\n    data.l1 -> \"DATA.l0\"",
    );
    assert!(
        lower(&short)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-011")
    );
}

#[test]
fn shared_rails_straps_and_legacy_global_names_remain_compatible() {
    let source = r#"board "straps" {
      layers 2
      module "Device" (vdd: "power@VDD", vio: "power@VDD", en: input, rst: input, gnd: ground) {
        param gain: gain = 10kohm
        component R1: resistor "r_generic_0603" value $gain
        component R2: resistor "r_generic_0603"
        connect R1.p1 -> vdd
        connect R2.p1 -> vio
        connect R1.p1 -> en
        connect R2.p2 -> rst
        connect R2.p2 -> gnd
        connect R1.p2 -> "GND"
      }
      component J1: resistor "r_generic_0603"
      connect J1.p1 -> "GND"
      use "Device" as A {
        vdd -> "VIN"
        vio -> "VIN"
        en -> "VIN"
        rst -> "GND"
        gnd -> "GND"
      }
    }"#;
    let design = board(source);
    let nets = net_sets(&design);
    assert!(nets["GND"].contains(&("A_R1".into(), "2".into())));
    assert!(nets["GND"].contains(&("J1".into(), "1".into())));
    assert!(nets["VIN"].contains(&("A_R1".into(), "1".into())));
    assert!(!nets.contains_key("A_GND"));

    let driven = source.replace("en: input", "en: output");
    assert!(
        lower(&driven)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-011")
    );

    let bidirectional = source.replace("en: input", "en: bidirectional");
    assert!(
        lower(&bidirectional)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-011")
    );

    let supply_short = r#"board "supply_short" {
      module "Regulator" (vin: power, vout: power) {}
      use "Regulator" as U { vin -> "5V" vout -> "5V" }
    }"#;
    assert!(
        lower(supply_short)
            .diagnostics
            .iter()
            .any(|d| d.code == "E-SYNTH-MODULE-011")
    );
}

#[test]
fn hierarchical_expansion_has_a_total_instance_limit() {
    let mut source = String::from("board \"expansion_limit\" {\n");
    for level in 0..14 {
        writeln!(
            source,
            "module \"M{level}\" () {{ use \"M{}\" as L {{}} use \"M{}\" as R {{}} }}",
            level + 1,
            level + 1
        )
        .unwrap();
    }
    source.push_str("module \"M14\" () {}\nuse \"M0\" as ROOT {}\n}");

    let diagnostics = lower(&source).diagnostics;
    assert_eq!(
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "E-SYNTH-MODULE-015")
            .count(),
        1
    );
}
