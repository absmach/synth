// SPDX-License-Identifier: Apache-2.0

//! Netlists written by hand, as `synth dump-ir` would give them.

#![allow(dead_code)]

use std::collections::BTreeMap;

use serde_json::{Value, json};
use synth_electrical::netlist::{Analysis, Model};
use synth_electrical::{Category, Check};
use synth_ir::Board;

pub fn pins(spec: &[(&str, &str)]) -> Value {
    Value::Array(
        spec.iter()
            .enumerate()
            .map(|(i, (name, kind))| {
                json!({"name": name, "number": (i + 1).to_string(), "electrical_type": kind})
            })
            .collect(),
    )
}

pub fn ldo() -> Value {
    json!({
        "id": "ams1117_3v3",
        "kind": "regulator",
        "mpn": "AMS1117-3.3",
        "description": "AMS1117-3.3 fixed 3.3V LDO regulator, SOT-223",
        "operating_conditions": {
            "min_voltage_v": 3.5,
            "max_voltage_v": 15.0,
            "max_current_ma": 800.0,
            "max_power_mw": 1200.0,
            "thermal_resistance_c_per_w": 90.0
        },
        "pins": pins(&[("gnd", "power_input"), ("vout", "power_output"), ("vin", "power_input")]),
        "required_decoupling": [{"net": "vin", "value": "10uf", "count": 1}],
        "provenance": {"source": "seed", "datasheet_url": "https://example.test/ams1117.pdf"}
    })
}

pub fn cap() -> Value {
    json!({
        "id": "c_generic_0603",
        "kind": "capacitor",
        "description": "Generic 0603 MLCC, X7R/X5R, any value",
        "operating_conditions": {"max_voltage_v": 50.0},
        "pins": pins(&[("p1", "passive"), ("p2", "passive")])
    })
}

pub fn res() -> Value {
    json!({
        "id": "r_generic_0603",
        "kind": "resistor",
        "description": "Generic 0603 thick-film resistor, any value",
        "operating_conditions": {"max_voltage_v": 50.0},
        "pins": pins(&[("p1", "passive"), ("p2", "passive")])
    })
}

pub fn led() -> Value {
    json!({
        "id": "led_green_0603",
        "kind": "diode",
        "description": "Green LED, 0603",
        "operating_conditions": {"forward_voltage_v": 2.0, "max_current_ma": 20.0},
        "pins": pins(&[("cathode", "passive"), ("anode", "passive")])
    })
}

pub fn header() -> Value {
    json!({
        "id": "header_1x2",
        "kind": "connector",
        "description": "1x2 pin header",
        "pins": pins(&[("p1", "passive"), ("p2", "passive")])
    })
}

pub fn tvs() -> Value {
    json!({
        "id": "d_tvs_5v",
        "kind": "diode",
        "description": "5V unidirectional TVS diode, SOD-123, ESD protection",
        "pins": pins(&[("cathode", "passive"), ("anode", "passive")])
    })
}

pub fn fuse() -> Value {
    json!({
        "id": "polyfuse",
        "kind": "fuse",
        "description": "Resettable polyfuse (PPTC), 2-pin",
        "pins": pins(&[("p1", "passive"), ("p2", "passive")])
    })
}

pub fn schottky() -> Value {
    json!({
        "id": "ss14",
        "kind": "diode",
        "description": "1A 40V Schottky diode, SMA",
        "pins": pins(&[("anode", "passive"), ("cathode", "passive")])
    })
}

pub fn pfet() -> Value {
    json!({
        "id": "p_mosfet_si2301",
        "kind": "transistor",
        "description": "Vishay Si2301 P-channel power MOSFET, SOT-23",
        "pins": pins(&[("g", "input"), ("s", "passive"), ("d", "passive")])
    })
}

pub fn mcu() -> Value {
    json!({
        "id": "mcu_x",
        "kind": "mcu",
        "mpn": "MCU-X",
        "description": "A microcontroller",
        "pins": pins(&[("vdd", "power_input"), ("gnd", "power_input"), ("pa0", "bidirectional")])
    })
}

