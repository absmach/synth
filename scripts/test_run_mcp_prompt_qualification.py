#!/usr/bin/env python3
"""Tests for independent graph checks in the real-MCP qualification runner."""

from __future__ import annotations

import unittest
import xml.etree.ElementTree as ET

from run_mcp_prompt_qualification import compare_kicad_netlist_to_ir, structured_spec


def fixture_ir() -> dict:
    return {
        "components": [
            {"refdes": "U1", "kind": "ic", "escape": {"method": "underpad", "layers": ["In1.Cu"], "off": False}, "part": {"id": "test_ic", "pins": [
                {"number": "1", "name": "p1"}, {"number": "2", "name": "p2"}
            ]}},
            {"refdes": "J1", "kind": "connector", "part": {"id": "test_connector", "pins": [
                {"number": "A", "name": "a"}, {"number": "B", "name": "b"}
            ]}},
        ],
        "nets": [
            {"name": "/CPU/RESET", "endpoints": [{"component": 0, "pin": 0}, {"component": 1, "pin": 0}]},
            {"name": "CLK", "endpoints": [{"component": 0, "pin": 1}, {"component": 1, "pin": 1}]},
        ],
    }


class IndependentNetlistComparisonTests(unittest.TestCase):
    def test_matches_hierarchical_slash_escapes_and_ignores_no_connects(self):
        netlist = ET.fromstring(
            """<export><nets>
            <net code="1" name="/CPU/RESET">
              <node ref="U1" pin="1"/><node ref="J1" pin="A"/>
            </net>
            <net code="2" name="CLK">
              <node ref="U1" pin="2"/><node ref="J1" pin="B"/>
            </net>
            <net code="3" name="unconnected-(U1-Pad3)">
              <node ref="U1" pin="3"/>
            </net>
            </nets></export>"""
        )

        result = compare_kicad_netlist_to_ir(fixture_ir(), netlist)

        self.assertEqual(result["status"], "pass")
        self.assertEqual(result["input_connected_nets"], 2)
        self.assertEqual(result["kicad_connected_nets"], 2)
        self.assertEqual(result["matched_connected_nets"], 2)
        self.assertEqual(result["mismatches"], [])

    def test_rejects_a_dropped_pin_even_when_net_names_match(self):
        netlist = ET.fromstring(
            """<export><nets>
            <net code="1" name="/CPU/RESET">
              <node ref="U1" pin="1"/><node ref="J1" pin="A"/>
            </net>
            <net code="2" name="CLK">
              <node ref="U1" pin="2"/><node ref="J1" pin="A"/>
            </net>
            </nets></export>"""
        )

        result = compare_kicad_netlist_to_ir(fixture_ir(), netlist)

        self.assertEqual(result["status"], "blocked")
        self.assertEqual(result["matched_connected_nets"], 1)
        self.assertEqual(result["mismatches"][0]["net"], "CLK")


class StructuredSpecRoutingConstraintTests(unittest.TestCase):
    def test_preserves_exact_stackup_and_fabrication_netclass_values(self):
        ir = fixture_ir()
        ir.update({
            "layers": 4,
            "manufacturer": "jlc-hdi",
            "stackup": {"layers": [
                {"kind": "copper", "thickness": 35000},
                {"kind": "insulator", "thickness": 100000, "er": 4200000, "material": "FR4"},
                {"kind": "copper", "thickness": 18000},
                {"kind": "insulator", "thickness": 200000, "er": 4200000, "material": "FR4"},
                {"kind": "copper", "thickness": 18000},
                {"kind": "insulator", "thickness": 100000, "er": 4200000, "material": "FR4"},
                {"kind": "copper", "thickness": 35000},
            ]},
            "netclasses": [{
                "name": "Default", "trace_width": 100000, "clearance": 100000,
                "via_diameter": 250000, "via_drill": 100000,
            }],
            "required_processes": ["via_in_pad"],
        })

        spec = structured_spec(ir, "probe")

        self.assertEqual(spec["manufacturer"], "jlc-hdi")
        self.assertEqual(len(spec["stackup"]), 7)
        self.assertEqual(spec["stackup"][1], {
            "kind": "insulator", "thickness_mm": 0.1, "er": 4.2, "material": "FR4"
        })
        self.assertEqual(spec["netclasses"][0], {
            "name": "Default", "trace_width_mm": 0.1, "clearance_mm": 0.1,
            "via_diameter_mm": 0.25, "via_drill_mm": 0.1,
        })
        self.assertEqual(spec["requires"], ["via_in_pad"])
        self.assertEqual(spec["components"][0]["escape"], {
            "method": "underpad", "layers": ["In1.Cu"]
        })


if __name__ == "__main__":
    unittest.main()
