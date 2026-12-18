// SPDX-License-Identifier: Apache-2.0

//! The SYN-407 CM4 carrier carries four mounting holes, one in each corner
//! of the exported board, and the CM4 pin map is the one in the board source.
//!
//! `synth place` ignores the placement sidecar, so the mounting-hole test
//! reads the exported PCB, where the sidecar and the fitted outline are both
//! applied. The net checks read the IR, which is the netlist the PCB is built
//! from.
//!
//! The simulation checks run the real `synth sim` on the board's UVLO
//! testbench; they skip with a message when ngspice is not installed.

#![cfg(unix)]

mod stub_router;

#[path = "../../synth-sim/tests/support/real_ngspice.rs"]
mod real_ngspice;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};

/// `mounting_hole_m2_5` is a 2.5 mm NPTH, so its edge is 1.25 mm from its centre.
const HOLE_RADIUS_MM: f64 = 1.25;
/// Least hole-edge-to-Edge.Cuts room a hole may keep.
const MIN_RIM_MM: f64 = 1.5;

fn pairs_after(text: &str, key: &str) -> Vec<(f64, f64)> {
    text.match_indices(key)
        .filter_map(|(at, _)| {
            let rest = text[at + key.len()..].split(')').next()?;
            let mut values = rest.split_whitespace().map(str::parse::<f64>);
            Some((values.next()?.ok()?, values.next()?.ok()?))
        })
        .collect()
}

#[test]
#[ignore = "the 178-component schematic export does not finish in the test budget; run with --ignored on a fast machine"]
fn mounting_holes_sit_one_per_corner_and_keep_a_rim_inside_edge_cuts() {
    let dir = std::env::temp_dir().join(format!("synth_cm4_board_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let router = stub_router::install(&dir);

    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../qualification/class-d/cm4-carrier/cm4_carrier.synth"
    );
    let out = dir.join("out");
    // The stub's copper does not pass DRC, so the export exits non-zero. The
    // unrouted placement is still written, and that is what this reads.
    stub_router::registry_isolation::synth()
        .args(["export-kicad", source, "--router", "free-routing", "--out"])
        .arg(&out)
        .envs(router.envs())
        .output()
        .expect("run synth export-kicad");
    let text =
        std::fs::read_to_string(out.join("cm4_carrier.synth.kicad_pcb")).expect("unrouted PCB");

    // Edge.Cuts is four lines, so the extremes of their ends are the box.
    let mut points = Vec::new();
    for block in text.split("(gr_line").skip(1) {
        let (ends, layer) = block.split_once("(layer").expect("gr_line has a layer");
        if layer.trim_start().starts_with("\"Edge.Cuts\"") {
            points.extend(pairs_after(ends, "(start"));
            points.extend(pairs_after(ends, "(end"));
        }
    }
    assert!(!points.is_empty(), "the PCB has an Edge.Cuts outline");
    let min_x = points.iter().map(|p| p.0).fold(f64::MAX, f64::min);
    let max_x = points.iter().map(|p| p.0).fold(f64::MIN, f64::max);
    let min_y = points.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    let max_y = points.iter().map(|p| p.1).fold(f64::MIN, f64::max);

    let mut corners = Vec::new();
    for footprint in text.split("\n\t(footprint").skip(1) {
        if !footprint.contains("\"MountingHole:") {
            continue;
        }
        let (x, y) = pairs_after(footprint, "(at")[0];
        for (rim, side) in [
            (x - HOLE_RADIUS_MM - min_x, "left"),
            (max_x - (x + HOLE_RADIUS_MM), "right"),
            (y - HOLE_RADIUS_MM - min_y, "top"),
            (max_y - (y + HOLE_RADIUS_MM), "bottom"),
        ] {
            assert!(
                rim >= MIN_RIM_MM,
                "the hole at ({x}, {y}) has a {rim:.2} mm {side} rim; Edge.Cuts must stay off it"
            );
        }
        corners.push((x < min_x.midpoint(max_x), y < min_y.midpoint(max_y)));
    }
    assert_eq!(corners.len(), 4, "expected four mounting holes");
    corners.sort_unstable();
    corners.dedup();
    assert_eq!(corners.len(), 4, "holes must cover all four quadrants");
}

const SOURCE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../qualification/class-d/cm4-carrier/cm4_carrier.synth"
);

