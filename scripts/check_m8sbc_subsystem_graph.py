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
import time
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "qualification/fixtures/m8sbc-486"
SOURCE = FIXTURE / "source"
SCHEMATIC = SOURCE / "homebrew_486.kicad_sch"
UPSTREAM_ISA = FIXTURE / "upstream-original/isa.kicad_sch"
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
MEMORY_REFS = {f"U{i}" for i in range(11, 19)}
BOARD_ROLE_REFS = {
    "processor_socket": {"U1": "486Socket"},
    "installed_memory": {ref: "HM628512" for ref in MEMORY_REFS},
    "graphics_expansion_socket": {"J1": "Bus_ISA_16bit", "J2": "Bus_ISA_16bit"},
    "firmware_rom": {"U21": "W29C020"},
    "system_power_input": {"J3": "ATX-20"},
    "keyboard_interface": {"J13": "KB"},
}
ISA_PATA_HOST_NETS = {
    **{str(62 - bit): f"/A{bit}" for bit in range(10)},
    **{str(40 - bit): f"/DT{bit}" for bit in range(8)},
    **{str(83 + bit): f"/DT{bit}" for bit in range(8, 16)},
    "1": "GND",
    "2": "/CPU_RESET",
    "3": "+5V",
    "13": "/FPGA/~{IO_WR}",
    "14": "/FPGA/~{IO_RD}",
    "20": "/FPGA/CLK_ISA",
    "41": "/FPGA/ISA_IO_READY",
    "42": "GND",  # AEN held low for CPU I/O on this DMA-free board.
    "64": "/FPGA/~{ISA_IOCS16}",
    "78": "+5V",
    "80": "GND",
    "81": "/FPGA/ISA_SBHE",
}


def verify_source_hashes() -> str:
    manifest = FIXTURE / "SOURCE.SHA256SUMS"
    for line in manifest.read_text(encoding="utf-8").splitlines():
        digest, relative = line.split("  ", maxsplit=1)
        if hashlib.sha256((FIXTURE / relative).read_bytes()).hexdigest() != digest:
            raise ValueError(f"source hash mismatch: {relative}")
    return hashlib.sha256(manifest.read_bytes()).hexdigest()


def verify_isa_connector_overlay() -> str:
    original = UPSTREAM_ISA.read_text(encoding="utf-8")
    start = original.index('(symbol "Connector:Bus_ISA_16bit"')
    depth = 0
    quoted = escaped = False
    end = None
    for index, character in enumerate(original[start:], start):
        if quoted:
            if escaped:
                escaped = False
            elif character == "\\":
                escaped = True
            elif character == '"':
                quoted = False
            continue
        if character == '"':
            quoted = True
        elif character == "(":
            depth += 1
        elif character == ")":
            depth -= 1
            if depth == 0:
                end = index + 1
                break
    if end is None:
        raise ValueError("upstream ISA connector symbol is not balanced")
    symbol = original[start:end]
    count = symbol.count("(pin output line")
    if count != 15:
        raise ValueError(f"expected 15 upstream ISA output pin declarations, found {count}")
    corrected = original[:start] + symbol.replace("(pin output line", "(pin passive line") + original[end:]
    actual = (SOURCE / "isa.kicad_sch").read_text(encoding="utf-8")
    if actual != corrected:
        raise ValueError("ISA connector qualification overlay differs from its documented 15 pin-type correction")
    return hashlib.sha256(actual.encode()).hexdigest()


def component_values(netlist: ET.Element) -> dict[str, str]:
    return {
        component.get("ref", ""): component.findtext("value", "")
        for component in netlist.findall("./components/comp")
    }


def motherboard_role_coverage(netlist: ET.Element) -> dict:
    """Report concrete motherboard roles and leave absent interfaces visible."""
    values = component_values(netlist)
    roles = {
        role: {"status": "present", "references": sorted(
            ref for ref, expected in requirements.items() if values.get(ref) == expected
        )}
        for role, requirements in BOARD_ROLE_REFS.items()
    }
    for role, requirements in BOARD_ROLE_REFS.items():
        if len(roles[role]["references"]) != len(requirements):
            roles[role]["status"] = "missing_or_mismatched"

    storage_refs = sorted(
        ref for ref, value in values.items()
        if ref.startswith("J") and any(token in value.upper() for token in ("SATA", "M.2", "IDE", "ATA", "NVME", "SD_CARD", "MICROSD"))
    )
    roles["storage_drive_interface"] = {
        "status": "present" if storage_refs else "missing",
        "references": storage_refs,
    }
    missing = sorted(role for role, evidence in roles.items() if evidence["status"] != "present")
    return {"status": "complete" if not missing else "incomplete", "roles": roles, "missing_roles": missing}


