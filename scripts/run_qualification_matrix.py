#!/usr/bin/env python3
"""Run the qualification matrix (#45).

Every row of `qualification/matrix.toml` is a versioned reference board with a
declared capability class and the status its release command must produce. This
script runs each row's command — the same `synth check` gate a release uses —
and compares the result against the row's expectations:

- `expect = "pass"`  → source and DRC must both pass, so the run record carries
  a real DRC verdict, never an unavailable check;
- `expect = "fail"`  → the source stage must fail: a negative board is a
  negative *test*, so an infrastructure failure that merely produced a non-zero
  exit is not enough;
- `expect_fab`       → the manufacturing stage must come out exactly as
  declared (`pass`/`fail`). Rows without one are recorded, not asserted.

Each row's record also carries the KiCad version that judged it, the design's
SHA-256, the artifact hashes the manufacturing package reports, and which
native reports were present, along with wall time and peak resident memory
when the host OS exposes process RSS, so a reviewer can see what was checked.
`--run-skipped` is intended for
focused acceptance runs: selected rows still carry their declared skip reason
in the result, but the release command is executed and judged against `expect`.
A row whose directory holds a `SHA256SUMS` covering the design source gets that
source verified too, so an accidental fixture edit fails here rather than
quietly changing what a "pass" means.

Results are written as one JSON document (default: `qualification/matrix.json`
under a scratch directory given with `--out`) and the script exits non-zero on
any unexpected verdict.

Usage:
    scripts/run_qualification_matrix.py [--out DIR] [--synth PATH]
                                        [--only ID ...] [--skip ID ...]
                                        [--run-skipped]
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import signal
import shutil
import subprocess
import sys
import tempfile
import time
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

# Interpreters that may carry KiCad's `pcbnew` bindings, most likely first.
# The FreeRouting helper pours and fans out through `pcbnew`, and the Python
# first on PATH usually cannot import it — this is the same list
# `scripts/setup-routing-engines.sh` probes, so the matrix and the setup
# script cannot disagree about which interpreter runs.
PCBNEW_PYTHON_CANDIDATES = (
    "python3.14",
    "python3.13",
    "python3.12",
    "/usr/bin/python3.14",
    "/usr/bin/python3",
    "python3",
)


def find_pcbnew_python() -> str | None:
    import shutil

    for name in PCBNEW_PYTHON_CANDIDATES:
        python = shutil.which(name) or (name if name.startswith("/") else None)
        if not python:
            continue
        probe = subprocess.run(
            [python, "-c", "import pcbnew"], capture_output=True, timeout=120
        )
        if probe.returncode == 0:
            return python
    return None


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def git_output(*args: str) -> str:
    """Return a git value for the checked-out qualification source tree."""
    result = subprocess.run(
        ["git", "-C", str(REPO_ROOT), *args],
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    )
    return result.stdout.strip()


def capture_provenance(synth: Path, boards: list[dict]) -> dict:
    """Capture inputs that identify the code and fixtures judged by this run."""
    diff = subprocess.run(
        ["git", "-C", str(REPO_ROOT), "diff", "--binary", "HEAD"],
        capture_output=True,
        timeout=30,
        check=True,
    ).stdout
    return {
        "git_revision": git_output("rev-parse", "HEAD"),
        "git_worktree_dirty": bool(git_output("status", "--porcelain", "--untracked-files=no")),
        "git_worktree_diff_sha256": hashlib.sha256(diff).hexdigest(),
        "synth_binary": str(synth.resolve()),
        "synth_binary_sha256": sha256_of(synth),
        "qualification_matrix_sha256": sha256_of(MATRIX_PATH),
        "source_sha256": {
            row["id"]: sha256_of(REPO_ROOT / row["path"]) for row in boards
        },
    }


def process_tree_rss_bytes(root_pid: int) -> int | None:
    """Sample the summed RSS of a command and its live descendants on Linux."""
    pending = [root_pid]
    visited = set()
    rss_bytes = 0
    page_size = os.sysconf("SC_PAGE_SIZE")
    while pending:
        pid = pending.pop()
        if pid in visited:
            continue
        visited.add(pid)
        proc = Path("/proc") / str(pid)
        try:
            resident_pages = int((proc / "statm").read_text().split()[1])
            rss_bytes += resident_pages * page_size
            children = (proc / "task" / str(pid) / "children").read_text().split()
            pending.extend(int(child) for child in children)
        except (FileNotFoundError, IndexError, PermissionError, ProcessLookupError, ValueError):
            continue
    return rss_bytes or None


def select_rows(
    boards: list[dict], only: list[str] | None, skip: list[str], run_skipped: bool
) -> tuple[list[dict], list[dict]]:
    selected = [
        row
        for row in boards
        if (only is None or row["id"] in only) and row["id"] not in skip
    ]
    skipped = [row for row in selected if row.get("skip_reason") and not run_skipped]
    runnable = [row for row in selected if run_skipped or not row.get("skip_reason")]
    return runnable, skipped


def preserve_route_debug_artifacts(stages: dict, out_dir: Path, row_id: str) -> dict[str, str]:
    """Copy small router diagnostics out of synth's temporary route directory."""
    artifacts = (stages.get("drc", {}).get("result") or {}).get("artifacts") or {}
    preserved = {}
    max_bytes = 5 * 1024 * 1024
    for name in ("session_log", "quality_report", "router_report"):
        source_text = artifacts.get(name)
        if not source_text:
            continue
        source = Path(source_text)
        if not source.is_file():
            preserved[name] = "not present after check"
            continue
        size = source.stat().st_size
        if size <= max_bytes:
            suffix = source.suffix or ".log"
            target = out_dir / f"{row_id}.{name}{suffix}"
            shutil.copyfile(source, target)
            preserved[name] = target.name
        elif name == "session_log":
            target = out_dir / f"{row_id}.{name}.tail.log"
            with source.open("rb") as stream:
                stream.seek(-max_bytes, os.SEEK_END)
                target.write_bytes(stream.read(max_bytes))
            preserved[name] = f"{target.name} (last 5 MiB of {size} bytes)"
        else:
            preserved[name] = f"not copied: {size} bytes exceeds 5 MiB cap"
    return preserved