pub fn buck() -> Value {
    json!({
        "id": "buck_x",
        "kind": "regulator",
        "mpn": "BUCK-X",
        "description": "3 A synchronous step-down converter",
        "operating_conditions": {"max_current_ma": 3000.0},
        "pins": pins(&[("in", "power_input"), ("sw", "passive"), ("gnd", "power_input")])
    })
}

pub fn inductor() -> Value {
    json!({
        "id": "l_generic_1210",
        "kind": "inductor",
        "description": "Generic 1210 inductor",
        "pins": pins(&[("p1", "passive"), ("p2", "passive")])
    })
}

pub fn mcu_drawing() -> Value {
    json!({
        "id": "mcu_y",
        "kind": "mcu",
        "mpn": "MCU-Y",
        "description": "A microcontroller with an analog supply",
        "operating_conditions": {"max_current_ma": 20.0},
        "pins": pins(&[("en", "input"), ("vdd", "power_input"), ("vdda", "power_input"), ("gnd", "power_input")])
    })
}

pub fn usb_c() -> Value {
    json!({
        "id": "usb_c_receptacle",
        "kind": "connector",
        "description": "USB-C receptacle, power only",
        "pins": pins(&[("vbus", "power_input"), ("cc", "passive"), ("gnd", "passive")])
    })
}

/// A part: reference, registry entry, value and properties.
pub type PartSpec<'a> = (&'a str, Value, Option<&'a str>, &'a [(&'a str, &'a str)]);
/// A net: name, declared volts, and `REF.pin` endpoints.
pub type NetSpec<'a> = (&'a str, Option<f64>, &'a [&'a str]);

pub fn netlist(parts: &[PartSpec<'_>], nets: &[NetSpec<'_>]) -> Value {
    let span = json!({"byte_start": 0, "byte_end": 0});
    let mut index = BTreeMap::new();
    let components: Vec<Value> = parts
        .iter()
        .enumerate()
        .map(|(id, (refdes, part, value, props))| {
            index.insert((*refdes).to_string(), (id, part.clone()));
            let mut c = json!({
                "id": id,
                "refdes": refdes,
                "kind": part["kind"],
                "part": part,
                "properties": props.iter().map(|(k, v)| ((*k).to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
                "source_span": span,
            });
            if let Some(v) = value {
                c["value"] = json!(v);
            }
            c
        })
        .collect();
    let nets: Vec<Value> = nets
        .iter()
        .enumerate()
        .map(|(id, (name, volts, ends))| {
            let endpoints: Vec<Value> = ends
                .iter()
                .map(|at| {
                    let (refdes, pin) = at.split_once('.').expect("REF.pin");
                    let (component, part) = &index[refdes];
                    let pin = part["pins"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .position(|p| p["name"] == pin)
                        .unwrap_or_else(|| panic!("{at}"));
                    json!({"component": component, "pin": pin, "source_span": span})
                })
                .collect();
            let mut net = json!({"id": id, "name": name, "endpoints": endpoints});
            if let Some(v) = volts {
                net["voltage"] = json!((v * 1e6).round() as i64);
            }
            net
        })
        .collect();
    json!({
        "name": "test",
        "layers": 2,
        "components": components,
        "nets": nets,
        "diff_pairs": [],
        "keepouts": [],
        "netclasses": [],
        "source_span": span,
    })
}

pub fn board(parts: &[PartSpec<'_>], nets: &[NetSpec<'_>]) -> Board {
    serde_json::from_value(netlist(parts, nets)).expect("a board")
}

pub fn analyse(board: &Board) -> Analysis {
    Model::new(board, BTreeMap::new()).analyse()
}

pub fn analyse_placed(board: &Board, placement: &[(&str, f64, f64)]) -> Analysis {
    let placement = placement
        .iter()
        .map(|(r, x, y)| ((*r).to_string(), (*x, *y)))
        .collect();
    Model::new(board, placement).analyse()
}

pub fn find<'a>(checks: &'a [Check], title: &str, subject: &str) -> Option<&'a Check> {
    checks.iter().find(|c| {
        c.title == title
            && (c.subject.component.as_deref() == Some(subject)
                || c.subject.components.join(", ") == subject)
    })
}

pub fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-4
}

pub fn of(checks: &[Check], category: Category) -> usize {
    checks.iter().filter(|c| c.category == category).count()
}
