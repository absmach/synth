#!/usr/bin/env python3
"""Check that every qualification board ships a complete, hash-verified package.

A reader who opens a board directory under `qualification/` should find the
same things in the same places on every board, and should be able to trust
that what is committed is what the hashes say it is. This script is the gate
that keeps that true; CI runs it from `.github/workflows/ci.yml`.

Four things are checked for each board in `qualification/matrix.toml`:

1. the required files exist, at the paths the corpus uses everywhere --
   `fab/` holds the manufacturing package, `images/` the renders a reviewer
   looks at first, and the board root the brief, the write-up and the hashes;
2. every line of `SHA256SUMS` matches the file on disk, so an edit to a
   committed fixture cannot quietly change what the package means;
3. `SHA256SUMS` actually covers each required file, because a hash list that
   omits `fab/gerbers.zip` protects nothing a fabricator would use;
4. `fab/cpl.csv` is in the frame of the Gerbers it is laid over, whose y grows up
   while the board file's grows down. A file in the board's own frame has every
   part mirrored, and nothing else in the package shows it.

A negative row (`expect = "fail"`) is a source-gate test: it must fail to
compile, so it has no board package to check and is reported as skipped
rather than silently passed over.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import math
import os
import re
import sys
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # re-exec under a Python that has one (3.11+)
    import shutil

    for _name in ("python3.14", "python3.13", "python3.12", "python3.11"):
        _found = shutil.which(_name)
        if _found:
            os.execv(_found, [_found, __file__, *sys.argv[1:]])
    raise SystemExit("the matrix manifest needs Python 3.11+ (tomllib); none found")

REPO_ROOT = Path(__file__).resolve().parent.parent
MATRIX_PATH = REPO_ROOT / "qualification" / "matrix.toml"

# The manufacturing package: what a fabricator is handed, nothing else.
FAB_FILES = ("fab/bom.csv", "fab/cpl.csv", "fab/gerbers.zip")

# What a reviewer looks at before reading a line of source.
IMAGE_FILES = (
    "images/angled.png",
    "images/bottom.png",
    "images/top.png",
    "images/schematic.pdf",
)

# The board root: the brief it was built from, the write-up, and the hashes.
ROOT_FILES = ("README.md", "PROMPT.md", "SHA256SUMS")

REQUIRED_FILES = (*ROOT_FILES, *FAB_FILES, *IMAGE_FILES)

# `SHA256SUMS` itself cannot list its own hash.
MUST_BE_HASHED = tuple(name for name in REQUIRED_FILES if name != "SHA256SUMS")


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_sums(text: str) -> tuple[dict[str, str], list[str]]:
    """Parse a `sha256sum` list into {relative path: hash}, plus malformed lines.

    Comment and blank lines are skipped the way `sha256sum -c` skips them, and
    a leading `./` is normalised away so `./README.md` and `README.md` are one
    entry rather than two.
    """
    entries: dict[str, str] = {}
    malformed: list[str] = []
    for number, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        # `sha256sum` writes "<hash>  <name>" (two spaces) for text mode and
        # "<hash> *<name>" for binary mode; accept either.
        parts = stripped.split(None, 1)
        if len(parts) != 2 or len(parts[0]) != 64:
            malformed.append(f"line {number}: {line}")
            continue
        digest, name = parts[0].lower(), parts[1].lstrip("*").strip()
        if name.startswith("./"):
            name = name[2:]
        entries[name] = digest
    return entries, malformed


# KiCad's older files put each value on a line of its own, so any whitespace
# separates a token from its value.
FOOTPRINT = re.compile(r"^[ \t]+\(footprint\s", re.M)
AT = re.compile(r"\(at\s+(-?[\d.]+)\s+(-?[\d.]+)[\s)]")
REFERENCE = re.compile(r'\(property\s+"Reference"\s+"([^"]*)"')
PLACEMENT_TOLERANCE_MM = 2.0


def footprint_origins(pcb: str) -> dict[str, tuple[float, float]]:
    """Each footprint's `(at x y)` in a `.kicad_pcb`, by reference."""
    origins = {}
    for footprint in FOOTPRINT.split(pcb)[1:]:
        at, reference = AT.search(footprint), REFERENCE.search(footprint)
        if at and reference:
            origins[reference[1]] = (float(at[1]), float(at[2]))
    return origins