def run_monitored_command(args: list[str], timeout: float, env: dict[str, str]) -> dict:
    """Run a command in its own process group and sample its peak tree RSS."""
    began = time.monotonic()
    try:
        process = subprocess.Popen(
            args,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=env,
            start_new_session=True,
        )
    except OSError as error:
        return {
            "exit": 127,
            "stdout": "",
            "stderr": str(error),
            "runtime_seconds": time.monotonic() - began,
            "peak_rss_bytes": None,
            "peak_rss_status": "unavailable",
        }

    deadline = began + timeout
    peak_rss_bytes = 0
    timed_out = False
    try:
        while True:
            peak_rss_bytes = max(peak_rss_bytes, process_tree_rss_bytes(process.pid) or 0)
            remaining = deadline - time.monotonic()
            try:
                stdout, stderr = process.communicate(timeout=max(0.01, min(0.1, remaining)))
                break
            except subprocess.TimeoutExpired:
                if remaining > 0:
                    continue
                timed_out = True
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    stdout, stderr = process.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    stdout, stderr = process.communicate()
                stderr += f"\ncommand timed out after {timeout}s"
                break
    except ProcessLookupError:
        stdout, stderr = process.communicate()

    return {
        "exit": None if timed_out else process.returncode,
        "stdout": stdout,
        "stderr": stderr,
        "runtime_seconds": time.monotonic() - began,
        "peak_rss_bytes": peak_rss_bytes or None,
        "peak_rss_status": "available" if peak_rss_bytes else "unavailable",
    }


def kicad_cli_version() -> str:
    """The KiCad version the native checks ran under, or a plain note."""
    try:
        out = subprocess.run(
            ["kicad-cli", "version"], capture_output=True, text=True, timeout=60
        )
        version = out.stdout.strip()
        return version or "unavailable"
    except (OSError, subprocess.TimeoutExpired):
        return "unavailable"


def verify_declared_sources(row: dict) -> dict:
    """Check the row's design source against its committed `SHA256SUMS`.

    A corpus row whose `.synth` hash is recorded in a sibling `SHA256SUMS` must
    still match it: an edited fixture is a changed claim, and the matrix is
    what notices. A row with no such file declares nothing to verify.
    """
    path = REPO_ROOT / row["path"]
    sums = path.parent / "SHA256SUMS"
    if not sums.is_file():
        return {"verified": None, "reason": "no SHA256SUMS beside the design"}
    design_name = path.name
    recorded = {}
    for line in sums.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        digest, _, name = line.partition("  ")
        recorded[name.strip()] = digest
    if design_name not in recorded:
        return {
            "verified": None,
            "reason": f"{design_name} is not recorded in SHA256SUMS",
        }
    actual = sha256_of(path)
    if actual != recorded[design_name]:
        return {
            "verified": False,
            "reason": f"{design_name} no longer matches its committed SHA-256",
        }
    return {"verified": True, "reason": f"{design_name} matches its committed SHA-256"}


