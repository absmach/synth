#!/usr/bin/env python3
"""Author, search, and compile an external PCIe connector through real MCP."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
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
    SOURCE,
    SOURCE_REVISION,
    verify_source_hashes,
)

REGISTRY = ROOT / "registry/parts"
PROFILE_ID = "amphenol_g14a421211112hr_oculink_x4"
ROUTER_TIMEOUT_SECONDS = 90
MCP_ROUTE_TIMEOUT_SECONDS = ROUTER_TIMEOUT_SECONDS + 30
CLI_ROUTE_PROCESS_TIMEOUT_SECONDS = ROUTER_TIMEOUT_SECONDS + 15
KICAD_ELECTRICAL_TYPES = {
    "power_in": "power_input",
    "power_out": "power_output",
    "no_connect": "do_not_connect",
}
PROMPT = (
    "Generate a passive OCuLink x4 PCIe channel coupon from the two exact "
    "Amphenol connectors in the pinned COM Express 7 schematic. Preserve all "
    "four TX pairs, four RX pairs and the reference clock. Do not claim a "
    "processor, GPU, or complete motherboard."
)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def rpc(
    process: subprocess.Popen[str],
    request_id: int,
    method: str,
    params: dict,
    *,
    timeout_seconds: int = 45,
) -> dict:
    assert process.stdin is not None and process.stdout is not None
    process.stdin.write(
        json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
        + "\n"
    )
    process.stdin.flush()
    ready, _, _ = select.select([process.stdout], [], [], timeout_seconds)
    if not ready:
        raise TimeoutError(f"MCP {method} exceeded the {timeout_seconds}-second bound")
    line = process.stdout.readline()
    if not line:
        stderr = process.stderr.read() if process.stderr else ""
        raise RuntimeError(f"MCP exited before replying: {stderr[-3000:]}")
    response = json.loads(line)
    if response.get("error"):
        raise RuntimeError(f"MCP {method} failed: {response['error']}")
    return response["result"]


def call_tool(
    process: subprocess.Popen[str],
    request_id: int,
    name: str,
    args: dict,
    *,
    timeout_seconds: int = 45,
) -> dict:
    result = rpc(
        process,
        request_id,
        "tools/call",
        {"name": name, "arguments": args},
        timeout_seconds=timeout_seconds,
    )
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
        'kicad_footprint = "antmicro-footprints:Amphenol_G14A421211112HR"',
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


def coupon_connections() -> list[dict[str, str]]:
    connections = []
    lanes = [("A3", "A4", "B3", "B4"), ("A6", "A7", "B6", "B7"),
             ("A15", "A16", "B15", "B16"), ("A18", "A19", "B18", "B19")]
    for lane, (rx_p, rx_n, tx_p, tx_n) in enumerate(lanes):
        for src, dst in (("J4", "J5"), ("J5", "J4")):
            tx_p_pin = tx_p
            tx_n_pin = tx_n
            connections.extend(
                [
                    {"from": f"{src}.J4_{tx_p_pin}", "to": f"{dst}.J4_{rx_p}", "net": f"PCIe_L{lane}_{src}_P"},
                    {"from": f"{src}.J4_{tx_n_pin}", "to": f"{dst}.J4_{rx_n}", "net": f"PCIe_L{lane}_{src}_N"},
                ]
            )
    connections.extend(
        [
            {"from": "J4.J4_A12", "to": "J5.J4_A12", "net": "PCIe_REF_P"},
            {"from": "J4.J4_A13", "to": "J5.J4_A13", "net": "PCIe_REF_N"},
            {"from": "J4.J4_SH", "to": "J5.J4_SH", "net": "CHASSIS_SHIELD"},
        ]
    )
    return connections


def coupon_no_connects() -> list[str]:
    connected = {"A3", "A4", "A6", "A7", "A12", "A13", "A15", "A16", "A18", "A19",
                 "B3", "B4", "B6", "B7", "B15", "B16", "B18", "B19", "SH"}
    return [
        f"{ref}.J4_{row}{number}"
        for ref in ("J4", "J5")
        for row in ("A", "B")
        for number in range(1, 22)
        if f"{row}{number}" not in connected
    ]


def add_coupon_stackup_and_pair_rules(source: str) -> str:
    stackup = '''  stackup {
    copper 0.035mm
    insulator 0.0994mm er 4.1 material "3313"
    copper 0.0152mm
    insulator 0.55mm er 4.6 material "core"
    copper 0.0152mm
    insulator 0.1088mm er 4.16 material "2116"
    copper 0.0152mm
    insulator 0.55mm er 4.6 material "core"
    copper 0.0152mm
    insulator 0.0994mm er 4.1 material "3313"
    copper 0.035mm
  }
'''
    source = source.replace('  manufacturer "jlcpcb"\n', '  manufacturer "jlcpcb"\n' + stackup, 1)
    pairs = []
    for ref in ("J4", "J5"):
        for p, n in (
            ("A3", "A4"), ("A6", "A7"), ("A15", "A16"), ("A18", "A19"),
            ("B3", "B4"), ("B6", "B7"), ("B15", "B16"), ("B18", "B19"),
        ):
            pairs.append(f"  diff_pair {ref}_J4_{p} {ref}_J4_{n} {{ impedance 85ohm }}")
    pairs.extend(
        [
            "  diff_pair J4_J4_A12 J4_J4_A13 { impedance 85ohm }",
            "  diff_pair J5_J4_A12 J5_J4_A13 { impedance 85ohm }",
        ]
    )
    return source.rsplit("}", 1)[0] + "\n".join(pairs) + "\n}\n"


def main() -> int:
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built synth CLI binary")
    parser.add_argument("--out", type=Path, help="directory for the reproducible route evidence bundle")
    args = parser.parse_args()
    synth = args.synth.resolve()
    if not synth.is_file():
        raise SystemExit(f"Synth binary does not exist: {synth}")
    if not REGISTRY.is_dir():
        raise SystemExit(f"Tier-1 registry does not exist: {REGISTRY}")
    if args.out:
        args.out.mkdir(parents=True, exist_ok=True)

    manifest_sha256 = verify_source_hashes()
    git_revision = subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()
    worktree_diff = subprocess.run(
        ["git", "-C", str(ROOT), "diff", "--binary", "HEAD"],
        check=True,
        capture_output=True,
    ).stdout
    git_worktree_dirty = bool(worktree_diff)
    git_worktree_diff_sha256 = sha256(worktree_diff) if worktree_diff else None
    kicad_version = subprocess.run(
        ["kicad-cli", "version"], check=True, capture_output=True, text=True
    ).stdout.strip()
    with tempfile.TemporaryDirectory(prefix="synth-pcie-mcp-") as temp_name:
        temp = Path(temp_name)
        netlist = export_netlist(temp)
        part_toml = connector_part_toml(netlist)
        part_digest = sha256(part_toml.encode())
        user_registry = temp / "tier2"
        user_registry.mkdir()

        env = dict(os.environ)
        env["RAYON_NUM_THREADS"] = "1"
        env["KICAD_FOOTPRINT_DIR"] = str(SOURCE)
        process = subprocess.Popen(
            [
                *(
                    [shutil.which("prlimit"), "--as=6442450944", "--"]
                    if shutil.which("prlimit")
                    else []
                ),
                str(synth),
                "mcp",
                "--stdio",
                "--quiet",
                "--jobs",
                "1",
            ],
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
            if match.get("footprint") != "antmicro-footprints:Amphenol_G14A421211112HR":
                raise ValueError(f"MCP did not resolve the source-backed footprint: {match}")
            if "footprint is not recorded" in match.get("evidence_gaps", []):
                raise ValueError(f"MCP reported a gap for the source-backed footprint: {match}")

            synthesized = call_tool(
                process,
                4,
                "synth_synthesize",
                {
                    "prompt": PROMPT,
                    "spec": {
                    "name": "oculink_pcie_channel_coupon",
                    "layers": 6,
                        "manufacturer": "jlcpcb",
                        "components": [
                            {
                                "refdes": "J4",
                                "kind": "connector",
                                "part_id": PROFILE_ID,
                                "value": "G14A421211112HR",
                        },
                        {
                            "refdes": "J5",
                            "kind": "connector",
                            "part_id": PROFILE_ID,
                            "value": "G14A421211112HR",
                        },
                        ],
                    "connections": coupon_connections(),
                    "no_connects": coupon_no_connects(),
                    },
                    "dry_run": True,
                    "registry_path": str(REGISTRY),
                    "user_registry": str(user_registry),
                },
            )
            if not synthesized.get("synthesized") or not synthesized.get("validation", {}).get("valid"):
                raise ValueError(f"MCP failed to compile the explicit Tier-2 profile: {synthesized}")
            source = synthesized.get("source", "").encode()
            source = add_coupon_stackup_and_pair_rules(source.decode()).encode()
            coupon_path = temp / "oculink_pcie_channel_coupon.synth"
            coupon_path.write_bytes(source)
            exported = call_tool(
                process,
                5,
                "synth_export",
                {
                    "source": source.decode(),
                    "file_path": str(coupon_path),
                    "out_dir": str(temp / "export"),
                    "router": "fastroute",
                    "router_timeout_secs": ROUTER_TIMEOUT_SECONDS,
                    "allow_incomplete": True,
                    "fab_outputs": True,
                    "registry_path": str(REGISTRY),
                    "user_registry": str(user_registry),
                },
                timeout_seconds=MCP_ROUTE_TIMEOUT_SECONDS,
            )
            route = exported.get("routing") or {}
            route_stats = route.get("statistics") or {}
            validation = route.get("validation")
            if not isinstance(validation, dict):
                raise ValueError(
                    "PCIe channel coupon route returned no validation report; "
                    f"routing state={route.get('state') or route.get('status') or 'unknown'}; "
                    f"route={route}"
                )
            drc = validation.get("kicad_drc") or {}
            blockers = validation.get("blocking_reasons") or []
            if route_stats.get("connected_nets") != 19 or route_stats.get("open_nets") != 0:
                raise ValueError(f"PCIe channel coupon did not route all 19 nets: {route}")
            if drc.get("errors", 0) == 0 or not any("hole_clearance" in item for item in blockers):
                raise ValueError(f"expected documented manufacturer hole-clearance blockers: {route}")
            fab_outputs = exported.get("fab_outputs", {})
            if fab_outputs.get("written") is not False:
                raise ValueError(f"failed route unexpectedly emitted fabrication outputs: {fab_outputs}")

            # Exercise the non-MCP CLI with the same externally authored Tier-2
            # profile. Keep the footprint under the user registry, and remove
            # both host-wide registry variables so this proves the explicit
            # --user-registry path is sufficient.
            footprint_dir = user_registry / "footprints/antmicro-footprints.pretty"
            footprint_dir.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(
                SOURCE / "antmicro-footprints.pretty/Amphenol_G14A421211112HR.kicad_mod",
                footprint_dir / "Amphenol_G14A421211112HR.kicad_mod",
            )
            cli_env = dict(os.environ)
            cli_env.pop("SYNTH_USER_REGISTRY_DIR", None)
            cli_env.pop("KICAD_FOOTPRINT_DIR", None)
            cli_env["RAYON_NUM_THREADS"] = "1"
            placement_path = temp / "tier2-placement.json"
            place_run = subprocess.run(
                [
                    str(synth),
                    "place",
                    str(coupon_path),
                    "--registry",
                    str(REGISTRY),
                    "--user-registry",
                    str(user_registry),
                    "--jobs",
                    "1",
                    "--quiet",
                ],
                capture_output=True,
                text=True,
                env=cli_env,
                timeout=45,
                check=False,
            )
            try:
                placement = json.loads(place_run.stdout)
            except json.JSONDecodeError as error:
                raise ValueError(
                    "synth place --user-registry did not emit placement JSON: "
                    f"exit={place_run.returncode}, stderr={place_run.stderr[-4000:]}"
                ) from error
            if place_run.returncode != 0 or len(placement.get("components", [])) != 2:
                raise ValueError(
                    "synth place --user-registry did not place both externally profiled connectors: "
                    f"exit={place_run.returncode}, placement={placement}, stderr={place_run.stderr[-4000:]}"
                )
            placement_path.write_text(
                json.dumps(placement, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            cli_copper = temp / "cli-route.copper.toml"
            cli_run = subprocess.run(
                [
                    str(synth),
                    "route",
                    str(coupon_path),
                    "--registry",
                    str(REGISTRY),
                    "--user-registry",
                    str(user_registry),
                    "--router",
                    "fastroute",
                    "--router-timeout",
                    str(ROUTER_TIMEOUT_SECONDS),
                    "--jobs",
                    "1",
                    "--copper-out",
                    str(cli_copper),
                    "--pretty",
                ],
                capture_output=True,
                text=True,
                env=cli_env,
                timeout=CLI_ROUTE_PROCESS_TIMEOUT_SECONDS,
                check=False,
            )
            try:
                cli_route = json.loads(cli_run.stdout)
            except json.JSONDecodeError as error:
                raise ValueError(
                    "synth route --user-registry did not emit its JSON route record: "
                    f"exit={cli_run.returncode}, stderr={cli_run.stderr[-4000:]}"
                ) from error
            cli_route_stats = cli_route.get("statistics", {})
            cli_drc = cli_route.get("validation", {}).get("kicad_drc", {})
            cli_release_ready = cli_route.get("validation", {}).get("fabrication_ready")
            cli_blockers = cli_route.get("validation", {}).get("blocking_reasons", [])
            if (
                cli_route.get("state") != "validation_failed"
                or cli_run.returncode != 1
                or cli_route_stats.get("connected_nets") != 19
                or cli_route_stats.get("open_nets") != 0
                or cli_drc.get("errors") != 4
                or cli_release_ready is not False
                or not any("hole_clearance" in item for item in cli_blockers)
                or not cli_copper.is_file()
            ):
                raise ValueError(
                    "synth route --user-registry did not preserve the expected coupon result: "
                    f"exit={cli_run.returncode}, route={cli_route}, stderr={cli_run.stderr[-4000:]}"
                )
            cli_route_path = temp / "cli-route.json"
            cli_route_path.write_text(
                json.dumps(cli_route, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
            evidence = {
                "schema_version": "synth.pcie-profile-mcp.v1",
                "upstream_revision": SOURCE_REVISION,
                "source_manifest_sha256": manifest_sha256,
                "git_revision": git_revision,
                "git_worktree_dirty": git_worktree_dirty,
                "git_worktree_diff_sha256": git_worktree_diff_sha256,
                "synth_binary_sha256": sha256(synth.read_bytes()),
                "kicad_cli_version": kicad_version,
                "prompt": PROMPT,
                "mcp_tool_sequence": [
                    "synth_author_part",
                    "synth_search_platform_capabilities",
                    "synth_synthesize(dry_run)",
                    f"synth_export(fastroute, {ROUTER_TIMEOUT_SECONDS}-second router budget)",
                    "synth place --user-registry (two external connectors)",
                    f"synth route --user-registry(fastroute, {ROUTER_TIMEOUT_SECONDS}-second router budget)",
                ],
                "profile_toml_sha256": part_digest,
                "capability_status": manifest["status"],
                "evidence_level": match["evidence_level"],
                "evidence_gaps": match["evidence_gaps"],
                "generated_source_sha256": sha256(source),
                "compile_valid": synthesized["validation"]["valid"],
                "route_state": route.get("state"),
                "routed_nets": route_stats.get("connected_nets"),
                "open_nets": route_stats.get("open_nets"),
                "route_segments": route_stats.get("segments"),
                "route_vias": route_stats.get("vias"),
                "kicad_drc_errors": drc.get("errors"),
                "routing_blockers": blockers,
                "release_ready": exported.get("release_ready"),
                "fabrication_outputs_written": fab_outputs.get("written"),
                "fabrication_output_blockers": fab_outputs.get("blocking_reasons", []),
                "cli_route_state": cli_route.get("state"),
                "cli_routed_nets": cli_route_stats.get("connected_nets"),
                "cli_open_nets": cli_route_stats.get("open_nets"),
                "cli_kicad_drc_errors": cli_drc.get("errors"),
                "cli_release_ready": cli_release_ready,
                "cli_route_exit_code": cli_run.returncode,
                "tier2_placement_components": len(placement.get("components", [])),
                "cli_user_registry_explicit": True,
                "candidate_route_generated": True,
                "manufacturable_route_claimed": False,
            }
            evidence_files = [
                coupon_path,
                user_registry / f"{PROFILE_ID}.synth.toml",
                Path(exported["pcb_path"]),
                Path(exported["bom_path"]),
                temp / "export/oculink_pcie_channel_coupon.routing.json",
                temp / "export/oculink_pcie_channel_coupon.drc.json",
                temp / "export/oculink_pcie_channel_coupon.quality.json",
                placement_path,
                cli_copper,
                cli_route_path,
            ]
            artifact_hashes = {}
            for artifact in evidence_files:
                if not artifact.is_file():
                    continue
                artifact_hashes[artifact.name] = sha256(artifact.read_bytes())
                if args.out:
                    if artifact.stat().st_size > 5 * 1024 * 1024:
                        raise ValueError(f"qualification artifact exceeds 5 MiB cap: {artifact}")
                    shutil.copyfile(artifact, args.out / artifact.name)
            evidence["artifact_sha256"] = artifact_hashes
            if args.out:
                (args.out / "evidence.json").write_text(
                    json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8"
                )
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
    try:
        raise SystemExit(main())
    except Exception as error:
        print(f"PCIe profile MCP qualification failed: {error}", file=sys.stderr)
        raise SystemExit(1) from error
