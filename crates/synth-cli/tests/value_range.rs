// SPDX-License-Identifier: Apache-2.0

//! `synth dump-ir` gives each resistor, capacitor and inductor the range its
//! value may take, and says where the range comes from.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

const SOURCE: &str = r#"board "ranges" {
  layers 2

  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k 1%"
  component C1: capacitor "c_samsung_cl31b106kbhnnne" value "10uF"
  component C2: capacitor "c_generic_0603" value "10uF" tolerance "+80%/-20%"

  net "A" { R1.p1 R2.p1 C1.p1 C2.p1 }
  net "GND" { R1.p2 R2.p2 C1.p2 C2.p2 }
}
"#;

#[test]
fn each_part_gets_the_range_its_value_may_take() {
    let dir = std::env::temp_dir().join(format!("synth_value_range_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let path = dir.join("ranges.synth");
    std::fs::write(&path, SOURCE).expect("write the design");
    let output = registry_isolation::synth()
        .args(["dump-ir"])
        .arg(&path)
        .output()
        .expect("run synth dump-ir");
    std::fs::remove_dir_all(&dir).ok();
    assert!(output.status.success(), "dump-ir failed: {output:?}");
    let ir: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON output");
    let range = |refdes: &str| {
        let component = ir["components"]
            .as_array()
            .expect("components")
            .iter()
            .find(|c| c["refdes"] == refdes)
            .unwrap_or_else(|| panic!("{refdes} is in the IR"));
        let range = &component["value_range"];
        (
            range["low_pct"].as_f64().expect("low_pct"),
            range["high_pct"].as_f64().expect("high_pct"),
            range["from"].as_str().expect("from").to_string(),
        )
    };
    assert_eq!(range("R1"), (5.0, 5.0, "assumed".into()));
    assert_eq!(range("R2"), (1.0, 1.0, "design".into()));
    assert_eq!(range("C1"), (10.0, 10.0, "part".into()));
    assert_eq!(range("C2"), (20.0, 80.0, "design".into()));
}
