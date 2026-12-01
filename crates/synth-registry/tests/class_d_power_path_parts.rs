// SPDX-License-Identifier: Apache-2.0

//! Audited values for the CM4 carrier's power-path parts (#417). Every
//! assertion names the manufacturer datasheet, table and page the expected
//! value was read from, so a later registry edit that drifts from the
//! datasheet fails here instead of at a board review.

use std::path::Path;

use synth_registry::load_dir;

fn registry() -> synth_registry::Registry {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root");
    load_dir(&root.join("registry").join("parts")).expect("the registry")
}

fn part(id: &str) -> synth_registry::Part {
    registry()
        .lookup(id)
        .cloned()
        .unwrap_or_else(|| panic!("{id} is missing"))
}

// ----- PTC fuse -----

#[test]
fn the_ptc_fuse_carries_the_datasheets_hold_current_and_voltage() {
    let part = part("polyfuse_2r6a_16v");
    let oc = part.operating_conditions.expect("operating conditions");

    // PTTC "Data Sheet for SMD1812 Series", Revision R (2017/06/22),
    // Electrical Characteristics, page 3: SMD1812P260TF/16, Ihold 2.60 A.
    assert_eq!(oc.max_current_ma, Some(2600.0));

    // Same table and row: Vmax 16 Vdc.
    assert_eq!(oc.max_voltage_v, Some(16.0));

    // Same table, Part Number column, and Part Number System, page 15:
    // the "/16" suffix is the 16 V special voltage rating.
    assert_eq!(part.mpn.as_deref(), Some("SMD1812P260TF/16"));

    // The provenance link must be the manufacturer's own PDF, not a
    // distributor page. The file served there is byte-identical to the
    // audited copy: PTTC, Data Sheet for SMD1812 Series, Revision R.
    let prov = part.provenance.as_ref().expect("provenance");
    assert_eq!(
        prov.datasheet_url.as_deref(),
        Some(
            "https://www.pttc.com.tw/files/Products/OCP/PPTC/SMD/file/Data%20Sheet%20for%20SMD1812%20Series%20(Rev.%20R).pdf"
        )
    );
}

// ----- P-channel MOSFET -----

#[test]
fn the_p_channel_fet_carries_the_datasheets_ratings_and_pinout() {
    let part = part("p_mosfet_dmp3098l");
    let oc = part.operating_conditions.expect("operating conditions");

    // Diodes Inc. DMP3098L, Document DS31447 Rev. 8-2 (October 2013),
    // Maximum Ratings, page 2: VDSS -30 V.
    assert_eq!(oc.max_voltage_v, Some(30.0));

    // Same table, page 2: ID -3.8 A steady state at TA = +25 °C.
    assert_eq!(oc.max_current_ma, Some(3800.0));

    // Ordering Information, page 1: DMP3098L-7 in SOT23.
    assert_eq!(part.mpn.as_deref(), Some("DMP3098L-7"));

    // Pin Configuration, page 1: G, S and D on a SOT-23. DS31447 prints no
    // pad numbers; 1/2/3 is the SOT-23 convention the KiCad SOT-23
    // footprint uses.
    let pins: Vec<(&str, &str)> = part
        .pins
        .iter()
        .map(|p| (p.name.as_str(), p.number.0.as_str()))
        .collect();
    assert_eq!(pins, vec![("g", "1"), ("s", "2"), ("d", "3")]);
}

// ----- TVS diode -----

#[test]
fn the_smaj15a_tvs_states_its_standoff_and_breakdown_window() {
    let part = part("smaj15a_tvs");
    let oc = part.operating_conditions.expect("operating conditions");

    // Littelfuse "TVS Diodes, Surface Mount - 400W, SMAJ series",
    // Revised BA 10/21/20, Electrical Characteristics, page 2, SMAJ15A
    // row: reverse stand-off voltage VR 15.0 V.
    assert_eq!(oc.max_voltage_v, Some(15.0));

    // Same row: breakdown voltage VBR 16.70 V minimum at IT = 1 mA.
    assert_eq!(oc.breakdown_voltage_min_v, Some(16.70));

    // Same row: breakdown voltage VBR 18.50 V maximum at IT = 1 mA.
    assert_eq!(oc.breakdown_voltage_max_v, Some(18.50));

    // Same row, IT column: 1 mA.
    assert_eq!(oc.breakdown_test_current_ma, Some(1.0));

    // The same row publishes a breakdown window only, so the registry
    // must not invent a nominal breakdown voltage for this part.
    assert_eq!(oc.breakdown_voltage_v, None);

    // Dimensions, page 5: DO-214AC (SMA). G, the overall length, is 4.800
    // to 5.280 mm; C, the body height, 2.400 to 2.790 mm. The registry
    // carries the maximum extents as the placement bounding box.
    let dims = part.footprint_dimensions.expect("footprint dimensions");
    assert_eq!(dims.width_mm, 5.28);
    assert_eq!(dims.height_mm, 2.79);
}
