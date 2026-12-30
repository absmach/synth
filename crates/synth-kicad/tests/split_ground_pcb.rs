// SPDX-License-Identifier: Apache-2.0

//! A design that declares separate analog and digital grounds must keep both
//! names in the exported `.kicad_pcb`, and every generated ground zone must
//! carry its own uuid.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const SPLIT_GROUND_SOURCE: &str = r#"board "split_gnd" {
  layers 4
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component C3: capacitor "c_generic_0603" value "100nF"
  component C4: capacitor "c_generic_0603" value "100nF"
  component C5: capacitor "c_generic_0603" value "100nF"
  component C6: capacitor "c_generic_0603" value "100nF"
  connect C1.p2 -> C2.p2 as "AGND"
  connect C2.p2 -> C3.p2
  connect C4.p2 -> C5.p2 as "DGND"
  connect C5.p2 -> C6.p2
}
"#;

const SINGLE_GROUND_SOURCE: &str = r#"board "single_gnd" {
  layers 4
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component R1: resistor "r_generic_0603" value "10k"
  connect R1.p1 -> C1.p1
  connect C1.p2 -> C2.p2 as "AGND"
  connect R1.p2 -> C2.p1
}
"#;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn export_board(source: &str, label: &str) -> synth_kicad::ExportResult {
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("seed registry must load");
    let parsed = synth_parser::parse(source, "split_gnd.synth");
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let lowered = synth_ir::lower(&parsed.ast.expect("ast"), &registry, "split_gnd.synth");
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    let board = lowered.board.expect("board");

    let out = std::env::temp_dir().join(format!(
        "synth-kicad-split-gnd-{label}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&out);
    synth_kicad::export(&board, &out).expect("export")
}

fn export_pcb(source: &str, label: &str) -> String {
    let result = export_board(source, label);
    let text = fs::read_to_string(&result.pcb_path).expect(".kicad_pcb written");
    let _ = fs::remove_dir_all(&result.out_dir);
    text
}

fn export_project(source: &str, label: &str) -> serde_json::Value {
    let result = export_board(source, label);
    let text = fs::read_to_string(result.pcb_path.with_extension("kicad_pro"));
    let _ = fs::remove_dir_all(&result.out_dir);
    serde_json::from_str(&text.expect(".kicad_pro written")).unwrap()
}

fn quoted_values_after<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    text.match_indices(key)
        .filter_map(|(at, _)| text[at + key.len()..].split('"').next())
        .collect()
}

fn declared_nets(pcb: &str) -> Vec<&str> {
    pcb.lines()
        .filter_map(|line| line.trim().strip_prefix("(net "))
        .filter_map(|rest| rest.split('"').nth(1))
        .collect()
}

#[test]
fn split_grounds_keep_their_names_and_each_zone_its_own_uuid() {
    let pcb = export_pcb(SPLIT_GROUND_SOURCE, "split");

    let declared = declared_nets(&pcb);
    for name in ["AGND", "DGND"] {
        assert!(declared.contains(&name), "{name} not in {declared:?}");
    }
    assert!(!declared.contains(&"GND"), "AGND was renamed: {declared:?}");

    let zones: Vec<&str> = pcb.split("(zone").skip(1).collect();
    assert_eq!(zones.len(), 8, "expected AGND and DGND zones on 4 layers");
    let uuids: HashSet<&str> = zones
        .iter()
        .filter_map(|zone| quoted_values_after(zone, "(uuid \"").first().copied())
        .collect();
    assert_eq!(uuids.len(), zones.len(), "zones share uuids: {uuids:?}");

    let legacy = [
        "d72fbbe7-0d2e-5ba1-b608-354074f9a01a",
        "39953160-305c-53c9-9c17-4dc783a1353e",
        "c4b942ca-ffc3-5780-a79b-737734c39a95",
        "841f9dfc-bed1-5d60-93e1-7d4bb17f4269",
    ];
    for uuid in legacy {
        assert!(uuids.contains(uuid), "legacy zone uuid {uuid} changed");
    }
}

