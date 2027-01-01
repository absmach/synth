// SPDX-License-Identifier: Apache-2.0

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .unwrap()
}

#[test]
fn registry_integrity_check() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");

    assert!(
        registry.len() >= 100,
        "expected at least 100 parts in seed registry, found {}",
        registry.len()
    );

    for (id, part) in registry.iter() {
        assert_eq!(
            id.as_str(),
            part.id.as_str(),
            "registry key must match part.id"
        );
        assert!(
            !part.kind.is_empty(),
            "part {} must have non-empty kind",
            part.id
        );

        // Verify footprint and footprint dimensions
        assert!(
            part.kicad_footprint
                .as_ref()
                .is_some_and(|f| !f.trim().is_empty()),
            "part {} must have non-empty kicad_footprint",
            part.id
        );
        let dims = part
            .footprint_dimensions
            .as_ref()
            .unwrap_or_else(|| panic!("part {} must specify footprint_dimensions", part.id));
        assert!(
            dims.width_mm > 0.0 && dims.height_mm > 0.0,
            "part {} footprint_dimensions must be positive (got {}x{})",
            part.id,
            dims.width_mm,
            dims.height_mm
        );

        // Verify substitutes point to valid parts in the registry
        for sub in &part.substitutes {
            assert!(
                registry.lookup(sub.as_str()).is_some(),
                "part {} lists substitute {} which does not exist in registry",
                part.id,
                sub
            );
        }
    }
}

#[test]
fn diodes_number_pins_like_kicad() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");

    let mut checked = 0;
    for (_, part) in registry.iter() {
        // KiCad's 1 = cathode, 2 = anode convention is for diode symbols.
        // Controllers such as the LM74700-Q1 name sense pins ANODE and
        // CATHODE but are numbered by their own datasheets.
        if !matches!(part.kind.as_str(), "diode" | "led") {
            continue;
        }
        let number_of = |name: &str| {
            part.pins
                .iter()
                .find(|p| p.name == name)
                .map(|p| p.number.0.as_str())
        };
        let (Some(cathode), Some(anode)) = (number_of("cathode"), number_of("anode")) else {
            continue;
        };
        assert_eq!(
            (cathode, anode),
            ("1", "2"),
            "part {} must number cathode 1, anode 2 like KiCad",
            part.id
        );
        checked += 1;
    }
    assert!(
        checked >= 10,
        "expected at least 10 diodes, checked {checked}"
    );
}

#[test]
fn d_schottky_limits_are_the_datasheet_ratings_of_its_mpn() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");
    let part = registry
        .lookup("d_schottky")
        .expect("d_schottky is shipped");
    assert_eq!(part.mpn.as_deref(), Some("1N5819HW-7-F"));
    // Diodes Inc. 1N5819HW: VRRM 40 V, IO 1.0 A.
    let limits = part
        .operating_conditions
        .as_ref()
        .expect("operating limits");
    assert_eq!(limits.max_voltage_v, Some(40.0));
    assert_eq!(limits.max_current_ma, Some(1000.0));
}

#[test]
fn a_decoupling_rule_names_a_pin_the_part_has() {
    // A rule on a pin that does not exist is never checked, so it protects nothing.
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");
    for (_, part) in registry.iter() {
        for rule in &part.required_decoupling {
            for pin in std::iter::once(&rule.net).chain(rule.to.as_ref()) {
                assert!(
                    part.find_pin(pin).is_some(),
                    "part {}: required_decoupling names pin `{pin}`, which it does not have",
                    part.id
                );
            }
        }
    }
}

#[test]
fn no_two_active_parts_share_a_manufacturer_part_number() {
    use std::collections::BTreeMap;
    // Two pairs of shipped parts predate this check and are used by existing
    // boards, so renaming either would change them: they are listed rather than
    // allowed, and a new duplicate fails.
    const PREDATING: [&str; 2] = ["rp2350a", "w25q128jvsiq"];
    // The CM4 DF40 is one physical 100-pin connector split into two logical
    // 100-pin halves (J_CM4A/J_CM4B) because the CM4 pin table is published in
    // two halves. Both IDs are active on the carrier; they are not two parts.
    const SPLIT_PARTS: [&str; 1] = ["df40c-100ds-0.4v(51)"];
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");
    let mut by_mpn: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (_, part) in registry.iter() {
        if part.lifecycle != synth_registry::Lifecycle::Active {
            continue;
        }
        if let Some(mpn) = part.mpn.as_deref().filter(|m| !m.trim().is_empty()) {
            by_mpn
                .entry(mpn.to_ascii_lowercase())
                .or_default()
                .push(part.id.0.clone());
        }
    }
    let duplicates: Vec<_> = by_mpn
        .iter()
        .filter(|(mpn, ids)| {
            ids.len() > 1
                && !PREDATING.contains(&mpn.as_str())
                && !SPLIT_PARTS.contains(&mpn.as_str())
        })
        .collect();
    assert!(
        duplicates.is_empty(),
        "one canonical active id per physical part; mark the others obsolete with a substitute: {duplicates:?}"
    );
}

/// An obsolete entry is a retired name for a part, not a part to buy: it must
/// point at an active substitute, so the procurement identity lives on an
/// entry that is still offered.
#[test]
fn every_obsolete_part_names_an_active_substitute() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");
    for (_, part) in registry.iter() {
        if part.lifecycle != synth_registry::Lifecycle::Obsolete {
            continue;
        }
        assert!(
            part.substitutes.iter().any(|id| registry
                .lookup(id.as_str())
                .is_some_and(|s| s.lifecycle == synth_registry::Lifecycle::Active)),
            "obsolete part {} names no active substitute: {:?}",
            part.id,
            part.substitutes
        );
    }
}

