// SPDX-License-Identifier: Apache-2.0

use std::path::{Path, PathBuf};

use synth_diagnostics::{Diagnostic, Severity};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

fn fixture_source(fixture: &str) -> String {
    let path = workspace_root()
        .join("fixtures")
        .join("erc")
        .join(format!("{fixture}.synth"));
    std::fs::read_to_string(path).expect("fixture must exist")
}

fn diagnostics(fixture: &str) -> Vec<Diagnostic> {
    diagnostics_of(&fixture_source(fixture), &format!("{fixture}.synth"))
}

fn diagnostics_of(src: &str, filename: &str) -> Vec<Diagnostic> {
    let parse = synth_parser::parse(src, filename.to_string());
    let ast = parse.ast.as_ref().expect("source must parse");
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("registry must load");
    let lowered = synth_ir::lower(ast, &registry, filename);
    synth_validate::run_erc(lowered.board.as_ref().expect("board must lower"), filename)
}

fn with_code<'a>(diags: &'a [Diagnostic], code: &str) -> Vec<&'a Diagnostic> {
    diags.iter().filter(|d| d.code == code).collect()
}

fn says_estimate(d: &Diagnostic) {
    assert!(
        d.title.contains("estimate")
            && d.title.contains("about 10 percent")
            && d.title.contains("expert analysis"),
        "{}",
        d.title
    );
}

fn says_pair_estimate(d: &Diagnostic) {
    assert!(
        d.title.contains("estimate")
            && d.title.contains("coupled-pair approximation")
            && d.title.contains("expert analysis")
            && !d.title.contains("about 10 percent"),
        "{}",
        d.title
    );
}

fn names_the_pair(text: Option<&str>) {
    let text = text.unwrap();
    assert!(text.contains("pair `USB_DP`/`USB_DN`"), "{text}");
}

#[test]
fn a_width_that_gives_the_target_or_no_declared_width_is_not_flagged() {
    for fixture in [
        "pass__impedance_width_ok",
        "pass__impedance_derived",
        "pass__impedance_class_without_width",
        "pass__impedance_pair_width_gap_ok",
        "pass__impedance_pair_no_stackup",
    ] {
        let diags = diagnostics(fixture);
        assert!(
            diags.iter().all(|d| !d.code.contains("IMPEDANCE")),
            "{fixture}: {diags:?}"
        );
    }
}

#[test]
fn a_width_over_twenty_percent_off_is_an_error_that_says_estimate() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-001__width_error");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Error);
    says_estimate(flagged[0]);
}

#[test]
fn a_width_ten_to_twenty_percent_off_is_a_warning() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-001__width_warning");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Warning);
    says_estimate(flagged[0]);
}

#[test]
fn an_unreachable_target_is_an_error_that_says_estimate() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-002__unreachable_target");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-002");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Error);
    says_estimate(flagged[0]);
    assert!(
        flagged[0]
            .title
            .contains("outside the range this estimate covers"),
        "{}",
        flagged[0].title
    );
    assert!(
        with_code(&diags, "E-SYNTH-IMPEDANCE-001").is_empty(),
        "{diags:?}"
    );
}

#[test]
fn a_net_that_may_use_inner_layers_is_labelled_not_verified() {
    let diags = diagnostics("W-SYNTH-IMPEDANCE-001__inner_layers");
    let flagged = with_code(&diags, "W-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Warning);
    says_estimate(flagged[0]);
    assert!(
        flagged[0]
            .found
            .as_deref()
            .unwrap()
            .contains("not verified")
    );
}

#[test]
fn a_board_without_a_stackup_is_not_checked() {
    let diags = diagnostics("pass__rf_003_with_impedance");
    assert!(
        diags.iter().all(|d| !d.code.contains("IMPEDANCE")),
        "{diags:?}"
    );
}

#[test]
fn a_pair_gap_over_twenty_percent_off_is_an_error_that_says_estimate() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-001__pair_gap_error");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Error);
    says_pair_estimate(flagged[0]);
    names_the_pair(flagged[0].expected.as_deref());
    let found = flagged[0].found.as_deref().unwrap();
    assert!(found.contains("0.5 mm gap"), "{found}");
}

#[test]
fn a_pair_width_ten_to_twenty_percent_off_is_a_warning() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-001__pair_width_warning");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Warning);
    says_pair_estimate(flagged[0]);
}

#[test]
fn a_pair_class_without_a_clearance_is_checked_at_the_tightest_gap() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-001__pair_class_without_clearance");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Error);
    says_pair_estimate(flagged[0]);
}

