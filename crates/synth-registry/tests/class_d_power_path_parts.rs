// SPDX-License-Identifier: Apache-2.0

//! Audited values for the CM4 carrier's power-path parts (#417). Every
//! assertion names the manufacturer datasheet, table and page the expected
//! value was read from, so a later registry edit that drifts from the
//! datasheet fails here instead of at a board review.

use std::path::Path;

use synth_registry::ElectricalType;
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

// ----- 5 V buck regulator -----

#[test]
fn the_lmr33640_carries_the_datasheets_ratings_and_pin_map() {
    let part = part("lmr33640");
    let oc = part.operating_conditions.expect("operating conditions");

    // TI SNVSB99C, 7.3 Recommended Operating Conditions, page 5:
    // VIN 3.8 V to 36 V, IOUT 0 to 4 A.
    assert_eq!(oc.min_voltage_v, Some(3.8));
    assert_eq!(oc.max_voltage_v, Some(36.0));
    assert_eq!(oc.max_current_ma, Some(4000.0));

    // 7.5 Electrical Characteristics, page 6: VFB 0.985 / 1 / 1.015 V and
    // IFB 50 nA maximum.
    assert_eq!(oc.feedback_vref_min_v, Some(0.985));
    assert_eq!(oc.feedback_vref_max_v, Some(1.015));
    assert_eq!(oc.feedback_leakage_max_a, Some(50e-9));

    // Device Comparison Table, page 3: LMR33640ADDA is the 4 A, 400 kHz
    // option. The 1 MHz option is LMR33640DDDA.
    assert_eq!(part.mpn.as_deref(), Some("LMR33640ADDA"));

    // Table 6-1 Pin Functions, page 4: PGND 1, VIN 2, EN 3, PG 4, FB 5,
    // VCC 6, BOOT 7, SW 8 and the thermal pad (AGND). The pad has no number
    // in the datasheet; 9 is the KiCad PowerPAD convention.
    let pins: Vec<(&str, &str)> = part
        .pins
        .iter()
        .map(|p| (p.name.as_str(), p.number.0.as_str()))
        .collect();
    assert_eq!(
        pins,
        vec![
            ("gnd", "1"),
            ("vin", "2"),
            ("en", "3"),
            ("pg", "4"),
            ("fb", "5"),
            ("vcc", "6"),
            ("boot", "7"),
            ("sw", "8"),
            ("pad", "9"),
        ]
    );

    // Table 6-1, page 4: EN "Can be connected directly to VIN; Do not
    // float." A pin with a do-not-float rule is required, as the LMR38010's
    // EN already is.
    let en = part
        .pins
        .iter()
        .find(|p| p.name == "en")
        .expect("the EN pin");
    assert!(en.required, "EN must not be left floating");

    // 9.2.2.5 Input Capacitor Selection, page 21: a minimum of 10 uF of
    // ceramic input capacitance plus a 220 nF high-frequency bypass. Table
    // 9-2, page 19, repeats 10 uF + 220 nF for the 5 V, 400 kHz row.
    let caps: Vec<(&str, &str, u32)> = part
        .required_decoupling
        .iter()
        .map(|d| (d.net.as_str(), d.value.as_str(), d.count))
        .collect();
    assert_eq!(caps, vec![("vin", "10uf", 1), ("vin", "220nf", 1)]);
}

// ----- 3.3 V and 1.8 V buck regulator -----