def run_row(
    row: dict,
    synth: Path,
    out_dir: Path,
    qualify_router: str,
    stage_budget_secs: int,
    preserve_route_debug: bool,
    run_id: str,
    provenance: dict,
) -> dict:
    """Run one row and compare what came back against what it declares."""
    board = REPO_ROOT / row["path"]
    flags = row.get("flags", [])
    # A row can name the engine each command records: the corpus records which
    # router produced its evidence, so the matrix re-runs it with that engine
    # pinned so the evidence names the engine that produced it.
    router = row.get("router", qualify_router)
    environment = dict(os.environ)
    environment["SYNTH_QUALIFY_ROUTER"] = router
    environment["PYTHONHASHSEED"] = os.environ.get("PYTHONHASHSEED", "701")
    # Real routes take minutes, so the matrix raises the check gate's own
    # per-stage child budget; the router's wall clock never runs shorter than
    # that stage budget.
    stage_budget_secs = int(row.get("stage_budget_secs", stage_budget_secs))
    environment["SYNTH_CHECK_STAGE_BUDGET_SECS"] = str(stage_budget_secs)
    existing_router_budget = environment.get("SYNTH_ROUTER_TIMEOUT_SECS") or "0"
    try:
        router_budget = int(existing_router_budget)
    except ValueError:
        router_budget = 0
    environment["SYNTH_ROUTER_TIMEOUT_SECS"] = str(max(stage_budget_secs, router_budget))
    # Parts the shipped registry does not carry live beside the board.
    if row.get("user_registry"):
        environment["SYNTH_USER_REGISTRY_DIR"] = str(
            (REPO_ROOT / row["path"]).parent / row["user_registry"]
        )
    command = [str(synth), "check", str(board), "--json", *flags]
    expected_source_sha256 = sha256_of(board)

    check_timeout = max(60 * 60, stage_budget_secs * 2)
    started = run_monitored_command(command, check_timeout, environment)
    # Everything the row produced, kept for the human reviewing a verdict:
    # the check report, and the bytes around it when the report is not the
    # whole story.
    (out_dir / f"{row['id']}.stdout").write_text(started["stdout"])
    (out_dir / f"{row['id']}.stderr").write_text(started["stderr"] or "")
    try:
        report = json.loads(started["stdout"]) if started["stdout"].strip() else {}
    except json.JSONDecodeError:
        report = {}
    stages = report.get("stages", {})
    route_debug_artifacts = (
        preserve_route_debug_artifacts(stages, out_dir, row["id"])
        if preserve_route_debug
        else {}
    )

    record = {
        "run_id": run_id,
        "provenance": provenance,
        "id": row["id"],
        "class": row.get("class"),
        "declared_status": row.get("status"),
        "path": row["path"],
        "router": router,
        "fab_router": row.get("fab_router", row.get("router", qualify_router))
        if "expect_fab" in row
        else None,
        "command": command,
        "command_timeout_secs": check_timeout,
        "stage_budget_secs": stage_budget_secs,
        "exit": started["exit"],
        "runtime_seconds": started["runtime_seconds"],
        "peak_rss_bytes": started["peak_rss_bytes"],
        "peak_rss_status": started["peak_rss_status"],
        "declared_skip_reason": row.get("skip_reason"),
        "python_hash_seed": environment["PYTHONHASHSEED"],
        "route_debug_artifacts": route_debug_artifacts,
        "source_status": stages.get("source", {}).get("status"),
        "drc_status": stages.get("drc", {}).get("status"),
        "drc_state": (stages.get("drc", {}).get("result") or {}).get("state"),
        "drc_engine": (stages.get("drc", {}).get("result") or {}).get("engine"),
        "source_sha256": report.get("source_sha256"),
        "expected_source_sha256": expected_source_sha256,
        "source_hash_matches": report.get("source_sha256") == expected_source_sha256,
        "drc_counts": ((stages.get("drc", {}).get("result") or {}).get("validation") or {}).get(
            "kicad_drc"
        ),
        # The routing stage's own words, for the human reading a result that
        # says "unknown": an unexplained unknown is not reviewable.
        "stderr_tail": "\n".join((started["stderr"] or "").splitlines()[-8:]),
        "artifacts": stages.get("manufacturing", {}).get("artifacts", {}),
        "native_stages": [
            {"stage": stage.get("stage"), "status": stage.get("status")}
            for stage in (stages.get("manufacturing", {}).get("native") or {}).get("stages", [])
        ],
        "declared_sources": verify_declared_sources(row),
        "kicad_cli_version": kicad_cli_version(),
    }

    # The manufacturing package is only run for rows that declare an
    # expectation for it, so an unbounded export never runs uninvited. A row
    # can name a different engine for it (`fab_router`): the corpus records
    # the router whose copper the fab verdict judged.
    if "expect_fab" in row:
        fab_router = row.get("fab_router", router)
        fab_environment = dict(environment)
        fab_environment["SYNTH_QUALIFY_ROUTER"] = fab_router
        fab_argv = [str(synth), "check", str(board), "--fab", "--json", *flags]
        fab = run_monitored_command(fab_argv, 90 * 60, fab_environment)
        (out_dir / f"{row['id']}.fab.stdout").write_text(fab["stdout"])
        (out_dir / f"{row['id']}.fab.stderr").write_text(fab["stderr"] or "")
        record["fab_stderr_tail"] = "\n".join((fab["stderr"] or "").splitlines()[-8:])
        try:
            fab_report = json.loads(fab["stdout"]) if fab["stdout"].strip() else {}
        except json.JSONDecodeError:
            fab_report = {}
        fab_stages = fab_report.get("stages", {})
        record["manufacturing_status"] = fab_stages.get("manufacturing", {}).get("status")
        record["fab_exit"] = fab["exit"]
        record["fab_runtime_seconds"] = fab["runtime_seconds"]
        record["fab_peak_rss_bytes"] = fab["peak_rss_bytes"]
        record["fab_peak_rss_status"] = fab["peak_rss_status"]
        record["artifacts"] = (
            fab_stages.get("manufacturing", {}).get("artifacts") or record["artifacts"]
        )
        record["native_stages"] = [
            {"stage": stage.get("stage"), "status": stage.get("status")}
            for stage in (fab_stages.get("manufacturing", {}).get("native") or {}).get(
                "stages", []
            )
        ]

    record["verdict"] = judge(row, record)
    (out_dir / f"{row['id']}.json").write_text(json.dumps(record, indent=2, sort_keys=True))
    return record