#[test]
fn legs_that_declare_different_or_partial_geometry_are_an_error() {
    for fixture in [
        "E-SYNTH-IMPEDANCE-001__pair_legs_mismatch",
        "E-SYNTH-IMPEDANCE-001__pair_half_declared",
        "E-SYNTH-IMPEDANCE-001__pair_legs_mismatch_no_stackup",
        "E-SYNTH-IMPEDANCE-001__pair_half_declared_no_stackup",
    ] {
        let diags = diagnostics(fixture);
        let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
        assert_eq!(flagged.len(), 1, "{fixture}: {diags:?}");
        assert_eq!(flagged[0].severity, Severity::Error, "{fixture}");
        says_pair_estimate(flagged[0]);
        names_the_pair(flagged[0].expected.as_deref());
        assert!(flagged[0].title.contains("legs"), "{}", flagged[0].title);
    }
}

#[test]
fn the_verdict_does_not_depend_on_the_order_of_the_legs() {
    for fixture in [
        "E-SYNTH-IMPEDANCE-001__pair_legs_mismatch",
        "E-SYNTH-IMPEDANCE-001__pair_half_declared",
        "E-SYNTH-IMPEDANCE-001__pair_legs_mismatch_no_stackup",
        "E-SYNTH-IMPEDANCE-001__pair_half_declared_no_stackup",
        "E-SYNTH-IMPEDANCE-001__pair_gap_error",
        "E-SYNTH-IMPEDANCE-001__pair_width_warning",
    ] {
        let src = fixture_source(fixture);
        let swapped = src.replace("diff_pair USB_DP USB_DN", "diff_pair USB_DN USB_DP");
        assert_ne!(src, swapped);
        let verdict = |src: &str| {
            diagnostics_of(src, "swap.synth")
                .into_iter()
                .filter(|d| d.code.contains("IMPEDANCE"))
                .map(|d| (d.code, d.severity))
                .collect::<Vec<_>>()
        };
        let original = verdict(&src);
        assert!(!original.is_empty(), "{fixture}");
        assert_eq!(original, verdict(&swapped), "{fixture}");
    }
}

#[test]
fn an_unreachable_pair_target_is_an_error_that_says_estimate() {
    let diags = diagnostics("E-SYNTH-IMPEDANCE-002__pair_unreachable_target");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-002");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    assert_eq!(flagged[0].severity, Severity::Error);
    says_pair_estimate(flagged[0]);
    names_the_pair(flagged[0].found.as_deref());
    assert!(
        with_code(&diags, "E-SYNTH-IMPEDANCE-001").is_empty(),
        "{diags:?}"
    );
}

#[test]
fn a_pair_that_may_use_inner_layers_is_labelled_not_verified_once() {
    let diags = diagnostics("W-SYNTH-IMPEDANCE-001__pair_inner_layers");
    let flagged = with_code(&diags, "W-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    says_pair_estimate(flagged[0]);
    names_the_pair(flagged[0].found.as_deref());
    assert!(
        flagged[0]
            .found
            .as_deref()
            .unwrap()
            .contains("not verified")
    );
}

/// Single-ended controlled impedance declared on a netclass, which has no
/// `diff_pair` to carry the target.
const SINGLE_ENDED_OFF_TARGET: &str = r#"board "single_ended" {
  layers 2

  netclass "RF" {
    trace_width 0.12mm
    impedance 50ohm
  }

  component U1: antenna "ant_chip_2g4"
  component R1: resistor "r_generic_0603" value "10k"

  connect U1.feed -> R1.p1 as "RF_IN" class "RF"

  keepout antenna {
    radius 10mm
  }

  stackup {
    copper 0.035mm
    insulator 0.2104mm er 4.4
    copper 0.035mm
  }
}
"#;

#[test]
fn a_single_ended_netclass_width_off_target_is_flagged() {
    let diags = diagnostics_of(SINGLE_ENDED_OFF_TARGET, "single_ended.synth");
    let flagged = with_code(&diags, "E-SYNTH-IMPEDANCE-001");
    assert_eq!(flagged.len(), 1, "{diags:?}");
    let expected = flagged[0].expected.as_deref().unwrap();
    assert!(
        expected.contains("net `RF_IN` in netclass `RF`"),
        "{expected}"
    );
}

