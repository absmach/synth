#!/usr/bin/env python3
"""Tests for motherboard subsystem role evidence."""

import unittest
import xml.etree.ElementTree as ET

from check_m8sbc_subsystem_graph import motherboard_role_coverage


def netlist(parts):
    root = ET.Element("export")
    components = ET.SubElement(root, "components")
    for ref, value in parts.items():
        component = ET.SubElement(components, "comp", ref=ref)
        ET.SubElement(component, "value").text = value
    return root


class MotherboardRoleCoverageTests(unittest.TestCase):
    def test_m8sbc_roles_include_cpu_memory_graphics_firmware_power_and_io(self):
        parts = {
            "U1": "486Socket",
            **{f"U{i}": "HM628512" for i in range(11, 19)},
            "J1": "Bus_ISA_16bit",
            "J2": "Bus_ISA_16bit",
            "U21": "W29C020",
            "J3": "ATX-20",
            "J13": "KB",
        }
        coverage = motherboard_role_coverage(netlist(parts))
        self.assertEqual(coverage["status"], "incomplete")
        self.assertEqual(coverage["missing_roles"], ["storage_drive_interface"])
        self.assertEqual(coverage["roles"]["installed_memory"]["references"], [f"U{i}" for i in range(11, 19)])
        self.assertEqual(coverage["roles"]["graphics_expansion_socket"]["references"], ["J1", "J2"])

    def test_documented_storage_connector_completes_storage_role(self):
        parts = {
            "U1": "486Socket",
            **{f"U{i}": "HM628512" for i in range(11, 19)},
            "J1": "Bus_ISA_16bit",
            "J2": "Bus_ISA_16bit",
            "U21": "W29C020",
            "J3": "ATX-20",
            "J13": "KB",
            "J14": "SATA",
        }
        coverage = motherboard_role_coverage(netlist(parts))
        self.assertEqual(coverage["roles"]["storage_drive_interface"], {"status": "present", "references": ["J14"]})
        self.assertNotIn("storage_drive_interface", coverage["missing_roles"])

    def test_resistor_named_sata_is_not_a_storage_connector(self):
        coverage = motherboard_role_coverage(netlist({"R9": "SATA", "U1": "486Socket"}))
        self.assertEqual(coverage["roles"]["storage_drive_interface"]["status"], "missing")


if __name__ == "__main__":
    unittest.main()
