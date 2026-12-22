#!/usr/bin/env python3
"""Audit the pinned MNT Reform Next + RCORE platform and Synth imports.

This verifies licensed source hashes, independently exported KiCad netlists,
Synth-imported graphs, documented platform roles, and the 200-contact module
pin map. It does not claim Synth-generated routing or release readiness.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

from check_m8sbc_subsystem_graph import schematic_connected_groups, synth_connected_groups

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "qualification/fixtures/mnt-reform-next"
PROJECTS = {
    "mainboard": (
        FIXTURE / "source/mnt-mainboard.kicad_pcb",
        FIXTURE / "source/mnt-mainboard.kicad_sch",
    ),
    "rk3588_module": (
        FIXTURE / "module-source/mnt-rk3588-som.kicad_pcb",
        FIXTURE / "module-source/mnt-rk3588-som.kicad_sch",
    ),
}


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def run(command: list[str], *, cwd: Path = ROOT, timeout: int = 180) -> str:
    result = subprocess.run(command, cwd=cwd, check=True, capture_output=True, text=True, timeout=timeout)
    return result.stdout


def check_manifest() -> str:
    run(["sha256sum", "-c", "SOURCE.SHA256SUMS"], cwd=FIXTURE)
    return sha256(FIXTURE / "SOURCE.SHA256SUMS")


def pin_functions(netlist: ET.Element, ref: str) -> dict[str, str]:
    functions: dict[str, str] = {}
    for node in netlist.findall("./nets/net/node"):
        if node.get("ref") == ref:
            pin = node.get("pin", "")
            function = node.get("pinfunction", "")
            if not pin or not function or pin in functions:
                raise ValueError(f"{ref} has a missing or duplicate pin function at pin {pin!r}")
            functions[pin] = function
    return functions


def check_module_map(mainboard: ET.Element, module: ET.Element) -> int:
    left = pin_functions(mainboard, "U1")
    right = pin_functions(module, "U1")
    if len(left) != 200 or len(right) != 200:
        raise ValueError(f"processor-module connector must have 200 pins on both boards, got {len(left)} and {len(right)}")
    mismatches = [(pin, left[pin], right[pin]) for pin in sorted(left) if left[pin] != right.get(pin)]
    if mismatches:
        raise ValueError(f"processor-module connector pin map differs: {mismatches[:8]}")
    return len(left)


def component_values(netlist: ET.Element) -> dict[str, str]:
    return {comp.get("ref", ""): comp.findtext("value", "") for comp in netlist.findall("./components/comp")}


def check_documented_roles(mainboard: ET.Element, module: ET.Element) -> dict:
    main = component_values(mainboard)
    som = component_values(module)
    required = {"processor_module_connector": main.get("U1") == "reform2-som-connector"}
    required["nvme_m2_connectors"] = all(main.get(ref) == "1-2199230-6" for ref in ("J4", "J21"))
    required["rk3588_module_edge"] = som.get("U1") == "reform2-som-connector"
    required["module_expansion_connectors"] = all(ref in som for ref in ("J1", "J2", "J3", "J4"))
    missing = sorted(role for role, present in required.items() if not present)
    if missing:
        raise ValueError(f"documented platform roles missing or mismatched: {missing}")
    return {role: {"status": "present", "references": {
        "processor_module_connector": ["U1"],
        "nvme_m2_connectors": ["J4", "J21"],
        "rk3588_module_edge": ["U1"],
        "module_expansion_connectors": ["J1", "J2", "J3", "J4"],
    }[role]} for role in required}


def check_netlist_match_allowing_symmetric_jumpers(netlist: ET.Element, ir: dict) -> dict:
    """Compare exact groups except pin-1/pin-2 identity on two documented 0R links."""
    values = component_values(netlist)
    allowed = {"R74", "R79"}
    for ref in allowed:
        comp = next((c for c in netlist.findall("./components/comp") if c.get("ref") == ref), None)
        if values.get(ref) != "0" or comp is None or "Resistor_SMD:R_0402" not in comp.findtext("footprint", ""):
            raise ValueError(f"netlist symmetry exception is no longer a verified 0-ohm resistor: {ref}")

    def normalize(groups: set[frozenset[tuple[str, str]]]) -> set[frozenset[tuple[str, str]]]:
        return {
            frozenset((ref, "symmetric-terminal" if ref in allowed else pin) for ref, pin in group)
            for group in groups
        }

    schematic = schematic_connected_groups(netlist)
    imported = synth_connected_groups(ir)
    normalized_schematic = normalize(schematic)
    normalized_imported = normalize(imported)
    if normalized_schematic != normalized_imported:
        raise ValueError(
            "KiCad schematic and Synth-imported connected pin groups differ after the explicit 0-ohm jumper normalization: "
            f"KiCad-only={len(normalized_schematic - normalized_imported)}, "
            f"Synth-only={len(normalized_imported - normalized_schematic)}"
        )
    return {
        "raw_schematic_group_count": len(schematic),
        "raw_synth_group_count": len(imported),
        "raw_exact_mismatches": len(schematic - imported) + len(imported - schematic),
        "normalized_connected_pin_groups_equal": len(normalized_schematic),
        "normalized_mismatches": 0,
        "symmetric_zero_ohm_terminal_exceptions": sorted(allowed),
    }


def import_project(name: str, pcb: Path, schematic: Path, synth: Path, registry: Path, tier2: Path, out: Path) -> dict:
    project_out = out / name
    report = json.loads(run([
        str(synth), "import", "kicad", str(pcb), "--sch", str(schematic), "--out", str(project_out),
        "--registry", str(registry), "--user-registry", str(tier2), "--jobs", "1", "--json",
    ]))
    design = project_out / f"{pcb.stem}.synth"
    ir = json.loads(run([
        str(synth), "dump-ir", str(design), "--registry", str(registry), "--user-registry", str(tier2),
        "--jobs", "1", "--quiet",
    ]))
    netlist_path = out / f"{name}.net.xml"
    run(["kicad-cli", "sch", "export", "netlist", "--format", "kicadxml", "--output", str(netlist_path), str(schematic)])
    netlist = ET.parse(netlist_path).getroot()
    if name == "mainboard":
        matched = check_netlist_match_allowing_symmetric_jumpers(netlist, ir)
    else:
        actual = synth_connected_groups(ir)
        expected = schematic_connected_groups(netlist)
        if expected != actual:
            raise ValueError(f"{name} KiCad and Synth connected pin groups differ: {len(expected - actual)} vs {len(actual - expected)}")
        matched = {
            "raw_schematic_group_count": len(expected),
            "raw_synth_group_count": len(actual),
            "raw_exact_mismatches": 0,
            "normalized_connected_pin_groups_equal": len(expected),
            "normalized_mismatches": 0,
            "symmetric_zero_ohm_terminal_exceptions": [],
        }
    errors = sum(item.get("severity") == "error" for item in report.get("diagnostics", []))
    return {
        "components": len(report["parts"]),
        "physical_nets": report["nets"],
        "netlist_comparison": matched,
        "errors": errors,
        "warnings": sum(item.get("severity") == "warning" for item in report.get("diagnostics", [])),
        "netlist": netlist,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    synth = args.synth.resolve()
    out = args.out.resolve()
    if not synth.is_file() or (out.exists() and any(out.iterdir())):
        raise SystemExit("Synth binary must exist and the output directory must be absent or empty")
    out.mkdir(parents=True, exist_ok=True)
    manifest_digest = check_manifest()
    version = run(["kicad-cli", "version"]).strip()
    tier2 = out / "tier2"
    tier2.mkdir()
    results = {}
    with tempfile.TemporaryDirectory(prefix="mnt-reform-next-") as scratch:
        source_copy = Path(scratch) / "source"
        shutil.copytree(FIXTURE / "source", source_copy / "mainboard")
        shutil.copytree(FIXTURE / "module-source", source_copy / "module")
        for name, (pcb, schematic) in PROJECTS.items():
            board_copy = source_copy / ("mainboard" if name == "mainboard" else "module")
            results[name] = import_project(name, board_copy / pcb.name, board_copy / schematic.name,
                                           synth, ROOT / "registry/parts", tier2, out)
    pins = check_module_map(results["mainboard"]["netlist"], results["rk3588_module"]["netlist"])
    roles = check_documented_roles(results["mainboard"]["netlist"], results["rk3588_module"]["netlist"])
    evidence = {
        "schema_version": "synth.mnt-reform-next-fixture.v1",
        "fixture": "MNT Reform Next + RCORE RK3588 module",
        "source_manifest_sha256": manifest_digest,
        "synth_binary_sha256": sha256(synth),
        "kicad_cli": version,
        "platform_roles": roles,
        "module_connector": {"pin_count": pins, "matching_pin_functions": pins, "mismatches": 0},
        "projects": {name: {key: value for key, value in result.items() if key != "netlist"}
                     for name, result in results.items()},
        "scope": "KiCad-to-Synth import and paired module-interface evidence only; source copper is not Synth-generated routing evidence",
    }
    path = out / "qualification.json"
    path.write_text(json.dumps(evidence, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(evidence, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