/// A fence via of one split ground must sit inside that ground's own pour, not
/// in the other half of the board where it would dangle.
#[test]
fn split_ground_fence_vias_stay_inside_their_own_pour() {
    let pcb = export_pcb(SPLIT_GROUND_SOURCE, "fence");
    let number = |text: &str, key: &str| -> Vec<f64> {
        text.split(key).nth(1).map_or_default(|rest| {
            rest.split(')')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .filter_map(|word| word.parse().ok())
                .collect()
        })
    };
    let mut vias = 0;
    for via in pcb
        .split("(via\n")
        .skip(1)
        .chain(pcb.split("(via (").skip(1))
    {
        let via = via.split("(uuid").next().unwrap_or(via);
        let net = number(via, "(net ")[0];
        let name = pcb
            .lines()
            .find_map(|line| line.trim().strip_prefix(&format!("(net {net} \"")))
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("")
            .to_string();
        if name != "AGND" && name != "DGND" {
            continue;
        }
        let at = number(via, "(at ");
        let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for zone in pcb
            .split("(zone")
            .skip(1)
            .filter(|z| z.contains(&format!("(net_name \"{name}\")")))
        {
            for pair in zone.split("(xy ").skip(1) {
                let xy: Vec<f64> = pair
                    .split(')')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .filter_map(|w| w.parse().ok())
                    .collect();
                lo = (lo.0.min(xy[0]), lo.1.min(xy[1]));
                hi = (hi.0.max(xy[0]), hi.1.max(xy[1]));
            }
        }
        assert!(
            at[0] >= lo.0 - 0.01
                && at[0] <= hi.0 + 0.01
                && at[1] >= lo.1 - 0.01
                && at[1] <= hi.1 + 0.01,
            "{name} via at {at:?} is outside its pour {lo:?}..{hi:?}"
        );
        vias += 1;
    }
    assert!(vias > 0, "no ground fence vias found");
}

#[test]
fn a_lone_ground_net_is_still_named_gnd() {
    let pcb = export_pcb(SINGLE_GROUND_SOURCE, "single");

    let declared = declared_nets(&pcb);
    assert!(declared.contains(&"GND"), "{declared:?}");
    assert!(!declared.contains(&"AGND"), "{declared:?}");
}

/// A rail declared as a plane: `netclass "PWR" { plane }` floods a zone for
/// each member net, not just for ground.
const PLANE_SOURCE: &str = r#"board "rail_plane" {
  layers 4
  netclass "PWR" {
    plane
  }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  connect C1.p1 -> C2.p1 as "VBUS" class "PWR"
}
"#;

/// The same board with no `plane` attribute: the class still routes, but no
/// zone is flooded for it.
const NO_PLANE_SOURCE: &str = r#"board "rail_no_plane" {
  layers 4
  netclass "PWR" {
    trace_width 0.5mm
  }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  connect C1.p1 -> C2.p1 as "VBUS" class "PWR"
}
"#;

#[test]
fn a_declared_plane_floods_a_zone_for_its_net() {
    let pcb = export_pcb(PLANE_SOURCE, "rail-plane");
    assert!(
        pcb.contains("net_name \"VBUS\""),
        "the declared plane must flood a VBUS zone: {pcb}"
    );
}