def placement_problems(cpl: str, pcb: str) -> list[str]:
    """Rows of a placement file that are not in the Gerber frame of `pcb`.

    An assembler's correction may move a row a little off the footprint's
    origin, but the placement must remain within a bounded tolerance in both
    axes. The Gerber frame keeps x and reverses y.
    """
    origins = footprint_origins(pcb)
    rows = list(csv.DictReader(cpl.splitlines()))
    if not rows:
        return ["fab/cpl.csv lists no parts"]
    problems = []
    misplaced = []
    for row in rows:
        reference = row["Designator"]
        if reference not in origins:
            problems.append(f"fab/cpl.csv places {reference}, which is not on the board")
            continue
        board_x, board_y = origins[reference]
        x, y = float(row["Mid X"]), float(row["Mid Y"])
        error = math.hypot(x - board_x, y + board_y)
        if error > PLACEMENT_TOLERANCE_MM:
            misplaced.append((reference, error))
    if misplaced:
        problems.append(
            f"fab/cpl.csv has {len(misplaced)} of {len(rows)} part(s) more than "
            f"{PLACEMENT_TOLERANCE_MM:.1f} mm from their Gerber-frame footprint origins "
            f"({', '.join(f'{ref} {error:.2f} mm' for ref, error in misplaced[:5])}"
            f"{', ...' if len(misplaced) > 5 else ''})"
        )
    return problems


def check_board(board_id: str, board_dir: Path) -> list[str]:
    """Return the problems with one board package; empty means it passed."""
    problems: list[str] = []
    if not board_dir.is_dir():
        return [f"{board_id}: no board directory at {rel(board_dir)}"]

    for name in REQUIRED_FILES:
        if not (board_dir / name).is_file():
            problems.append(f"{board_id}: missing {name}")

    cpl = board_dir / "fab" / "cpl.csv"
    for pcb in sorted((board_dir / "kicad").glob("*.kicad_pcb")):
        if cpl.is_file():
            problems.extend(
                f"{board_id}: {line}"
                for line in placement_problems(cpl.read_text(), pcb.read_text())
            )

    sums_path = board_dir / "SHA256SUMS"
    if not sums_path.is_file():
        return problems

    entries, malformed = parse_sums(sums_path.read_text())
    for line in malformed:
        problems.append(f"{board_id}: SHA256SUMS is not a sha256sum list, {line}")
    if not entries and not malformed:
        problems.append(f"{board_id}: SHA256SUMS lists no files")

    # 2. Every listed file is on disk with the hash that was recorded.
    for name, expected in sorted(entries.items()):
        listed = board_dir / name
        if not listed.is_file():
            problems.append(f"{board_id}: SHA256SUMS lists {name}, which is not here")
            continue
        actual = sha256_of(listed)
        if actual != expected:
            problems.append(
                f"{board_id}: {name} does not match SHA256SUMS "
                f"(recorded {expected[:12]}..., on disk {actual[:12]}...)"
            )

    # 3. The hash list covers the files this gate requires.
    for name in MUST_BE_HASHED:
        if (board_dir / name).is_file() and name not in entries:
            problems.append(f"{board_id}: {name} is not recorded in SHA256SUMS")

    return problems


