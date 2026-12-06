// SPDX-License-Identifier: Apache-2.0

//! Every net in the lowered IR must reach the exported schematic with the
//! same endpoints under the same name.
//!
//! The CM4 carrier's 5 V buck once exported with `VCC_5V` shorted to `FB_5V`:
//! a net-label stub crossed a routed wire of the other net, and KiCad's
//! netlister joined them. The IR and the PCB were correct, so only a check
//! that reads the schematic's own netlist can catch it. KiCad names a net
//! after its label and puts the sheet path in front of a local label, so the
//! test compares the full name, not a suffix.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use synth_ir::Board;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn registry() -> synth_registry::Registry {
    synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("seed registry must load")
}

fn lower(source: &str, filename: &str) -> Board {
    let parsed = synth_parser::parse(source, filename.to_string());
    synth_ir::lower(
        &parsed.ast.expect("fixture must parse"),
        &registry(),
        filename,
    )
    .board
    .expect("fixture must lower")
}

/// `(refdes, pin number)` for every endpoint of every net, keyed by net name.
fn ir_endpoints(board: &Board) -> BTreeMap<String, BTreeSet<(String, String)>> {
    let mut nets = BTreeMap::new();
    for net in &board.nets {
        let mut endpoints = BTreeSet::new();
        for endpoint in &net.endpoints {
            let component = board.component(endpoint.component).expect("endpoint part");
            let pin = component
                .part
                .as_ref()
                .and_then(|part| part.pins.get(endpoint.pin.0 as usize))
                .expect("endpoint pin");
            endpoints.insert((component.refdes.clone(), pin.number.0.clone()));
        }
        nets.insert(net.name.clone(), endpoints);
    }
    nets
}

/// `(refdes, pin number)` for every node of every net in a `kicad-cli sch
/// export netlist --format kicadsexpr` file, keyed by the full net name.
fn netlist_endpoints(text: &str) -> BTreeMap<String, BTreeSet<(String, String)>> {
    let mut nets = BTreeMap::new();
    for block in text.split("\n\t\t(net\n").skip(1) {
        let mut name = None;
        let mut endpoints = BTreeSet::new();
        let mut refdes = None;
        for line in block.lines() {
            let line = line.trim();
            if name.is_none()
                && let Some(rest) = line.strip_prefix("(name \"")
            {
                name = Some(rest.trim_end_matches("\")").to_string());
            } else if let Some(rest) = line.strip_prefix("(ref \"") {
                refdes = Some(rest.trim_end_matches("\")").to_string());
            } else if let Some(rest) = line.strip_prefix("(pin \"")
                && let (Some(refdes), Some(rest)) = (&refdes, rest.strip_suffix("\")"))
            {
                endpoints.insert((refdes.clone(), rest.to_string()));
            }
        }
        if let Some(name) = name {
            nets.insert(name, endpoints);
        }
    }
    nets
}