fn top_level_blocks_at(text: &str, top: usize) -> Vec<&str> {
    let mut depth = 0usize;
    let mut start = None;
    let mut out = Vec::new();
    for (i, c) in text.char_indices() {
        match c {
            '(' => {
                if depth == top {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                if depth == top + 1 {
                    if let Some(s) = start {
                        out.push(&text[s..=i]);
                    }
                    start = None;
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    out
}

fn xy_in(block: &str, tag: &str) -> Option<(f64, f64)> {
    let idx = block.find(&format!("({tag} "))?;
    let tail = &block[idx + tag.len() + 2..];
    let close = tail.find(')')?;
    let mut nums = tail[..close]
        .split_whitespace()
        .filter_map(|t| t.parse::<f64>().ok());
    Some((nums.next()?, nums.next()?))
}

fn edge_cuts_rect(pcb: &str) -> (f64, f64, f64, f64) {
    let mut min_x = f64::MAX;
    let mut min_y = f64::MAX;
    let mut max_x = f64::MIN;
    let mut max_y = f64::MIN;
    for block in top_level_blocks_at(pcb, 1) {
        if !block.starts_with("(gr_line") || !block.contains("\"Edge.Cuts\"") {
            continue;
        }
        for point in ["start", "end"] {
            let (x, y) = xy_in(block, point).expect("edge cut point");
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    (min_x, min_y, max_x, max_y)
}

/// Compaction must not take the 1 mm rim the plane's beside-pad stitching via
/// needs. This board's fit is 4.26 mm square; compaction would take it to 3.26
/// and leave the VBUS pad 0.86 mm from one edge, so the export keeps the fit.
#[test]
fn a_declared_plane_keeps_the_fanout_rim() {
    let pcb = export_pcb(PLANE_SOURCE, "rail-plane-rim");
    let (min_x, min_y, max_x, max_y) = edge_cuts_rect(&pcb);
    let (w, h) = (max_x - min_x, max_y - min_y);
    assert!(
        w >= 4.0 && h >= 4.0,
        "plane rim lost: Edge.Cuts {w:.3} x {h:.3} mm"
    );
    assert!(pcb.contains("net_name \"VBUS\""), "VBUS plane missing");
}

#[test]
fn a_class_without_the_plane_attribute_floods_no_zone() {
    let pcb = export_pcb(NO_PLANE_SOURCE, "rail-no-plane");
    assert!(
        !pcb.contains("net_name \"VBUS\""),
        "a class that does not declare a plane must not flood one: {pcb}"
    );
}

/// Six decoupling capacitors between a ground net (auto plane) and a declared
/// power plane. Ground keeps the outer layers and the power plane takes the
/// inner ones, so the two never compete for a layer.
const PLANE_PRIORITY_SOURCE: &str = r#"board "plane_priority" {
  layers 4
  netclass "PWR" {
    plane
  }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component C3: capacitor "c_generic_0603" value "100nF"
  component C4: capacitor "c_generic_0603" value "100nF"
  component C5: capacitor "c_generic_0603" value "100nF"
  component C6: capacitor "c_generic_0603" value "100nF"
  connect C1.p1 -> C2.p1 as "GND"
  connect C2.p1 -> C3.p1
  connect C3.p1 -> C4.p1
  connect C4.p1 -> C5.p1
  connect C5.p1 -> C6.p1
  connect C1.p2 -> C2.p2 as "VBUS" class "PWR"
  connect C2.p2 -> C3.p2
  connect C3.p2 -> C4.p2
  connect C4.p2 -> C5.p2
  connect C5.p2 -> C6.p2
}
"#;

/// The `(priority N)` of the zone whose `net_name` is `net`, or `None`.
fn zone_priority(pcb: &str, net: &str) -> Option<i64> {
    let needle = format!("net_name \"{net}\"");
    for chunk in pcb.split("(zone") {
        if !chunk.contains(&needle) {
            continue;
        }
        let start = chunk.find("(priority ")? + "(priority ".len();
        let end = chunk[start..].find(')')? + start;
        return chunk[start..end].trim().parse().ok();
    }
    None
}

#[test]
fn ground_planes_outrank_declared_power_planes() {
    let pcb = export_pcb(PLANE_PRIORITY_SOURCE, "priorities");
    let ground = zone_priority(&pcb, "GND").expect("ground plane must carry a priority");
    let power = zone_priority(&pcb, "VBUS").expect("power plane must carry a priority");
    assert!(
        ground > power,
        "ground priority {ground} must exceed power priority {power} so the fill order is \
         deterministic and neither net is left with islands"
    );
}

/// The layers a net's zones are on, in emission order.
fn zone_layers<'a>(pcb: &'a str, net: &str) -> Vec<&'a str> {
    let needle = format!("net_name \"{net}\"");
    let mut out = Vec::new();
    for chunk in pcb.split("(zone") {
        if !chunk.contains(&needle) {
            continue;
        }
        if let Some(start) = chunk.find("(layer \"") {
            let s = start + "(layer \"".len();
            if let Some(end) = chunk[s..].find('"') {
                out.push(&chunk[s..s + end]);
            }
        }
    }
    out
}

#[test]
fn declared_power_planes_use_the_inner_layers() {
    let pcb = export_pcb(PLANE_PRIORITY_SOURCE, "layers");
    let ground = zone_layers(&pcb, "GND");
    let power = zone_layers(&pcb, "VBUS");
    assert!(
        ground.contains(&"F.Cu") && ground.contains(&"B.Cu"),
        "ground must keep the outer layers: {ground:?}"
    );
    assert!(
        !ground.iter().any(|layer| layer.starts_with("In")),
        "ground must give up the inner layers when a power plane is declared, else the two \
         compete on one layer and one starves: {ground:?}"
    );
    assert!(
        power.contains(&"In1.Cu") && power.contains(&"In2.Cu"),
        "a declared power plane must use the inner layers: {power:?}"
    );
    assert!(
        !power
            .iter()
            .any(|layer| *layer == "F.Cu" || *layer == "B.Cu"),
        "a power plane must not compete with ground on the outer layers: {power:?}"
    );
}

/// Two declared rails on a four-layer board, so there is exactly one inner
/// layer for each.
const TWO_RAIL_SOURCE: &str = r#"board "two_rail" {
  layers 4
  netclass "CORE" {
    plane
  }
  netclass "IO" {
    plane
  }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component C3: capacitor "c_generic_0603" value "100nF"
  component C4: capacitor "c_generic_0603" value "100nF"
  component C5: capacitor "c_generic_0603" value "100nF"
  component C6: capacitor "c_generic_0603" value "100nF"
  connect C1.p1 -> C2.p1 as "GND"
  connect C2.p1 -> C3.p1
  connect C3.p1 -> C4.p1
  connect C1.p2 -> C2.p2 as "V1P2" class "CORE"
  connect C2.p2 -> C3.p2
  connect C4.p2 -> C5.p2 as "V3P3" class "IO"
  connect C5.p2 -> C6.p2
}
"#;

/// Each rail gets an inner layer of its own. Pouring both on both puts two
/// nets at the same priority on the same copper, and KiCad fills one across
/// the layer and starves the other — the starvation the ground/power split
/// already avoids, one level down. On the Class-C board it left the 3.3 V
/// rail's thirty pads stranded.
#[test]
fn two_declared_rails_do_not_share_an_inner_layer() {
    let pcb = export_pcb(TWO_RAIL_SOURCE, "two-rail");
    let core = zone_layers(&pcb, "V1P2");
    let io = zone_layers(&pcb, "V3P3");
    assert!(!core.is_empty(), "the core rail must be poured: {core:?}");
    assert!(!io.is_empty(), "the I/O rail must be poured: {io:?}");
    assert!(
        core.iter().all(|layer| layer.starts_with("In")),
        "a rail plane belongs on the inner layers: {core:?}"
    );
    assert!(
        io.iter().all(|layer| layer.starts_with("In")),
        "a rail plane belongs on the inner layers: {io:?}"
    );
    assert!(
        !core.iter().any(|layer| io.contains(layer)),
        "two rails must not share a layer, or one starves the other: \
         core {core:?}, io {io:?}"
    );
}

/// Every pad on one ground net, so the only copper needed to connect them is
/// the ground plane.
const GROUND_FILL_SOURCE: &str = r#"board "ground_fill" {
  layers 4
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component C3: capacitor "c_generic_0603" value "100nF"
  component C4: capacitor "c_generic_0603" value "100nF"
  component C5: capacitor "c_generic_0603" value "100nF"
  component C6: capacitor "c_generic_0603" value "100nF"
  connect C1.p1 -> C2.p1 as "GND"
  connect C2.p1 -> C3.p1
  connect C3.p1 -> C4.p1
  connect C4.p1 -> C5.p1
  connect C5.p1 -> C6.p1
  connect C1.p2 -> C2.p2 as "GND"
  connect C2.p2 -> C3.p2
  connect C3.p2 -> C4.p2
  connect C4.p2 -> C5.p2
  connect C5.p2 -> C6.p2
}
"#;

/// With zones refilled, the ground plane must connect its pads: an un-routed
/// board whose only copper is the plane has no unconnected item when the plane
/// fills. Guarded on `kicad-cli`.
#[test]
fn ground_plane_connects_its_pads_after_refill() {
    let result = export_board(GROUND_FILL_SOURCE, "ground-fill");
    let outcome = synth_drc::run_kicad_cli_drc(&result.pcb_path);
    if outcome.evidence.reason.is_some() {
        eprintln!(
            "kicad-cli unavailable; skipping plane fill test: {}",
            outcome.evidence.summary_line()
        );
        let _ = fs::remove_dir_all(&result.out_dir);
        return;
    }
    assert_eq!(
        outcome.counts.unconnected,
        0,
        "the ground plane must connect its pads: {}",
        outcome.evidence.summary_line()
    );
    let _ = fs::remove_dir_all(&result.out_dir);
}

/// A declared power plane sits on the inner layers while its pads are on the
/// outer copper; its stitching vias must join the two, so after a refill the
/// power net has nothing unconnected. Guarded on `kicad-cli`.
#[test]
fn power_plane_connects_its_pads_after_refill() {
    let result = export_board(PLANE_PRIORITY_SOURCE, "power-fill");
    let outcome = synth_drc::run_kicad_cli_drc(&result.pcb_path);
    if outcome.evidence.reason.is_some() {
        eprintln!(
            "kicad-cli unavailable; skipping power plane fill test: {}",
            outcome.evidence.summary_line()
        );
        let _ = fs::remove_dir_all(&result.out_dir);
        return;
    }
    assert_eq!(
        outcome.counts.unconnected,
        0,
        "a power plane's stitching vias must connect its pads: {}",
        outcome.evidence.summary_line()
    );
    let _ = fs::remove_dir_all(&result.out_dir);
}

/// Three declared rails on a six-layer board, so there are four inner layers
/// for three rails: one rail takes two, and no rail shares.
const THREE_RAIL_SOURCE: &str = r#"board "three_rail" {
  layers 6
  netclass "CORE" {
    plane
  }
  netclass "IO" {
    plane
  }
  netclass "ANALOG" {
    plane
  }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component C3: capacitor "c_generic_0603" value "100nF"
  component C4: capacitor "c_generic_0603" value "100nF"
  component C5: capacitor "c_generic_0603" value "100nF"
  component C6: capacitor "c_generic_0603" value "100nF"
  component C7: capacitor "c_generic_0603" value "100nF"
  component C8: capacitor "c_generic_0603" value "100nF"
  connect C1.p1 -> C2.p1 as "GND"
  connect C2.p1 -> C3.p1
  connect C3.p1 -> C4.p1
  connect C4.p1 -> C5.p1
  connect C1.p2 -> C2.p2 as "V1P2" class "CORE"
  connect C3.p2 -> C4.p2 as "V3P3" class "IO"
  connect C5.p2 -> C6.p2 as "V1P8" class "ANALOG"
  connect C7.p2 -> C8.p2 as "SPARE"
}
"#;

/// Rails must be dealt across the inner layers with a stride, not in
/// contiguous blocks. Four layers shared out to three rails in blocks of
/// `ceil(4/3) = 2` gives the first rail In1/In2, the second In3/In4, and the
/// third In1/In2 again — so the first and third starve each other on both,
/// which is the bug this is supposed to fix.
#[test]
fn three_declared_rails_do_not_share_an_inner_layer() {
    let pcb = export_pcb(THREE_RAIL_SOURCE, "three-rail");
    let core = zone_layers(&pcb, "V1P2");
    let io = zone_layers(&pcb, "V3P3");
    let analog = zone_layers(&pcb, "V1P8");
    for (name, layers) in [("core", &core), ("io", &io), ("analog", &analog)] {
        assert!(!layers.is_empty(), "the {name} rail must be poured");
        assert!(
            layers.iter().all(|layer| layer.starts_with("In")),
            "a rail plane belongs on the inner layers: {name} {layers:?}"
        );
    }
    for (a_name, a, b_name, b) in [
        ("core", &core, "io", &io),
        ("core", &core, "analog", &analog),
        ("io", &io, "analog", &analog),
    ] {
        assert!(
            !a.iter().any(|layer| b.contains(layer)),
            "two rails must not share a layer, or one starves the other: \
             {a_name} {a:?}, {b_name} {b:?}"
        );
    }
    let mut all: Vec<&str> = core.iter().chain(&io).chain(&analog).copied().collect();
    all.sort_unstable();
    assert_eq!(
        all,
        ["In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu"],
        "three rails over four inner layers must use all four exactly once"
    );
}

#[test]
fn assigned_supply_layers_are_declared_as_power() {
    for count in [6, 8] {
        let source = PLANE_PRIORITY_SOURCE.replace("layers 4", &format!("layers {count}"));
        let pcb = export_pcb(&source, &format!("power-type-{count}"));
        let read = synth_drc::pcb_read::PcbBoard::parse(&pcb).unwrap();
        let supply = zone_layers(&pcb, "VBUS");
        assert_eq!(supply.len(), count - 2);
        for layer in supply {
            assert!(
                read.plane_layers.iter().any(|name| name == layer),
                "VBUS zone on {layer} was exported as a signal layer"
            );
        }
    }
}

#[test]
fn a_single_rail_pin_reserves_just_the_selected_inner_layer() {
    for (count, power) in [(4, "In1.Cu"), (4, "In2.Cu"), (6, "In2.Cu"), (8, "In6.Cu")] {
        let source = PLANE_PRIORITY_SOURCE
            .replace("layers 4", &format!("layers {count}"))
            .replace(
                "    plane",
                &format!(
                    r#"    plane
    layers "F.Cu" "{power}" "B.Cu""#
                ),
            );
        let result = export_board(&source, &format!("pin-{count}-{power}"));
        let pcb = fs::read_to_string(&result.pcb_path).unwrap();
        let read = synth_drc::pcb_read::PcbBoard::parse(&pcb).unwrap();
        assert_eq!(zone_layers(&pcb, "VBUS"), [power]);
        let mut ground = read.copper_layers();
        ground.retain(|name| name != power);
        assert_eq!(zone_layers(&pcb, "GND"), ground);
        assert!(read.plane_layers.iter().any(|name| name == power));
        if count > 4 {
            assert!(!read.plane_layers.iter().any(|name| name == "In3.Cu"));
        }

        let outcome = synth_drc::run_kicad_cli_drc(&result.pcb_path);
        if outcome.evidence.reason.is_none() {
            assert_eq!(
                outcome.counts.unconnected,
                0,
                "{}",
                outcome.evidence.summary_line()
            );
        }
        let _ = fs::remove_dir_all(&result.out_dir);
    }
}

#[test]
fn a_single_rail_pinned_to_two_inner_layers_floods_just_those() {
    let source = PLANE_PRIORITY_SOURCE
        .replace("layers 4", "layers 6")
        .replace(
            "    plane",
            r#"    plane
    layers "F.Cu" "In2.Cu" "In3.Cu" "B.Cu""#,
        );
    let pcb = export_pcb(&source, "pin-6-two");
    let read = synth_drc::pcb_read::PcbBoard::parse(&pcb).unwrap();
    assert_eq!(zone_layers(&pcb, "VBUS"), ["In2.Cu", "In3.Cu"]);
    let ground = zone_layers(&pcb, "GND");
    for layer in ["In2.Cu", "In3.Cu"] {
        assert!(
            !ground.contains(&layer),
            "ground must leave {layer} to the supply"
        );
        assert!(read.plane_layers.iter().any(|name| name == layer));
    }
    assert!(ground.contains(&"In1.Cu") && ground.contains(&"In4.Cu"));
}

/// With several supplies the pins still hold: a rail whose class names inner
/// layers floods exactly those, an unpinned rail takes what is left, and a
/// layer no rail claims goes back to ground instead of a power layer with
/// nothing on it.
#[test]
fn pinned_rails_keep_their_layers_among_several_supplies() {
    let six = TWO_RAIL_SOURCE.replace("layers 4", "layers 6");
    let core_on = |layer: &str| {
        six.replace(
            "netclass \"CORE\" {\n    plane",
            &format!("netclass \"CORE\" {{\n    plane\n    layers \"F.Cu\" \"{layer}\" \"B.Cu\""),
        )
    };

    // CORE pinned to In3, IO unpinned: the stride alone would give CORE In1.
    let pcb = export_pcb(&core_on("In3.Cu"), "pin-one-of-two");
    let core = zone_layers(&pcb, "V1P2");
    let io = zone_layers(&pcb, "V3P3");
    assert_eq!(core, ["In3.Cu"], "the pinned rail floods only its layer");
    assert!(!io.is_empty() && !io.contains(&"In3.Cu"), "io {io:?}");

    // Both pinned: In1 and In4 belong to no rail, so ground keeps them.
    let both = core_on("In2.Cu").replace(
        "netclass \"IO\" {\n    plane",
        "netclass \"IO\" {\n    plane\n    layers \"F.Cu\" \"In3.Cu\" \"B.Cu\"",
    );
    let pcb = export_pcb(&both, "pin-both-of-two");
    assert_eq!(zone_layers(&pcb, "V1P2"), ["In2.Cu"]);
    assert_eq!(zone_layers(&pcb, "V3P3"), ["In3.Cu"]);
    let ground = zone_layers(&pcb, "GND");
    for layer in ["In1.Cu", "In4.Cu"] {
        assert!(
            ground.contains(&layer),
            "ground must keep {layer}: {ground:?}"
        );
    }
    for layer in ["In2.Cu", "In3.Cu"] {
        assert!(
            !ground.contains(&layer),
            "ground must leave {layer}: {ground:?}"
        );
    }
    let read = synth_drc::pcb_read::PcbBoard::parse(&pcb).unwrap();
    for layer in ["In2.Cu", "In3.Cu"] {
        assert!(read.plane_layers.iter().any(|name| name == layer));
    }
}

/// Where ground goes is the design's to say: `plane "In1.Cu"` fills that layer
/// and leaves the faces and the other inner layer to signals.
#[test]
fn a_ground_fills_just_the_layers_its_plane_names() {
    let source = |plane: &str, layers: u32| {
        format!(
            r#"board "ground_layers" {{
  layers {layers}
  netclass "GND plane" {{ {plane} }}
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  component C3: capacitor "c_generic_0603" value "100nF"
  power "GND" 0v class "GND plane" {{ C1.p2, C2.p2, C3.p2 }}
  power "VCC" 3.3v {{ C1.p1, C2.p1, C3.p1 }}
}}
"#
        )
    };
    let filled = |plane: &str, layers: u32, label: &str| -> Vec<String> {
        let pcb = export_pcb(&source(plane, layers), label);
        top_level_blocks_at(&pcb, 1)
            .into_iter()
            .filter(|b| b.starts_with("(zone") && b.contains("net_name \"GND\""))
            .filter_map(|b| Some(b.split("(layer \"").nth(1)?.split('"').next()?.to_string()))
            .collect()
    };
    assert_eq!(filled("plane \"In1.Cu\"", 4, "gnd-one"), ["In1.Cu"]);
    assert_eq!(
        filled("plane \"In2.Cu\", \"B.Cu\"", 4, "gnd-two"),
        ["In2.Cu", "B.Cu"]
    );
    assert_eq!(filled("plane \"B.Cu\"", 2, "gnd-face"), ["B.Cu"]);
    // A design that names no layer keeps the exporter's choice, and its ground
    // is poured once, not again as a supply.
    let all = ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"];
    assert_eq!(filled("plane", 4, "gnd-any"), all);
    assert_eq!(filled("trace_width 0.3mm", 4, "gnd-none"), all);
}

