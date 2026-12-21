#!/usr/bin/env python3
"""Check the source-backed COM Express 7 OCuLink x4 graph fixture."""

from __future__ import annotations

import hashlib
import json
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "qualification/fixtures/com-express-7-pcie"
SOURCE = FIXTURE / "source"
SCHEMATIC = SOURCE / "com-express-7-baseboard.kicad_sch"
SOURCE_REVISION = "4811fd8491dbe0cbbb738e127d3f7d1d6c1f8126"

# Reviewed from the pinned OCuLink sheet and independently checked against
# KiCad's hierarchical netlist export. The expected string is the exact net
# name, including the sheet path and differential polarity.
EXPECTED_J4_LANES = {
    "A3": "/OCuLink/PCIe_{x4}.RX0+",
    "A4": "/OCuLink/PCIe_{x4}.RX0-",
    "A6": "/OCuLink/PCIe_{x4}.RX1+",
    "A7": "/OCuLink/PCIe_{x4}.RX1-",
    "A12": "/OCuLink/PCIe_{REF0}.CK+",
    "A13": "/OCuLink/PCIe_{REF0}.CK-",
    "A15": "/OCuLink/PCIe_{x4}.RX2+",
    "A16": "/OCuLink/PCIe_{x4}.RX2-",
    "A18": "/OCuLink/PCIe_{x4}.RX3+",
    "A19": "/OCuLink/PCIe_{x4}.RX3-",
    "B3": "/OCuLink/PCIe_{x4}.TX0+",
    "B4": "/OCuLink/PCIe_{x4}.TX0-",
    "B6": "/OCuLink/PCIe_{x4}.TX1+",
    "B7": "/OCuLink/PCIe_{x4}.TX1-",
    "B15": "/OCuLink/PCIe_{x4}.TX2+",
    "B16": "/OCuLink/PCIe_{x4}.TX2-",
    "B18": "/OCuLink/PCIe_{x4}.TX3+",
    "B19": "/OCuLink/PCIe_{x4}.TX3-",
}


def verify_source_hashes() -> str:
    manifest = FIXTURE / "SOURCE.SHA256SUMS"
    for line in manifest.read_text(encoding="utf-8").splitlines():
        digest, relative = line.split("  ", maxsplit=1)
        path = ROOT / relative
        actual = hashlib.sha256(path.read_bytes()).hexdigest()
        if actual != digest:
            raise ValueError(f"source hash mismatch: {relative}")
    return hashlib.sha256(manifest.read_bytes()).hexdigest()


def j4_net_by_pin(netlist: ET.Element) -> dict[str, str]:
    result: dict[str, str] = {}
    nets = netlist.find("./nets")
    if nets is None:
        raise ValueError("KiCad netlist has no <nets> section")
    for net in nets.findall("net"):
        name = net.get("name")
        for node in net.findall("node"):
            if node.get("ref") == "J4":
                pin = node.get("pin")
                if pin is None or name is None:
                    raise ValueError("J4 net node is missing its pin or net name")
                result[pin] = name
    return result


def check_mapping(actual: dict[str, str], expected: dict[str, str]) -> None:
    failures = [
        f"J4.{pin}: expected {net}, got {actual.get(pin, '<unconnected>')}"
        for pin, net in expected.items()
        if actual.get(pin) != net
    ]
    if failures:
        raise ValueError("PCIe lane graph mismatch: " + "; ".join(failures))


def check_j4_identity(netlist: ET.Element) -> None:
    component = netlist.find("./components/comp[@ref='J4']")
    mpn = component.find("./fields/field[@name='MPN']") if component is not None else None
    if mpn is None or mpn.text != "G14A421211112HR":
        raise ValueError("J4 does not retain the source-backed Amphenol MPN")


def normalized_netlist_sha256(netlist: ET.Element) -> str:
    source = netlist.find("./design/source")
    if source is not None:
        source.text = str(SCHEMATIC.relative_to(ROOT))
    generated_at = netlist.find("./design/date")
    if generated_at is not None:
        generated_at.text = ""
    normalized = ET.tostring(netlist, encoding="utf-8")
    return hashlib.sha256(normalized).hexdigest()


def main() -> None:
    manifest_sha256 = verify_source_hashes()
    version = subprocess.run(
        ["kicad-cli", "version"], check=True, capture_output=True, text=True
    ).stdout.strip()
    with tempfile.TemporaryDirectory(prefix="synth-pcie-fixture-") as temp:
        netlist_path = Path(temp) / "com-express-7.net.xml"
        subprocess.run(
            [
                "kicad-cli",
                "sch",
                "export",
                "netlist",
                "--format",
                "kicadxml",
                "--output",
                str(netlist_path),
                str(SCHEMATIC),
            ],
            cwd=SOURCE,
            check=True,
            capture_output=True,
            text=True,
        )
        netlist = ET.parse(netlist_path).getroot()
        actual = j4_net_by_pin(netlist)
        check_mapping(actual, EXPECTED_J4_LANES)
        check_j4_identity(netlist)

        # Exercise the gate against a dropped lane pin and a polarity swap.
        disconnected = dict(actual)
        disconnected.pop("A3", None)
        try:
            check_mapping(disconnected, EXPECTED_J4_LANES)
        except ValueError:
            pass
        else:
            raise SystemExit("negative test failed: a disconnected RX0+ pin passed")

        swapped = dict(actual)
        swapped["A3"], swapped["A4"] = swapped.get("A4"), swapped.get("A3")
        try:
            check_mapping(swapped, EXPECTED_J4_LANES)
        except ValueError:
            pass
        else:
            raise SystemExit("negative test failed: swapped RX0 polarity passed")

        digest = normalized_netlist_sha256(netlist)
        evidence = {
            "schema_version": "synth.pcie-graph-fixture.v1",
            "fixture": "com-express-7-pcie",
            "upstream_revision": SOURCE_REVISION,
            "source_manifest_sha256": manifest_sha256,
            "tool": {"name": "kicad-cli", "version": version},
            "component": {
                "refdes": "J4",
                "manufacturer": "Amphenol",
                "mpn": "G14A421211112HR",
            },
            "channels": {
                "tx_lane_pairs": 4,
                "rx_lane_pairs": 4,
                "reference_clock_pairs": 1,
                "pins_checked": 18,
            },
            "negative_mutations": {
                "disconnected_lane_pin": "rejected",
                "swapped_differential_polarity": "rejected",
            },
            "normalized_netlist_sha256": digest,
        }
        print(json.dumps(evidence, sort_keys=True))


if __name__ == "__main__":
    main()