def check_prototype_manifest(
    manifest_path: Path, repo_root: Path = REPO_ROOT
) -> list[str]:
    """Check a prototype package without requiring a fabrication bundle."""
    label = rel(manifest_path)
    problems: list[str] = []
    try:
        manifest = tomllib.loads(manifest_path.read_text())
    except (OSError, tomllib.TOMLDecodeError) as error:
        return [f"{label}: cannot read prototype manifest: {error}"]

    for key, expected in (
        ("schema_version", "synth.platform-prototype.v1"),
        ("class", "platform"),
        ("status", "unverified-prototype"),
    ):
        if manifest.get(key) != expected:
            problems.append(f"{label}: {key} must be {expected!r}")
    if manifest.get("release_matrix") is not False:
        problems.append(f"{label}: prototype must stay outside the fabrication release matrix")

    artifacts = manifest.get("artifacts", {})
    required = ("source", "board", "parity", "drc", "schematic", "erc", "erc_report")
    paths: dict[str, Path] = {}
    for key in required:
        relative = artifacts.get(key)
        if not isinstance(relative, str):
            problems.append(f"{label}: artifacts.{key} is required")
            continue
        path = repo_root / relative
        paths[key] = path
        if not path.is_file():
            problems.append(f"{label}: artifacts.{key} does not exist: {relative}")

    if all(key in paths and paths[key].is_file() for key in ("source", "board", "parity", "drc")):
        try:
            parity = json.loads(paths["parity"].read_text())
            expected_hashes = {
                "source_sha256": sha256_of(paths["source"]),
                "board_sha256": sha256_of(paths["board"]),
                "drc_report_sha256": sha256_of(paths["drc"]),
            }
            for field, actual in expected_hashes.items():
                if parity.get(field) != actual:
                    problems.append(f"{label}: parity {field} does not match the current artifact")
        except (OSError, ValueError) as error:
            problems.append(f"{label}: parity report is not valid JSON: {error}")

    sums_path = manifest_path.parent / "SHA256SUMS"
    if not sums_path.is_file():
        problems.append(f"{label}: prototype package has no SHA256SUMS")
    else:
        entries, malformed = parse_sums(sums_path.read_text())
        problems.extend(f"{label}: malformed SHA256SUMS entry: {line}" for line in malformed)
        for key, path in paths.items():
            if not path.is_file():
                continue
            try:
                relative = str(path.relative_to(manifest_path.parent))
            except ValueError:
                problems.append(f"{label}: artifacts.{key} is outside its prototype package")
                continue
            recorded = entries.get(relative)
            if recorded != sha256_of(path):
                problems.append(f"{label}: SHA256SUMS is missing or stale for {relative}")
    return problems


def rel(path: Path) -> str:
    try:
        return str(path.relative_to(REPO_ROOT))
    except ValueError:
        return str(path)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--board",
        action="append",
        metavar="ID",
        help="check only this matrix row (repeatable); default is every row",
    )
    args = parser.parse_args()

    if not MATRIX_PATH.is_file():
        print(f"no qualification matrix at {rel(MATRIX_PATH)}", file=sys.stderr)
        return 1

    rows = tomllib.loads(MATRIX_PATH.read_text()).get("board", [])
    if not rows:
        print(f"{rel(MATRIX_PATH)} declares no boards", file=sys.stderr)
        return 1

    wanted = set(args.board or [])
    unknown = wanted - {row.get("id", "") for row in rows}
    if unknown:
        print(
            f"not a matrix row: {', '.join(sorted(unknown))}",
            file=sys.stderr,
        )
        return 1

    problems: list[str] = []
    checked: list[str] = []
    skipped: list[str] = []

    for row in rows:
        board_id = row.get("id", "<row with no id>")
        if wanted and board_id not in wanted:
            continue
        design = row.get("path")
        if not design:
            problems.append(f"{board_id}: the matrix row declares no path")
            continue
        # A negative row must fail at the source gate, so it is a `.synth`
        # file and a rationale, never a board package.
        if row.get("expect") == "fail":
            skipped.append(f"{board_id} (negative row: expect = \"fail\")")
            continue
        checked.append(board_id)
        problems.extend(check_board(board_id, (REPO_ROOT / design).parent))

    prototype_manifests = sorted(
        (REPO_ROOT / "qualification" / "platforms").glob("*/prototype/manifest.toml")
    )
    for manifest_path in prototype_manifests:
        problems.extend(check_prototype_manifest(manifest_path))

    for line in skipped:
        print(f"skip  {line}")
    for board_id in checked:
        if not any(line.startswith(f"{board_id}: ") for line in problems):
            print(f"ok    {board_id}")
    for manifest_path in prototype_manifests:
        if not any(line.startswith(f"{rel(manifest_path)}:") for line in problems):
            print(f"ok    prototype {rel(manifest_path)}")

    if problems:
        print(
            f"\n{len(problems)} problem(s) in {len(checked)} board package(s):",
            file=sys.stderr,
        )
        for line in problems:
            print(f"  {line}", file=sys.stderr)
        print(
            "\nEvery board in qualification/matrix.toml must carry "
            + ", ".join(REQUIRED_FILES)
            + ", and SHA256SUMS must record each of them with the hash the "
            "file has on disk. Refresh a board's list from its own directory "
            'with: find . -type f ! -name SHA256SUMS -printf "%P\\n" | sort | '
            "xargs sha256sum > SHA256SUMS",
            file=sys.stderr,
        )
        return 1

    print(
        f"\n{len(checked)} board package(s) and {len(prototype_manifests)} "
        "prototype package(s) complete and hash-verified."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