#[test]
fn the_lmr38010_carries_the_datasheets_ratings_and_pin_map() {
    let part = part("lmr38010");
    let oc = part.operating_conditions.expect("operating conditions");

    // TI SNVSC73B, 7.3 Recommended Operating Conditions, page 4: 4.2 V to
    // 80 V input, 0 to 1 A output.
    assert_eq!(oc.min_voltage_v, Some(4.2));
    assert_eq!(oc.max_voltage_v, Some(80.0));
    assert_eq!(oc.max_current_ma, Some(1000.0));

    // 7.5 Electrical Characteristics, page 5: VREF 0.985 / 1 / 1.015 V over
    // temperature. The datasheet publishes no IFB, so the registry carries
    // no feedback leakage.
    assert_eq!(oc.feedback_vref_min_v, Some(0.985));
    assert_eq!(oc.feedback_vref_max_v, Some(1.015));
    assert_eq!(oc.feedback_leakage_max_a, None);

    // Device Comparison Table, page 3: LMR38010SDDAR, 1 A, PFM (FPWM No)
    // with spread spectrum.
    assert_eq!(part.mpn.as_deref(), Some("LMR38010SDDAR"));

    // Features, page 1 ("200-kHz to 2.2-MHz adjustable switching
    // frequency") and 7.3, page 4 (frequency adjustment range 200 to
    // 2200 kHz): the RT resistor spans 200 kHz to 2.2 MHz.
    let description = part.description.as_deref().expect("a description");
    assert!(
        description.contains("200 kHz-2.2 MHz"),
        "the description must state the published RT range: {description}"
    );

    // Table 6-1 Pin Functions, page 3: GND 1, EN 2, VIN 3, RT/SYNC 4, FB 5,
    // PG 6, BOOT 7, SW 8 and the exposed pad (EP, unnumbered; 9 is the
    // KiCad convention).
    let pins: Vec<(&str, &str)> = part
        .pins
        .iter()
        .map(|p| (p.name.as_str(), p.number.0.as_str()))
        .collect();
    assert_eq!(
        pins,
        vec![
            ("gnd", "1"),
            ("en", "2"),
            ("vin", "3"),
            ("rt_sync", "4"),
            ("fb", "5"),
            ("pg", "6"),
            ("boot", "7"),
            ("sw", "8"),
            ("pad", "9"),
        ]
    );

    // Table 6-1, page 3, and 8.3.4, page 11: the RT/SYNC pin "cannot be
    // left floating or shorted to ground".
    let rt = part
        .pins
        .iter()
        .find(|p| p.name == "rt_sync")
        .expect("the RT/SYNC pin");
    assert!(rt.required);

    // 9.2.2.6 Input Capacitor Selection, page 21: at least 4.7 uF of
    // ceramic input capacitance plus 100 nF to 220 nF at the pin. The
    // registry carries 10 uF, above the minimum, and 220 nF.
    let caps: Vec<(&str, &str, u32)> = part
        .required_decoupling
        .iter()
        .map(|d| (d.net.as_str(), d.value.as_str(), d.count))
        .collect();
    assert_eq!(caps, vec![("vin", "10uf", 1), ("vin", "220nf", 1)]);
}

// ----- USB / HDMI / SD load switch -----

#[test]
fn the_tps22918_carries_the_datasheets_ratings_and_pin_types() {
    let part = part("tps22918_sot23_6");
    let oc = part.operating_conditions.expect("operating conditions");

    // TI SLVSD76C (February 2016, revised July 2017), Features, page 1:
    // "Input Voltage Range: 1 V to 5.5 V" and "2-A Maximum Continuous
    // Switch Current". Recommended Operating Conditions, page 4, sets the
    // 5.5 V maximum and gives VIN a 0 V minimum, the switch held off; the
    // 1 V figure is the range the device operates over (section 10, page
    // 20: "designed to operate from a VIN range of 1 V to 5.5 V").
    assert_eq!(oc.min_voltage_v, Some(1.0));
    assert_eq!(oc.max_voltage_v, Some(5.5));
    assert_eq!(oc.max_current_ma, Some(2000.0));

    // Pin Functions, page 3: VIN 1, GND 2, ON 3, CT 4, QOD 5, VOUT 6.
    let pins: Vec<(&str, &str)> = part
        .pins
        .iter()
        .map(|p| (p.name.as_str(), p.number.0.as_str()))
        .collect();
    assert_eq!(
        pins,
        vec![
            ("vin", "1"),
            ("gnd", "2"),
            ("on", "3"),
            ("ct", "4"),
            ("qod", "5"),
            ("vout", "6"),
        ]
    );

    // Same table: ON is "Active high switch control input. Do not leave
    // floating", repeated in 8.3.1 On and Off Control, page 13 ("This pin
    // cannot be left floating and must be driven either high or low").
    let on = part
        .pins
        .iter()
        .find(|p| p.name == "on")
        .expect("the ON pin");
    assert!(on.required, "ON must not be left floating");

    // Same table, I/O column: CT is an output. The KiCad
    // Power_Management:TPS22917DBV symbol this part names also types it
    // output, so the registry must not downgrade it to passive.
    let ct = part
        .pins
        .iter()
        .find(|p| p.name == "ct")
        .expect("the CT pin");
    assert_eq!(ct.electrical_type, ElectricalType::Output);

    // QOD is an output in the same column, but its only documented
    // connections are to VOUT through an external resistor or directly
    // (page 3; Table 4, page 15). Typing it as a driver would make that
    // wiring an ERC conflict against VOUT's power_output, so it stays
    // passive on purpose.
    let qod = part
        .pins
        .iter()
        .find(|p| p.name == "qod")
        .expect("the QOD pin");
    assert_eq!(qod.electrical_type, ElectricalType::Passive);

    // Recommended Operating Conditions, page 4: CIN 1 uF minimum.
    // 9.2.2.1 Input Capacitor (CIN), page 17: "A 1 uF ceramic capacitor,
    // CIN, placed close to the pins, is usually sufficient."
    let caps: Vec<(&str, &str, u32)> = part
        .required_decoupling
        .iter()
        .map(|d| (d.net.as_str(), d.value.as_str(), d.count))
        .collect();
    assert_eq!(caps, vec![("vin", "1uf", 1)]);

    // The description cites the document number only. The audited copy is
    // revision C (every page header: SLVSD76C - FEBRUARY 2016 - REVISED
    // JULY 2017), so the revision belongs next to the number.
    let description = part.description.as_deref().expect("a description");
    assert!(
        description.contains("SLVSD76C"),
        "the description must name the revision read: {description}"
    );

    // Package Option Addendum, page 23: TPS22918DBVR, Active, SOT-23
    // (DBV) 6, 3000 large T&R.
    assert_eq!(part.mpn.as_deref(), Some("TPS22918DBVR"));
}