def judge(row: dict, record: dict) -> str:
    """`pass` when the row did what it declares, `fail` with reasons otherwise."""
    reasons = []
    expect = row.get("expect")
    source_ok = record["source_status"] == "pass"
    drc_ok = record["drc_status"] == "pass"
    if expect == "pass":
        if not source_ok:
            reasons.append(f"source stage is {record['source_status']}, expected pass")
        if not drc_ok:
            reasons.append(f"drc stage is {record['drc_status']}, expected pass")
    elif expect == "fail":
        if record["source_status"] != "fail":
            reasons.append(
                f"source stage is {record['source_status']}, expected fail: a negative "
                "row fails at the source gate, not by accident"
            )
    if "expect_fab" in row:
        expected = row["expect_fab"]
        manufacturing = record.get("manufacturing_status")
        if expected and manufacturing != expected:
            reasons.append(f"manufacturing stage is {manufacturing}, expected {expected}")
    if record["declared_sources"]["verified"] is False:
        reasons.append(f"declared sources drifted: {record['declared_sources']['reason']}")
    if not record.get("source_hash_matches", False):
        reasons.append("the check report source hash does not match the selected design source")
    if record["exit"] is None:
        reasons.append("the release command timed out")
    if record.get("runtime_seconds") is None:
        reasons.append("runtime metric is missing")
    return "pass" if not reasons else "fail: " + "; ".join(reasons)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=None, help="results directory")
    parser.add_argument("--synth", type=Path, default=None, help="path to the synth binary")
    parser.add_argument("--only", nargs="*", default=None, help="run only these row ids")
    parser.add_argument("--skip", nargs="*", default=[], help="skip these row ids")
    parser.add_argument(
        "--run-skipped",
        action="store_true",
        help="run selected rows even when the matrix declares a skip reason",
    )
    parser.add_argument(
        "--preserve-route-debug",
        action="store_true",
        help="copy bounded session and route reports beside the JSON result",
    )
    parser.add_argument(
        "--qualify-router",
        default="kicad-routing-tools",
        help="value recorded in SYNTH_QUALIFY_ROUTER for every row",
    )
    parser.add_argument(
        "--stage-budget-secs",
        type=int,
        default=1800,
        help="SYNTH_CHECK_STAGE_BUDGET_SECS for every row: real routes take minutes",
    )
    args = parser.parse_args()

    # The FreeRouting helper needs KiCad's own Python for `pcbnew`; point the
    # pipeline at it the way `scripts/setup-routing-engines.sh` discovered it.
    if not os.environ.get("SYNTH_FREEROUTING_PYTHON"):
        pcbnew = find_pcbnew_python()
        if pcbnew:
            os.environ["SYNTH_FREEROUTING_PYTHON"] = pcbnew
            print(f"SYNTH_FREEROUTING_PYTHON={pcbnew}")

    matrix = tomllib.loads(MATRIX_PATH.read_text())
    boards = matrix.get("board", [])
    out_dir = args.out or Path(tempfile.mkdtemp(prefix="synth-matrix-"))
    out_dir.mkdir(parents=True, exist_ok=True)

    synth = args.synth
    if synth is None:
        # The binary the matrix judges must be the one built from this tree,
        # never whatever older `synth` happens to be first on PATH.
        candidates = []
        if os.environ.get("CARGO_TARGET_DIR"):
            candidates.append(Path(os.environ["CARGO_TARGET_DIR"]) / "debug" / "synth")
        candidates.append(REPO_ROOT / "target" / "debug" / "synth")
        synth = next((c for c in candidates if c.is_file()), None)
        if synth is None:
            raise SystemExit(
                "no synth binary found: build one (cargo build -p synth-cli) "
                "or pass --synth"
            )

    synth = synth.resolve()
    started_at = datetime.datetime.now(datetime.timezone.utc).isoformat()
    provenance = capture_provenance(synth, boards)
    run_id = hashlib.sha256(
        json.dumps(
            {"started_at": started_at, "provenance": provenance},
            sort_keys=True,
            separators=(",", ":"),
        ).encode()
    ).hexdigest()

    runnable, skipped_rows = select_rows(boards, args.only, args.skip, args.run_skipped)
    # A row the corpus cannot run on this code declares why (`skip_reason`):
    # it is recorded, never silently dropped, and never counted as a matrix
    # failure. What cannot run is part of what the matrix reports (issue #45).
    skipped = [
        {"id": row["id"], "path": row["path"], "reason": row["skip_reason"]}
        for row in skipped_rows
    ]
    records = [
        run_row(
            row,
            synth,
            out_dir,
            args.qualify_router,
            args.stage_budget_secs,
            args.preserve_route_debug,
            run_id,
            provenance,
        )
        for row in runnable
    ]

    final_provenance = capture_provenance(synth, boards)
    provenance_stable = provenance == final_provenance
    results = {
        "schema_version": "synth.qualification.v1",
        "started_at": started_at,
        "finished_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "run_id": run_id,
        "provenance": provenance,
        "provenance_stable": provenance_stable,
        "release_command": matrix["matrix"]["release_command"],
        "fab_command": matrix["matrix"]["fab_command"],
        "qualify_router": args.qualify_router,
        "stage_budget_secs": args.stage_budget_secs,
        "run_skipped_rows": args.run_skipped,
        "python_hash_seed": os.environ.get("PYTHONHASHSEED", "701"),
        "kicad_cli_version": records[0]["kicad_cli_version"] if records else kicad_cli_version(),
        "skipped_rows": skipped,
        "rows": records,
    }
    (out_dir / "results.json").write_text(json.dumps(results, indent=2, sort_keys=True))

    failed = [record for record in records if not record["verdict"].startswith("pass")]
    if not provenance_stable:
        failed.append({"id": "run-provenance", "verdict": "inputs changed during qualification"})
    for record in skipped:
        print(f"{record['id']}: cannot run ({record['reason']})")
    for record in records:
        print(f"{record['id']}: {record['verdict']}")
    if not provenance_stable:
        print("run-provenance: failed (revision, executable, matrix, or source inputs changed during run)")
    print(f"results: {out_dir / 'results.json'}")
    return 0 if not failed else 1


if __name__ == "__main__":
    sys.exit(main())