/// A ten-layer board named four inner layers as ground planes, and three of
/// them were written as signal layers: the router ran 1,500 tracks across
/// them. A layer a class declares as its plane is typed as one.
#[test]
fn a_declared_ground_plane_layer_is_typed_as_a_plane() {
    let source = r#"board "planes" {
  layers 8
  netclass "GND plane" { plane "In1.Cu", "In3.Cu", "In6.Cu" }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  power "GND" 0v class "GND plane" { C1.p2, C2.p2 }
  power "VCC" 3.3v { C1.p1, C2.p1 }
}
"#;
    let pcb = export_pcb(source, "typed-planes");
    let kind = |layer: &str| {
        let line = pcb
            .lines()
            .find(|line| line.contains(&format!("\"{layer}\" ")) && !line.contains("(layer "))
            .unwrap_or_else(|| panic!("{layer} is not in the layer table"));
        line.split_whitespace()
            .nth(2)
            .unwrap()
            .trim_end_matches(')')
            .to_string()
    };
    for plane in ["In1.Cu", "In3.Cu", "In6.Cu"] {
        assert_eq!(kind(plane), "power", "{plane}");
    }
    // `In4.Cu` is a plane of the six-layer stackup. Here the design says where
    // ground's planes are, and it is not one of them.
    for signal in ["F.Cu", "In2.Cu", "In4.Cu", "In5.Cu", "B.Cu"] {
        assert_eq!(kind(signal), "signal", "{signal}");
    }
}

