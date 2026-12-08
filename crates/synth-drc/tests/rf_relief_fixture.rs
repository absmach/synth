//! The committed W-SYNTH-DRC-030 fixture: an RF part and a non-RF part with
//! the same ground pad, the same net and the same relief pour.
//!
//! The corpus boards carry no RF part, so this fixture is what pins rule 1
//! outside the unit tests: the balun's pad warns, the MCU's identical pad does
//! not.

use std::path::{Path, PathBuf};

use synth_drc::pcb_read::PcbBoard;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pcb-best-practices")
        .join(name)
}

fn board() -> synth_ir::Board {
    let path = fixture("rf_relief.synth");
    let source = std::fs::read_to_string(&path).expect("fixture source");
    let parse = synth_parser::parse(&source, path.display().to_string());
    let registry = synth_registry::load_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("registry")
            .join("parts"),
    )
    .expect("registry loads");
    synth_ir::lower(
        parse.ast.as_ref().expect("fixture parses"),
        &registry,
        &path.display().to_string(),
    )
    .board
    .expect("fixture lowers")
}

fn pcb() -> PcbBoard {
    let path = fixture("rf_relief.kicad_pcb");
    let text = std::fs::read_to_string(&path).expect("fixture board");
    PcbBoard::parse(&text).expect("fixture board parses")
}

#[test]
fn the_balun_ground_pad_on_a_relief_warns_and_the_mcu_pad_does_not() {
    let pcb = pcb();
    let pads: Vec<_> = pcb
        .footprints
        .iter()
        .flat_map(|footprint| footprint.pads.iter())
        .collect();
    assert_eq!(pads.len(), 2, "one pad per part");
    assert_eq!(
        pads[0].size_nm, pads[1].size_nm,
        "both pads have the same geometry"
    );
    assert_eq!(pads[0].number, "4");
    assert_eq!(pads[1].number, "5");

    let findings = synth_drc::thermal_relief::check_thermal_reliefs(&board(), &pcb);

    assert_eq!(findings.violations.len(), 1, "{findings:?}");
    let violation = &findings.violations[0];
    assert_eq!(violation.code, "W-SYNTH-DRC-030");
    assert!(
        violation.message.contains("BAL1 is RF by kind"),
        "{violation:?}"
    );
    assert!(
        !violation.message.contains("U1"),
        "the non-RF part with the same pad is not judged: {violation:?}"
    );
}