/// The name of the net that `pin_name` of `refdes` sits on.
fn net_of(ir: &serde_json::Value, refdes: &str, pin_name: &str) -> String {
    net_of_opt(ir, refdes, pin_name).unwrap_or_else(|| panic!("{refdes}.{pin_name} is on a net"))
}

fn net_of_opt(ir: &serde_json::Value, refdes: &str, pin_name: &str) -> Option<String> {
    let component = ir["components"]
        .as_array()?
        .iter()
        .find(|c| c["refdes"] == refdes)?;
    let pin = component["part"]["pins"]
        .as_array()?
        .iter()
        .position(|p| p["name"] == pin_name)?;
    ir["nets"]
        .as_array()?
        .iter()
        .find(|n| {
            n["endpoints"]
                .as_array()
                .expect("endpoints")
                .iter()
                .any(|e| e["component"] == component["id"] && e["pin"].as_u64() == Some(pin as u64))
        })
        .and_then(|n| n["name"].as_str())
        .map(str::to_string)
}

/// Check the subsystem graph from the carrier brief independently of the
/// source's own diagnostics. These anchors come from the Compute Module 4
/// datasheet pin table and the named interface parts on the schematic.
fn graph_findings(ir: &serde_json::Value) -> Vec<String> {
    let mut findings = Vec::new();
    for (refdes, part_id) in [
        ("J_CM4A", "hirose_df40c_100ds_0v4_51"),
        ("J_CM4B", "hirose_df40c_100ds_0v4_51_b"),
        ("U1", "lmr33640"),
        ("U2", "lmr38010"),
        ("U4", "usb2514b"),
        ("J_ETH", "rj45_ude_rb1_125b8g1a"),
        ("J_HDMI", "hdmi_a_receptacle"),
        ("J_USB1", "usb_a_stacked_cui_uj2_adh_th"),
        ("J_USB2", "usb_a_stacked_cui_uj2_adh_th"),
        ("J_SD", "microsd_molex_47219_2001"),
        ("J_CAM", "ffc_22p_hirose_fh12_22s_0_5sh"),
        ("J_DSI", "ffc_22p_hirose_fh12_22s_0_5sh"),
        ("U12", "pcf85063atl"),
    ] {
        let present = ir["components"].as_array().is_some_and(|components| {
            components.iter().any(|component| {
                component["refdes"] == refdes && component["part"]["id"] == part_id
            })
        });
        if !present {
            findings.push(format!(
                "required component {refdes} ({part_id}) is missing"
            ));
        }
    }

    for (net, endpoints) in [
        ("ETH0_P", [("J_CM4A", "p12"), ("J_ETH", "td1_p")]),
        ("ETH0_N", [("J_CM4A", "p10"), ("J_ETH", "td1_n")]),
        ("USB_UP_P", [("J_CM4B", "p5"), ("U4", "usbdp_up")]),
        ("USB_UP_N", [("J_CM4B", "p3"), ("U4", "usbdm_up")]),
        ("USB1_P", [("U4", "usbdp_dn1"), ("J_USB1", "d1_plus")]),
        ("USB4_N", [("U4", "usbdm_dn4"), ("J_USB2", "d2_minus")]),
        ("HDMI_D2_P", [("J_CM4B", "p70"), ("J_HDMI", "d2_p")]),
        ("HDMI_D2_N", [("J_CM4B", "p72"), ("J_HDMI", "d2_n")]),
        ("SD_CLK", [("J_CM4A", "p57"), ("J_SD", "clk")]),
        ("DSI_D0_P", [("J_CM4B", "p59"), ("J_DSI", "p3")]),
        ("RTC_OSC1", [("U12", "osci"), ("Y2", "p1")]),
        ("+5V", [("L1", "p2"), ("J_CM4A", "p77")]),
    ] {
        for (refdes, pin_name) in endpoints {
            if net_of_opt(ir, refdes, pin_name).as_deref() != Some(net) {
                findings.push(format!("{refdes}.{pin_name} is disconnected from {net}"));
            }
        }
    }
    findings
}