/// Export `board`'s schematic and read the netlist KiCad derives from it.
/// `None` when kicad-cli is not installed, matching the other kicad-cli tests.
fn kicad_netlist(
    board: &Board,
    dir: &Path,
) -> Option<BTreeMap<String, BTreeSet<(String, String)>>> {
    let result = synth_kicad::export_schematic_only(board, &dir.join("out"), None)
        .expect("schematic export must succeed");
    let netlist = dir.join("export.net");
    let run = Command::new("kicad-cli")
        .args([
            "sch",
            "export",
            "netlist",
            "--format",
            "kicadsexpr",
            "--output",
        ])
        .arg(&netlist)
        .arg(&result.schematic_path)
        .output();
    let Ok(run) = run else {
        eprintln!("kicad-cli not installed; skipping schematic netlist parity test");
        return None;
    };
    assert!(
        run.status.success(),
        "kicad-cli sch export netlist failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let text = std::fs::read_to_string(&netlist).expect("netlist written");
    Some(netlist_endpoints(&text))
}

fn assert_nets_match(board: &Board, netlist: &BTreeMap<String, BTreeSet<(String, String)>>) {
    let expected = ir_endpoints(board);
    let mut failures = Vec::new();
    for (name, endpoints) in &expected {
        match netlist.get(name) {
            None => failures.push(format!("net `{name}` is missing; it holds {endpoints:?}")),
            Some(actual) if actual != endpoints => failures.push(format!(
                "net `{name}`: IR has {endpoints:?}, schematic has {actual:?}"
            )),
            Some(_) => {}
        }
    }
    assert!(
        failures.is_empty(),
        "the exported schematic does not carry the IR netlist:\n{}",
        failures.join("\n")
    );
}

/// A two-rail design split across three sheets: the shape that exposed the
/// sheet-prefix drift, plus board features (a test point and a mounting hole)
/// whose BOM flag and fields parity compares against the footprint.
#[test]
fn two_rail_fixture_nets_match_the_exported_schematic() {
    let source = include_str!("fixtures/two_rail_pair.synth");
    let board = lower(source, "two_rail_pair.synth");
    let dir = tempfile::tempdir().unwrap();
    let Some(netlist) = kicad_netlist(&board, dir.path()) else {
        return;
    };
    assert_nets_match(&board, &netlist);
}

/// KiCad's `--schematic-parity` compares the PCB against the schematic's
/// netlist. Every named net must match after the sheet prefix, and every
/// symbol field and BOM flag must match the footprint. The only items left are
/// no-connect pins, which KiCad names `unconnected-…` in the netlist while
/// their PCB pads carry no net; those are not cross-net conflicts.
#[test]
fn two_rail_fixture_has_no_schematic_parity_conflicts() {
    let source = include_str!("fixtures/two_rail_pair.synth");
    let board = lower(source, "two_rail_pair.synth");
    let dir = tempfile::tempdir().unwrap();
    let export = synth_kicad::export(&board, dir.path()).expect("full export");
    let report = dir.path().join("drc.json");
    let run = Command::new("kicad-cli")
        .args([
            "pcb",
            "drc",
            "--format",
            "json",
            "--severity-all",
            "--refill-zones",
            "--schematic-parity",
            "--output",
        ])
        .arg(&report)
        .arg(&export.pcb_path)
        .output();
    let Ok(run) = run else {
        eprintln!("kicad-cli not installed; skipping schematic parity test");
        return;
    };
    assert!(
        run.status.success(),
        "kicad-cli pcb drc failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    // The key must exist: a report without it means parity did not run, and an
    // empty default would pass the test without checking anything.
    let items = json["schematic_parity"]
        .as_array()
        .expect("the DRC report carries a `schematic_parity` list when parity ran")
        .clone();
    let conflicts: Vec<String> = items
        .iter()
        .filter(|item| {
            let kind = item["type"].as_str().unwrap_or_default();
            let text = item["description"].as_str().unwrap_or_default();
            kind != "net_conflict"
                || !text.starts_with("Pad missing net given by schematic (unconnected-")
        })
        .map(|item| {
            format!(
                "{}: {}",
                item["type"].as_str().unwrap_or("?"),
                item["description"].as_str().unwrap_or("")
            )
        })
        .collect();
    assert!(
        conflicts.is_empty(),
        "parity conflicts:\n{}",
        conflicts.join("\n")
    );
}

/// The board that exposed the merge. Its 185-component layout is too slow for
/// the normal test budget, so it is ignored by default; run with `--ignored`
/// where the board is present. It is absent on main and lands with the Class D
/// qualification package, so a run there fails on the missing path instead of
/// reporting green.
#[test]
#[ignore = "185-component schematic export does not fit the test budget; run with --ignored"]
fn cm4_carrier_nets_match_the_exported_schematic() {
    let path = workspace_root().join("qualification/class-d/cm4-carrier/cm4_carrier.synth");
    let source = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{} is not present ({error}); run this test on the branch that carries the \
             Class D qualification package",
            path.display()
        )
    });
    let board = lower(&source, "cm4_carrier.synth");
    let dir = tempfile::tempdir().unwrap();
    let Some(netlist) = kicad_netlist(&board, dir.path()) else {
        return;
    };
    assert_nets_match(&board, &netlist);
}