/// A declared four-layer ground plane leaves any other inner layer usable for signals.
#[test]
fn a_four_layer_ground_plane_does_not_claim_undeclared_inner_layers() {
    let source = r#"board "four_layer_planes" {
  layers 4
  netclass "GND plane" { plane "In1.Cu" }
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  power "GND" 0v class "GND plane" { C1.p2, C2.p2 }
  power "VCC" 3.3v { C1.p1, C2.p1 }
}
"#;
    let pcb = export_pcb(source, "four-layer-typed-planes");
    let kind = |layer: &str| {
        let line = pcb
            .lines()
            .find(|line| line.contains(&format!("\"{layer}\" ")) && !line.contains("(layer "))
            .unwrap_or_else(|| panic!("{layer} is not in the layer table"));
        line.split_whitespace()
            .nth(2)
            .unwrap()
            .trim_end_matches(')')
            .to_string()
    };
    assert_eq!(kind("In1.Cu"), "power");
    assert_eq!(kind("In2.Cu"), "signal");
}

/// The project file states the design's own minimums, so that KiCad and the
/// router hold them. A weaker one leaves the manufacturer's limit.
#[test]
fn the_design_minimum_reaches_the_project_rules() {
    let rules = |minimum: &str| {
        let source = format!(
            r#"board "limits" {{
  layers 4
  {minimum}
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  power "GND" 0v {{ C1.p2, C2.p2 }}
  power "VCC" 3.3v {{ C1.p1, C2.p1 }}
}}
"#
        );
        let project = export_project(&source, "limits");
        let class = &project["net_settings"]["classes"][0];
        let rules = &project["board"]["design_settings"]["rules"];
        let mm = |value: &serde_json::Value| value.as_f64().unwrap();
        [
            mm(&rules["min_track_width"]),
            mm(&rules["min_via_diameter"]),
            mm(&rules["min_through_hole_diameter"]),
            mm(&class["via_diameter"]),
            mm(&class["via_drill"]),
        ]
    };
    let usual = rules("");
    assert_eq!(usual[..3], [0.09, 0.45, 0.2]);
    assert_eq!(
        rules("minimum { trace_width 0.05mm via_drill 0.1mm }"),
        usual
    );
    assert_eq!(
        rules("minimum { trace_width 0.2mm via_diameter 0.8mm via_drill 0.4mm }"),
        [0.2, 0.8, 0.4, 0.8, 0.4]
    );
}

