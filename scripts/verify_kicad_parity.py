#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Materialize and verify the KiCad net spelling of a Synth PCB checkpoint."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


def read_netlist(path: Path) -> dict[str, frozenset[tuple[str, str]]]:
    """Read KiCad's native netlist, including the literal escapes lost by XML."""
    stack = [[]]
    for match in re.finditer(r'"(?:[^"\\]|\\.)*"|[()]|[^\s()"]+|\S', path.read_text()):
        token = match[0]
        if token == "(":
            stack.append([])
        elif token == ")":
            if len(stack) < 2:
                raise ValueError("unbalanced KiCad netlist")
            node = stack.pop()
            stack[-1].append(node)
        elif token.startswith('"'):
            stack[-1].append(json.loads(token))
        else:
            stack[-1].append(token)
    if len(stack) != 1 or len(stack[0]) != 1 or stack[0][0][0] != "export":
        raise ValueError("expected a native KiCad schematic netlist")

    def child(node, name):
        for item in node[1:]:
            if isinstance(item, list) and item and item[0] == name:
                return item
        raise ValueError(f"missing {name} in KiCad netlist")

    result = {}
    for net in child(stack[0][0], "nets")[1:]:
        name = child(net, "name")[1]
        endpoints = frozenset(
            (child(node, "ref")[1], child(node, "pin")[1])
            for node in net[1:] if node[0] == "node"
        )
        if name in result or not endpoints:
            raise ValueError(f"duplicate or empty schematic net {name!r}")
        result[name] = endpoints
    return result


def board_pads(board):
    pads = defaultdict(list)
    for footprint in board.GetFootprints():
        for pad in footprint.Pads():
            if pad.GetNumber():
                pads[(footprint.GetReference(), pad.GetNumber())].append(pad)
    groups = defaultdict(set)
    for endpoint, copies in pads.items():
        for pad in copies:
            if pad.GetNetCode() > 0:
                groups[pad.GetNetname()].add(endpoint)
    return pads, {name: frozenset(endpoints) for name, endpoints in groups.items()}


def plan_bindings(actual, expected):
    """Permit representation changes only after matching the physical endpoints."""
    by_endpoints = defaultdict(list)
    for name, endpoints in actual.items():
        by_endpoints[endpoints].append(name)
    renames, singletons = {}, {}
    for name, endpoints in expected.items():
        matches = by_endpoints.get(endpoints, [])
        if not matches and name.startswith("unconnected-(") and len(endpoints) == 1:
            singletons[name] = next(iter(endpoints))
            continue
        if len(matches) != 1:
            raise ValueError(f"PCB endpoints differ from the schematic for {name!r}")
        source = matches[0]
        if source != name:
            if source.replace("{slash}", "/") != name.replace("{slash}", "/"):
                raise ValueError(f"PCB net {source!r} is not a spelling of {name!r}")
            if name in actual:
                raise ValueError(f"PCB already has another net named {name!r}")
            renames[source] = name
    if {renames.get(name, name) for name in actual} | set(singletons) != expected.keys():
        raise ValueError("PCB has named pad groups absent from the schematic")
    return renames, singletons


def check_net_constraints(project, rules, renamed):
    """Refuse a spelling change that could alter a net-specific rule."""
    if not renamed:
        return
    settings = json.loads(project.read_text()).get("net_settings", {})
    if settings.get("netclass_patterns") or settings.get("netclass_assignments"):
        raise ValueError("PCB spelling changes require review of project net-class selectors")
    if rules.is_file():
        text = rules.read_text()
        references = re.findall(r"\b[AB]\.NetName\s*(?:==|!=)\s*'([^']*)'", text)
        if len(references) != text.count(".NetName") or set(references).intersection(renamed):
            raise ValueError("PCB spelling changes require review of custom net-name rules")


def position(point):
    return point.x, point.y


