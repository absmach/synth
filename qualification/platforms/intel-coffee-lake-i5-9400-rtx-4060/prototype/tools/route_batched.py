#!/usr/bin/env python3
"""Route the desktop prototype in observable, retained KRT checkpoints.

The script starts from a Synth-built board whose CPU and PCH escape nets have
already been fanouted.  Connector-first ordering keeps the GPU and DDR exits
ahead of low-priority power and control nets.  Each router invocation writes a
new KiCad board and stats file before the next batch starts.
"""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

import pcbnew


HERE = Path(__file__).resolve().parent
FAB_OVERRIDES = HERE / "krt-advanced-overrides.txt"
POWER_NETS = {
    "GND", "+12V", "+3V3", "VCORE", "VCCGT", "VCCSA", "VCCIO",
    "VDDQ", "DIMM_1V2", "USB_PWR",
}


def board_order(board_path: Path) -> list[str]:
    board = pcbnew.LoadBoard(str(board_path))
    ordered: list[str] = []
    seen: set[str] = set()
    # Priority: PCIe GPU, both DDR4 channels, NVMe, SATA, then PCH/board I/O.
    for ref in ["J3", "J1", "J2", "J4", "J5", "J6", "J7", "J8", "U2"]:
        footprint = next(
            (item for item in board.GetFootprints() if item.GetReference() == ref),
            None,
        )
        if footprint is None:
            continue
        for pad in footprint.Pads():
            name = pad.GetNetname()
            if name and name not in seen:
                seen.add(name)
                ordered.append(name)
    for raw_name in sorted(board.GetNetsByName(), key=str):
        name = str(raw_name)
        if name and name not in seen:
            seen.add(name)
            ordered.append(name)
    # The final four broad rails follow high-speed and peripheral signal nets.
    return [name for name in ordered if name not in POWER_NETS] + [
        name for name in ordered if name in POWER_NETS
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("board", type=Path, help="Synth-built, pre-fanouted 8-layer PCB")
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--krt-repo", type=Path, required=True)
    parser.add_argument("--python", type=Path, required=True)
    parser.add_argument("--batch-size", type=int, default=25)
    args = parser.parse_args()

    if args.batch_size < 1:
        parser.error("--batch-size must be positive")
    args.out_dir.mkdir(parents=True, exist_ok=True)
    nets = board_order(args.board)
    groups = [nets[i : i + args.batch_size] for i in range(0, len(nets), args.batch_size)]
    current = args.board
    for index, group in enumerate(groups, start=1):
        output = args.out_dir / f"desktop_route_{index:02d}.kicad_pcb"
        stats = args.out_dir / f"desktop_route_{index:02d}.json"
        print(
            f"Checkpoint {index}/{len(groups)} ({len(group)} ordered nets): "
            f"{group[0]} … {group[-1]}",
            flush=True,
        )
        command = [
            str(args.python), str(args.krt_repo / "py_router" / "route.py"),
            str(current), str(output), "--nets", *group,
            "--ordering", "mps", "--track-width", "0.10", "--clearance", "0.10",
            "--via-size", "0.46", "--via-drill", "0.20", "--stats",
            "--json-out", str(stats), "--escalation", "fab", "--fab-tier", "advanced",
            "--fab-overrides", str(FAB_OVERRIDES),
            "--same-net-pad-clearance", "0.10", "--no-bga-zones", "--write-fill",
        ]
        result = subprocess.run(command, check=False)
        if result.returncode != 0 or not output.is_file():
            print(
                f"Checkpoint {index} stopped with exit {result.returncode}; "
                f"last retained board: {current}",
                file=sys.stderr,
                flush=True,
            )
            return result.returncode or 1
        current = output
    print(f"All router checkpoints saved; latest board: {current}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
