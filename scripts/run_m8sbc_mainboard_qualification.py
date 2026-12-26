#!/usr/bin/env python3
"""Run the bounded M8SBC source-to-MCP-export qualification in one command.

The command verifies the pinned fixture, imports its source in an isolated
scratch copy, checks the independent KiCad/Synth graph, replays the prompt
through stdio MCP, and attempts a bounded draft export. A blocked physical
result is expected for this incomplete fixture and is recorded, never promoted
to release evidence.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import xml.etree.ElementTree as ET
from pathlib import Path

from run_mcp_prompt_qualification import (
    MINI_ITX_HOLES_MM,
    kicad_connected_net_groups,
    normalized_kicad_net_name,
)

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "qualification/fixtures/m8sbc-486"


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def git(*args: str) -> str:
    result = subprocess.run(
        ["git", "-C", str(ROOT), *args], check=True, capture_output=True, text=True, timeout=10
    )
    return result.stdout.strip()


def process_tree_rss_bytes(root_pid: int) -> int | None:
    try:
        page_size = os.sysconf("SC_PAGE_SIZE")
    except (AttributeError, OSError, ValueError):
        return None
    pending = [root_pid]
    seen: set[int] = set()
    total = 0
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        proc = Path("/proc") / str(pid)
        try:
            total += int((proc / "statm").read_text().split()[1]) * page_size
            pending.extend(int(item) for item in (proc / "task" / str(pid) / "children").read_text().split())
        except (FileNotFoundError, IndexError, PermissionError, ProcessLookupError, ValueError):
            continue
    return total or None


def stage_metadata(result: dict) -> dict:
    return {key: value for key, value in result.items() if key != "stdout"}


def check_pcb_pin_groups(pcbnew_python: Path, board: Path, schematic_netlist: Path) -> dict:
    """Read the final PCB's pad assignments using KiCad's own board parser."""
    command = [
        str(pcbnew_python), "-c",
        """import collections, json, sys, pcbnew
board = pcbnew.LoadBoard(sys.argv[1])
groups = collections.defaultdict(set)
for footprint in board.GetFootprints():
    for pad in footprint.Pads():
        if pad.GetNetCode() > 0 and pad.GetNumber():
            groups[pad.GetNetname()].add((footprint.GetReference(), pad.GetNumber()))
