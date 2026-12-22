#!/usr/bin/env python3
"""Regenerate and compile a complex reference brief through the real MCP stdio API.

The design IR is converted to the structured spec expected from an agent after
reading the paired prompt. This isolates the MCP generation/compile path from
LLM variance while retaining the original prompt and real registry part IDs.
Optional physical export exercises placement, routing, and independent KiCad
checks separately from source/topology parity.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import select
import signal
import subprocess
import sys
import time
import tomllib
import xml.etree.ElementTree as ET
from pathlib import Path


REPO_ROOT = Path(__file__).resolve().parents[1]

# Mini-ITX 170 x 170 mm outline and the C/F/H/J ATX mounting subset. The
# coordinates are measured from the bottom-left board corner and follow the
# dimensioned mounting drawing in the Intel Mini-ITX addendum (v1.1): C/F at
# y=165.10 mm, H at y=33.02 mm, J at y=10.16 mm, and x=6.35/163.83 mm.
MINI_ITX_HOLES_MM = {
    "H1": (6.35, 165.10),  # C
    "H2": (163.83, 165.10),  # F
    "H4": (6.35, 33.02),  # H
    "H3": (163.83, 10.16),  # J
}


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def summarize_kicad_violations(violations: list[dict]) -> dict[str, int]:
    counts = {"error": 0, "warning": 0, "exclusion": 0}
    for violation in violations:
        severity = violation.get("severity", "unknown")
        counts[severity] = counts.get(severity, 0) + 1
    return counts


def registry_sha256(registry: Path) -> str:
    """Hash a Tier-2 tree by relative path and content, independent of mtimes."""
    digest = hashlib.sha256()
    for path in sorted(item for item in registry.rglob("*") if item.is_file()):
        relative = path.relative_to(registry).as_posix().encode()
        digest.update(len(relative).to_bytes(8, "big"))
        digest.update(relative)
        data = path.read_bytes()
        digest.update(len(data).to_bytes(8, "big"))
        digest.update(data)
    return digest.hexdigest()


def placement_sidecar_text(
    placement: dict, ir: dict, width_mm: float, height_mm: float, form_factor: str = "custom"
) -> str:
    """Translate the public MCP placement into the closed Synth layout format."""
    placed = placement.get("component_placements", [])
    components = ir.get("components", [])
    ids = [item.get("id") for item in placed]
    if len(placed) != len(components) or sorted(ids) != list(range(len(components))):
        raise ValueError(
            f"placement IDs must cover all {len(components)} components exactly once; got {ids}"
        )
    rotations = {"Zero": 0, "Ninety": 90, "OneEighty": 180, "TwoSeventy": 270}
    outline = [
        {"x": 0.0, "y": 0.0},
        {"x": width_mm, "y": 0.0},
        {"x": width_mm, "y": height_mm},
        {"x": 0.0, "y": height_mm},
    ]
    outline_toml = "[" + ", ".join(
        f"{{ x = {point['x']:.6f}, y = {point['y']:.6f} }}" for point in outline
    ) + "]"
    if form_factor == "mini-itx" and (width_mm, height_mm) != (170.0, 170.0):
        raise ValueError("Mini-ITX requires a 170 x 170 mm board outline")
    if form_factor not in ("custom", "mini-itx"):
        raise ValueError(f"unsupported board form factor: {form_factor}")
    ref_to_position = {}
    if form_factor == "mini-itx":
        ref_to_position = {
            component["refdes"]: MINI_ITX_HOLES_MM[component["refdes"]]
            for component in components
            if component.get("kind") == "mounting_hole" and component.get("refdes") in MINI_ITX_HOLES_MM
        }
        if set(ref_to_position) != set(MINI_ITX_HOLES_MM):
            raise ValueError("Mini-ITX requires the four mounting-hole references H1-H4")
    lines = ["schema_version = 2", f"outline = {outline_toml}", ""]
    for item in sorted(placed, key=lambda component: component["id"]):
        rotation = item.get("rotation")
        side = item.get("layer")
        center = item.get("center", {})
        if rotation not in rotations or side not in ("Top", "Bottom"):
            raise ValueError(f"unsupported placement transform for component {item['id']}: {item}")
        if not isinstance(center.get("x_nm"), int) or not isinstance(center.get("y_nm"), int):
            raise ValueError(f"placement has invalid footprint-origin coordinates: {item}")
        refdes = components[item["id"]]["refdes"]
        x_mm, y_mm = center["x_nm"] / 1_000_000, center["y_nm"] / 1_000_000
        source = "agent"
        if refdes in ref_to_position:
            x_mm, y_mm = ref_to_position[refdes]
            source = "imported"
        lines.extend([
            f"[components.{json.dumps(refdes)}]",
            f"x = {x_mm:.6f}",
            f"y = {y_mm:.6f}",
            f"rotation = {rotations[rotation]}",
            'priority = "hard"',
            f'source = "{source}"',
            "",
        ])
    text = "\n".join(lines)
    parsed = tomllib.loads(text)
    if parsed.get("schema_version") != 2 or len(parsed.get("components", {})) != len(components):
        raise ValueError("generated placement sidecar did not round-trip all components")
    return text


def structured_spec(ir: dict, name: str) -> dict:
    components = ir["components"]
    spec_components = []
    for component in components:
        item = {
            "refdes": component["refdes"],
            "kind": component["kind"],
            "part_id": component["part"]["id"],
        }
        if component.get("value"):
            item["value"] = component["value"]
        escape = component.get("escape")
        if escape:
            escape_spec = {}
            if escape.get("method"):
                escape_spec["method"] = escape["method"]
            if escape.get("layers"):
                escape_spec["layers"] = escape["layers"]
            if escape.get("off"):
                escape_spec["off"] = True
            item["escape"] = escape_spec
        spec_components.append(item)

    connections = []
    for net in ir["nets"]:
        endpoints = [
            f"{components[endpoint['component']]['refdes']}."
            f"{components[endpoint['component']]['part']['pins'][endpoint['pin']]['name']}"
            for endpoint in net["endpoints"]
        ]
        if len(endpoints) > 1:
            connections.extend(
                {"from": endpoints[0], "to": endpoint, "net": net["name"]}
                for endpoint in endpoints[1:]
            )

    stackup = None
    if isinstance(ir.get("stackup"), dict):
        stackup = []
        for layer in ir["stackup"].get("layers", []):
            converted = {
                "kind": layer["kind"],
                "thickness_mm": layer["thickness"] / 1_000_000,
            }
            if layer["kind"] == "insulator":
                converted["er"] = layer["er"] / 1_000_000
                if layer.get("material"):
                    converted["material"] = layer["material"]
            stackup.append(converted)

    netclasses = []
    for netclass in ir.get("netclasses", []):
        converted = {"name": netclass["name"]}
        for source, target in (
            ("trace_width", "trace_width_mm"),
            ("clearance", "clearance_mm"),
            ("via_diameter", "via_diameter_mm"),
            ("via_drill", "via_drill_mm"),
            ("max_length", "max_length_mm"),
            ("max_skew", "max_skew_mm"),
        ):
            if netclass.get(source) is not None:
                converted[target] = netclass[source] / 1_000_000
        if netclass.get("impedance") is not None:
            converted["impedance_ohm"] = netclass["impedance"] / 1_000_000
        if netclass.get("current") is not None:
            converted["current_a"] = netclass["current"] / 1_000_000
        if netclass.get("plane"):
            converted["plane"] = True
        if netclass.get("edge_rate"):
            converted["edge_rate"] = netclass["edge_rate"]
        if netclass.get("protected") is not None:
            converted["protected"] = netclass["protected"]
        if netclass.get("layers"):
            converted["layers"] = netclass["layers"]
        netclasses.append(converted)

    result = {
        "name": name,
        "layers": ir["layers"],
        "manufacturer": ir.get("manufacturer") or "jlcpcb",
        "components": spec_components,
        "connections": connections,
        "no_connects": [
            f"{endpoint['refdes']}.{endpoint['pin']}"
            for endpoint in ir.get("no_connects", [])
        ],
    }
    if stackup is not None:
        result["stackup"] = stackup
    if netclasses:
        result["netclasses"] = netclasses
    required_processes = ir.get("required_processes", [])
    if required_processes:
        if not isinstance(required_processes, list) or not all(
            isinstance(process, str) and process for process in required_processes
        ):
            raise ValueError("IR required_processes must be a list of non-empty process names")
        result["requires"] = required_processes
    return result


def topology_signature(ir: dict) -> dict:
    components = ir["components"]
    return {
        "components": sorted(
            (item["refdes"], item["kind"], item["part"]["id"])
            for item in components
        ),
        "nets": sorted(
            (
                net["name"],
                sorted(
                    (
                        components[endpoint["component"]]["refdes"],
                        components[endpoint["component"]]["part"]["pins"][endpoint["pin"]]["name"],
                    )
                    for endpoint in net["endpoints"]
                ),
            )
            for net in ir["nets"]
            if len(net["endpoints"]) > 1
        ),
        "no_connects": sorted(
            (item["refdes"], item["pin"]) for item in ir.get("no_connects", [])
        ),
    }


def normalized_kicad_net_name(name: str) -> str:
    """Decode KiCad netlist escapes used for literal slash characters."""
    return name.replace("{slash}", "/")


def ir_connected_net_groups(ir: dict) -> dict[str, frozenset[tuple[str, str]]]:
    """Return named multi-pin connectivity groups from the compiled IR."""
    components = ir["components"]
    groups: dict[str, frozenset[tuple[str, str]]] = {}
    for net in ir["nets"]:
        pins = frozenset(
            (
                components[endpoint["component"]]["refdes"],
                components[endpoint["component"]]["part"]["pins"][endpoint["pin"]]["number"],
            )
            for endpoint in net["endpoints"]
        )
        if len(pins) > 1:
            groups[normalized_kicad_net_name(net["name"])] = pins
    return groups


def kicad_connected_net_groups(netlist: ET.Element) -> dict[str, frozenset[tuple[str, str]]]:
    """Return KiCad's named multi-pin connectivity groups, excluding no-connects."""
    groups: dict[str, frozenset[tuple[str, str]]] = {}
    for net in netlist.findall("./nets/net"):
        name = net.get("name", "")
        if name.startswith("unconnected-"):
            continue
        pins = frozenset(
            (node.get("ref", ""), node.get("pin", ""))
            for node in net.findall("node")
        )
        if len(pins) > 1:
            groups[name] = pins
    return groups


