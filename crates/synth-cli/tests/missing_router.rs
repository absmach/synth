// SPDX-License-Identifier: Apache-2.0

//! A draft export whose router is not installed says so before it places the
//! board, and places the board once: no other board size brings the router.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

#[test]
fn a_missing_router_is_reported_first_and_the_draft_is_preserved() {
    let dir = std::env::temp_dir().join(format!("synth_missing_router_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    let example = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/divider/divider.synth"
    );
    let input = dir.join("divider.synth");
    std::fs::copy(example, &input).expect("copy");
    let out = dir.join("out");
    let output = registry_isolation::synth()
        .arg("export-kicad")
        .arg(&input)
        .arg("--out")
        .arg(&out)
        .arg("--allow-incomplete")
        .args(["--router", "kicad-routing-tools"])
        .args(["--kicad-routing-tools-repo", "/nonexistent/krt"])
        .output()
        .expect("run synth");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first = stderr.find("cannot run").expect(&stderr);
    let last = stderr.find("is not available").expect(&stderr);
    assert!(first < last, "{stderr}");
    assert!(stderr.contains("/nonexistent/krt"), "{stderr}");
    assert!(
        !stderr.contains("placement: size"),
        "no size is tried: {stderr}"
    );
    assert!(
        output.status.success(),
        "explicit draft export should finish: {stderr}"
    );
    assert!(stderr.contains("DRAFT / NOT FOR FABRICATION"), "{stderr}");
    let report = std::fs::read_to_string(out.join("divider.routing.json")).expect("report");
    assert!(report.contains("router_unavailable"), "{report}");
    assert!(
        out.join("divider.kicad_pcb").exists(),
        "the board is there to review"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
