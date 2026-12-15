// SPDX-License-Identifier: Apache-2.0

//! Shipped parts that once named KiCad symbols and footprints KiCad does not
//! ship (absmach/synth#96). A name that resolves to nothing does not fail a
//! check, it turns it into `unknown`, so the pin checks skipped silently. Each
//! part here is qualified against the stock libraries and every check that
//! compares it with them has to run and pass.
//!
//! Its own test binary: `registry_qualification` points `KICAD_FOOTPRINT_DIR`
//! at a fixture library for the whole process.

use std::path::{Path, PathBuf};

use synth_layout::qualify_facts::InstalledKicad;
use synth_registry::qualify::{CheckStatus, qualify_part};

const DEFAULT_FOOTPRINT_DIR: &str = "/usr/share/kicad/footprints";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

/// Whether the stock libraries are installed; a test that needs them fails
/// without them unless `SYNTH_ALLOW_MISSING_KICAD=1` says to skip.
fn stock_libraries_installed() -> bool {
    let footprint = "RF_Module.pretty/ESP32-C6-MINI-1.kicad_mod";
    let footprint_found = std::env::var("KICAD_FOOTPRINT_DIR")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain([PathBuf::from(DEFAULT_FOOTPRINT_DIR)])
        .any(|dir| dir.join(footprint).exists());
    let missing = if !footprint_found {
        Some(format!(
            "KICAD_FOOTPRINT_DIR, or {DEFAULT_FOOTPRINT_DIR}, with {footprint}"
        ))
    } else if synth_layout::kicad_lib_loader::physical_pins("Memory_EEPROM:24LC512").is_none() {
        Some("the stock KiCad symbol libraries".to_string())
    } else {
        None
    };
    match missing {
        None => true,
        Some(what) if std::env::var("SYNTH_ALLOW_MISSING_KICAD").as_deref() == Ok("1") => {
            eprintln!("skipped on purpose (SYNTH_ALLOW_MISSING_KICAD=1): needs {what}");
            false
        }
        Some(what) => {
            panic!("this test needs {what}; set it up, or set SYNTH_ALLOW_MISSING_KICAD=1 to skip")
        }
    }
}

#[test]
fn parts_that_named_missing_libraries_qualify_against_the_stock_ones() {
    if !stock_libraries_installed() {
        return;
    }
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("shipped registry loads");
    let facts = InstalledKicad;
    for id in [
        "esp32_c3_mini",
        "at24c512_eeprom",
        "m24m02_eeprom",
        "mpu6050_imu",
        // #87: a six-pad balun declared only pads 1-4.
        "balun_2g4",
        // #157: these three once named libraries KiCad does not ship.
        "tvs_array_5v",
        "mp2307_buck",
        "osc_smd_25mhz",
        // #152: the pin map is the RP2350A, not the RP2040's.
        "rp2350",
        // #428: the record once named `Transistor_FET:AO3400A`, a symbol
        // some stock libraries do not ship; it now names the generic
        // `Q_NMOS_GSD` and must still qualify against them.
        "ao3400a_nmos",
        // These named symbols or footprints KiCad does not ship, which left
        // every check against the libraries `unknown` until the name check
        // (E-SYNTH-QUAL-018/019) said so. Fixed from KiCad's own symbols.
        "23lc1024_sram",
        "apds9960_color",
        "atecc608",
        "darlington_uln2803",
        "hdc1080_humidity",
        "lm1117_3v3",
        "max30102_pulse",
        "mcp6022_dual",
        "p_mosfet_dmp3098l",
        "p_mosfet_si2301",
    ] {
        let part = registry
            .lookup(id)
            .unwrap_or_else(|| panic!("no shipped part `{id}`"));
        let q = qualify_part(part, &facts, &facts);
        // Provenance is #51's, and the 3D model is whether KiCad ships one:
        // neither compares the part with the libraries it names.
        let library_checks: Vec<_> = q
            .checks
            .iter()
            .filter(|c| !matches!(c.name.as_str(), "provenance" | "three_d_model"))
            .collect();
        assert!(
            !library_checks.is_empty(),
            "{id}: no library checks ran\n{:#?}",
            q.checks
        );
        for check in library_checks {
            assert!(
                matches!(check.status, CheckStatus::Pass | CheckStatus::NotApplicable),
                "{id}: `{}` is {:?} against the stock libraries\n{check:#?}",
                check.name,
                check.status
            );
        }
        assert!(
            !q.has_structural_defect(),
            "{id}: {:?}",
            q.structural_defects().collect::<Vec<_>>()
        );
    }
}

/// Shipped parts whose KiCad names are known not to exist, each waiting on a
/// fix that needs the manufacturer's datasheet, not a name. The list may only
/// shrink: a part added to the registry with a made-up name fails below.
const AWAITING_A_DATASHEET: [(&str, &str); 2] = [
    (
        "bh1750_lux",
        "KiCad has no WSOF6I footprint, and the declared pins (GND on 2, SDA on 3) \
         do not look like the BH1750FVI's (VCC, ADDR, GND, SDA, DVI, SCL)",
    ),
    (
        "d_bridge_rectifier",
        "the footprint name is cut short (KiCad has Diode_Bridge_DIP-4_W7.62mm_P5.08mm), \
         and the pins put AC on 1 where KiCad's D_Bridge_+AA- has +",
    ),
];

/// Every shipped part names a symbol and a footprint that KiCad ships.
#[test]
fn every_shipped_part_names_what_kicad_ships() {
    if !stock_libraries_installed() {
        return;
    }
    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("shipped registry loads");
    let facts = InstalledKicad;
    let mut wrong = Vec::new();
    for (id, part) in registry.iter() {
        let q = qualify_part(part, &facts, &facts);
        let names = q
            .checks
            .iter()
            .find(|c| c.name == "kicad_names")
            .expect("every part has the name check");
        let waiting = AWAITING_A_DATASHEET.iter().any(|(known, _)| *known == id.0);
        match (names.status, waiting) {
            (CheckStatus::Fail, false) => wrong.push(format!(
                "{}: {}",
                id.0,
                names
                    .findings
                    .iter()
                    .map(|f| f.found.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
            (CheckStatus::Fail, true) | (CheckStatus::Pass | CheckStatus::NotApplicable, false) => {
            }
            (status, true) => wrong.push(format!(
                "{}: its names now {status:?}; take it off AWAITING_A_DATASHEET",
                id.0
            )),
            (CheckStatus::Unknown, false) => wrong.push(format!(
                "{}: {}",
                id.0,
                names.unknown_reason.as_deref().unwrap_or("unknown")
            )),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