#[test]
fn a_single_ended_netclass_without_a_width_is_not_flagged() {
    let src = SINGLE_ENDED_OFF_TARGET.replace("    trace_width 0.12mm\n", "");
    let diags = diagnostics_of(&src, "single_ended_derived.synth");
    assert!(
        diags.iter().all(|d| !d.code.contains("IMPEDANCE-001")),
        "{diags:?}"
    );
}

/// A single-ended RF feed is specified by its netclass's `impedance`
/// target. E-SYNTH-RF-003 used to accept only a `diff_pair`, so boards
/// declared a pair naming two pins of the same net to silence it.
#[test]
fn a_netclass_impedance_target_satisfies_the_rf_feed_check() {
    let with_class = r#"board "rf" {
  layers 2
  netclass "RF50" { impedance 50ohm }
  component E1: antenna "ant_chip_2g4"
  component R1: resistor "r_generic_0603" value "0"
  net "ANT_FEED" class "RF50" { E1.feed R1.p1 }
}"#;
    let diags = diagnostics_of(with_class, "rf_class.synth");
    assert!(
        with_code(&diags, "E-SYNTH-RF-003").is_empty(),
        "a netclass impedance target controls the feed: {diags:?}"
    );

    let without_target = with_class.replace("{ impedance 50ohm }", "{ clearance 0.2mm }");
    let diags = diagnostics_of(&without_target, "rf_class.synth");
    assert_eq!(
        with_code(&diags, "E-SYNTH-RF-003").len(),
        1,
        "a class without an impedance target does not: {diags:?}"
    );
}

/// A board whose `RF50` class declares a 50 ohm target and `current`, over a
/// 0.1 mm er 4.3 prepreg that makes the 50 ohm trace 0.146 mm wide.
fn rf_class_with_current(current: &str) -> String {
    format!(
        r#"board "b" {{
  layers 4
  stackup {{
    copper 0.035mm
    insulator 0.1mm er 4.3
    copper 0.035mm
    insulator 1.0mm er 4.4
    copper 0.035mm
    insulator 0.1mm er 4.3
    copper 0.035mm
  }}
  netclass "RF50" {{ impedance 50ohm current {current} }}
  component U1: antenna "ant_chip_2g4"
  component C1: capacitor "c_generic_0402" value "1pF"
  connect U1.feed -> C1.p1 as "RF_FEED" class "RF50"
}}"#
    )
}

/// absmach/synth#571 review: a class that declares both an impedance target
/// and a current must not be routed at the impedance width when that width
/// cannot carry the current. 1 A needs about 0.30 mm on 1 oz at a 10 C rise;
/// the 50 ohm trace is 0.146 mm, so no single width meets both.
#[test]
fn an_impedance_width_too_narrow_for_the_declared_current_is_an_error() {
    let diags = diagnostics_of(&rf_class_with_current("1A"), "rf_current.synth");
    let found = with_code(&diags, "E-SYNTH-NETCLASS-002");
    assert_eq!(found.len(), 1, "{diags:#?}");
    assert_eq!(found[0].severity, Severity::Error);
    assert!(found[0].title.contains("RF50"), "{}", found[0].title);
}

/// A current the 50 ohm width already carries is no conflict.
#[test]
fn an_impedance_width_that_carries_the_declared_current_is_not_reported() {
    let diags = diagnostics_of(&rf_class_with_current("100mA"), "rf_current.synth");
    assert!(
        with_code(&diags, "E-SYNTH-NETCLASS-002").is_empty(),
        "{diags:#?}"
    );
}

/// absmach/synth#571 review: whether a netclass impedance target is reachable
/// depends on the board's manufacturer floor. The 50 ohm trace here is
/// 0.1456 mm: JLC's 0.127 mm floor allows it, PCBWay's 0.15 mm does not, so
/// only the PCBWay board reports the target as unreachable.
#[test]
fn a_target_only_a_narrower_fab_reaches_is_unreachable_on_the_boards_own_fab() {
    let source = |manufacturer: &str| {
        rf_class_with_current("10mA").replace(
            "  layers 4\n",
            &format!("  layers 4\n  manufacturer \"{manufacturer}\"\n"),
        )
    };
    let jlc = diagnostics_of(&source("jlcpcb"), "rf_jlc.synth");
    assert!(
        with_code(&jlc, "E-SYNTH-IMPEDANCE-002").is_empty(),
        "{jlc:#?}"
    );
    let pcbway = diagnostics_of(&source("pcbway"), "rf_pcbway.synth");
    assert!(
        !with_code(&pcbway, "E-SYNTH-IMPEDANCE-002").is_empty(),
        "{pcbway:#?}"
    );
}