def copper_geometry(board, names):
    """Fingerprint trace, via, zone-outline and numbered-pad geometry."""
    import pcbnew

    records = Counter()
    for track in board.GetTracks():
        net = names.get(track.GetNetname(), track.GetNetname())
        if isinstance(track, pcbnew.PCB_VIA):
            top, bottom = track.TopLayer(), track.BottomLayer()
            geometry = (
                int(top), int(bottom), track.GetWidth(top), track.GetWidth(bottom),
                track.GetDrillValue(),
            )
        elif isinstance(track, pcbnew.PCB_ARC):
            geometry = int(track.GetLayer()), track.GetWidth(), position(track.GetMid())
        else:
            geometry = int(track.GetLayer()), track.GetWidth()
        records[(
            type(track).__name__, net, position(track.GetStart()), position(track.GetEnd()),
            geometry,
        )] += 1
    for footprint in board.GetFootprints():
        for pad in footprint.Pads():
            records[("pad", footprint.GetReference(), pad.GetNumber(), position(pad.GetPosition()),
                     position(pad.GetSize()), position(pad.GetDrillSize()), pad.GetLayerSet().FmtBin(),
                     pad.GetOrientationDegrees(), int(pad.GetShape()), int(pad.GetAttribute()))] += 1
    for zone in board.Zones():
        outline = zone.Outline()
        contours = []
        for index in range(outline.OutlineCount()):
            chains = [outline.COutline(index)] + [
                outline.CHole(index, hole) for hole in range(outline.HoleCount(index))
            ]
            contours.append(tuple(
                tuple(position(chain.CPoint(i)) for i in range(chain.PointCount()))
                for chain in chains
            ))
        records[("zone", names.get(zone.GetNetname(), zone.GetNetname()),
                 zone.GetLayerSet().FmtBin(), tuple(contours), zone.GetAssignedPriority())] += 1
    return records


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def verify(board_path: Path, schematic: Path, out: Path) -> dict:
    import pcbnew

    kicad = os.environ.get("KICAD_CLI", "kicad-cli")
    if out.exists():
        raise ValueError(f"output already exists: {out}")
    with tempfile.TemporaryDirectory(dir=out.parent, prefix=".pcb-parity-") as temp:
        project_dir = Path(temp) / out.name
        project_dir.mkdir()
        native = project_dir / "schematic.net"
        subprocess.run([kicad, "sch", "export", "netlist", "--format", "kicadsexpr",
                        "--output", str(native), str(schematic)],
                       check=True, capture_output=True, timeout=30)
        expected = read_netlist(native)
        board = pcbnew.LoadBoard(str(board_path))
        pads, actual = board_pads(board)
        renames, singletons = plan_bindings(actual, expected)
        project = schematic.with_suffix(".kicad_pro")
        rules = schematic.with_suffix(".kicad_dru")
        check_net_constraints(project, rules, set(renames) | set(renames.values()))
        geometry = copper_geometry(board, renames)
        classes = {
            renames.get(name, name): board.FindNet(name).GetNetClassName()
            for name in actual
        }
        for name, endpoint in singletons.items():
            matches = pads.get(endpoint, [])
            if len(matches) != 1 or matches[0].GetNetCode():
                raise ValueError(f"schematic no-connect {name!r} has no unique unbound PCB pad")
        for source, name in renames.items():
            net = board.FindNet(source)
            if net is None:
                raise ValueError(f"PCB cannot resolve the net {source!r}")
            net.SetNetname(name)
        for name, endpoint in singletons.items():
            net = pcbnew.NETINFO_ITEM(board, name)
            board.Add(net)
            pads[endpoint][0].SetNet(net)
        project_files = [
            project, rules, *schematic.parent.glob("*.kicad_sch"),
            *schematic.parent.glob("*.kicad_sym"), schematic.parent / "sym-lib-table",
            schematic.parent / "fp-lib-table",
        ]
        for path in project_files:
            if path.is_file():
                shutil.copyfile(path, project_dir / path.name)
        path = (project_dir / schematic.name).with_suffix(".kicad_pcb")
        if not pcbnew.SaveBoard(str(path), board):
            raise ValueError("KiCad could not save the PCB parity export")
        reloaded = pcbnew.LoadBoard(str(path))
        if board_pads(reloaded)[1] != expected or copper_geometry(reloaded, {}) != geometry:
            raise ValueError("PCB geometry or net membership changed during parity export")
        if any(reloaded.FindNet(name).GetNetClassName() != netclass for name, netclass in classes.items()):
            raise ValueError("PCB net classes changed during parity export")
        drc_path = project_dir / "drc.json"
        subprocess.run([kicad, "pcb", "drc", "--schematic-parity", "--refill-zones", "--severity-all",
                        "--format", "json", "--output", str(drc_path), str(path)],
                       check=True, capture_output=True, timeout=90)
        drc = json.loads(drc_path.read_text())
        ignored_checks = {item["key"] for item in drc["ignored_checks"]}
        if ignored_checks.intersection({"net_conflict", "missing_footprint", "extra_footprint", "schematic_parity"}):
            raise ValueError("KiCad parity checks were disabled by the project")
        parity = len(drc["schematic_parity"])
        errors = sum(issue["severity"] == "error" for issue in drc["violations"])
        result = {
            "status": "pass" if parity == 0 else "blocked",
            "schematic_parity_violations": parity,
            "drc_errors": errors,
            "unconnected_items": len(drc["unconnected_items"]),
            "input_pcb_sha256": sha256(board_path),
            "pcb_sha256": sha256(path),
            "schematic_netlist_sha256": sha256(native),
            "drc_sha256": sha256(drc_path),
            "renamed_nets": len(renames),
            "no_connect_pads": len(singletons),
            "verified_pad_groups": len(expected),
            "pcb": str(out / path.name),
            "drc": str(out / drc_path.name),
        }
        (project_dir / "parity.json").write_text(json.dumps(result, indent=2) + "\n")
        project_dir.rename(out)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--board", type=Path, required=True)
    parser.add_argument("--schematic", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    result = verify(args.board.resolve(), args.schematic.resolve(), args.out.resolve())
    print(json.dumps(result))
    return 0 if result["status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
