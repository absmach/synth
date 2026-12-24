#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Prepare a copper-free microATX placement trial from the M8SBC MCP replay."""

import argparse
import json
import re
import tomllib
from pathlib import Path


# microATX Motherboard Interface Specification 1.2, figures 2 and 3.
# Figure 3 uses mounting hole B as datum. KiCad uses the rear-left corner.
MOUNTS = {
    "H1": (34.29, 10.16),   # B
    "H2": (80.01, 10.16),   # C
    "H3": (237.49, 33.02),  # F
    "H4": (80.01, 165.10),  # H
    "H5": (237.49, 165.10), # J
    "H6": (80.01, 237.49),  # L
    "H7": (237.49, 237.49), # M
    "H8": (13.97, 165.10),  # R
    "H9": (34.29, 165.10),  # S
}
SLOTS = {"J1": (3.81, 25.40), "J2": (24.13, 25.40)}
REAR_IO = {"J13": (100.0, 9.111)}
HEADER_Y_SHIFT = {"J4": 16.0, "J5": 31.0, "J16": 20.0}


def prepare(source: Path, imported_layout: Path, output: Path) -> None:
    design = source.read_text(encoding="utf-8")
    match = re.search(r'^  component H1: mounting_hole .+$', design, re.MULTILINE)
    if not match or any(re.search(rf'^\s*component {ref}:', design, re.MULTILINE)
                        for ref in list(MOUNTS)[4:]):
        raise ValueError("expected the four-hole M8SBC MCP source")
    hole = match[0]
    added_holes = [hole.replace("component H1:", f"component {ref}:")
                   for ref in list(MOUNTS)[4:]]
    design = design.replace(hole, "\n".join([hole, *added_holes]), 1)
    note = "// microATX trial. The sidecar supplies the outline, nine mounts and ISA datums.\n"

    imported = tomllib.loads(imported_layout.read_text(encoding="utf-8"))["components"]
    anchors = {**MOUNTS, **SLOTS, **REAR_IO}
    entries = [
        "schema_version = 2",
        "outline = [{x=0.0,y=0.0},{x=243.84,y=0.0},"
        "{x=243.84,y=243.84},{x=0.0,y=243.84}]",
    ]
    for ref in sorted(imported.keys() | MOUNTS.keys()):
        part = imported.get(ref, imported["H1"])
        # Translate only footprint placements from the 150 mm reference PCB.
        x, y = part["x"] - 21.59, part["y"] - 22.86 + 16.256
        x, y = anchors.get(ref, (x, y + HEADER_Y_SHIFT.get(ref, 0.0)))
        layer = part.get("layer", "top")
        entries.extend([
            "", f'[components."{ref}"]', f"x = {x:.6f}", f"y = {y:.6f}",
            f"rotation = {part['rotation']}", f'layer = "{layer}"',
            'priority = "hard"', 'source = "imported"',
        ])
    output.mkdir(parents=True)
    (output / source.name).write_text(note + design, encoding="utf-8")
    (output / f"{source.stem}.placement.layout.toml").write_text(
        "\n".join(entries) + "\n", encoding="utf-8",
    )
    (output / "mechanical-datums.json").write_text(
        json.dumps(anchors, indent=2) + "\n", encoding="utf-8",
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--imported-layout", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    prepare(args.source, args.imported_layout, args.out)