print(json.dumps({name: sorted(pins) for name, pins in groups.items() if len(pins) > 1}))
""",
        str(board),
    ]
    try:
        result = subprocess.run(command, capture_output=True, text=True, check=True, timeout=30)
        pcb_groups = {
            normalized_kicad_net_name(name): frozenset(map(tuple, pins))
            for name, pins in json.loads(result.stdout).items()
        }
        schematic_groups = {
            normalized_kicad_net_name(name): pins
            for name, pins in kicad_connected_net_groups(ET.parse(schematic_netlist).getroot()).items()
        }
    except (OSError, ValueError, subprocess.SubprocessError, ET.ParseError) as error:
        return {"status": "incomplete", "error": str(error)}
    mismatches = [
        {
            "net": name,
            "schematic_only": sorted(schematic_groups.get(name, frozenset()) - pcb_groups.get(name, frozenset())),
            "pcb_only": sorted(pcb_groups.get(name, frozenset()) - schematic_groups.get(name, frozenset())),
        }
        for name in sorted(schematic_groups.keys() | pcb_groups.keys())
        if schematic_groups.get(name) != pcb_groups.get(name)
    ]
    return {
        "status": "blocked" if mismatches else "pass",
        "tool": "KiCad pcbnew",
        "pcb_sha256": sha256_file(board),
        "schematic_netlist_sha256": sha256_file(schematic_netlist),
        "schematic_connected_nets": len(schematic_groups),
        "pcb_connected_nets": len(pcb_groups),
        "mismatches": mismatches,
    }


def mounting_holes_placed_near_distinct_corners(
    imported_parts: list[dict], placement: dict, width_mm: float, height_mm: float
) -> dict[str, dict[str, float]]:
    """Return the four imported mounting-hole positions or reject the draft."""
    refs = {part["refdes"] for part in imported_parts if part.get("kind") == "mounting_hole"}
    expected = {"H1", "H2", "H3", "H4"}
    if not expected.issubset(refs):
        raise ValueError(f"imported board is missing mounting-hole parts: {sorted(expected - refs)}")

    components = placement.get("components", {})
    positions: dict[str, dict[str, float]] = {}
    corner_labels: set[tuple[str, str]] = set()
    for refdes in sorted(expected):
        component = components.get(refdes)
        if component is None:
            raise ValueError(f"generated placement is missing mounting hole {refdes}")
        x_mm, y_mm = float(component["x"]), float(component["y"])
        horizontal = "left" if x_mm <= 15.0 else "right" if width_mm - x_mm <= 15.0 else None
        vertical = "top" if y_mm <= 15.0 else "bottom" if height_mm - y_mm <= 15.0 else None
        if horizontal is None or vertical is None:
            raise ValueError(f"mounting hole {refdes} at ({x_mm}, {y_mm}) is not near a board corner")
        corner = (horizontal, vertical)
        if corner in corner_labels:
            raise ValueError(f"multiple mounting holes occupy the {vertical}-{horizontal} corner")
        corner_labels.add(corner)
        positions[refdes] = {"x_mm": x_mm, "y_mm": y_mm}
    if len(corner_labels) != 4:
        raise ValueError("generated placement does not cover all four board corners")
    return positions


def mounting_holes_match_mini_itx(
    imported_parts: list[dict], placement: dict, tolerance_mm: float = 0.01
) -> dict[str, dict[str, float | str]]:
    """Verify H1-H4 occupy the Mini-ITX C/F/H/J standoff coordinates."""
    refs = {part["refdes"] for part in imported_parts if part.get("kind") == "mounting_hole"}
    expected = set(MINI_ITX_HOLES_MM)
    if not expected.issubset(refs):
        raise ValueError(f"imported board is missing Mini-ITX mounting holes: {sorted(expected - refs)}")
    hole_names = {"H1": "C", "H2": "F", "H4": "H", "H3": "J"}
    components = placement.get("components", {})
    positions: dict[str, dict[str, float | str]] = {}
    for refdes, expected_xy in MINI_ITX_HOLES_MM.items():
        component = components.get(refdes)
        if component is None:
            raise ValueError(f"generated placement is missing Mini-ITX hole {hole_names[refdes]} ({refdes})")
        actual_xy = (float(component["x"]), float(component["y"]))
        if any(abs(actual - expected) > tolerance_mm for actual, expected in zip(actual_xy, expected_xy)):
            raise ValueError(
                f"Mini-ITX hole {hole_names[refdes]} ({refdes}) is at {actual_xy}, expected {expected_xy} mm"
            )
        positions[refdes] = {
            "mini_itx_mounting_hole": hole_names[refdes],
            "x_mm": actual_xy[0],
            "y_mm": actual_xy[1],
        }
    return positions


def run_stage(command: list[str], timeout: float, env: dict[str, str]) -> dict:
    began = time.monotonic()
    peak = 0
    deadline = began + timeout
    # Drain output while sampling, so a large import report cannot fill a pipe
    # and stall the child before it exits.
    with tempfile.TemporaryFile() as stdout_file, tempfile.TemporaryFile() as stderr_file:
        process = subprocess.Popen(
            command, cwd=ROOT, env=env, stdout=stdout_file, stderr=stderr_file,
            start_new_session=True,
        )
        timed_out = False
        try:
            while process.poll() is None:
                peak = max(peak, process_tree_rss_bytes(process.pid) or 0)
                if time.monotonic() >= deadline:
                    timed_out = True
                    os.killpg(process.pid, signal.SIGTERM)
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        os.killpg(process.pid, signal.SIGKILL)
                        process.wait()
                    break
                time.sleep(0.5)
        except BaseException:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            raise
        stdout_file.seek(0)
        stdout = stdout_file.read().decode("utf-8", errors="replace")
        stderr_file.seek(max(0, stderr_file.tell() - 4000))
        stderr = stderr_file.read().decode("utf-8", errors="replace")
    return {
        "command": command,
        "exit_code": None if timed_out else process.returncode,
        "timed_out": timed_out,
        "runtime_seconds": round(time.monotonic() - began, 3),
        "peak_process_tree_rss_bytes": peak or None,
        "stdout": stdout,
        "stderr_tail": stderr,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--synth", type=Path, required=True, help="built Synth CLI binary")
    parser.add_argument("--out", type=Path, required=True, help="new or empty output directory")
    parser.add_argument(
        "--pcbnew-python", type=Path, default=Path("/usr/bin/python3"),
        help="Python interpreter with KiCad's pcbnew module for PCB pin-group readback",
    )
    parser.add_argument("--router-timeout-secs", type=int, default=20)
    parser.add_argument("--export-response-timeout-secs", type=float, default=90)
    parser.add_argument(
        "--generated-placement-width-mm",
        type=float,
        default=170.0,
        help="Mini-ITX board width; Mini-ITX is a 170 mm square with standard C/F/H/J case holes",
    )
    parser.add_argument("--generated-placement-height-mm", type=float, default=170.0)
    parser.add_argument("--expected-unqualified", action="store_true", help="succeed only if physical release remains blocked")
    args = parser.parse_args()

    if (args.generated_placement_width_mm, args.generated_placement_height_mm) != (170.0, 170.0):
        raise SystemExit("this mainboard qualification targets Mini-ITX and requires a 170 x 170 mm outline")

    synth = args.synth.resolve()
    if not synth.is_file():
        raise SystemExit(f"Synth binary does not exist: {synth}")
    out = args.out.resolve()
    if out.exists() and any(out.iterdir()):
        raise SystemExit(f"output directory is not empty: {out}")
    out.mkdir(parents=True, exist_ok=True)
    if args.router_timeout_secs < 1 or args.export_response_timeout_secs <= 0:
        raise SystemExit("router and export response timeouts must be positive")
    if (args.generated_placement_width_mm is None) != (args.generated_placement_height_mm is None):
        raise SystemExit("generated placement width and height must be supplied together")

    source = out / "source"
    shutil.copytree(FIXTURE / "source", source)
    tier2 = out / "tier2"
    import_dir = out / "import"
    mcp_out = out / "mcp"
    env = dict(os.environ)
    env["RAYON_NUM_THREADS"] = "2"
    env.setdefault("OMP_NUM_THREADS", "2")
    env.setdefault("OPENBLAS_NUM_THREADS", "2")
    synth_args = ["--registry", str((ROOT / "registry/parts").resolve()), "--user-registry", str(tier2)]

    import_report_path = out / "import-report.json"
    imported = run_stage(
        [str(synth), "import", "kicad", str(source / "homebrew_486.kicad_pcb"), "--sch",
         str(source / "homebrew_486.kicad_sch"), "--out", str(import_dir), *synth_args, "--json"],
        180,
        env,
    )
    if imported["exit_code"] != 0:
        (out / "qualification.json").write_text(json.dumps({"import": stage_metadata(imported)}, indent=2) + "\n")
        return 1
    (out / "import-report.json").write_text(imported["stdout"], encoding="utf-8")

    graph_path = out / "subsystem-graph.json"
    graph = run_stage(
        [sys.executable, str(ROOT / "scripts/check_m8sbc_subsystem_graph.py"), "--synth", str(synth),
         "--registry", str(ROOT / "registry/parts"), "--out", str(graph_path)],
        180,
        env,
    )
    if graph["exit_code"] != 0:
        (out / "qualification.json").write_text(
            json.dumps({"import": stage_metadata(imported), "graph": stage_metadata(graph)}, indent=2) + "\n"
        )
        return 1

    prompt_command = [
        sys.executable, str(ROOT / "scripts/run_mcp_prompt_qualification.py"), "--synth", str(synth),
         "--design", str(import_dir / "homebrew_486.synth"), "--prompt", str(FIXTURE / "PROMPT.md"),
         "--registry", str(ROOT / "registry/parts"), "--user-registry", str(tier2),
         "--name", "intel_486_mainboard_prompt", "--out", str(mcp_out),
         "--export-router", "fastroute", "--export-timeout-secs", str(args.router_timeout_secs),
         "--export-response-timeout-secs", str(args.export_response_timeout_secs)]
    prompt_command.extend([
        "--export-board-width-mm", str(args.generated_placement_width_mm),
        "--export-board-height-mm", str(args.generated_placement_height_mm),
        "--form-factor", "mini-itx",
    ])
    prompt_run = run_stage(
        prompt_command,
        args.export_response_timeout_secs + 120,
        env,
    )
    if prompt_run["exit_code"] != 0:
        (out / "qualification.json").write_text(
            json.dumps(
                {"import": stage_metadata(imported), "graph": stage_metadata(graph), "mcp": stage_metadata(prompt_run)},
                indent=2,
            ) + "\n"
        )
        return 1

    mcp_evidence_path = mcp_out / "evidence.json"
    mcp_evidence = json.loads(mcp_evidence_path.read_text(encoding="utf-8"))
    export = mcp_evidence.get("physical_export", {})
    fab_written = export.get("fab_outputs", {}).get("written") is True
    sidecar_path = Path(export.get("placement_sidecar", {}).get("path", ""))
    if not sidecar_path.is_file():
        raise SystemExit(f"generated placement sidecar is missing: {sidecar_path}")
    placement_sidecar = tomllib.loads(sidecar_path.read_text(encoding="utf-8"))
    try:
        mounting_holes = mounting_holes_match_mini_itx(
            json.loads(import_report_path.read_text(encoding="utf-8"))["parts"],
            placement_sidecar,
        )
    except (KeyError, TypeError, ValueError) as error:
        raise SystemExit(f"generated placement failed the mounting-hole check: {error}") from error
    expected_size = [args.generated_placement_width_mm, args.generated_placement_height_mm]
    actual_size = export.get("placement_board_size_mm")
    if actual_size != expected_size:
        raise SystemExit(f"generated board size {actual_size} does not match requested {expected_size}")
    reference_area_mm2 = 150.0 * 150.0
    generated_area_mm2 = args.generated_placement_width_mm * args.generated_placement_height_mm
    generated_placement = {
        "tool": export.get("placement_tool"),
        "status": export.get("placement_status"),
        "component_count": export.get("placement_component_count"),
        "board_size_mm": export.get("placement_board_size_mm"),
        "form_factor": "Mini-ITX",
        "runtime_seconds": export.get("placement_runtime_seconds"),
        "resource_metrics": export.get("placement_resource_metrics"),
        "sidecar": export.get("placement_sidecar"),
        "mounting_holes": mounting_holes,
        "reference_board_size_mm": [150.0, 150.0],
        "growth_allowance": {
            "linear_percent": round((args.generated_placement_width_mm / 150.0 - 1.0) * 100.0, 2),
            "gross_area_mm2": round(generated_area_mm2 - reference_area_mm2, 2),
            "gross_area_percent": round((generated_area_mm2 / reference_area_mm2 - 1.0) * 100.0, 2),
            "interpretation": "overall board growth allowance for later parts; not an unpopulated or electrically reserved region",
        },
        "review_gate": next(
            (
                gate
                for gate in mcp_evidence.get("physical_export", {}).get("placement_gates", [])
                if gate.get("name") == "placement_review"
            ),
            None,
        ),
        "visual_review": mcp_evidence.get("physical_export", {}).get("placement_visual_review"),
    }
    graph_evidence = json.loads(graph_path.read_text(encoding="utf-8"))
    independent_checks = export.get("independent_kicad_checks", {})
    export_dir = mcp_out / "intel_486_mainboard_prompt-export"
    pcb_netlist = check_pcb_pin_groups(
        args.pcbnew_python,
        export_dir / "intel_486_mainboard_prompt.kicad_pcb",
        export_dir / "intel_486_mainboard_prompt.independent-netlist.xml",
    )
    parity_dir = out / "kicad-parity"
    parity_run = run_stage([
        str(args.pcbnew_python), str(ROOT / "scripts/verify_kicad_parity.py"),
        "--board", str(export_dir / "intel_486_mainboard_prompt.kicad_pcb"),
        "--schematic", str(export_dir / "intel_486_mainboard_prompt.kicad_sch"),
        "--out", str(parity_dir),
    ], 135, env)
    parity_report = parity_dir / "parity.json"
    parity = (
        json.loads(parity_report.read_text(encoding="utf-8"))
        if parity_report.is_file() and parity_run["exit_code"] in (0, 1)
        else {"status": "incomplete"}
    )
    parity_pass = parity.get("status") == "pass"
    raw_drc = independent_checks.get("drc", {})
    release_gates = {
        "motherboard_roles": graph_evidence["motherboard_role_coverage"]["status"] == "complete",
        "placement_review": (generated_placement["review_gate"] or {}).get("status") == "pass",
        "routing": export.get("route_complete") is True,
        "kicad_erc": independent_checks.get("erc", {}).get("status") == "pass",
        "kicad_drc": (
            raw_drc.get("severity_counts", {}).get("error") == 0
            and raw_drc.get("unconnected_items") == 0
            and parity.get("drc_errors") == 0
            and parity.get("unconnected_items") == 0
        ),
        "kicad_schematic_parity": parity_pass,
        "schematic_netlist": mcp_evidence["independent_netlist_comparison"]["status"] == "pass",
        "pcb_netlist": pcb_netlist["status"] == "pass",
        "synth_release": export.get("release_ready") is True,
        "fabrication_outputs": fab_written,
    }
    release_ready = all(release_gates.values())
    qualification = {
        "schema_version": "synth.m8sbc-mainboard-qualification.v1",
        "git_revision": git("rev-parse", "HEAD"),
        "git_worktree_dirty": bool(git("status", "--porcelain")),
        "synth_binary_sha256": sha256_file(synth),
        "source_manifest_sha256": sha256_file(FIXTURE / "SOURCE.SHA256SUMS"),
        "kicad_version": graph_evidence["tool"]["version"],
        "stages": {
            "import": stage_metadata(imported),
            "independent_graph_and_kicad": stage_metadata(graph),
            "mcp_prompt_and_export": stage_metadata(prompt_run),
            "kicad_parity_export": stage_metadata(parity_run),
        },
        "import": json.loads(import_report_path.read_text(encoding="utf-8")),
        "subsystem_graph": graph_evidence,
        "mcp_evidence": mcp_evidence,
        "generated_placement": generated_placement,
        "independent_pcb_netlist_comparison": pcb_netlist,
        "kicad_parity": parity,
        "release_gates": release_gates,
        "release_ready": release_ready,
        "fabrication_outputs_written": fab_written,
        "qualification_outcome": (
            "release_ready"
            if release_ready
            else "blocked_placement_review"
            if generated_placement["review_gate"]
            and generated_placement["review_gate"].get("status") == "fail"
            else "blocked_incomplete_draft"
        ),
    }
    (out / "qualification.json").write_text(json.dumps(qualification, indent=2, sort_keys=True) + "\n")
    print(json.dumps({
        "outcome": qualification["qualification_outcome"],
        "report": str(out / "qualification.json"),
        "release_ready": release_ready,
        "fabrication_outputs_written": fab_written,
        "router_state": export.get("routing_state"),
        "route_failure": export.get("routing_failure"),
    }, sort_keys=True))
    if args.expected_unqualified:
        complete_generated_placement = (
            generated_placement["status"] == "placed"
            and generated_placement["component_count"] == len(qualification["import"]["parts"])
            and not export.get("client_timed_out")
        )
        checks_ran = all(independent_checks.get(check, {}).get("status") in {"blocked", "pass"}
                         for check in ("erc", "drc"))
        return (
            0
            if complete_generated_placement and checks_ran
            and release_gates["schematic_netlist"] and release_gates["pcb_netlist"]
            and parity_pass
            and not export.get("release_ready") and not fab_written
            else 1
        )
    return 0 if release_ready else 1


if __name__ == "__main__":
    raise SystemExit(main())
