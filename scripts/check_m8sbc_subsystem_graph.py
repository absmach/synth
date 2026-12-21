#!/usr/bin/env python3
"""Check the pinned M8SBC mainboard's independently documented subsystems."""

from __future__ import annotations

import hashlib
import json
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "qualification/fixtures/m8sbc-486"
SOURCE = FIXTURE / "source"
SCHEMATIC = SOURCE / "homebrew_486.kicad_sch"
EXPECTED_COMPONENTS = {
    "U1": "486Socket",
    "U2": "XC2S100TQ144",
    **{f"U{i}": "HM628512" for i in range(11, 19)},
    "U21": "W29C020",
    "U9": "8254",
    "U10": "8259A-2",
    "U22": "ATmega128L-8A",
    "J1": "Bus_ISA_16bit",
    "J2": "Bus_ISA_16bit",
}
EXPECTED_LINKS = {
    ("U1", "U2"): 20,  # CPU address/data/control bus to FPGA chipset
    ("U2", "U11"): 8,   # chipset to each SRAM bank
    ("U2", "U21"): 8,   # chipset to ROM
    ("U2", "U9"): 8,    # chipset to timer
    ("U2", "U10"): 8,   # chipset to interrupt controller
    ("U2", "J1"): 20,   # chipset to first ISA slot
    ("U2", "J2"): 20,   # chipset to second ISA slot
}


def verify_source_hashes() -> str:
    manifest = FIXTURE / "SOURCE.SHA256SUMS"
    for line in manifest.read_text(encoding="utf-8").splitlines():
        digest, relative = line.split("  ", maxsplit=1)
        if hashlib.sha256((FIXTURE / relative).read_bytes()).hexdigest() != digest:
            raise ValueError(f"source hash mismatch: {relative}")
    return hashlib.sha256(manifest.read_bytes()).hexdigest()


def component_values(netlist: ET.Element) -> dict[str, str]:
    return {
        component.get("ref", ""): component.findtext("value", "")
        for component in netlist.findall("./components/comp")
    }


def shared_net_counts(netlist: ET.Element) -> dict[tuple[str, str], int]:
    counts = {pair: 0 for pair in EXPECTED_LINKS}
    for net in netlist.findall("./nets/net"):
        refs = {node.get("ref") for node in net.findall("node")}
        for first, second in counts:
            if first in refs and second in refs:
                counts[(first, second)] += 1
    return counts


def check_graph(netlist: ET.Element) -> None:
    values = component_values(netlist)
    missing = [f"{ref}={value}" for ref, value in EXPECTED_COMPONENTS.items() if values.get(ref) != value]
    if missing:
        raise ValueError("missing/mismatched M8SBC subsystem components: " + ", ".join(missing))
    links = shared_net_counts(netlist)
    weak = [f"{a}-{b}: {links[(a, b)]} nets (need {minimum})"
            for (a, b), minimum in EXPECTED_LINKS.items() if links[(a, b)] < minimum]
    if weak:
        raise ValueError("M8SBC subsystem graph is incomplete: " + "; ".join(weak))


def main() -> None:
    source_manifest_sha256 = verify_source_hashes()
    version = subprocess.run(["kicad-cli", "version"], check=True, capture_output=True, text=True).stdout.strip()
    with tempfile.TemporaryDirectory(prefix="synth-m8sbc-graph-") as temp:
        output = Path(temp) / "m8sbc.net.xml"
        subprocess.run(
            ["kicad-cli", "sch", "export", "netlist", "--format", "kicadxml", "--output", str(output), str(SCHEMATIC)],
            cwd=SOURCE, check=True, capture_output=True, text=True,
        )
        netlist = ET.parse(output).getroot()
        check_graph(netlist)

        # A removed external slot link must fail the independent graph gate.
        mutated = ET.fromstring(ET.tostring(netlist))
        for net in mutated.findall("./nets/net"):
            for node in list(net.findall("node")):
                if node.get("ref") == "J2":
                    net.remove(node)
        try:
            check_graph(mutated)
        except ValueError:
            pass
        else:
            raise SystemExit("negative test failed: disconnected second ISA slot passed")

        print(json.dumps({
            "schema_version": "synth.m8sbc-subsystem-graph.v1",
            "fixture": "m8sbc-486",
            "source_manifest_sha256": source_manifest_sha256,
            "tool": {"name": "kicad-cli", "version": version},
            "components_checked": len(EXPECTED_COMPONENTS),
            "subsystem_links_checked": len(EXPECTED_LINKS),
            "negative_mutation": "disconnected_second_isa_slot_rejected",
            "netlist_sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
            "qualification_scope": "source-topology-only; not part, electrical, routing, or fabrication qualification",
        }, sort_keys=True))


if __name__ == "__main__":
    main()