/// The project rules and the rule file an export writes, for a board with
/// `statements` in it.
fn exported_limits(statements: &str, label: &str) -> (serde_json::Value, String) {
    let source = format!(
        r#"board "own" {{
  layers 4
  {statements}
  component C1: capacitor "c_generic_0603" value "100nF"
  component C2: capacitor "c_generic_0603" value "100nF"
  power "GND" 0v {{ C1.p2, C2.p2 }}
  power "VCC" 3.3v {{ C1.p1, C2.p1 }}
}}
"#
    );
    let result = export_board(&source, label);
    let project = fs::read_to_string(result.pcb_path.with_extension("kicad_pro"));
    let rules = fs::read_to_string(result.pcb_path.with_extension("kicad_dru"));
    let _ = fs::remove_dir_all(&result.out_dir);
    let project: serde_json::Value =
        serde_json::from_str(&project.expect(".kicad_pro written")).unwrap();
    (
        project["board"]["design_settings"]["rules"].clone(),
        rules.expect(".kicad_dru written"),
    )
}

/// A board that names no manufacturer and states its own limits is exported
/// with those: the project rules and the rule file carry the board's
/// numbers, where they are looser than the default profile's and where they
/// are stricter. A manufacturer it names wins over them.
#[test]
fn the_boards_own_limits_reach_the_project_rules_and_the_rule_file() {
    const OWN: &str = "limits { min_trace_width 0.1mm min_clearance 0.125mm min_via_diameter 0.4mm min_drill 0.2mm min_annular_ring 0.1mm min_pth_annular_ring 0.1mm min_hole_clearance 0.3mm min_edge_clearance 0.45mm }";
    let read = |rules: &serde_json::Value| {
        [
            "min_clearance",
            "min_track_width",
            "min_via_diameter",
            "min_via_annular_width",
            "min_through_hole_diameter",
            "min_hole_clearance",
            "min_copper_edge_clearance",
        ]
        .map(|key| rules[key].as_f64().unwrap_or_else(|| panic!("no {key}")))
    };

    // The default profile, four layers.
    let (rules, dru) = exported_limits("", "default");
    assert_eq!(read(&rules), [0.09, 0.09, 0.45, 0.125, 0.2, 0.2, 0.2]);
    assert!(
        dru.contains("(constraint annular_width (min 0.1495mm))"),
        "{dru}"
    );
    assert!(
        dru.contains("(constraint edge_clearance (min 0.2mm))"),
        "{dru}"
    );

    // The board's own.
    let (rules, dru) = exported_limits(OWN, "own");
    assert_eq!(read(&rules), [0.125, 0.1, 0.4, 0.1, 0.2, 0.3, 0.45]);
    assert!(
        dru.contains("(rule \"manufacturer copper to board edge\"\n  (constraint edge_clearance (min 0.45mm)))"),
        "{dru}"
    );
    assert!(
        dru.contains("(constraint hole_clearance (min 0.3mm))"),
        "{dru}"
    );
    // The ring of a part's hole is the board's too, so no rule asks for the
    // default profile's wider one.
    assert!(!dru.contains("annular_width"), "{dru}");

    // A limit left out is the default profile's: the ring of a part's hole.
    let (rules, dru) = exported_limits(
        "limits { min_via_diameter 0.4mm min_annular_ring 0.1mm }",
        "partial",
    );
    assert_eq!(read(&rules), [0.09, 0.09, 0.4, 0.1, 0.2, 0.2, 0.2]);
    assert!(
        dru.contains("(constraint annular_width (min 0.1495mm))"),
        "{dru}"
    );

    // The same limits under a definition the board selects.
    let (rules, _) = exported_limits(
        &OWN.replace(
            "limits {",
            "manufacturer \"MyFab\"\n  manufacturer \"MyFab\" {",
        ),
        "defined",
    );
    assert_eq!(read(&rules), [0.125, 0.1, 0.4, 0.1, 0.2, 0.3, 0.45]);

    // A net class that states no via takes the usual 0.6 / 0.3 mm, and never
    // one under the board's limits.
    let class_via = |statements: &str, label: &str| {
        let source = format!(
            "board \"own\" {{\n  layers 4\n  {statements}\n  component C1: capacitor \"c_generic_0603\" value \"100nF\"\n  component C2: capacitor \"c_generic_0603\" value \"100nF\"\n  power \"GND\" 0v {{ C1.p2, C2.p2 }}\n  power \"VCC\" 3.3v {{ C1.p1, C2.p1 }}\n}}\n"
        );
        let project = export_project(&source, label);
        let class = &project["net_settings"]["classes"][0];
        [
            class["via_diameter"].as_f64().unwrap(),
            class["via_drill"].as_f64().unwrap(),
        ]
    };
    assert_eq!(class_via(OWN, "class-own"), [0.6, 0.3]);
    assert_eq!(
        class_via(
            "limits { min_via_diameter 0.8mm min_drill 0.4mm }",
            "class-large"
        ),
        [0.8, 0.4]
    );

    // A built-in manufacturer the board names wins over its limits.
    let (rules, _) = exported_limits(&format!("manufacturer \"jlcpcb\"\n  {OWN}"), "named");
    assert_eq!(read(&rules), [0.09, 0.09, 0.45, 0.125, 0.2, 0.2, 0.2]);
}
