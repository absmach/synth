// SPDX-License-Identifier: Apache-2.0

//! The route loop exports the candidate it picks as given, so every candidate
//! must already have its edge connectors seated the way the route-free export
//! seats its own. Otherwise a routed board ships its USB-C recessed.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

#[test]
fn every_route_candidate_has_its_usb_c_seated() {
    let root = workspace_root();
    let registry =
        synth_registry::load_dir(&root.join("registry").join("parts")).expect("registry");
    let file = "fixtures/designs/gateway_estimate.synth";
    let source = std::fs::read_to_string(root.join(file)).expect("fixture");
    let parsed = synth_parser::parse(&source, file);
    let lowered = synth_ir::lower(&parsed.ast.expect("ast"), &registry, file);
    let board = lowered.board.expect("board");
    let usb = board
        .components
        .iter()
        .find(|c| {
            c.part
                .as_ref()
                .is_some_and(|p| p.id.as_str() == "usb_c_receptacle")
        })
        .expect("the fixture has a USB-C receptacle");
    let candidates = synth_kicad::placement_candidates(&board, &synth_kicad::Sidecars::default())
        .expect("candidates");
    assert!(!candidates.is_empty());
    let seat_nm = synth_geometry::mm_to_nm(0.46);
    let mut seated = 0;
    for (index, candidate) in candidates.iter().enumerate() {
        let mut again = candidate.clone();
        synth_place::floorplan::seat_connectors(
            &board,
            &mut again,
            &std::collections::HashSet::<synth_ir::ComponentId>::new(),
        );
        assert_eq!(&again, candidate, "candidate {index} was not seated");
        let placed = candidate
            .components
            .iter()
            .find(|p| p.id == usb.id)
            .expect("placed");
        if synth_place::floorplan::mating_plane(usb, placed)
            .is_some_and(|plane| plane.overhang_past(candidate.board_outline) == seat_nm)
        {
            seated += 1;
        }
    }
    assert!(seated > 0, "no candidate has the USB-C at its 0.46 mm seat");
}
