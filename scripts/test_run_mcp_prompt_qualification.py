#!/usr/bin/env python3
"""Tests for independent graph checks in the real-MCP qualification runner."""

from __future__ import annotations

import unittest
import xml.etree.ElementTree as ET

from run_mcp_prompt_qualification import compare_kicad_netlist_to_ir


def fixture_ir() -> dict:
    return {
        "components": [
            {"refdes": "U1", "part": {"pins": [{"number": "1"}, {"number": "2"}]}},
            {"refdes": "J1", "part": {"pins": [{"number": "A"}, {"number": "B"}]}},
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


if __name__ == "__main__":
    unittest.main()
