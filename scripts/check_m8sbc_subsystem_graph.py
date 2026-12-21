#!/usr/bin/env python3
"""Check the pinned M8SBC mainboard's independently documented subsystems."""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import shutil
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
    **{("U2", f"U{i}"): 8 for i in range(11, 19)},  # chipset to all eight SRAM banks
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


def schematic_connected_groups(netlist: ET.Element) -> set[frozenset[tuple[str, str]]]:
    groups = set()
    for net in netlist.findall("./nets/net"):
        name = net.get("name", "")
        if name.startswith("unconnected-"):
            continue
        pins = frozenset((node.get("ref", ""), node.get("pin", "")) for node in net.findall("node"))
        if len(pins) > 1:
            groups.add(pins)
    return groups


def synth_connected_groups(ir: dict) -> set[frozenset[tuple[str, str]]]:
    components = ir["components"]
    groups = set()
    for net in ir["nets"]:
        pins = frozenset(
            (
                components[endpoint["component"]]["refdes"],
                components[endpoint["component"]]["part"]["pins"][endpoint["pin"]]["number"],
            )
            for endpoint in net["endpoints"]
        )
        if len(pins) > 1:
            groups.add(pins)
    return groups


def check_netlist_match(schematic: ET.Element, ir: dict) -> int:
    expected = schematic_connected_groups(schematic)
    actual = synth_connected_groups(ir)
    if expected != actual:
        only_schematic = list(expected - actual)[:3]
        only_synth = list(actual - expected)[:3]
        raise ValueError(
            "KiCad schematic and imported Synth connected-pin netlists differ: "
            f"KiCad-only={len(expected - actual)} {only_schematic}; "
            f"Synth-only={len(actual - expected)} {only_synth}"
        )
    return len(expected)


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
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built Synth CLI binary")
    parser.add_argument("--registry", type=Path, default=ROOT / "registry/parts")
    parser.add_argument("--out", type=Path, help="optional machine-readable evidence output path")
    args = parser.parse_args()
    source_manifest_sha256 = verify_source_hashes()
    version = subprocess.run(["kicad-cli", "version"], check=True, capture_output=True, text=True).stdout.strip()
    with tempfile.TemporaryDirectory(prefix="synth-m8sbc-graph-") as temp:
        temp_root = Path(temp)
        source_copy = temp_root / "source"
        shutil.copytree(SOURCE, source_copy)
        schematic_path = source_copy / SCHEMATIC.name
        board_path = source_copy / "homebrew_486.kicad_pcb"
        tier2 = temp_root / "tier2"
        import_dir = temp_root / "import"
        tier2.mkdir()
        imported = subprocess.run(
            [str(args.synth.resolve()), "import", "kicad", str(board_path), "--sch", str(schematic_path),
             "--out", str(import_dir), "--registry", str(args.registry.resolve()),
             "--user-registry", str(tier2), "--json"],
            cwd=ROOT, check=True, capture_output=True, text=True, timeout=180,
        )
        report = json.loads(imported.stdout)
        design_path = import_dir / "homebrew_486.synth"
        dump = subprocess.run(
            [str(args.synth.resolve()), "dump-ir", str(design_path), "--registry", str(args.registry.resolve()),
             "--user-registry", str(tier2), "--jobs", "1", "--quiet"],
            check=True, capture_output=True, text=True, timeout=120,
        )
        ir = json.loads(dump.stdout)
        output = temp_root / "m8sbc.net.xml"
        subprocess.run(
            ["kicad-cli", "sch", "export", "netlist", "--format", "kicadxml", "--output", str(output), str(schematic_path)],
            cwd=source_copy, check=True, capture_output=True, text=True,
        )
        netlist = ET.parse(output).getroot()
        check_graph(netlist)
        matched_groups = check_netlist_match(netlist, ir)

        mutated_ir = copy.deepcopy(ir)
        j2_index = next(i for i, component in enumerate(mutated_ir["components"]) if component["refdes"] == "J2")
        for net in mutated_ir["nets"]:
            net["endpoints"] = [endpoint for endpoint in net["endpoints"] if endpoint["component"] != j2_index]
        try:
            check_netlist_match(netlist, mutated_ir)
        except ValueError:
            pass
        else:
            raise SystemExit("negative test failed: KiCad/Synth netlist mismatch was accepted")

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

        evidence = {
            "schema_version": "synth.m8sbc-subsystem-graph.v1",
            "fixture": "m8sbc-486",
            "source_manifest_sha256": source_manifest_sha256,
            "tool": {"name": "kicad-cli", "version": version},
            "components_checked": len(EXPECTED_COMPONENTS),
            "subsystem_links_checked": len(EXPECTED_LINKS),
            "independent_netlist_comparison": {
                "tool": "KiCad schematic netlist vs Synth imported PCB graph",
                "connected_pin_groups_equal": matched_groups,
                "mismatches": 0,
                "imported_components": len(report["parts"]),
                "imported_physical_nets": report["nets"],
            },
            "negative_mutations": [
                "disconnected_second_isa_slot_rejected",
                "independent_kicad_synth_netlist_mismatch_rejected",
            ],
            "netlist_sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
            "qualification_scope": "source-topology-only; not part, electrical, routing, or fabrication qualification",
        }
        serialized = json.dumps(evidence, sort_keys=True)
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(serialized)


if __name__ == "__main__":
    main()