/// A diode's built-in SPICE model is anchored at `forward_current_ma`. An
/// anchor above the part's absolute maximum current models it outside its
/// datasheet envelope, so a quoted forward point must be a current the part
/// may actually carry.
#[test]
fn diode_forward_point_is_within_the_absolute_maximum_current() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");
    for (_, part) in registry.iter() {
        let Some(limits) = part.operating_conditions.as_ref() else {
            continue;
        };
        let (Some(forward), Some(maximum)) = (limits.forward_current_ma, limits.max_current_ma)
        else {
            continue;
        };
        assert!(
            forward <= maximum,
            "part {} quotes Vf at {forward} mA, above its {maximum} mA absolute maximum",
            part.id
        );
    }
}

/// The sensor-logger reference board is the one a JLCPCB quote is taken from,
/// so none of its components may be an obsolete registry entry.
#[test]
fn the_sensor_logger_builds_no_obsolete_part() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");
    let source = std::fs::read_to_string(
        workspace_root().join("examples/sensor_logger/sensor_logger.synth"),
    )
    .expect("read sensor_logger.synth");
    let mut checked = 0;
    for line in source.lines().map(str::trim) {
        if !line.starts_with("component ") {
            continue;
        }
        let Some(id) = line.split('"').nth(1) else {
            continue;
        };
        let part = registry
            .lookup(id)
            .unwrap_or_else(|| panic!("sensor_logger names unknown part {id}"));
        assert_ne!(
            part.lifecycle,
            synth_registry::Lifecycle::Obsolete,
            "sensor_logger builds obsolete part {id}; use {:?}",
            part.substitutes
        );
        checked += 1;
    }
    assert!(checked > 0, "no components found in sensor_logger.synth");
}

/// `E-SYNTH-CONNECT-008` leaves reset pins to `E-SYNTH-RESET-001`, whose fix
/// (wire the RC) is better, and it recognises one by its `Reset` capability.
/// A part that names an input `nrst` or `reset_n` without declaring the
/// capability would fall through to the floating-input rule instead.
#[test]
fn every_input_named_like_a_reset_declares_the_reset_capability() {
    use synth_registry::{ElectricalType, PinCapability};

    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load");
    let looks_like_reset = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("reset")
            || name
                .split('_')
                .any(|token| matches!(token, "rst" | "nrst" | "rstn"))
    };
    let mut missing = Vec::new();
    for (_, part) in registry.iter() {
        for pin in &part.pins {
            // A required pin is `E-SYNTH-CONNECT-001`'s, whatever its name.
            if pin.electrical_type == ElectricalType::Input
                && !pin.required
                && looks_like_reset(&pin.name)
                && !pin.capabilities.contains(&PinCapability::Reset)
            {
                missing.push(format!("{}.{}", part.id, pin.name));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "input pins named like a reset without the `reset` capability: {missing:?}"
    );
}

/// A part drawn with KiCad's LED symbol is an LED. Listed as a plain diode,
/// a design that declares it as an LED is refused for relabelling its role
/// (an amber LED stopped an NB-IoT gateway that way).
#[test]
fn every_part_drawn_as_an_led_is_an_led() {
    let dir = workspace_root().join("registry").join("parts");
    let registry = synth_registry::load_dir(&dir).expect("seed registry must load without errors");

    let mislabelled: Vec<String> = registry
        .iter()
        .filter(|(_, part)| {
            part.kicad_symbol
                .as_deref()
                .is_some_and(|symbol| symbol == "Device:LED" || symbol.starts_with("Device:LED_"))
        })
        .filter(|(_, part)| part.kind != "led")
        .map(|(id, part)| format!("{id} (kind {})", part.kind))
        .collect();

    assert!(
        mislabelled.is_empty(),
        "parts drawn as an LED but not of kind led: {mislabelled:?}"
    );
}

/// nRF52840 routes SPI, TWI and UART to any GPIO through `PSEL`
/// (Product Specification v1.11, section 6.9), so every port pin declares them.
#[test]
fn every_nrf52840_port_pin_can_take_any_serial_function() {
    use synth_registry::PinCapability as C;

    let registry = synth_registry::load_dir(&workspace_root().join("registry").join("parts"))
        .expect("the registry");
    let part = registry.lookup("nrf52840").expect("nrf52840");
    // A port pin's name ends `p<port>_<nn>`: `p0_06`, `ain0_p0_02`.
    let port_pins: Vec<_> = part
        .pins
        .iter()
        .filter(|pin| {
            let mut words = pin.name.rsplit('_');
            words.next().is_some_and(|n| n.parse::<u8>().is_ok())
                && matches!(words.next(), Some("p0" | "p1"))
        })
        .collect();
    // 48 GPIOs on the aQFN73, less P0.18, which this part declares as `reset`.
    assert_eq!(port_pins.len(), 47);
    for pin in port_pins {
        for capability in [
            C::Gpio,
            C::SpiSck,
            C::SpiMosi,
            C::SpiMiso,
            C::SpiCs,
            C::I2cSda,
            C::I2cScl,
            C::UartTx,
            C::UartRx,
        ] {
            assert!(
                pin.capabilities.contains(&capability),
                "{}: {capability:?}",
                pin.name
            );
        }
    }
}