def compare_kicad_netlist_to_ir(ir: dict, netlist: ET.Element) -> dict:
    """Compare every connected named KiCad pin group with the compiled IR."""
    expected = ir_connected_net_groups(ir)
    actual = kicad_connected_net_groups(netlist)
    mismatches = []
    for name in sorted(expected.keys() | actual.keys()):
        if expected.get(name) != actual.get(name):
            mismatches.append(
                {
                    "net": name,
                    "ir_pins": sorted(expected[name]) if name in expected else None,
                    "kicad_pins": sorted(actual[name]) if name in actual else None,
                }
            )
    return {
        "status": "pass" if not mismatches else "blocked",
        "input_connected_nets": len(expected),
        "kicad_connected_nets": len(actual),
        "matched_connected_nets": len(expected) - len(mismatches),
        "mismatches": mismatches[:20],
        "mismatches_omitted": max(0, len(mismatches) - 20),
    }


def process_tree_rss_bytes(root_pid: int) -> int | None:
    pending = [root_pid]
    visited: set[int] = set()
    rss_bytes = 0
    try:
        page_size = os.sysconf("SC_PAGE_SIZE")
    except (AttributeError, OSError, ValueError):
        return None
    while pending:
        pid = pending.pop()
        if pid in visited:
            continue
        visited.add(pid)
        proc = Path("/proc") / str(pid)
        try:
            rss_bytes += int((proc / "statm").read_text().split()[1]) * page_size
            children = (proc / "task" / str(pid) / "children").read_text().split()
            pending.extend(int(child) for child in children)
        except (FileNotFoundError, IndexError, PermissionError, ProcessLookupError, ValueError):
            continue
    return rss_bytes or None


