// SPDX-License-Identifier: Apache-2.0

//! A board shape declared in the source (`outline circle ...`,
//! `outline polygon ...`) must reach Edge.Cuts without any sidecar, and
//! generated copper must stay inside the shape.

use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn export_pcb(source: &str, name: &str) -> String {
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("seed registry must load");
    let parsed = synth_parser::parse(source, format!("{name}.synth"));
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let lowered = synth_ir::lower(
        &parsed.ast.expect("ast"),
        &registry,
        &format!("{name}.synth"),
    );
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    let board = lowered.board.expect("board");
    let tmp = tempfile::tempdir().unwrap();
    let result = synth_kicad::export_with_sidecars(
        &board,
        &tmp.path().join("out"),
        &synth_kicad::Sidecars {
            schematic: None,
            placement: None,
            copper: None,
        },
        false,
    )
    .expect("export");
    fs::read_to_string(&result.pcb_path).expect(".kicad_pcb written")
}

/// Every `(start X Y)` of an Edge.Cuts `gr_line`, in file order.
fn edge_cut_starts(pcb: &str) -> Vec<(f64, f64)> {
    pcb.split("(gr_line")
        .skip(1)
        .filter_map(|line| {
            let (geometry, rest) = line.split_once("(layer")?;
            rest.trim_start()
                .starts_with("\"Edge.Cuts\"")
                .then_some(geometry)
        })
        .filter_map(|geometry| {
            let rest = geometry.split("(start ").nth(1)?;
            let mut words = rest.split(')').next()?.split_whitespace();
            Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
        })
        .collect()
}

#[test]
fn a_declared_circle_is_drawn_on_edge_cuts_without_a_sidecar() {
    let pcb = export_pcb(
        r#"board "watch" {
          layers 4
          outline circle 25mm reason "fits inside the watch case"
          component C1: capacitor "c_generic_0603" value "100nF"
          component C2: capacitor "c_generic_0603" value "100nF"
          connect C1.p2 -> C2.p2 as "GND"
        }"#,
        "watch",
    );
    let starts = edge_cut_starts(&pcb);
    assert_eq!(
        starts.len(),
        synth_ir::board::CIRCLE_SEGMENTS,
        "the disc is drawn as its segments, not a square: {starts:?}"
    );
    for (x, y) in &starts {
        let dist = ((x - 12.5).powi(2) + (y - 12.5).powi(2)).sqrt();
        assert!(
            (dist - 12.5).abs() < 0.01,
            "vertex ({x}, {y}) is {dist:.3} mm from the centre, not on the disc"
        );
    }
    let min_x = starts.iter().map(|(x, _)| *x).fold(f64::INFINITY, f64::min);
    let max_x = starts
        .iter()
        .map(|(x, _)| *x)
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (max_x - min_x - 25.0).abs() < 0.01,
        "the disc spans 25 mm: {}..{max_x}",
        max_x - 25.0
    );
}

#[test]
fn a_declared_polygon_is_drawn_vertex_for_vertex() {
    let pcb = export_pcb(
        r#"board "notched" {
          layers 4
          outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm) (20mm, 20mm) (20mm, 40mm) (0mm, 40mm)
          component C1: capacitor "c_generic_0603" value "100nF"
          component C2: capacitor "c_generic_0603" value "100nF"
          connect C1.p2 -> C2.p2 as "GND"
        }"#,
        "notched",
    );
    let starts = edge_cut_starts(&pcb);
    assert_eq!(
        starts,
        vec![
            (0.0, 0.0),
            (40.0, 0.0),
            (40.0, 20.0),
            (20.0, 20.0),
            (20.0, 40.0),
            (0.0, 40.0),
        ],
        "the L is written vertex for vertex"
    );
}