#[test]
fn the_complex_carrier_graph_rejects_missing_blocks_dummies_and_cut_lanes() {
    let output = stub_router::registry_isolation::synth()
        .args(["dump-ir", SOURCE])
        .output()
        .expect("run synth dump-ir");
    assert!(output.status.success(), "dump-ir failed: {output:?}");
    let ir: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON output");
    assert!(graph_findings(&ir).is_empty(), "{:?}", graph_findings(&ir));

    // The same independent graph check must catch the failure modes called
    // out by #702, even when the mutated IR would otherwise look plausible.
    let mut missing_block = ir.clone();
    missing_block["components"]
        .as_array_mut()
        .unwrap()
        .retain(|component| component["refdes"] != "U4");
    assert!(
        graph_findings(&missing_block)
            .iter()
            .any(|finding| finding.contains("U4"))
    );

    let mut dummy_part = ir.clone();
    dummy_part["components"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|component| component["refdes"] == "U4")
        .unwrap()["part"]["id"] = serde_json::Value::String("generic_dummy".into());
    assert!(
        graph_findings(&dummy_part)
            .iter()
            .any(|finding| finding.contains("usb2514b"))
    );

    let mut cut_lane = ir;
    let cm4b = cut_lane["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|component| component["refdes"] == "J_CM4B")
        .unwrap()["id"]
        .clone();
    let nets = cut_lane["nets"].as_array_mut().unwrap();
    let lane = nets
        .iter_mut()
        .find(|net| net["name"] == "HDMI_D2_P")
        .unwrap();
    let endpoints = lane["endpoints"].as_array_mut().unwrap();
    endpoints.retain(|endpoint| endpoint["component"] != cm4b || endpoint["pin"] != 69);
    assert!(
        graph_findings(&cut_lane)
            .iter()
            .any(|finding| finding.contains("J_CM4B.p70"))
    );
}

#[test]
fn the_cm4_pin_map_matches_the_datasheet_tables() {
    let output = stub_router::registry_isolation::synth()
        .args(["dump-ir", SOURCE])
        .output()
        .expect("run synth dump-ir");
    assert!(output.status.success(), "dump-ir failed: {output:?}");
    let ir: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON output");

    // Table 6: +5V pins 77, 79, 81, 83, 85, 87; GND pins on both connectors.
    for pin in ["p77", "p79", "p81", "p83", "p85", "p87"] {
        assert_eq!(net_of(&ir, "J_CM4A", pin), "+5V", "J_CM4A.{pin}");
    }
    for pin in [
        "p1", "p2", "p7", "p8", "p13", "p14", "p22", "p23", "p32", "p33",
    ] {
        assert_eq!(net_of(&ir, "J_CM4A", pin), "GND", "J_CM4A.{pin}");
    }
    for pin in ["p7", "p8", "p13", "p14", "p19", "p20", "p25", "p26"] {
        assert_eq!(net_of(&ir, "J_CM4B", pin), "GND", "J_CM4B.{pin}");
    }

    // Table 6: Ethernet pair 0 is pins 12/10, pair 1 is 4/6.
    assert_eq!(net_of(&ir, "J_CM4A", "p12"), "ETH0_P");
    assert_eq!(net_of(&ir, "J_CM4A", "p10"), "ETH0_N");
    assert_eq!(net_of(&ir, "J_CM4A", "p4"), "ETH1_P");
    assert_eq!(net_of(&ir, "J_CM4A", "p6"), "ETH1_N");

    // Table 6: USB is pins 105/103 on the second connector (J_CM4B pads 5/3).
    assert_eq!(net_of(&ir, "J_CM4B", "p5"), "USB_UP_P");
    assert_eq!(net_of(&ir, "J_CM4B", "p3"), "USB_UP_N");

    // Table 6: HDMI0 TMDS2 is pins 170/172 (J_CM4B pads 70/72).
    assert_eq!(net_of(&ir, "J_CM4B", "p70"), "HDMI_D2_P");
    assert_eq!(net_of(&ir, "J_CM4B", "p72"), "HDMI_D2_N");

    // Table 6: SD_CLK 57, SD_CMD 62, SD_DAT0 63.
    assert_eq!(net_of(&ir, "J_CM4A", "p57"), "SD_CLK");
    assert_eq!(net_of(&ir, "J_CM4A", "p62"), "SD_CMD");
    assert_eq!(net_of(&ir, "J_CM4A", "p63"), "SD_DAT0");
}

#[test]
fn the_gpio_header_is_the_raspberry_pi_40_pin_map() {
    let output = stub_router::registry_isolation::synth()
        .args(["dump-ir", SOURCE])
        .output()
        .expect("run synth dump-ir");
    assert!(output.status.success(), "dump-ir failed: {output:?}");
    let ir: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON output");

    // Physical pin 1/17 are 3V3, 2/4 are 5V, 6/9/14/20/25/30/34/39 are GND.
    assert_eq!(net_of(&ir, "J_GPIO1", "p1"), "+3V3");
    assert_eq!(net_of(&ir, "J_GPIO1", "p9"), "+3V3");
    assert_eq!(net_of(&ir, "J_GPIO2", "p1"), "+5V");
    assert_eq!(net_of(&ir, "J_GPIO2", "p2"), "+5V");
    for (refdes, pin) in [
        ("J_GPIO1", "p5"),
        ("J_GPIO1", "p13"),
        ("J_GPIO1", "p20"),
        ("J_GPIO2", "p3"),
        ("J_GPIO2", "p7"),
        ("J_GPIO2", "p10"),
        ("J_GPIO2", "p15"),
        ("J_GPIO2", "p17"),
    ] {
        assert_eq!(net_of(&ir, refdes, pin), "GND", "{refdes}.{pin}");
    }

    // Physical pin 3 is GPIO2 (CM4 pin 58) and pin 40 is GPIO21 (CM4 pin 25).
    assert_eq!(net_of(&ir, "J_GPIO1", "p2"), "GPIO2");
    assert_eq!(net_of(&ir, "J_CM4A", "p58"), "GPIO2");
    assert_eq!(net_of(&ir, "J_GPIO2", "p20"), "GPIO21");
    assert_eq!(net_of(&ir, "J_CM4A", "p25"), "GPIO21");

    // Physical pin 37 is GPIO26, shared with the RTC interrupt.
    assert_eq!(net_of(&ir, "J_GPIO1", "p19"), "GPIO26");
    assert_eq!(net_of(&ir, "J_CM4A", "p24"), "GPIO26");
    assert_eq!(net_of(&ir, "U12", "int"), "GPIO26");
}

#[test]
fn the_qualification_review_defects_stay_fixed() {
    let output = stub_router::registry_isolation::synth()
        .args(["dump-ir", SOURCE])
        .output()
        .expect("run synth dump-ir");
    assert!(output.status.success(), "dump-ir failed: {output:?}");
    let ir: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON output");

    // Reverse polarity: drain on the fused input, source on the protected rail,
    // gate returned to ground through R_G1.
    assert_eq!(net_of(&ir, "Q1", "d"), "VIN_FUSED");
    assert_eq!(net_of(&ir, "Q1", "s"), "VIN_PROT");
    assert_eq!(net_of(&ir, "R_G1", "p1"), "GND");
    assert_eq!(net_of(&ir, "Q1", "g"), net_of(&ir, "R_G1", "p2"));
    // Gate clamp: D_G1 zener from the gate (anode) to the protected rail (cathode).
    assert_eq!(net_of(&ir, "D_G1", "anode"), net_of(&ir, "Q1", "g"));
    assert_eq!(net_of(&ir, "D_G1", "cathode"), "VIN_PROT");
    // Feed-forward capacitors sit across the top feedback resistors.
    assert_eq!(net_of(&ir, "C_FF", "p2"), "+5V");
    assert_eq!(net_of(&ir, "C_FF2", "p2"), "+3V3");
    // GPIO_VREF is selected from the module's own rails.
    assert_eq!(net_of(&ir, "J_VREF", "p1"), "CM4_3V3");
    assert_eq!(net_of(&ir, "J_VREF", "p3"), "CM4_1V8");
    // The 1.8 V stage is gone.
    assert!(
        ir["components"]
            .as_array()
            .expect("components")
            .iter()
            .all(|c| c["refdes"] != "U3"),
        "U3 was removed with the 1.8 V stage"
    );
    // Port switches limit current and report to the hub.
    for (n, u) in [(1, "U5"), (2, "U6"), (3, "U7"), (4, "U8")] {
        assert_eq!(net_of(&ir, u, "fault"), format!("HUB_OCS{n}"));
        assert_eq!(net_of(&ir, u, "en"), format!("USB_ON{n}"));
    }
    assert_eq!(net_of(&ir, "U10", "en"), "HDMI_5V_EN");
    assert_eq!(net_of(&ir, "R_HDMI_EN", "p1"), "+3V3");
}

/// `--pcb-only` writes the PCB side without running the schematic layout.
/// This is the escape hatch for boards whose schematic layout is too slow to
/// reach the copper: the placement sidecar is loaded directly and the PCB is
/// written before the router runs.
#[test]
fn pcb_only_export_writes_the_pcb_without_a_schematic() {
    let dir = std::env::temp_dir().join(format!("synth_cm4_pcb_only_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let router = stub_router::install(&dir);

    let out = dir.join("out");
    stub_router::registry_isolation::synth()
        .args([
            "export-kicad",
            SOURCE,
            "--out",
            out.to_str().expect("utf-8 path"),
            "--pcb-only",
            "--allow-incomplete",
            "--router",
            "kicad-routing-tools",
        ])
        .envs(router.envs())
        .output()
        .expect("run synth export-kicad --pcb-only");

    assert!(
        out.join("cm4_carrier.kicad_pcb").is_file(),
        "the PCB is written without the schematic layout"
    );
    assert!(
        !out.join("cm4_carrier.kicad_sch").exists(),
        "--pcb-only must not write a schematic"
    );
}

/// Every Synth ERC diagnostic on the carrier, as `(severity, code, count)`.
///
/// Each code was triaged as benign, a tool limitation or human sign-off when
/// this set was pinned. A new code, a changed count or an error-severity
/// finding fails the test, so the triage cannot go stale without someone
/// deciding what the new warning means.
const ERC_TRIAGE: &[(&str, &str, usize)] = &[
    ("info", "W-SYNTH-BOARD-004", 1),
    ("info", "W-SYNTH-PLACE-004", 1),
    ("warning", "E-SYNTH-CONNECT-009", 3),
    // R_HDMI_SDA.p2 and R_HDMI_SCL.p2 are on no net: the connector-side DDC
    // pull-ups go nowhere. A board defect for the CM4 owners to fix, recorded
    // here so it cannot go unseen.
    ("warning", "E-SYNTH-CONNECT-010", 2),
    ("warning", "E-SYNTH-KG-001", 2),
    ("warning", "E-SYNTH-POWER-004", 2),
    ("warning", "E-SYNTH-SCHEM-001", 4),
    ("warning", "E-SYNTH-SCHEM-003", 12),
    ("warning", "E-SYNTH-SCHEM-004", 2),
    ("warning", "E-SYNTH-SCHEM-005", 1),
    ("warning", "W-SYNTH-ANOMALY-001", 1),
    ("warning", "W-SYNTH-BOARD-005", 2),
    ("warning", "W-SYNTH-IMPEDANCE-001", 19),
    ("warning", "W-SYNTH-SUPPLY-002", 19),
];

/// Defects this file records as fixed. Their return fails the test even if
/// some other count drops to keep the total.
const ERC_FIXED: &[&str] = &["E-SYNTH-CONNECT-008", "E-SYNTH-POWER-015"];

/// The triage is the board's external behaviour, so the test reads the CLI's
/// JSON diagnostics. `synth validate` on the 185-component carrier takes
/// minutes, so it is ignored for a quick local run and CI runs it alone.
#[test]
#[ignore = "synth validate on the 185-component carrier takes minutes; CI runs it"]
fn the_synth_erc_triage_is_pinned() {
    let scratch = SimScratch::new("erc-triage");
    let xdg = scratch.join("xdg");
    std::fs::create_dir_all(&xdg).expect("xdg dir");
    let output = stub_router::registry_isolation::synth()
        .args(["validate", "--format", "json", SOURCE])
        .env("XDG_DATA_HOME", &xdg)
        .output()
        .expect("run synth validate");
    let (stdout, stderr) = text(&output);
    assert!(
        output.status.success(),
        "synth validate must exit clean\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let report: serde_json::Value =
        serde_json::from_str(&stdout).expect("synth validate --format json prints JSON");
    let diagnostics = report["diagnostics"]
        .as_array()
        .expect("the report has a diagnostics array");

    let mut found = BTreeMap::new();
    for diagnostic in diagnostics {
        let severity = diagnostic["severity"]
            .as_str()
            .expect("every diagnostic has a severity");
        let code = diagnostic["code"]
            .as_str()
            .expect("every diagnostic has a code");
        assert_ne!(
            severity,
            "error",
            "an error-severity diagnostic appeared: {code} ({})",
            diagnostic["title"].as_str().unwrap_or("no title")
        );
        *found
            .entry((severity.to_string(), code.to_string()))
            .or_insert(0) += 1;
    }

    let mut expected = BTreeMap::new();
    for (severity, code, count) in ERC_TRIAGE {
        expected.insert(((*severity).to_string(), (*code).to_string()), *count);
    }
    assert_eq!(
        found, expected,
        "the Synth ERC result moved; retriage it and update ERC_TRIAGE"
    );

    for code in ERC_FIXED {
        assert!(
            !found.keys().any(|(_, c)| c == code),
            "fixed defect {code} is back; the fix regressed"
        );
    }
}

const SIM_SIDECAR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../qualification/class-d/cm4-carrier/cm4_carrier.sim.toml"
);

/// A scratch directory removed when the guard drops.
struct SimScratch(PathBuf);

impl SimScratch {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "synth_cm4_sim_{label}_{}_{nonce}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch dir");
        Self(path)
    }
}

impl std::ops::Deref for SimScratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for SimScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run `synth sim` on `design` with an empty XDG data home, so a user registry
/// cannot shadow the checkout's parts.
fn run_sim(scratch: &Path, design: &Path) -> Output {
    let xdg = scratch.join("xdg");
    std::fs::create_dir_all(&xdg).expect("xdg dir");
    let mut command = stub_router::registry_isolation::synth();
    command.args(["sim"]).arg(design).env("XDG_DATA_HOME", &xdg);
    if let Some(ngspice) = real_ngspice::real_ngspice() {
        command.env("NGSPICE", ngspice);
    }
    command.output().expect("run synth sim")
}

fn text(output: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The board's resistor networks: at the 9.0 V turn-on input the UVLO midpoint
/// sits inside the LMR33640 rising-threshold window, at the 8.3 V turn-off input
/// at the falling threshold; each feedback divider lands inside its regulator's
/// VFB window; and with U1.pg low the PG_5V pull-down stays under the LMR38010
/// EN falling minimum.
#[test]
fn the_uvlo_divider_meets_the_lmr33640_enable_window() {
    if real_ngspice::real_ngspice().is_none() {
        eprintln!("{}", real_ngspice::SKIP_MESSAGE);
        return;
    }
    let scratch = SimScratch::new("uvlo");
    let output = run_sim(&scratch, Path::new(SOURCE));
    let (stdout, stderr) = text(&output);

    assert!(
        output.status.success(),
        "synth sim must pass on the UVLO testbench\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("PASS uvlo_on"), "stdout:\n{stdout}");
    assert!(stdout.contains("PASS uvlo_off"), "stdout:\n{stdout}");
    for measure in ["fb_5v", "fb_3v3", "pg_5v_low"] {
        assert!(
            stdout.contains(&format!("PASS {measure}")),
            "{measure} must pass; stdout:\n{stdout}"
        );
    }
    assert!(
        stdout.contains("limits_checked=5"),
        "all five measures must carry a limit; stdout:\n{stdout}"
    );
}

/// The simulated inputs are the design's turn-on (9.0 V) and turn-off (8.3 V)
/// voltages. A source edited within the limits would still pass, so pin them.
#[test]
fn the_uvlo_source_steps_between_the_turn_off_and_turn_on_voltages() {
    let sidecar: toml::Value =
        toml::from_str(&std::fs::read_to_string(SIM_SIDECAR).expect("read the UVLO testbench"))
            .expect("the UVLO testbench is TOML");
    let sources = sidecar["source"].as_array().expect("sources");
    let source = sources
        .iter()
        .find(|source| source["net"].as_str() == Some("VIN_PROT"))
        .expect("a source on VIN_PROT");
    assert_eq!(source["low"].as_float(), Some(8.3));
    assert_eq!(source["high"].as_float(), Some(9.0));
}

/// The sidecar limits are the registry fields, not numbers typed twice: the
/// turn-on band is `enable_rising_v_min`..`enable_rising_v_max` and the
/// turn-off band is the same pair less `enable_hysteresis_v_typ`.
#[test]
fn the_uvlo_limits_are_the_registry_enable_thresholds() {
    let sidecar: toml::Value =
        toml::from_str(&std::fs::read_to_string(SIM_SIDECAR).expect("read the UVLO testbench"))
            .expect("the UVLO testbench is TOML");
    let measure = |name: &str| {
        sidecar["measure"]
            .as_array()
            .expect("measures")
            .iter()
            .find(|measure| measure["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("measure `{name}`"))
    };

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let registry = synth_registry::load_dir(&root.join("registry/parts")).expect("the registry");
    let part = registry.lookup("lmr33640").expect("the LMR33640 part");
    let conditions = part
        .operating_conditions
        .as_ref()
        .expect("the part declares its operating conditions");
    // The fields round-trip through the loader and carry the datasheet values.
    assert_eq!(conditions.enable_rising_v_min, Some(1.2));
    assert_eq!(conditions.enable_rising_v_typ, Some(1.231));
    assert_eq!(conditions.enable_rising_v_max, Some(1.26));
    assert_eq!(conditions.enable_hysteresis_v_typ, Some(0.1));
    assert_eq!(conditions.pg_vol_max_v, Some(0.2));
    assert_eq!(conditions.pg_test_current_ma, Some(0.05));

    // The next stages read the LMR38010 thresholds; they carry no PG low-level
    // voltage because the datasheet specifies the flag as a resistance.
    let lmr38010 = registry.lookup("lmr38010").expect("the LMR38010 part");
    let en = lmr38010
        .operating_conditions
        .as_ref()
        .expect("the part declares its operating conditions");
    assert_eq!(en.enable_rising_v_min, Some(1.1));
    assert_eq!(en.enable_rising_v_typ, Some(1.25));
    assert_eq!(en.enable_rising_v_max, Some(1.4));
    assert_eq!(en.enable_falling_v_min, Some(0.95));
    assert_eq!(en.enable_falling_v_typ, Some(1.1));
    assert_eq!(en.enable_falling_v_max, Some(1.22));
    assert_eq!(en.pg_vol_max_v, None);
    assert_eq!(en.pg_rds_on_typ_ohm, Some(140.0));

    let on = measure("uvlo_on");
    assert_eq!(on["min"].as_float(), conditions.enable_rising_v_min);
    assert_eq!(on["max"].as_float(), conditions.enable_rising_v_max);
    let off = measure("uvlo_off");
    let expect = |rising: Option<f64>| {
        rising
            .zip(conditions.enable_hysteresis_v_typ)
            .map(|(rising, hysteresis)| rising - hysteresis)
    };
    assert_close(
        off["min"].as_float(),
        expect(conditions.enable_rising_v_min),
    );
    assert_close(
        off["max"].as_float(),
        expect(conditions.enable_rising_v_max),
    );
}

/// Compare two optional volts values to 1 µV, so a subtraction that lands on
/// 1.0999999999999999 still matches the 1.1 a reviewer reads.
fn assert_close(actual: Option<f64>, expected: Option<f64>) {
    let (Some(actual), Some(expected)) = (actual, expected) else {
        panic!("actual {actual:?} and expected {expected:?} must both be present");
    };
    assert!(
        (actual - expected).abs() < 1e-6,
        "expected {expected} V, got {actual} V"
    );
}

/// A divider that no longer matches the design must fail, so a green run
/// means something. R_UV_B 10k -> 20k doubles the midpoint.
#[test]
fn a_wrong_uvlo_divider_value_fails_the_check() {
    if real_ngspice::real_ngspice().is_none() {
        eprintln!("{}", real_ngspice::SKIP_MESSAGE);
        return;
    }
    let scratch = SimScratch::new("uvlo-wrong");
    let design = scratch.join("cm4_carrier.synth");
    let source = std::fs::read_to_string(SOURCE).expect("read the board source");
    let wrong = source.replace(
        r#"component R_UV_B: resistor "r_generic_0603" value "10k""#,
        r#"component R_UV_B: resistor "r_generic_0603" value "20k""#,
    );
    assert_ne!(wrong, source, "the divider resistor is in the board source");
    std::fs::write(&design, wrong).expect("write the edited board");
    std::fs::copy(SIM_SIDECAR, scratch.join("cm4_carrier.sim.toml")).expect("copy the testbench");

    let output = run_sim(&scratch, &design);
    let (stdout, stderr) = text(&output);
    assert!(
        !output.status.success(),
        "a 20k bottom resistor must fail\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("FAIL uvlo_on"), "stdout:\n{stdout}");
    assert!(stdout.contains("FAIL uvlo_off"), "stdout:\n{stdout}");
}

/// Known gap: the PG_5V / PG_3V3 release levels cannot be simulated today.
/// Their only modelled connection is the 100 k pull-up; the open-drain PG pin
/// and the next regulator's EN pin have no SPICE model, so the net has one
/// simulated connection and `synth sim` rejects it with E-SYNTH-SIM-008
/// before ngspice starts. This test pins the gap: if the engine ever accepts
/// the net, it fails and the PG check in the sidecar can be written.
#[test]
fn known_gap_pg_release_level_has_one_simulated_connection() {
    let scratch = SimScratch::new("pg-gap");
    let mut testbench: toml::Value =
        toml::from_str(&std::fs::read_to_string(SIM_SIDECAR).expect("read the UVLO testbench"))
            .expect("the UVLO testbench is TOML");
    let table = testbench.as_table_mut().expect("a TOML table");
    // R_PG is modelled by the sidecar. The 3.3 V divider is ignored so the PG
    // net is the only one left with a single simulated connection.
    let ignore = table["ignore"].as_array_mut().expect("an ignore array");
    assert!(
        !ignore.iter().any(|e| e.as_str() == Some("R_PG")),
        "R_PG is modelled by the sidecar"
    );
    for refdes in ["R_FB2_T", "R_FB2_B"] {
        ignore.push(toml::Value::String(refdes.to_string()));
    }
    // Hold +5V at its declared power and read the pulled-up PG node.
    table.remove("source");
    table.insert(
        "source".into(),
        toml::Value::Array(vec![
            toml::from_str(
                r#"net = "+5V"
kind = "dc"
dc = 5.0"#,
            )
            .expect("a source table"),
        ]),
    );
    table.insert(
        "analysis".into(),
        toml::from_str("op = true").expect("an analysis table"),
    );
    table.insert(
        "measure".into(),
        toml::Value::Array(vec![
            toml::from_str(
                r#"name = "pg_5v"
kind = "node_voltage"
node = "PG_5V"
min = 1.4"#,
            )
            .expect("a measure table"),
        ]),
    );
    let design = scratch.join("cm4_carrier.synth");
    std::fs::copy(SOURCE, &design).expect("copy the board source");
    std::fs::write(
        scratch.join("cm4_carrier.sim.toml"),
        toml::to_string(&testbench).expect("write the testbench"),
    )
    .expect("write the testbench");

    let output = run_sim(&scratch, &design);
    let (stdout, stderr) = text(&output);
    assert!(
        !output.status.success(),
        "the engine must still reject the PG net\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let report = format!("{stdout}\n{stderr}");
    assert!(
        report.contains("E-SYNTH-SIM-008") && report.contains("PG_5V"),
        "the gap is E-SYNTH-SIM-008 on PG_5V; got:\n{report}"
    );
}