def rpc(
    process: subprocess.Popen[str],
    request_id: int,
    method: str,
    params: dict,
    timeout_secs: float = 180,
    metrics: dict | None = None,
) -> dict:
    assert process.stdin is not None and process.stdout is not None
    process.stdin.write(
        json.dumps({"jsonrpc": "2.0", "id": request_id, "method": method, "params": params})
        + "\n"
    )
    process.stdin.flush()
    deadline = time.monotonic() + timeout_secs
    ready = []
    while not ready:
        if metrics is not None:
            resident = process_tree_rss_bytes(process.pid)
            if resident is not None:
                metrics["peak_process_tree_rss_bytes"] = max(
                    metrics.get("peak_process_tree_rss_bytes", 0), resident
                )
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"MCP {method} response exceeded {timeout_secs:g} seconds")
        ready, _, _ = select.select([process.stdout], [], [], min(0.5, remaining))
    line = process.stdout.readline()
    if not line:
        stderr = process.stderr.read() if process.stderr else ""
        raise RuntimeError(f"MCP server exited before replying: {stderr[-4000:]}")
    response = json.loads(line)
    if response.get("error"):
        raise RuntimeError(f"MCP {method} failed: {response['error']}")
    return response["result"]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built synth CLI binary")
    parser.add_argument("--design", type=Path, required=True, help="reference .synth source")
    parser.add_argument("--prompt", type=Path, required=True, help="paired human-readable prompt")
    parser.add_argument("--out", type=Path, required=True, help="evidence output directory")
    parser.add_argument("--name", default="complex_prompt_qualification")
    parser.add_argument(
        "--jobs",
        type=int,
        choices=range(1, 5),
        default=1,
        help="bounded Synth/MCP worker count (default: 1)",
    )
    parser.add_argument("--registry", type=Path, help="Tier-1 registry; defaults to this checkout")
    parser.add_argument(
        "--user-registry",
        type=Path,
        help="optional Tier-2 directory containing externally researched platform profiles",
    )
    parser.add_argument(
        "--export-router",
        choices=(
            "fastroute",
            "freerouting",
            "oxitrace",
            "kicad-routing-tools",
            "tau",
            "trouting",
            "pcb-router",
        ),
        help="also call synth_export and capture a bounded physical draft; never relaxes release gates",
    )
    parser.add_argument(
        "--export-timeout-secs",
        type=int,
        default=30,
        help="whole-router budget when --export-router is enabled (default: 30)",
    )
    parser.add_argument(
        "--krt-ordering",
        choices=("mps", "inside_out", "original", "bus"),
        help="KicadRoutingTools net ordering; forwarded through synth_export",
    )
    parser.add_argument(
        "--krt-grid-step-mm",
        type=float,
        help="KRT maze grid in millimetres (0.025 to 1.0); does not change fab floors",
    )
    parser.add_argument(
        "--krt-net",
        action="append",
        default=[],
        help="route one KRT net-name pattern; repeat for a bounded net batch",
    )
    parser.add_argument(
        "--place-route-iterate",
        action="store_true",
        help="let synth_export route bounded placement candidates before choosing one",
    )
    parser.add_argument(
        "--place-route-budget-secs",
        type=int,
        default=0,
        help="seconds reserved for candidate placement routes (0 uses the MCP default)",
    )
    parser.add_argument(
        "--export-response-timeout-secs",
        type=float,
        default=180,
        help="maximum MCP response wait for synth_export (default: 180)",
    )
    parser.add_argument(
        "--export-layout",
        type=Path,
        help="optional source-derived placement sidecar for synth_export; copper is not imported",
    )
    parser.add_argument("--export-board-width-mm", type=float, help="explicit board width for generated MCP placement")
    parser.add_argument("--export-board-height-mm", type=float, help="explicit board height for generated MCP placement")
    parser.add_argument(
        "--form-factor", choices=("custom", "mini-itx"), default="custom",
        help="apply a documented case form factor and its mounting-hole pattern",
    )
    parser.add_argument(
        "--placement-response-timeout-secs",
        type=float,
        default=90,
        help="maximum MCP response wait for explicit-dimension placement (default: 90)",
    )
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    design = args.design.resolve()
    prompt = args.prompt.read_text()
    registry = (args.registry or REPO_ROOT / "registry" / "parts").resolve()
    if not registry.is_dir():
        raise SystemExit(f"Tier-1 registry is not a directory: {registry}")
    if args.user_registry is not None and not args.user_registry.is_dir():
        raise SystemExit(f"Tier-2 user registry is not a directory: {args.user_registry}")
    if args.export_timeout_secs < 1:
        raise SystemExit("--export-timeout-secs must be positive")
    if args.place_route_budget_secs < 0:
        raise SystemExit("--place-route-budget-secs cannot be negative")
    if args.place_route_iterate and not args.export_router:
        raise SystemExit("--place-route-iterate requires --export-router")
    if args.export_response_timeout_secs <= 0:
        raise SystemExit("--export-response-timeout-secs must be positive")
    if args.placement_response_timeout_secs <= 0:
        raise SystemExit("--placement-response-timeout-secs must be positive")
    if (args.export_board_width_mm is None) != (args.export_board_height_mm is None):
        raise SystemExit("--export-board-width-mm and --export-board-height-mm must be supplied together")
    if args.export_board_width_mm is not None and args.export_layout is not None:
        raise SystemExit("generated explicit-dimension placement cannot be combined with --export-layout")
    if args.form_factor == "mini-itx" and (args.export_board_width_mm, args.export_board_height_mm) != (170.0, 170.0):
        raise SystemExit("--form-factor mini-itx requires --export-board-width-mm 170 --export-board-height-mm 170")
    registry_args = ["--registry", str(registry)]
    if args.user_registry is not None:
        registry_args.extend(["--user-registry", str(args.user_registry.resolve())])
    ir_run = subprocess.run(
        [str(args.synth), "dump-ir", str(design), *registry_args, "--jobs", str(args.jobs), "--quiet"],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    if ir_run.returncode:
        raise SystemExit(f"dump-ir failed ({ir_run.returncode}): {ir_run.stderr[-4000:]}")
    ir = json.loads(ir_run.stdout)
    spec = structured_spec(ir, args.name)

    env = dict(os.environ)
    env["RAYON_NUM_THREADS"] = str(args.jobs)
    process = subprocess.Popen(
        [str(args.synth), "mcp", "--stdio", "--quiet", "--jobs", str(args.jobs)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
        start_new_session=True,
    )
    export_result: dict = {}
    export_elapsed_secs: float | None = None
    export_timed_out = False
    placement_result: dict = {}
    placement_elapsed_secs: float | None = None
    placement_timed_out = False
    generated_layout_path: Path | None = None
    placement_resource_metrics: dict = {"peak_process_tree_rss_bytes": None, "sampling": "unavailable"}
    export_resource_metrics: dict = {"peak_process_tree_rss_bytes": None, "sampling": "unavailable"}
    try:
        rpc(
            process,
            1,
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "qualification-suite", "version": "1"},
            },
        )
        mcp_arguments = {
            "prompt": prompt,
            "spec": spec,
            "dry_run": True,
            "registry_path": str(registry),
        }
        if args.user_registry is not None:
            mcp_arguments["user_registry"] = str(args.user_registry.resolve())
        result = rpc(
            process,
            2,
            "tools/call",
            {
                "name": "synth_synthesize",
                "arguments": mcp_arguments,
            },
        )
        content = result.get("content", [])
        response_text = next((entry["text"] for entry in content if entry.get("type") == "text"), "")
        synthesis = json.loads(response_text)
        if args.export_router and synthesis.get("synthesized") and synthesis.get("validation", {}).get("valid"):
            export_request_id = 3
            placement_resource_metrics = {"peak_process_tree_rss_bytes": 0, "sampling": "procfs_500ms"}
            if args.export_board_width_mm is not None:
                placement_started = time.monotonic()
                placement_arguments = {
                    "source": synthesis["source"],
                    "file_path": str(args.out / f"{args.name}.synth"),
                    "board_width_mm": args.export_board_width_mm,
                    "board_height_mm": args.export_board_height_mm,
                    "run_routing": False,
                    "registry_path": str(registry),
                }
                if args.user_registry is not None:
                    placement_arguments["user_registry"] = str(args.user_registry.resolve())
                try:
                    placed_response = rpc(
                        process,
                        export_request_id,
                        "tools/call",
                        {"name": "synth_place_with_hints", "arguments": placement_arguments},
                        timeout_secs=args.placement_response_timeout_secs,
                        metrics=placement_resource_metrics,
                    )
                    placed_text = next(
                        (entry.get("text", "") for entry in placed_response.get("content", [])
                         if entry.get("type") == "text"),
                    )
                    if not placed_text:
                        raise RuntimeError("synth_place_with_hints returned no JSON text result")
                    placement_result = json.loads(placed_text)
                    if placement_result.get("status") != "placed":
                        raise RuntimeError(f"synth_place_with_hints did not pass placement: {placement_result}")
                    generated_layout_path = args.out / f"{args.name}.generated-placement.layout.toml"
                    generated_layout_path.write_text(
                        placement_sidecar_text(
                            placement_result, ir, args.export_board_width_mm, args.export_board_height_mm,
                            args.form_factor,
                        ),
                        encoding="utf-8",
                    )
                    export_request_id += 1
                except TimeoutError as error:
                    placement_timed_out = True
                    placement_result = {"status": "client_timeout", "error": str(error)}
                finally:
                    placement_elapsed_secs = time.monotonic() - placement_started

            export_dir = args.out / f"{args.name}-export"
            export_arguments = {
                "source": synthesis["source"],
                "file_path": str(args.out / f"{args.name}.synth"),
                "out_dir": str(export_dir),
                "router": args.export_router,
                "router_timeout_secs": args.export_timeout_secs,
                "allow_incomplete": True,
                "fab_outputs": True,
                "registry_path": str(registry),
            }
            if args.krt_ordering is not None:
                if args.export_router != "kicad-routing-tools":
                    raise SystemExit("--krt-ordering requires --export-router kicad-routing-tools")
                export_arguments["krt_ordering"] = args.krt_ordering
            if args.krt_grid_step_mm is not None:
                if args.export_router != "kicad-routing-tools":
                    raise SystemExit("--krt-grid-step-mm requires --export-router kicad-routing-tools")
                if not 0.025 <= args.krt_grid_step_mm <= 1.0:
                    raise SystemExit("--krt-grid-step-mm must be between 0.025 and 1.0")
                export_arguments["krt_grid_step_mm"] = args.krt_grid_step_mm
            if args.krt_net:
                if args.export_router != "kicad-routing-tools":
                    raise SystemExit("--krt-net requires --export-router kicad-routing-tools")
                export_arguments["krt_nets"] = args.krt_net
            if args.place_route_iterate:
                export_arguments["place_route_iterate"] = True
                if args.place_route_budget_secs:
                    export_arguments["place_route_budget_secs"] = args.place_route_budget_secs
            if args.user_registry is not None:
                export_arguments["user_registry"] = str(args.user_registry.resolve())
            if generated_layout_path is not None:
                export_arguments["layout_file_path"] = str(generated_layout_path.resolve())
            elif args.export_layout is not None:
                export_arguments["layout_file_path"] = str(args.export_layout.resolve())
            if placement_timed_out or (args.export_board_width_mm is not None and not generated_layout_path):
                export_timed_out = placement_timed_out
                export_result = {
                    "state": "placement_client_timeout" if placement_timed_out else "placement_failed",
                    "placement": placement_result,
                    "router": args.export_router,
                }
                export_elapsed_secs = placement_elapsed_secs
            else:
                export_started = time.monotonic()
                export_resource_metrics = {"peak_process_tree_rss_bytes": 0, "sampling": "procfs_500ms"}
                try:
                    exported = rpc(
                        process,
                        export_request_id,
                        "tools/call",
                        {"name": "synth_export", "arguments": export_arguments},
                        timeout_secs=args.export_response_timeout_secs,
                        metrics=export_resource_metrics,
                    )
                    export_content = exported.get("content", [])
                    export_text = next((entry["text"] for entry in export_content if entry.get("type") == "text"), "")
                    if not export_text:
                        raise RuntimeError("synth_export returned no JSON text result")
                    export_result = json.loads(export_text)
                except TimeoutError as error:
                    export_timed_out = True
                    export_result = {
                        "state": "client_timeout",
                        "error": str(error),
                        "router": args.export_router,
                        "router_timeout_secs": args.export_timeout_secs,
                        "response_timeout_secs": args.export_response_timeout_secs,
                    }
                finally:
                    export_elapsed_secs = time.monotonic() - export_started
            (args.out / f"{args.name}-export-result.json").write_text(
                json.dumps(export_result, indent=2, sort_keys=True) + "\n", encoding="utf-8"
            )
    finally:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()

    if not synthesis.get("synthesized") or not synthesis.get("validation", {}).get("valid"):
        raise SystemExit(json.dumps(synthesis.get("validation", synthesis), indent=2))

    generated = synthesis["source"].encode()
    generated_path = args.out / f"{args.name}.synth"
    generated_path.write_bytes(generated)
    generated_ir_run = subprocess.run(
        [
            str(args.synth),
            "dump-ir",
            str(generated_path),
            *registry_args,
            "--jobs",
            "2",
            "--quiet",
        ],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    if generated_ir_run.returncode:
        raise SystemExit(
            f"generated source failed to lower ({generated_ir_run.returncode}): "
            f"{generated_ir_run.stderr[-4000:]}"
        )
    generated_ir = json.loads(generated_ir_run.stdout)
    validation_run = subprocess.run(
        [
            str(args.synth),
            "validate",
            str(generated_path),
            *registry_args,
            "--format",
            "json",
            "--jobs",
            "2",
        ],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
    )
    if validation_run.returncode not in (0, 1):
        raise SystemExit(
            f"independent validation failed to run ({validation_run.returncode}): "
            f"{validation_run.stderr[-4000:]}"
        )
    compiler_validation = json.loads(validation_run.stdout)
    compiler_diagnostics = compiler_validation.get("diagnostics", [])
    error_count = sum(item.get("severity") == "error" for item in compiler_diagnostics)
    if validation_run.returncode != 0 or error_count:
        raise SystemExit(
            "independent validation found errors: "
            + json.dumps(
                [item for item in compiler_diagnostics if item.get("severity") == "error"],
                indent=2,
            )[:8000]
        )
    input_topology = topology_signature(ir)
    generated_topology = topology_signature(generated_ir)
    if generated_topology != input_topology:
        raise SystemExit(
            "MCP generation changed the reference component/pin graph: "
            + json.dumps(
                {
                    "input": input_topology,
                    "generated": generated_topology,
                },
                indent=2,
            )[:8000]
        )
    revision_run = subprocess.run(
        ["git", "rev-parse", "HEAD"], capture_output=True, text=True, timeout=10, check=True
    )
    dirty_run = subprocess.run(
        ["git", "status", "--porcelain"], capture_output=True, text=True, timeout=10, check=True
    )
    version_run = subprocess.run(
        [str(args.synth), "--version"], capture_output=True, text=True, timeout=10, check=True
    )
    independent_kicad: dict = {"status": "not_run_export_not_completed"}
    independent_netlist: dict = {"status": "not_run_export_not_completed"}
    if args.export_router:
        export_dir = args.out / f"{args.name}-export"
        board_path = export_dir / f"{args.name}.kicad_pcb"
        schematic_path = export_dir / f"{args.name}.kicad_sch"
        if board_path.is_file() and schematic_path.is_file():
            try:
                netlist_path = export_dir / f"{args.name}.independent-netlist.xml"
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
                        str(schematic_path),
                    ],
                    cwd=export_dir,
                    capture_output=True,
                    text=True,
                    timeout=90,
                    check=True,
                )
                comparison = compare_kicad_netlist_to_ir(
                    generated_ir, ET.parse(netlist_path).getroot()
                )
                comparison.update(
                    {
                        "tool": "kicad-cli sch export netlist",
                        "netlist_sha256": sha256_file(netlist_path),
                    }
                )
                independent_netlist = comparison
            except (OSError, RuntimeError, subprocess.SubprocessError, ET.ParseError) as error:
                independent_netlist = {"status": "incomplete", "error": str(error)}

            try:
                kicad_version = subprocess.run(
                    ["kicad-cli", "version"], capture_output=True, text=True, timeout=30, check=True
                ).stdout.strip()
                reports = {}
                for check, command, report_name in (
                    ("erc", ["sch", "erc"], f"{args.name}.independent-erc.json"),
                    (
                        "drc",
                        ["pcb", "drc", "--schematic-parity", "--refill-zones"],
                        f"{args.name}.independent-drc.json",
                    ),
                ):
                    report_path = export_dir / report_name
                    run = subprocess.run(
                        ["kicad-cli", *command, "--severity-all", "--format", "json", "--output",
                         str(report_path), str(schematic_path if check == "erc" else board_path)],
                        cwd=export_dir,
                        capture_output=True,
                        text=True,
                        timeout=90,
                        check=True,
                    )
                    report = json.loads(report_path.read_text(encoding="utf-8"))
                    if check == "erc":
                        violations = [
                            item for sheet in report.get("sheets", []) for item in sheet.get("violations", [])
                        ]
                    else:
                        violations = report.get("violations", [])
                    counts = summarize_kicad_violations(violations)
                    unconnected = len(report.get("unconnected_items", [])) if check == "drc" else 0
                    parity = len(report.get("schematic_parity", [])) if check == "drc" else 0
                    blocked = counts["error"] > 0 or unconnected > 0 or parity > 0
                    reports[check] = {
                        "exit_code": run.returncode,
                        "severity_counts": counts,
                        "unconnected_items": unconnected,
                        "schematic_parity_violations": parity,
                        "status": "blocked" if blocked else "pass",
                        "report_sha256": sha256_file(report_path),
                    }
                independent_kicad = {"tool": "kicad-cli", "version": kicad_version, **reports}
            except (OSError, RuntimeError, subprocess.SubprocessError, json.JSONDecodeError) as error:
                independent_kicad = {"status": "incomplete", "error": str(error)}

    evidence = {
        "schema_version": "synth.prompt-qualification.v1",
        "git_revision": revision_run.stdout.strip(),
        "git_worktree_dirty": bool(dirty_run.stdout.strip()),
        "synth_version": version_run.stdout.strip(),
        "design": str(design),
        "design_sha256": sha256(design.read_bytes()),
        "registry": {"path": str(registry), "sha256": registry_sha256(registry)},
        "prompt": str(args.prompt.resolve()),
        "prompt_sha256": sha256(prompt.encode()),
        "user_registry": (
            {
                "path": str(args.user_registry.resolve()),
                "sha256": registry_sha256(args.user_registry),
            }
            if args.user_registry is not None
            else None
        ),
        "generated_source": f"{args.name}.synth",
        "generated_source_sha256": sha256(generated),
        "generated_topology_sha256": sha256(
            json.dumps(generated_topology, sort_keys=True, separators=(",", ":")).encode()
        ),
        "topology_equal": True,
        "independent_netlist_comparison": independent_netlist,
        "components": len(ir["components"]),
        "nets": len(ir["nets"]),
        "connections": len(spec["connections"]),
        "no_connects": len(spec["no_connects"]),
        "mcp_tool": "synth_synthesize",
        "dry_run": True,
        "validation": synthesis["validation"],
        "independent_validation": {
            "command": "synth validate <generated-source> --format json --jobs 2",
            "exit_code": validation_run.returncode,
            "valid": error_count == 0,
            "errors": error_count,
            "warnings": sum(item.get("severity") == "warning" for item in compiler_diagnostics),
            "info": sum(item.get("severity") == "info" for item in compiler_diagnostics),
            "diagnostics": compiler_diagnostics,
        },
        "scope": (
            "MCP generation and structural compile only; no routing, DRC, fab, or hardware claim"
            if not args.export_router
            else "MCP synthesis plus bounded synth_export draft; no release, fabrication, or hardware claim"
        ),
    }
    if args.export_router:
        export_dir = args.out / f"{args.name}-export"
        export_payload = args.out / f"{args.name}-export-result.json"
        export_artifacts = {}
        if export_dir.is_dir():
            for artifact in sorted(path for path in export_dir.rglob("*") if path.is_file()):
                export_artifacts[str(artifact.relative_to(args.out))] = {
                    "sha256": sha256_file(artifact),
                    "bytes": artifact.stat().st_size,
                }
        if generated_layout_path is not None and generated_layout_path.is_file():
            export_artifacts[generated_layout_path.name] = {
                "sha256": sha256_file(generated_layout_path),
                "bytes": generated_layout_path.stat().st_size,
            }
        export_result = json.loads(export_payload.read_text(encoding="utf-8")) if export_payload.is_file() else {}
        routing = export_result.get("routing", {})
        evidence["physical_export"] = {
            "mcp_tool": "synth_export",
            "router": args.export_router,
            "router_timeout_secs": args.export_timeout_secs,
            "krt_ordering": args.krt_ordering,
            "krt_grid_step_mm": args.krt_grid_step_mm,
            "krt_nets": args.krt_net,
            "response_timeout_secs": args.export_response_timeout_secs,
            "placement_sidecar": (
                {"path": str(args.export_layout.resolve()), "sha256": sha256_file(args.export_layout)}
                if args.export_layout is not None
                else (
                    {"path": str(generated_layout_path.resolve()), "sha256": sha256_file(generated_layout_path)}
                    if generated_layout_path is not None else None
                )
            ),
            "placement_tool": "synth_place_with_hints" if args.export_board_width_mm is not None else None,
            "placement_board_size_mm": (
                [args.export_board_width_mm, args.export_board_height_mm]
                if args.export_board_width_mm is not None else None
            ),
            "placement_component_count": len(placement_result.get("component_placements", [])),
            "placement_status": placement_result.get("status") if placement_result else None,
            "placement_gates": placement_result.get("gates", []),
            "placement_visual_review": (placement_result.get("placement_quality") or {}).get("visual_review"),
            "placement_runtime_seconds": round(placement_elapsed_secs or 0, 3),
            "placement_timed_out": placement_timed_out,
            "placement_resource_metrics": placement_resource_metrics,
            "runtime_seconds": round(export_elapsed_secs or 0, 3),
            "client_timed_out": export_timed_out,
            "resource_metrics": export_resource_metrics,
            "allow_incomplete": True,
            "release_ready": export_result.get("release_ready"),
            "export_verdict": export_result.get("verdict"),
            "route_complete": export_result.get("route_complete"),
            "routing_state": routing.get("state"),
            "routing_failure": routing.get("failure"),
            "escape_findings": routing.get("escape", []),
            "routing_statistics": routing.get("statistics") or {},
            "blocking_reasons": (routing.get("validation") or {}).get("blocking_reasons", []),
            "signal_integrity": export_result.get("signal_integrity"),
            "signal_integrity_blocking": export_result.get("signal_integrity_blocking"),
            "gates": export_result.get("gates", []),
            "outcome": export_result.get("outcome", {}),
            "fab_outputs": export_result.get("fab_outputs", {}),
            "independent_kicad_checks": independent_kicad,
            "artifact_sha256": export_artifacts,
            "scope": "generated draft only; release readiness and fabrication remain independently gated",
        }
    (args.out / "evidence.json").write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n")
    if args.export_router and independent_netlist.get("status") not in {
        "pass",
        "not_run_export_not_completed",
    }:
        print(
            "independent generated-schematic netlist comparison failed: "
            + json.dumps(independent_netlist, sort_keys=True)
        )
        print(f"evidence: {args.out / 'evidence.json'}")
        return 1
    print(
        f"MCP prompt qualification passed: {evidence['components']} components, "
        f"{evidence['nets']} nets; source {evidence['generated_source_sha256']}"
    )
    print(f"evidence: {args.out / 'evidence.json'}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (
        OSError,
        json.JSONDecodeError,
        RuntimeError,
        TimeoutError,
        subprocess.TimeoutExpired,
    ) as error:
        raise SystemExit(str(error)) from error
