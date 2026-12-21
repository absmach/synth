#!/usr/bin/env python3
"""Author, search, and compile an external PCIe connector through real MCP."""

from __future__ import annotations

import hashlib
import json
import os
import select
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

from check_pcie_graph_fixture import (
    EXPECTED_J4_LANES,
    FIXTURE,
    ROOT,
    SCHEMATIC,
    SOURCE_REVISION,
    verify_source_hashes,
)

REGISTRY = ROOT / "registry/parts"
PROFILE_ID = "amphenol_g14a421211112hr_oculink_x4"
KICAD_ELECTRICAL_TYPES = {
    "power_in": "power_input",
    "power_out": "power_output",
    "no_connect": "do_not_connect",
}
PROMPT = (
    "Compile a source-backed PCIe x4 external connector profile from the "
    "pinned COM Express 7 schematic. Keep the missing footprint and physical "
    "routing evidence explicit."
)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def rpc(process: subprocess.Popen[str], request_id: int, method: str, params: dict) -> dict:
    assert process.stdin is not None and process.stdout is not None
    process.stdin.write(
        json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
        + "\n"
    )
    process.stdin.flush()
    ready, _, _ = select.select([process.stdout], [], [], 45)
    if not ready:
        raise TimeoutError(f"MCP {method} exceeded the 45-second bound")
    line = process.stdout.readline()
    if not line:
        stderr = process.stderr.read() if process.stderr else ""
        raise RuntimeError(f"MCP exited before replying: {stderr[-3000:]}")
    response = json.loads(line)
    if response.get("error"):
        raise RuntimeError(f"MCP {method} failed: {response['error']}")
    return response["result"]


def call_tool(process: subprocess.Popen[str], request_id: int, name: str, args: dict) -> dict:
    result = rpc(process, request_id, "tools/call", {"name": name, "arguments": args})
    if result.get("isError"):
        raise RuntimeError(f"{name} returned an MCP error: {result}")
    content = result.get("content", [])
    text = next((item.get("text", "") for item in content if item.get("type") == "text"), "")
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f"{name} returned non-JSON text: {text[:1000]}") from exc


def export_netlist(temp: Path) -> ET.Element:
    netlist_path = temp / "com-express-7.net.xml"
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
        cwd=SCHEMATIC.parent,
        check=True,
        capture_output=True,
        text=True,
    )
    return ET.parse(netlist_path).getroot()


def quoted(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)


def connector_part_toml(netlist: ET.Element) -> str:
    component = netlist.find("./components/comp[@ref='J4']")
    if component is None:
        raise ValueError("J4 was not found in the source netlist")
    part = netlist.find("./libparts/libpart[@part='OCuLink_x4_Amphenol_G14A421211112HR']")
    if part is None:
        raise ValueError("OCuLink connector pin definitions were not exported")
    pins = part.findall("./pins/pin")
    if len(pins) != 43:
        raise ValueError(f"expected 43 connector contacts, got {len(pins)}")

    lines = [
        f"id = {quoted(PROFILE_ID)}",
        'kind = "connector"',
        'mpn = "G14A421211112HR"',
        "",
        "[footprint_dimensions]",
        "width_mm = 15.3",
        "height_mm = 9.07",
        "",
    ]
    pin_name_by_number: dict[str, str] = {}
    for pin in pins:
        number = pin.get("num")
        name = pin.get("name")
        source_type = pin.get("type")
        if not number or name is None or not source_type:
            raise ValueError("source OCuLink pin is missing number, name, or type")
        electrical_type = KICAD_ELECTRICAL_TYPES.get(source_type, source_type)
        stable_name = f"J4_{number.replace('-', '_')}"
        pin_name_by_number[number] = stable_name
        lines.extend(
            [
                "[[pins]]",
                f"name = {quoted(stable_name)}",
                f"number = {quoted(number)}",
                f"electrical_type = {quoted(electrical_type)}",
                "",
            ]
        )

    lane_signals: list[tuple[str, str]] = []
    for number, net_name in EXPECTED_J4_LANES.items():
        signal = net_name.rsplit(".", maxsplit=1)[-1]
        lane_signals.append((signal, pin_name_by_number[number]))
    lines.extend(
        [
            "[provenance]",
            'manufacturer = "Amphenol"',
            'package = "G14A421211112HR OCuLink x4 receptacle"',
            'license = "Apache-2.0"',
            'datasheet_url = "https://cdn.amphenol-cs.com/media/wysiwyg/files/drawing/g14a421x1bxxxhr.pdf"',
            "",
            "[[provenance.references]]",
            'purpose = "Exact connector identity and pin map from the pinned upstream schematic"',
            'url = "https://github.com/antmicro/com-express-7-baseboard/blob/4811fd8491dbe0cbbb738e127d3f7d1d6c1f8126/oculink.kicad_sch"',
            f"revision = {quoted(SOURCE_REVISION)}",
            'license = "Apache-2.0"',
            "",
            "[[provenance.references]]",
            'purpose = "Source-backed physical footprint envelope (User.5 body outline)"',
            'url = "https://github.com/antmicro/hardware-components/blob/372d1883e5f820588213cee4fb3d2a49286a5b3b/kicad-footprints/amphenol-g14a421211112hr/Amphenol_G14A421211112HR.kicad_mod"',
            'revision = "372d1883e5f820588213cee4fb3d2a49286a5b3b"',
            'license = "Apache-2.0"',
            "",
            "[[provenance.references]]",
            'purpose = "Product drawing linked by the upstream source; not independently reviewed by this fixture"',
            'url = "https://cdn.amphenol-cs.com/media/wysiwyg/files/drawing/g14a421x1bxxxhr.pdf"',
            'revision = "not stated in the pinned schematic"',
            'license = "NOASSERTION"',
            "",
            "[provenance.platform]",
            'roles = ["off_board_device"]',
            'families = ["oculink_x4"]',
            'package = "G14A421211112HR OCuLink x4 receptacle"',
            "pitch_mm = 0.5",
            "contact_count = 43",
            "",
            "[[provenance.platform.interfaces]]",
            'name = "PCIe x4"',
            'family = "pcie"',
            "lanes = 4",
            "pins = [" + ", ".join(quoted(pin) for _, pin in lane_signals) + "]",
            "",
        ]
    )
    for signal, pin_name in lane_signals:
        lines.extend(
            [
                "[[provenance.platform.interfaces.signals]]",
                f"signal = {quoted(signal)}",
                f"pin = {quoted(pin_name)}",
            ]
        )
    return "\n".join(lines) + "\n"