// ----- Buck inductor -----

#[test]
fn the_srn6045ta_inductor_carries_the_datasheets_rated_current() {
    let part = part("l_bourns_srn6045ta_6r8m");

    // Bourns SRN6045TA series, REV. 06/24 (page 3 footer), Electrical
    // Specifications @ 25 C, page 1: SRN6045TA-6R8M, 6.8 uH +-20 %, DCR
    // 34 mOhm +-20 %, Irms 3.60 A typ, Isat 5.70 A typ.
    assert_eq!(part.mpn.as_deref(), Some("SRN6045TA-6R8M"));

    // Irms is the datasheet's rated current: General Specifications,
    // page 1, "Temperature Rise 40 C at rated Irms".
    let oc = part.operating_conditions.expect("operating conditions");
    assert_eq!(oc.max_current_ma, Some(3600.0));

    // The saturation current has no registry field. It is defined in the
    // same General Specifications block ("Rated Current ... Inductance
    // drops 30 % at Isat") and is carried in the description only.
    let description = part.description.as_deref().expect("a description");
    assert!(
        description.contains("Isat 5.7 A"),
        "the saturation current must stay on the record: {description}"
    );
}

// ----- 12 V input bulk electrolytic -----

#[test]
fn the_input_bulk_electrolytic_carries_the_series_voltage_and_part_number() {
    let part = part("c_electrolytic_smd_8x10");
    let oc = part.operating_conditions.expect("operating conditions");

    // Honor Elec "RVT-VT.pdf" (RVT series chip aluminium electrolytic), no
    // revision marked, Explanation of Part Number, page 4: the voltage code
    // 1H is 50 V, 470 is 47 uF, M is +-20 % and 0810 is the 8 x 10.2 mm
    // case. Specifications, page 1: rated voltage range 4-100 V DC and
    // nominal tolerance +-20 % at 120 Hz, +20 C.
    assert_eq!(oc.max_voltage_v, Some(50.0));
    assert_eq!(part.mpn.as_deref(), Some("RVT1H470M0810"));

    // Standard Size, page 2, 47 uF row, 50 V column: the 8 x 10.2 mm case
    // is offered at that voltage, rated 120 mA ripple at 105 C, 120 Hz.
    // There is no capacitance field in the schema, so the value lives in
    // the description and this test keeps it there.
    let description = part.description.as_deref().expect("a description");
    assert!(
        description.contains("47 uF 50 V"),
        "the capacitance and voltage must stay on the record: {description}"
    );

    // The provenance link must serve the document itself. The old
    // wmsc.lcsc.com URL answers HTTP 200 with a 142-byte HTML redirect
    // stub, not a PDF; this URL serves the audited five-page PDF
    // (SHA-256 285ae57a...). LCSC is the only host found for it.
    let prov = part.provenance.as_ref().expect("provenance");
    assert_eq!(
        prov.datasheet_url.as_deref(),
        Some(
            "https://datasheet.lcsc.com/datasheet/pdf/4ec4cfc2b89f173d2532ed891957b1a7.pdf?productCode=C2895739"
        )
    );
}

// ----- Generic ceramics -----

#[test]
fn the_generic_ceramics_keep_their_unsourced_placeholder_rating() {
    // These parts have no MPN and no manufacturer document, so the 50 V
    // below is not a datasheet value and no derating margin can be claimed
    // from it. The assertions pin what the registry says today: a later
    // part that replaces one of these fails here and must be re-audited
    // rather than inheriting this row.
    for id in ["c_generic_1206", "c_generic_0603", "c_generic_0805"] {
        let part = part(id);
        let oc = part.operating_conditions.expect("operating conditions");
        assert_eq!(oc.max_voltage_v, Some(50.0), "{id}");
        assert_eq!(part.mpn, None, "{id} has no manufacturer part number");
        let prov = part.provenance.as_ref().expect("provenance");
        assert_eq!(prov.datasheet_url, None, "{id} has no document");
    }
}