def isa_pata_host_mapping(netlist: ET.Element) -> dict:
    """Check both ISA sockets for the nets used by a polled primary ATA adapter."""
    slots = {"J1", "J2"}
    connected = {}
    for net in netlist.findall("./nets/net"):
        nodes = net.findall("node")
        if not any(node.get("ref") not in slots for node in nodes):
            continue
        for node in nodes:
            ref, pin = node.get("ref"), node.get("pin")
            if ref in slots and pin in ISA_PATA_HOST_NETS:
                connected.setdefault((ref, pin), []).append(net.get("name"))
    mismatches = [
        {"slot": slot, "pin": pin, "expected_net": expected, "actual_nets": actual}
        for slot in sorted(slots)
        for pin, expected in ISA_PATA_HOST_NETS.items()
        if (actual := connected.get((slot, pin), [])) != [expected]
    ]
    return {
        "status": "mapped" if not mismatches else "mismatch",
        "slots": sorted(slots),
        "contacts_per_slot": len(ISA_PATA_HOST_NETS),
        "expected_nets_by_contact": ISA_PATA_HOST_NETS,
        "mismatches": mismatches,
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


def run_kicad_json_report(command: list[str], output: Path) -> tuple[dict, float]:
    started = time.monotonic()
    subprocess.run(command, check=True, capture_output=True, text=True, timeout=90)
    return json.loads(output.read_text(encoding="utf-8")), time.monotonic() - started


def severity_counts(violations: list[dict]) -> dict[str, int]:
    counts = {"error": 0, "warning": 0, "exclusion": 0}
    for violation in violations:
        severity = violation.get("severity", "unknown")
        counts[severity] = counts.get(severity, 0) + 1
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
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built Synth CLI binary")
    parser.add_argument("--registry", type=Path, default=ROOT / "registry/parts")
    parser.add_argument("--out", type=Path, help="optional machine-readable evidence output path")
    args = parser.parse_args()
    source_manifest_sha256 = verify_source_hashes()
    isa_overlay_sha256 = verify_isa_connector_overlay()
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
        role_coverage = motherboard_role_coverage(netlist)
        pata_mapping = isa_pata_host_mapping(netlist)
        if pata_mapping["mismatches"]:
            raise ValueError(f"ISA primary ATA host mapping changed: {pata_mapping['mismatches']}")
        matched_groups = check_netlist_match(netlist, ir)

        erc_path = temp_root / "m8sbc.erc.json"
        erc, erc_seconds = run_kicad_json_report(
            ["kicad-cli", "sch", "erc", "--severity-all", "--format", "json", "--output",
             str(erc_path), str(schematic_path)],
            erc_path,
        )
        erc_violations = [item for sheet in erc.get("sheets", []) for item in sheet.get("violations", [])]
        drc_path = temp_root / "m8sbc.drc.json"
        drc, drc_seconds = run_kicad_json_report(
            ["kicad-cli", "pcb", "drc", "--severity-all", "--schematic-parity", "--refill-zones",
             "--format", "json", "--output", str(drc_path), str(board_path)],
            drc_path,
        )
        drc_violations = drc.get("violations", [])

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

        missing_iocs16 = ET.fromstring(ET.tostring(netlist))
        for net in missing_iocs16.findall("./nets/net"):
            node = net.find("node[@ref='J2'][@pin='64']")
            if node is not None:
                net.remove(node)
        if isa_pata_host_mapping(missing_iocs16)["status"] != "mismatch":
            raise SystemExit("negative test failed: missing ISA I/O width signal passed")

        evidence = {
            "schema_version": "synth.m8sbc-subsystem-graph.v1",
            "fixture": "m8sbc-486",
            "source_manifest_sha256": source_manifest_sha256,
            "qualification_overlay": {
                "change": "15 ISA connector contact pin types corrected from output to passive",
                "corrected_isa_schematic_sha256": isa_overlay_sha256,
                "upstream_isa_schematic_sha256": hashlib.sha256(UPSTREAM_ISA.read_bytes()).hexdigest(),
            },
            "tool": {"name": "kicad-cli", "version": version},
            "components_checked": len(EXPECTED_COMPONENTS),
            "subsystem_links_checked": len(EXPECTED_LINKS),
            "motherboard_role_coverage": role_coverage,
            "isa_pata_host_mapping": pata_mapping,
            "independent_netlist_comparison": {
                "tool": "KiCad schematic netlist vs Synth imported PCB graph",
                "connected_pin_groups_equal": matched_groups,
                "mismatches": 0,
                "imported_components": len(report["parts"]),
                "imported_physical_nets": report["nets"],
            },
            "independent_kicad_checks": {
                "version": version,
                "erc": {
                    "severity_counts": severity_counts(erc_violations),
                    "violations_by_type": {
                        kind: sum(item.get("type") == kind for item in erc_violations)
                        for kind in sorted({item.get("type", "unknown") for item in erc_violations})
                    },
                    "runtime_seconds": round(erc_seconds, 3),
                    "status": "blocked" if any(item.get("severity") == "error" for item in erc_violations) else "pass",
                },
                "drc": {
                    "severity_counts": severity_counts(drc_violations),
                    "unconnected_items": len(drc.get("unconnected_items", [])),
                    "schematic_parity_violations": len(drc.get("schematic_parity", [])),
                    "runtime_seconds": round(drc_seconds, 3),
                    "status": "blocked" if any(item.get("severity") == "error" for item in drc_violations)
                        or drc.get("unconnected_items") or drc.get("schematic_parity") else "pass",
                },
            },
            "negative_mutations": [
                "disconnected_second_isa_slot_rejected",
                "independent_kicad_synth_netlist_mismatch_rejected",
                "missing_isa_iocs16_rejected",
            ],
            "netlist_sha256": hashlib.sha256(output.read_bytes()).hexdigest(),
            "qualification_scope": "source-topology-only; not part, electrical, routing, or fabrication qualification",
        }
        serialized = json.dumps(evidence, sort_keys=True)
        if args.out:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            shutil.copyfile(erc_path, args.out.with_suffix(".erc.json"))
            shutil.copyfile(drc_path, args.out.with_suffix(".drc.json"))
        print(serialized)


if __name__ == "__main__":
    main()