def main() -> int:
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built synth CLI binary")
    args = parser.parse_args()
    synth = args.synth.resolve()
    if not synth.is_file():
        raise SystemExit(f"Synth binary does not exist: {synth}")
    if not REGISTRY.is_dir():
        raise SystemExit(f"Tier-1 registry does not exist: {REGISTRY}")

    manifest_sha256 = verify_source_hashes()
    with tempfile.TemporaryDirectory(prefix="synth-pcie-mcp-") as temp_name:
        temp = Path(temp_name)
        netlist = export_netlist(temp)
        part_toml = connector_part_toml(netlist)
        part_digest = sha256(part_toml.encode())
        user_registry = temp / "tier2"
        user_registry.mkdir()

        env = dict(os.environ)
        env["RAYON_NUM_THREADS"] = "1"
        process = subprocess.Popen(
            [str(synth), "mcp", "--stdio", "--quiet", "--jobs", "1"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
        )
        try:
            rpc(
                process,
                1,
                "initialize",
                {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "pcie-profile-qualification", "version": "1"},
                },
            )
            authored = call_tool(
                process,
                2,
                "synth_author_part",
                {"part_toml": part_toml, "user_registry": str(user_registry)},
            )
            if authored.get("status") != "authored":
                raise ValueError(f"MCP did not author the externally sourced part: {authored}")

            manifest = call_tool(
                process,
                3,
                "synth_search_platform_capabilities",
                {
                    "role": "off_board_device",
                    "family": "oculink_x4",
                    "lanes": 4,
                    "package": "G14A421211112HR OCuLink x4 receptacle",
                    "min_evidence": "unverified",
                    "registry_path": str(REGISTRY),
                    "user_registry": str(user_registry),
                },
            )
            matches = manifest.get("matches", [])
            match = next((item for item in matches if item.get("id") == PROFILE_ID), None)
            if manifest.get("status") != "partial" or match is None:
                raise ValueError(f"MCP did not expose the part as a partial profile: {manifest}")
            if match.get("evidence_level") != "unverified":
                raise ValueError(f"incomplete connector profile was overstated: {match}")
            if "footprint is not recorded" not in match.get("evidence_gaps", []):
                raise ValueError(f"MCP overstated footprint evidence: {match}")

            synthesized = call_tool(
                process,
                4,
                "synth_synthesize",
                {
                    "prompt": PROMPT,
                    "spec": {
                        "name": "oculink_external_profile_probe",
                        "layers": 2,
                        "manufacturer": "jlcpcb",
                        "components": [
                            {
                                "refdes": "J4",
                                "kind": "connector",
                                "part_id": PROFILE_ID,
                                "value": "G14A421211112HR",
                            }
                        ],
                    },
                    "dry_run": True,
                    "registry_path": str(REGISTRY),
                    "user_registry": str(user_registry),
                },
            )
            if not synthesized.get("synthesized") or not synthesized.get("validation", {}).get("valid"):
                raise ValueError(f"MCP failed to compile the explicit Tier-2 profile: {synthesized}")
            source = synthesized.get("source", "").encode()
            evidence = {
                "schema_version": "synth.pcie-profile-mcp.v1",
                "upstream_revision": SOURCE_REVISION,
                "source_manifest_sha256": manifest_sha256,
                "prompt": PROMPT,
                "mcp_tool_sequence": [
                    "synth_author_part",
                    "synth_search_platform_capabilities",
                    "synth_synthesize(dry_run)",
                ],
                "profile_toml_sha256": part_digest,
                "capability_status": manifest["status"],
                "evidence_level": match["evidence_level"],
                "evidence_gaps": match["evidence_gaps"],
                "generated_source_sha256": sha256(source),
                "compile_valid": synthesized["validation"]["valid"],
                "physical_route_claimed": False,
            }
            print(json.dumps(evidence, sort_keys=True))
        finally:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
