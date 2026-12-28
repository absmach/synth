#!/usr/bin/env python3
"""Run KiCadRoutingTools as Synth's optional external router.

KiCadRoutingTools remains an external checkout; this adapter provides a
stable scriptable entry point without vendoring its Python or native Rust
runtime.

The policy checks here are the engine's *self-assessment*, recorded so the
run can say what the router believed. They are not the verdict: the
adapter re-derives connectivity from the copper it wrote and runs
`kicad-cli pcb drc`, so a router that miscounts its own success cannot
promote itself.

Exit status is therefore deliberately narrow:

* `0` — the engine ran and its own policy gate passed, or descended only to
  the board's declared floors. Says nothing about whether the board is
  actually routable.
* non-zero — the engine failed, or its own policy gate rejected the result.

A malformed summary is a failure rather than a shrug. The previous
behaviour warned and carried on, which meant a KRT build that emitted
unparseable JSON could produce a board that no check had ever read.
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import os
import re
import signal
import shutil
import subprocess
import sys
import time
from pathlib import Path

# Exit code used when the engine itself succeeded but its own policy gate
# rejected the result. Distinct from a crash so a caller can tell "the
# router refused this board" from "the router broke".
POLICY_REJECTED = 3

# The router command or a bounded routing stage failed before a reviewable
# candidate could be accepted. Keep this distinct from POLICY_REJECTED.
ROUTE_FAILED = 5

# Exit code used when a package the board needs escaped was not escaped, so
# the general router never ran. No output board is written.
ESCAPE_FAILED = 4

# Engine via penalty for the first attempt; its own default is 75.
KEEP_LAYER_VIA_COST = 1000
# The largest drill a laser makes (JLCPCB HDI: 0.075 to 0.125 mm, 0.10 mm by
# default). An under-pad escape at or under it is a stack of blind microvias,
# which Synth's own helper places (#432); a wider drill is a mechanical via and
# the engine's under-pad fanout's to make.
LASER_DRILL_MAX_MM = 0.15
DEFAULT_WALL_CLOCK_BUDGET_SECONDS = 120
POSTPROCESS_RESERVE_MIN_SECONDS = 30
POSTPROCESS_RESERVE_PERCENT = 5
TARGETED_RETRY_BUDGET_SHARE = 0.5
FALLBACK_BUDGET_SHARE_WITH_PERIMETER = 0.5



_VOLTAGE_RULE = re.compile(
    r'\(rule "voltage [^"]*clearance (?:outer|inner)"\s*\(layer \w+\)\s*'
    r'\(constraint clearance \(min ([\d.]+)mm\)\)\s*\(condition "([^"]*)"\)\)'
)
_RULE_NET = re.compile(r"A\.NetName == '([^']+)'")
_PAIR_NET = re.compile(r"B\.NetName == '([^']+)'")


def voltage_clearances(rules_text: str) -> dict[str, float]:
    """Per net, the clearance its voltage rules need, in mm.

    Synth writes a net's voltage spacing as `.kicad_dru` rules: one from the
    net to every other net, and one per pair that needs more or less. KiCad
    and KiCadRoutingTools' own check enforce them, but the engine's router
    does not hold a via to a pair rule: on the buck qualification board it
    laid a PG via 0.21 mm from a GND via against the 0.3 mm rule, which its
    own check then reported. A net class clearance it does hold, and two net
    classes are kept apart by the larger of the two, so each net gets its
    rule to every other net, and a pair rule that is still short raises the
    stricter of its two nets.
    """
    general: dict[str, float] = {}
    pairs: list[tuple[str, str, float]] = []
    for match in _VOLTAGE_RULE.finditer(rules_text):
        value, condition = float(match.group(1)), match.group(2)
        net = _RULE_NET.search(condition)
        if not net:
            continue
        pair = _PAIR_NET.search(condition)
        if pair:
            pairs.append((net.group(1), pair.group(1), value))
        else:
            general[net.group(1)] = max(general.get(net.group(1), 0.0), value)
    need = dict(general)
    for a, b, value in pairs:
        if max(need.get(a, 0.0), need.get(b, 0.0)) >= value:
            continue
        stricter = a if need.get(a, 0.0) >= need.get(b, 0.0) else b
        need[stricter] = value
    return need


def hold_voltage_clearances(board: Path) -> list[str]:
    """Raise the net classes in `board`'s project to its voltage clearances.

    Only the copy the router reads is changed; the delivered board keeps the
    design's project, and its DRC is run against the rules themselves.
    Returns the nets whose class was raised, as `NET=mm`.
    """
    rules = board.with_suffix(".kicad_dru")
    project = board.with_suffix(".kicad_pro")
    if not rules.is_file() or not project.is_file():
        return []
    need = voltage_clearances(rules.read_text())
    if not need:
        return []
    data = json.loads(project.read_text())
    settings = data.setdefault("net_settings", {})
    classes = settings.setdefault("classes", [])
    by_name = {c.get("name"): c for c in classes}
    assigned = settings.get("netclass_assignments") or {}
    raised = []
    for net, clearance in sorted(need.items()):
        current = by_name.get(assigned.get(net, "Default")) or by_name.get("Default") or {}
        if float(current.get("clearance") or 0.0) >= clearance:
            continue
        name = f"Synth voltage {net}"
        held = dict(current, name=name, clearance=clearance)
        classes.append(held)
        by_name[name] = held
        assigned[net] = name
        raised.append(f"{net}={clearance:g}")
    if raised:
        settings["netclass_assignments"] = assigned
        project.write_text(json.dumps(data, indent=2))
    return raised


def _carry_rules(source: Path, staged: Path) -> None:
    """Put the project and design rules of `source` beside `staged`.

    KiCadRoutingTools reads `<board stem>.kicad_dru`, as KiCad does. Each
    stage of this helper writes a new board (poured, fanned, perimeter,
    pinned) and the engine writes a project beside it, but no rules file, so
    the next stage routed without the custom rules Synth writes there: on the
    buck qualification board a PG via landed 0.21 mm from a GND via where the
    board's voltage rule asks for 0.3 mm.
    """
    rules = source.with_suffix(".kicad_dru")
    target = staged.with_suffix(".kicad_dru")
    if rules.is_file() and rules != target:
        shutil.copyfile(rules, target)
    project = source.with_suffix(".kicad_pro")
    staged_project = staged.with_suffix(".kicad_pro")
    # KRT may write an updated project during routing. Keep that output when
    # present; otherwise carry the source project so the next stage sees the
    # same net classes and board floors instead of KiCad defaults.
    if project.is_file() and project != staged_project and not staged_project.exists():
        shutil.copyfile(project, staged_project)

def _plane_zones(board: Path) -> list[tuple[str, str]]:
    """Each zone's net and the one copper layer it pours on, in file order.

    Read from the board rather than passed in: Synth's exporter already writes
    a zone per plane net, so the board itself is the record of which net pours
    where. `route_planes.py` takes the two as positionally matched lists, one
    layer per net, and a zone spanning several layers cannot be expressed that
    way — those are skipped rather than guessed at.
    """
    try:
        text = board.read_text()
    except OSError:
        return []
    pairs: list[tuple[str, str]] = []
    for chunk in text.split("(zone")[1:]:
        head = chunk[:400]
        net = re.search(r'\(net_name "([^"]+)"\)', head)
        layers = re.findall(r'"([A-Za-z0-9_.]+\.Cu)"', head)
        if net and len(layers) == 1:
            pairs.append((net.group(1), layers[0]))
    return pairs


def _copper_by_net(text: str) -> dict[str, int]:
    """How many tracks, arcs and vias each net carries in a board file.

    A track names its net either by number, resolved through the board's
    `(net N "NAME")` table, or by name directly, depending on the KiCad
    version that wrote it; both are read.
    """
    names = dict(re.findall(r'\(net (\d+) "([^"]*)"\)', text))
    counts: dict[str, int] = {}
    for item in re.finditer(r'\((?:segment|arc|via)\b(.*?)\(uuid', " ".join(text.split())):
        body = item.group(1)
        named = re.search(r'\(net "([^"]*)"\)', body)
        numbered = re.search(r'\(net (\d+)\)', body)
        net = named.group(1) if named else names.get(numbered.group(1)) if numbered else None
        if net:
            counts[net] = counts.get(net, 0) + 1
    return counts


def _escape_summary(stdout: str) -> dict | None:
    """The `JSON_SUMMARY:` ledger bga_fanout prints last, or None."""
    for line in reversed(stdout.splitlines()):
        if line.startswith("JSON_SUMMARY:"):
            try:
                return json.loads(line.split(":", 1)[1])
            except json.JSONDecodeError:
                return None
    return None


def _component_net_names(board: Path, refdes: str) -> set[str]:
    """Netted pads on a package, deduplicated by net name.

    Connector fanout reports escaped pads, while the board-level copper
    verifier can only count distinct nets. A multi-pad connector often has
    several pads on GND or a supply, so compare the copper ledger with the
    package's unique net names rather than its pad count.
    """
    block = _footprint_block(board.read_text(), refdes)
    if block is None:
        return set()
    names: set[str] = set()
    starts = list(re.finditer(r'\(pad\s+', block))
    for index, match in enumerate(starts):
        end = starts[index + 1].start() if index + 1 < len(starts) else len(block)
        net = re.search(r'\(net\s+(?:\d+\s+)?"([^"]+)"\)', block[match.start():end])
        if net:
            names.add(net.group(1))
    return names


def _verify_escape(refdes: str, origin: str, summary: dict | None,
                   before: Path, after: Path,
                   expected_nets: set[str] | None = None) -> None:
    """Fail unless the fanout escaped every ball it was asked to, in copper.

    bga_fanout exits 0 when it drops balls it could not escape, so its exit
    status says only that it ran. Its ledger says what it escaped, and the
    board it wrote has to show it: each net it counts as escaped gains copper
    the input did not have. A package that keeps any ball unescaped would
    reach the general router as the stub-on-every-lane board this stage
    exists to prevent, so it fails the route, declared or inferred.
    """
    if summary is None:
        raise RuntimeError(
            f"{origin} escape of {refdes} wrote no JSON_SUMMARY, so what it "
            "escaped cannot be verified; the route fails rather than trusting it"
        )
    failed = int(summary.get("failed") or 0)
    if failed:
        nets = ", ".join(summary.get("unescaped_nets") or []) or "unnamed"
        raise RuntimeError(
            f"{origin} escape of {refdes} left {failed} of "
            f"{summary.get('requested', '?')} requested ball(s) unescaped ({nets}); "
            "the route fails rather than handing them to the general router"
        )
    escaped = int(summary.get("escaped") or 0)
    requested = int(summary.get("requested") or 0)
    if expected_nets is not None and escaped != requested:
        raise RuntimeError(
            f"{origin} escape of {refdes} reports {escaped} of {requested} "
            "requested pads escaped; the route fails rather than handing any "
            "unescaped pad to the general router"
        )
    before_counts = _copper_by_net(before.read_text())
    gained = {
        net
        for net, count in _copper_by_net(after.read_text()).items()
        if count > before_counts.get(net, 0)
    }
    required_copper = len(expected_nets) if expected_nets is not None else escaped
    missing = sorted(expected_nets - gained) if expected_nets is not None else []
    if len(gained) < required_copper or missing:
        detail = f"; missing copper for {', '.join(missing[:8])}" if missing else ""
        raise RuntimeError(
            f"{origin} escape of {refdes} reports {escaped} escaped "
            f"{'pad(s)' if expected_nets is not None else 'net(s)'}, but the "
            f"board it wrote adds copper on {len(gained)} net(s); the escape "
            f"geometry is not there{detail}"
        )
    print(f"verified escape of {refdes}: {escaped} "
          f"{'pad(s)' if expected_nets is not None else 'net(s)'}, "
          f"copper added on {len(gained)} net(s)",
          flush=True)


def _footprint_block(text: str, refdes: str) -> str | None:
    """The `(footprint ...)` s-expression whose Reference is `refdes`."""
    match = re.search(r'\(property\s+"Reference"\s+"%s"' % re.escape(refdes), text)
    if not match:
        return None
    start = text.rfind("(footprint", 0, match.start())
    if start < 0:
        return None
    depth = 0
    for index in range(start, len(text)):
        char = text[index]
        if char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
            if depth == 0:
                return text[start:index + 1]
    return None


def _interior_nets(board: Path, refdes: str, skip: set[str]) -> list[str]:
    """Nets on the balls of `refdes` that sit inside its outer pad ring.

    A two-row package such as the nRF52840 aQFN-73 has an inner ring of balls
    behind the outer one; a ball there whose outer neighbours leave no lane
    has to leave through a via. The exposed pad and the nets in `skip` (the
    plane nets, which the pour stage drops, and layer-pinned nets, which only
    the router honours) are left out, and so is a net that also has a ball on
    the outer ring: its inner balls join that one on the surface.
    """
    block = _footprint_block(board.read_text(), refdes)
    if block is None:
        return []
    pads = []
    for match in re.finditer(r'\(pad\s+"([^"]+)"\s+smd\s+\w+\s*\(at\s+([\d.\-]+)\s+([\d.\-]+)', block):
        end = block.find("(pad ", match.end())
        body = block[match.end():end if end > 0 else len(block)]
        net = re.search(r'\(net\s+(?:\d+\s+)?"([^"]*)"\)', body)
        pads.append((match.group(1), float(match.group(2)), float(match.group(3)),
                     net.group(1) if net else ""))
    ring = [pad for pad in pads if pad[0] != "EP"]
    if not ring:
        return []
    tol = 0.01
    xs = [pad[1] for pad in ring]
    ys = [pad[2] for pad in ring]
    def outer(x: float, y: float) -> bool:
        return (abs(x - min(xs)) < tol or abs(x - max(xs)) < tol
                or abs(y - min(ys)) < tol or abs(y - max(ys)) < tol)

    on_outer = {net for _, x, y, net in ring if net and outer(x, y)}
    nets = []
    for name, x, y, net in ring:
        if (not outer(x, y) and net and net not in skip and net not in on_outer
                and net not in nets):
            nets.append(net)
    return nets


def _fanout(python: str, repo: Path, board: Path, components: list[str],
            method: str, clearance: float, via_size: float | None,
            via_drill: float | None, fab_tier: str, strict_sizes: bool,
            escalation: str, fab_overrides: str | None,
            allow_via_in_pad: bool, required: set[str],
            track_width: float | None = None,
            pinned_nets: set[str] | None = None) -> Path:
    """Escape every named package, returning the board to route next.

    Two stages, in the order KiCadRoutingTools documents (#562): pour the
    planes first so the fanout's plane-drop vias land on real fill, then fan
    out each package. Routing before either leaves a dense package's balls to
    the general-purpose router, which is how a 0.8 mm grid ends up with a
    stub on every lane.

    A stage that fails is fatal, for every package the plan escapes and not
    just the declared ones. Each package here either was declared or is a
    grid array, and a grid array handed to the general router is the
    stub-on-every-lane board this stage exists to prevent; routing on
    would return copper that looks like a candidate but lacks the escape it
    needs. The pour is held to the same rule because the fanout's plane-drop
    vias are placed against its fill. A package whose default is under-pad
    escape on a board that forbids via-in-pad falls back to channel escape,
    which needs no via in a pad, rather than skipping: skipping would hand
    the unescaped package to the general router exactly as a failed stage
    would. Every escape is then held to its own ledger (see `_verify_escape`),
    because bga_fanout exits 0 even when it drops balls it could not escape.

    The fabrication floor travels with the engine escape. `--fab-tier auto` is
    documented to escalate to an advanced tier when a fine-pitch escape needs
    one, which is the right default for a human at a terminal and the wrong one
    for a board that has already named its manufacturer: measured without these
    flags, escaping a 121-ball BGA rewrote the project's own minimums from
    0.56/0.3 down to 0.35/0.2 and placed 11 vias there. The escape draws at the
    profile's track width and takes the profile's floor file for the same
    reason: the engine's own 0.3 mm escape track and advanced-tier 0.15 mm
    drill cannot fit a 0.4 mm pitch. Any non-zero exit from the engine is a
    failure: no run has shown a board-bounded descent that needs excusing, so
    none is.
    """
    # `REFDES[:method[:layers]]`: a design that declared an `escape` block
    # names its own engine and layers, and one that declared nothing takes the
    # defaults. Split on ':' rather than parsing a second flag so the
    # per-package choice cannot drift from the package it belongs to.
    plan: list[tuple[str, str, list[str], list[str]]] = []
    for spec in components:
        parts = spec.split(":")
        refdes = parts[0]
        want_method = parts[1] if len(parts) > 1 and parts[1] else method
        want_layers = [l for l in (parts[2].split(",") if len(parts) > 2 else []) if l]
        want_nets = [n for n in (parts[3].split(",") if len(parts) > 3 else []) if n]
        # Under-pad escape puts a via inside a pad, which is a fabrication
        # decision and not the escape engine's to make. The board declares
        # `requires via_in_pad` and the manufacturer profile offers it, or it
        # does not; when it does not, escaping under-pad produces geometry that
        # is invalid before anything validates it. Judged per package, on the
        # method that package will actually use: one declared `channel` needs
        # no via in a pad, and must not be refused for the default the others
        # take.
        if want_method == "underpad" and not allow_via_in_pad:
            if refdes in required:
                raise RuntimeError(
                    f"declared escape of {refdes} needs via-in-pad, which this "
                    "board does not permit. Declare `requires via_in_pad` and "
                    "choose a tier that offers it, or escape it another way."
                )
            # An inferred grid whose default is under-pad cannot silently skip:
            # the general router would then receive the unescaped board and
            # produce a routed-looking candidate with no verified package escape.
            # Fall back to channel escape, which needs no via in a pad.
            print(
                f"under-pad escape of {refdes} is not permitted on this board; "
                "falling back to channel escape",
                file=sys.stderr,
            )
            want_method = "channel"
        plan.append((refdes, want_method, want_layers, want_nets))
    if not plan:
        return board

    planes = repo / "py_router" / "route_planes.py"
    pairs = _plane_zones(board)
    fanout = repo / "py_router" / "bga_fanout.py"
    current = board

    escaping = ", ".join(refdes for refdes, _, _, _ in plan)
    if pairs:
        if not planes.is_file():
            raise RuntimeError(
                f"escaping {escaping} needs route_planes.py, which is not under "
                f"{repo}; the board cannot be poured, so the escape cannot run"
            )
        poured = board.with_suffix(".poured.kicad_pcb")
        # A pour left by an earlier run is not evidence this one succeeded.
        poured.unlink(missing_ok=True)
        command = [python, str(planes), str(current), str(poured)]
        command.append("--nets")
        command.extend(net for net, _ in pairs)
        command.append("--plane-layers")
        command.extend(layer for _, layer in pairs)
        print("pouring planes:", " ".join(command), flush=True)
        if subprocess.run(command, check=False).returncode != 0 or not poured.is_file():
            raise RuntimeError(
                f"the plane pour before escaping {escaping} failed; refusing to "
                "run the escape on unpoured fill"
            )
        _carry_rules(current, poured)
        current = poured

    # A two-row fine-pitch connector is escaped by Synth's own dogbone helper
    # (#433), and an under-pad escape on a laser drill by the same helper's
    # blind-microvia mode (#432): the engine's under-pad fanout writes through
    # vias, and refuses one wider than a 0.2 mm DF40 pad. Every other package
    # goes to the engine's fanout.
    dogbone = Path(__file__).with_name("connector_fanout.py")
    laser = bool(via_drill) and via_drill <= LASER_DRILL_MAX_MM + 1e-9

    def ours(method: str) -> bool:
        return method in {"connector_dogbone", "qfn_stub"} or (
            method == "underpad" and laser
        )

    if any(not ours(m) for _, m, _, _ in plan) and not fanout.is_file():
        raise RuntimeError(
            f"escaping {escaping} needs bga_fanout.py, which is not under "
            f"{repo}; the escape cannot run"
        )

    asked = 0
    for index, (refdes, want_method, want_layers, want_nets) in enumerate(plan):
        fanned = board.with_suffix(f".fanned{index}.kicad_pcb")
        fanned.unlink(missing_ok=True)
        if want_method == "qfn_stub":
            qfn = repo / "py_router" / "qfn_fanout.py"
            if not qfn.is_file():
                raise RuntimeError(
                    f"escaping {refdes} needs qfn_fanout.py, which is not under {repo}"
                )
            command = [
                python, str(qfn), str(current),
                "--component", refdes,
                "--output", str(fanned),
                "--layer", want_layers[0] if want_layers else "F.Cu",
                "--clearance", str(clearance),
                "--escape-method", "stub",
                "--fab-tier", fab_tier, "--escalation", escalation,
                "--no-fix-drc-settings",
            ]
            if track_width is not None:
                command.extend(("--width", str(track_width)))
            if want_nets:
                command.extend(("--nets", *want_nets))
            if allow_via_in_pad:
                command.append("--allow-via-in-pad")
            if fab_overrides:
                command.extend(("--fab-overrides", str(fab_overrides)))
            if strict_sizes:
                command.append("--strict-sizes")
        elif ours(want_method):
            # Microvias in the channel between the rows, then the general
            # router takes the board. Its own sizes (0.25/0.1 mm) unless the
            # net class declared the escape via.
            command = [
                sys.executable, str(dogbone), str(current),
                "--component", refdes,
                "--output", str(fanned),
                "--clearance", str(clearance),
            ]
            if want_layers:
                command.append("--layers")
                command.extend(want_layers)
            if via_size and via_drill:
                command.extend(("--via-size", str(via_size), "--via-drill", str(via_drill)))
            if want_method == "underpad":
                command.append("--under-pad")
            if want_nets:
                command.extend(("--nets", *want_nets))
        else:
            command = [
                python, str(fanout), str(current),
                "--component", refdes,
                "--output", str(fanned),
                "--escape-method", want_method,
                "--clearance", str(clearance),
            ]
            if want_layers:
                command.append("--layers")
                command.extend(want_layers)
            # The escape via is the one the net class declared, so a package
            # that needs the tier's smallest via escapes with it rather than
            # with the engine's default.
            if via_size and via_drill:
                command.extend(("--via-size", str(via_size), "--via-drill", str(via_drill)))
            # The escape track is the width the board's process permits. Left
            # unsaid, the engine's own 0.3 mm default applies, which a 0.4 mm
            # pitch cannot take between adjacent balls.
            if track_width:
                command.extend(("--track-width", str(track_width)))
            command.extend(("--fab-tier", fab_tier, "--escalation", escalation))
            if fab_overrides:
                command.extend(("--fab-overrides", str(fab_overrides)))
            if strict_sizes:
                command.append("--strict-sizes")
        print(f"escaping {refdes}:", " ".join(command), flush=True)
        origin = "declared" if refdes in required else "grid-array"
        # Fanout can be the longest opaque stage on dense CPU/BGA boards.
        # Stream its output instead of buffering it until the entire component
        # escape finishes, so Synth's live route observer can report progress.
        with subprocess.Popen(
            command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, bufsize=1,
        ) as process:
            output_lines: list[str] = []
            assert process.stdout is not None
            for output_line in process.stdout:
                output_lines.append(output_line)
                sys.stdout.write(output_line)
                sys.stdout.flush()
            returncode = process.wait()
        output = "".join(output_lines)
        done = subprocess.CompletedProcess(command, returncode, output, None)
        if (want_method != "connector_dogbone" and done.returncode != 0
                and "is not a grid array" in done.stdout):
            # A two-row package (the nRF52840 aQFN-73) reads as a grid to
            # Synth and not to bga_fanout. Its outer ring escapes on the
            # surface like a QFN; what needs the escape stage is the inner
            # ring, so qfn_fanout is asked for those balls' nets alone. An
            # under-pad escape drops the via at the ball: a surface stub from
            # an inner ball ends between its neighbours, still inside the
            # outer ring, and frees nothing.
            skip = {net for net, _ in pairs} | set(pinned_nets or ())
            nets = _interior_nets(current, refdes, skip)
            if not nets:
                print(f"{refdes} has no inner-ring net to escape; routing it as exported",
                      flush=True)
                continue
            command = [
                python, str(repo / "py_router" / "qfn_fanout.py"), str(current),
                "--component", refdes,
                "--output", str(fanned),
                "--clearance", str(clearance),
                "--no-fix-drc-settings",
                "--escape-method", "underpad" if want_method == "underpad" else "stub",
                "--fab-tier", fab_tier, "--escalation", escalation,
                "--nets", *nets,
            ]
            if track_width is not None:
                command.extend(("--width", str(track_width)))
            if via_size and via_drill:
                command.extend(("--via-size", str(via_size), "--via-drill", str(via_drill)))
            if allow_via_in_pad:
                command.append("--allow-via-in-pad")
            if fab_overrides:
                command.extend(("--fab-overrides", str(fab_overrides)))
            if strict_sizes:
                command.append("--strict-sizes")
            print(f"escaping {refdes} (inner ring):", " ".join(command), flush=True)
            with subprocess.Popen(
                command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                text=True, bufsize=1,
            ) as process:
                output_lines = []
                assert process.stdout is not None
                for output_line in process.stdout:
                    output_lines.append(output_line)
                    sys.stdout.write(output_line)
                    sys.stdout.flush()
                returncode = process.wait()
            done = subprocess.CompletedProcess(command, returncode,
                                               "".join(output_lines), None)
        if done.returncode != 0 or not fanned.is_file():
            raise RuntimeError(
                f"{origin} escape of {refdes} failed; the route fails rather "
                "than handing the package to the general router unescaped"
            )
        summary = _escape_summary(done.stdout)
        expected_nets = (
            _component_net_names(current, refdes)
            if want_method == "connector_dogbone" else
            set(want_nets) if want_method == "underpad" and want_nets else
            set(want_nets) if want_method == "qfn_stub" and want_nets else None
        )
        _verify_escape(
            refdes, origin, summary, current, fanned,
            expected_nets=expected_nets,
        )
        asked += int((summary or {}).get("requested") or 0)
        _carry_rules(current, fanned)
        current = fanned

    # An inferred package the engine found nothing to escape (a SOIC with an
    # exposed pad reads as a lattice) leaves no escape copper to keep. What the
    # stage did write is the plane pour's stubs and the engine's rewrite of the
    # project's clearances to its own 0.127 mm, and the board the general router
    # then receives is judged against the classes it was exported with.
    # Declared packages stay on the verified path above.
    if not asked and not required:
        print("the escape stage escaped nothing; routing the board as exported",
              flush=True)
        return board
    return current


def _perimeter(python: str, repo: Path, board: Path, components: list[str],
               clearance: float, track_width: float | None = None,
               budget_seconds: int | None = None) -> Path:
    """Fan the pads of fine-pitch perimeter packages out, for a second routing attempt.

    A TSSOP at 0.65 mm leaves a maze router a gap it finds on one pose of a
    board and loses on a pose 3 % smaller. A stub on every pad gives it a
    terminal on the grid instead. It is a retry, not a first step: the same
    stubs turned a board that routed into one with a net open. This is
    advisory where the grid-array stage is not: a package whose stubs cannot be written is routed as it was,
    which is how these boards routed before the stage existed.

    The engine rewrites the project's clearances to its own floor unless told
    not to, so it is told not to: the board is judged against the classes it
    was exported with.
    """
    fanout = repo / "py_router" / "qfn_fanout.py"
    if not fanout.is_file():
        print(f"warning: {fanout} is absent; perimeter packages are routed unescaped",
              file=sys.stderr)
        return board
    current = board
    deadline = (
        time.monotonic() + budget_seconds
        if budget_seconds is not None else None
    )
    intermediates: list[Path] = []
    for index, refdes in enumerate(components):
        if deadline is not None and time.monotonic() >= deadline:
            print("perimeter escape budget expired; keeping the original board",
                  file=sys.stderr, flush=True)
            break
        fanned = board.with_suffix(f".perimeter{index}.kicad_pcb")
        fanned.unlink(missing_ok=True)
        intermediates.append(fanned)
        command = [
            python, str(fanout), str(current),
            "--component", refdes,
            "--output", str(fanned),
            "--clearance", str(clearance),
            "--no-fix-drc-settings",
        ]
        if track_width is not None:
            # The engine's own default stub is 0.1 mm, under most boards'
            # track floor; draw the stubs at the floor the board declares.
            command.extend(["--width", str(track_width)])
        print(f"escaping {refdes} (perimeter):", " ".join(command), flush=True)
        process = subprocess.Popen(
            command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, start_new_session=True,
        )
        try:
            remaining = (
                max(0.1, deadline - time.monotonic())
                if deadline is not None else None
            )
            output, _ = process.communicate(timeout=remaining)
            returncode = process.returncode
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                output, _ = process.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                output, _ = process.communicate()
            print(f"perimeter escape of {refdes} exceeded its remaining budget",
                  file=sys.stderr, flush=True)
            break
        sys.stdout.write(output)
        sys.stdout.flush()
        summary = _escape_summary(output)
        if returncode != 0 or not fanned.is_file() or summary is None:
            print(f"warning: perimeter escape of {refdes} did not complete; "
                  "routing it unescaped", file=sys.stderr)
            continue
        if int(summary.get("failed") or 0):
            print(f"warning: perimeter escape of {refdes} left "
                  f"{summary.get('failed')} pad(s) unescaped", file=sys.stderr)
        if int(summary.get("escaped") or 0):
            _carry_rules(current, fanned)
            current = fanned
    for intermediate in intermediates:
        if intermediate != current:
            intermediate.unlink(missing_ok=True)
            intermediate.with_suffix(".kicad_pro").unlink(missing_ok=True)
            intermediate.with_suffix(".kicad_dru").unlink(missing_ok=True)
    return current


def _copper_layers(board: Path) -> list[str]:
    """Return the board's copper layers in stack order from its layer table."""
    try:
        text = board.read_text()
    except OSError:
        return []
    table = re.search(r"\(layers\s*(.*?)\n\s*\)", text, re.DOTALL)
    if not table:
        return []
    layers = [
        (int(number), name)
        for number, name in re.findall(
            r'\(\s*(\d+)\s+"((?:F|In\d+|B)\.Cu)"\s+signal\b',
            table.group(1),
        )
    ]
    def stack_order(item: tuple[int, str]) -> tuple[int, int]:
        number, name = item
        if name == "F.Cu":
            return (0, 0)
        if name == "B.Cu":
            return (2, 0)
        return (1, number)

    return [name for _, name in sorted(layers, key=stack_order)]


def _differential_pair_selectors(board: Path, patterns: list[str],
                                 excluded: set[str]) -> list[str]:
    """Select one positive net name per conventional pair on the board.

    route_diff.py accepts one member as a selector and resolves its mate. The
    adapter splits the work into small groups so a difficult pair cannot erase
    checkpoints for pairs the coupled router already completed.
    """
    names = _board_net_names(board)
    name_set = set(names)
    positive = [p for p in patterns if not p.startswith("!")] or ["*"]
    negative = [p[1:] for p in patterns if p.startswith("!")]
    pairs: list[tuple[str, str]] = []

    def add_pair(pos: str, neg: str) -> None:
        if pos == neg or pos in excluded or neg in excluded:
            return
        if any(pos in pair and neg in pair for pair in pairs):
            return
        if any(fnmatch.fnmatchcase(member, pattern) for member in (pos, neg)
               for pattern in negative):
            return
        if any(fnmatch.fnmatchcase(member, pattern) for member in (pos, neg)
               for pattern in positive):
            pairs.append((pos, neg))

    for pos_suffix, neg_suffix in (
        ("_DPLUS", "_DMINUS"), ("DPLUS", "DMINUS"),
        ("_DP", "_DN"), ("_DP", "_DM"), ("DP", "DN"), ("DP", "DM"),
        ("_P", "_N"), ("-P", "-N"), ("+", "-"),
        ("_T", "_C"), ("_t", "_c"),
    ):
        for name in names:
            if name.endswith(pos_suffix):
                mate = name[:-len(pos_suffix)] + neg_suffix
                if mate in name_set:
                    add_pair(name, mate)

    # Cover TXP/TXN, RX_P/RX_N, and indexed P0/N0 conventions.
    for name in names:
        match = re.match(r"^(.*?)(?:_P|P)(\d+)$", name)
        if match:
            base, index = match.groups()
            separator = "_" if "_P" in name else ""
            mate = f"{base}{separator}N{index}"
            if mate in name_set:
                add_pair(name, mate)
        elif (name.endswith("P") and len(name) > 1
              and re.search(r"(?:^|[_-])(?:TX|RX|HDMI|PCIE|USB|SATA)[A-Z0-9_]*P$", name)):
            mate = name[:-1] + "N"
            if mate in name_set:
                add_pair(name, mate)

    # DQS0_TA / DQS0_CA is a recognized channel convention.
    for name in names:
        match = re.match(r"^(.*)_T([A-Z])$", name)
        if match:
            mate = f"{match.group(1)}_C{match.group(2)}"
            if mate in name_set:
                add_pair(name, mate)
    return [positive for positive, _ in pairs]


def _differential_pair_members(board: Path, selectors: list[str]) -> list[tuple[str, str]]:
    """Resolve each route_diff selector to its P/N net names."""
    names = set(_board_net_names(board))
    suffixes = (
        ("_DPLUS", "_DMINUS"), ("DPLUS", "DMINUS"),
        ("_DP", "_DN"), ("_DP", "_DM"), ("DP", "DN"), ("DP", "DM"),
        ("_P", "_N"), ("-P", "-N"), ("+", "-"),
        ("_T", "_C"), ("_t", "_c"),
    )
    result = []
    for selector in selectors:
        match = re.match(r"^(.*?)(?:_P|P)(\d+)$", selector)
        if match:
            base, index = match.groups()
            separator = "_" if "_P" in selector else ""
            mate = f"{base}{separator}N{index}"
            if mate in names:
                result.append((selector, mate))
                continue
        if (selector.endswith("P")
                and re.search(
                    r"(?:^|[_-])(?:TX|RX|HDMI|PCIE|USB|SATA)[A-Z0-9_]*P$", selector
                )):
            mate = selector[:-1] + "N"
            if mate in names:
                result.append((selector, mate))
                continue
        dqs = re.match(r"^(.*)_T([A-Z])$", selector)
        if dqs:
            mate = f"{dqs.group(1)}_C{dqs.group(2)}"
            if mate in names:
                result.append((selector, mate))
                continue
        for positive_suffix, negative_suffix in suffixes:
            if not selector.endswith(positive_suffix):
                continue
            mate = selector[:-len(positive_suffix)] + negative_suffix
            if mate in names:
                result.append((selector, mate))
                break
    return result


def _install_pair_clearance_rules(board: Path, selectors: list[str],
                                  clearance: float) -> Path | None:
    """Declare a pair-specific lead-in clearance while preserving pair gap.

    KiCad grades a P/N breakout as ordinary net-to-net clearance before the
    coupled trunk. Keep the class differential gap unchanged and scope the
    tighter fabrication clearance to each declared pair only.
    """
    pairs = _differential_pair_members(board, selectors)
    if not pairs:
        return None
    rules_path = board.with_suffix(".kicad_dru")
    existing = rules_path.read_text() if rules_path.is_file() else "(version 1)\n"
    additions = []
    for positive, negative in pairs:
        rule_name = f"Synth diff breakout {positive} {negative}"
        if f'(rule "{rule_name}"' in existing:
            continue
        condition = (
            f"(A.NetName == '{positive}' && B.NetName == '{negative}') || "
            f"(A.NetName == '{negative}' && B.NetName == '{positive}')"
        )
        additions.append(
            f'\n(rule "{rule_name}"\n'
            f'  (constraint clearance (min {clearance:g}mm))\n'
            f'  (condition "{condition}"))\n'
        )
    if additions:
        rules_path.write_text(existing.rstrip() + "\n" + "".join(additions))
    return rules_path


def _route_differential_pairs(
    python: str, repo: Path, board: Path, output: Path, stats: Path,
    selectors: list[str], layers: list[str], ordering: str,
    grid_step: float | None, via_cost: int | None,
    same_net_pad_clearance: float, budget_seconds: int,
    track_width: float | None = None, clearance: float | None = None,
    allow_via_in_pad: bool = False,
    via_size: float | None = None, via_drill: float | None = None,
) -> Path:
    """Route coupled P/N pairs before the single-ended KRT pass.

    KRT's documented workflow routes differential pairs first. Leaving them
    for route.py makes each leg compete as an independent net, so a routed P
    leg can box in its N leg and vice versa. route_diff.py keeps their spacing
    and direction coupled; the ordinary pass then works on the same board and
    can finish nets the pair router deferred.
    """
    route_diff = repo / "py_router" / "route_diff.py"
    if not route_diff.is_file():
        print(f"warning: {route_diff} is absent; differential pairs use the "
              "single-ended pass", file=sys.stderr, flush=True)
        return board
    if not selectors:
        return board
    if len(layers) < 2:
        print("warning: the board layer table has fewer than two copper layers; "
              "skipping differential-pair routing", file=sys.stderr, flush=True)
        return board
    if budget_seconds <= 0:
        print("warning: no budget remains for differential-pair routing; "
              "continuing with single-ended routing", file=sys.stderr, flush=True)
        return board

    if clearance is not None:
        _install_pair_clearance_rules(board, selectors, clearance)

    output.unlink(missing_ok=True)
    stats.unlink(missing_ok=True)
    current = board
    # One pair per checkpoint prevents a second interface's failed terminal
    # search from discarding the first pair's valid copper. It also preserves
    # a checkpoint after each long KRT startup/finalization on motherboard files.
    batch_size = 1
    batches = [selectors[i:i + batch_size]
               for i in range(0, len(selectors), batch_size)]
    records: list[dict] = []
    deadline = time.monotonic() + budget_seconds
    for index, batch in enumerate(batches, start=1):
        remaining = len(batches) - index + 1
        time_left = int(deadline - time.monotonic())
        if time_left <= 0:
            records.extend({
                "batch": later,
                "selectors": batches[later - 1],
                "result": "no_budget",
            } for later in range(index, len(batches) + 1))
            break
        batch_budget = max(1, time_left // remaining)
        stage = output.with_name(
            f"{output.stem}.batch{index}{output.suffix}"
        )
        stage_stats = stats.with_name(f"{stats.stem}.batch{index}.json")
        stage.unlink(missing_ok=True)
        stage_stats.unlink(missing_ok=True)
        command = [
            python, str(route_diff), str(current), str(stage),
            "--nets", *batch,
            "--layers", *layers,
            "--ordering", ordering,
            "--same-net-pad-clearance",
            "-1" if allow_via_in_pad else str(same_net_pad_clearance),
            "--keep-input-copper",
            "--json-out", str(stage_stats),
        ]
        if clearance is not None:
            pair_clearances = {
                net: clearance
                for pair in _differential_pair_members(current, batch)
                for net in pair
            }
            if pair_clearances:
                net_clearances = stats.with_name(
                    f"{stats.stem}.batch{index}.net-clearances.json"
                )
                net_clearances.write_text(json.dumps(pair_clearances))
                command.extend(("--net-clearances", str(net_clearances)))
        else:
            net_clearances = None
        if via_size is not None and via_drill is not None:
            command.extend(("--via-size", str(via_size), "--via-drill", str(via_drill)))
        if grid_step is not None:
            command.extend(("--grid-step", str(grid_step)))
        if via_cost is not None:
            command.extend(("--via-cost", str(via_cost)))
        if track_width is not None:
            command.extend(("--track-width", str(track_width)))
        if clearance is not None:
            command.extend(("--clearance", str(clearance)))
        print(f"routing differential-pair batch {index}/{len(batches)} "
              f"({len(batch)} pairs, {batch_budget}s):", " ".join(command),
              flush=True)
        completed = _run_bounded(command, batch_budget)
        record = {
            "batch": index, "selectors": batch,
            "budget_seconds": batch_budget,
            "return_code": None if completed is None else completed.returncode,
            "board_written": stage.is_file(),
        }
        if stage.is_file():
            _carry_rules(current, stage)
            source_project = current.with_suffix(".kicad_pro")
            stage_project = stage.with_suffix(".kicad_pro")
            if source_project.is_file() and not stage_project.is_file():
                shutil.copyfile(source_project, stage_project)
            shutil.copyfile(stage, output)
            if stage_project.is_file():
                shutil.copyfile(stage_project, output.with_suffix(".kicad_pro"))
            _carry_rules(stage, output)
            current = output
            record["checkpoint"] = str(output)
            if completed is None or completed.returncode:
                print(f"warning: differential-pair batch {index} did not pass; "
                      "keeping its candidate copper and continuing", file=sys.stderr,
                      flush=True)
        else:
            print(f"warning: differential-pair batch {index} wrote no board; "
                  "keeping earlier checkpoints and continuing", file=sys.stderr,
                  flush=True)
            record["result"] = "timed_out_without_checkpoint" if completed is None else "no_board_written"
            records.append(record)
            stage.unlink(missing_ok=True)
            stage.with_suffix(".kicad_pro").unlink(missing_ok=True)
            stage.with_suffix(".kicad_dru").unlink(missing_ok=True)
            stage_stats.unlink(missing_ok=True)
            if net_clearances is not None:
                net_clearances.unlink(missing_ok=True)
            continue
        if stage_stats.is_file():
            try:
                report = json.loads(stage_stats.read_text())
                record["summary"] = report
            except (OSError, json.JSONDecodeError):
                record["result"] = "invalid_summary"
            else:
                routed = report.get("routed_diff_pairs") or []
                open_pairs = any(report.get(key) for key in (
                    "failed_diff_pairs", "partial_diff_pairs",
                    "member_incomplete_pairs", "single_ended_diff_pairs",
                ))
                passed = (
                    completed is not None and completed.returncode == 0
                    and len(routed) == len(batch) and not open_pairs
                )
                record["result"] = "complete" if passed else "partial"
        else:
            record["result"] = "missing_summary"
        records.append(record)
        stage.unlink(missing_ok=True)
        stage.with_suffix(".kicad_pro").unlink(missing_ok=True)
        stage.with_suffix(".kicad_dru").unlink(missing_ok=True)
        stage_stats.unlink(missing_ok=True)
        if net_clearances is not None:
            net_clearances.unlink(missing_ok=True)
    stats.write_text(json.dumps({
        "checkpointed": True,
        "selected_pairs": selectors,
        "batches": records,
        "completed_batches": sum(r.get("result") == "complete" for r in records),
        "saved_batches": sum(bool(r.get("checkpoint")) for r in records),
        "remaining_pairs": [
            selector for record in records if record.get("result") != "complete"
            for selector in record["selectors"]
        ] + [selector for batch in batches[len(records):] for selector in batch],
    }, indent=2))
    return current


def _route_pinned(python: str, route: Path, board: Path, output: Path,
                  net_layers: list[str], base: list[str]) -> Path:
    """Route each `NET=LAYER[,LAYER]` pin on its own layers, grouped by layer set.

    The general pass that follows excludes these nets by name, so it neither
    routes them nor rips them to make room. A pinned net this pass cannot
    finish stays open and fails the route, rather than being finished on a
    layer the design ruled out.
    """
    groups: dict[tuple[str, ...], list[str]] = {}
    for spec in net_layers:
        net, _, layers = spec.rpartition("=")
        wanted = tuple(l for l in layers.split(",") if l)
        if not net or not wanted:
            print(f"warning: ignoring malformed --net-layers {spec!r}", file=sys.stderr)
            continue
        groups.setdefault(wanted, []).append(net)
    current = board
    for index, (layers, nets) in enumerate(sorted(groups.items())):
        staged = output.with_name(f"{output.stem}.pinned{index}{output.suffix}")
        staged.unlink(missing_ok=True)
        command = [python, str(route), str(current), str(staged), "--nets", *nets,
                   "--layers", *layers, *base]
        print("routing pinned nets:", " ".join(command), flush=True)
        completed = subprocess.run(command, check=False)
        if staged.is_file():
            _carry_rules(current, staged)
            current = staged
        if completed.returncode:
            print(f"warning: the pinned pass for {', '.join(nets)} on "
                  f"{', '.join(layers)} exited {completed.returncode}", file=sys.stderr)
    return current


def _route_priority_nets(python: str, route: Path, board: Path, output: Path,
                         stats: Path, nets: list[str], ordering: str,
                         grid_step: float | None, track_width: float,
                         clearance: float, via_size: float, via_drill: float,
                         via_cost: int | None,
                         same_net_pad_clearance: float, fab_tier: str,
                         escalation: str, fab_overrides: Path | None,
                         strict_sizes: bool, write_fill: bool,
                         budget_seconds: int) -> Path:
    """Route measured, narrow-access nets before the dense differential pairs.

    Callers should select nets whose pads are geometrically passable at
    ``track_width`` but whose escape is blocked when the general pass uses a
    wider default track or when later pair copper occupies the channel. The
    saved board then becomes the input to pair routing, preserving this
    priority copper and giving the pair router the freedom to route around it.
    """
    staged = output.with_name(f"{output.stem}.priority{output.suffix}")
    priority_stats = stats.with_name(f"{stats.stem}.priority.json")
    command = [
        python, str(route), str(board), str(staged),
        "--nets", *nets,
        "--ordering", ordering,
        "--stats", "--json-out", str(priority_stats),
        "--escalation", escalation,
        "--same-net-pad-clearance", str(same_net_pad_clearance),
        "--fab-tier", fab_tier,
        "--track-width", str(track_width),
        "--clearance", str(clearance),
        "--via-size", str(via_size),
        "--via-drill", str(via_drill),
    ]
    if grid_step is not None:
        command.extend(("--grid-step", str(grid_step)))
    if via_cost is not None:
        command.extend(("--via-cost", str(via_cost)))
    if fab_overrides is not None:
        command.extend(("--fab-overrides", str(fab_overrides)))
    if strict_sizes:
        command.append("--strict-sizes")
    if write_fill:
        command.append("--write-fill")
    print("routing measured priority nets before differential pairs:",
          " ".join(command), flush=True)
    staged.unlink(missing_ok=True)
    priority_stats.unlink(missing_ok=True)
    completed = _run_bounded(command, budget_seconds) if budget_seconds > 0 else None
    if completed is None:
        raise RuntimeError("priority-net route exceeded its bounded time budget")
    if completed.returncode not in (0, POLICY_REJECTED):
        raise RuntimeError(
            f"priority-net route for {', '.join(nets)} exited {completed.returncode}"
        )
    report = _load_summary(priority_stats)
    failed = _failed_net_names(report)
    if _failed_count(report) or failed:
        raise RuntimeError(
            "priority-net route did not close every selected connection: "
            + ", ".join(failed or [str(_failed_count(report)) + " failed group(s)"])
        )
    if not staged.is_file():
        raise RuntimeError("priority-net route reported success without a board")
    _carry_rules(board, staged)
    _align_priority_via_floors(staged, via_size, via_drill)
    return staged


def _parse_priority_stage(spec: str) -> tuple[float, float, float, float, list[str]]:
    """Parse ``track/clearance/via/drill=pattern,pattern`` stage syntax."""
    settings, separator, pattern_text = spec.partition("=")
    values = settings.split("/")
    patterns = [pattern.strip() for pattern in pattern_text.split(",") if pattern.strip()]
    if not separator or len(values) != 4 or not patterns:
        raise argparse.ArgumentTypeError(
            "expected TRACK/CLEARANCE/VIA/DRILL=NET_PATTERN[,NET_PATTERN...]"
        )
    try:
        track, clearance, via, drill = (float(value) for value in values)
    except ValueError as error:
        raise argparse.ArgumentTypeError("priority-stage sizes must be numbers") from error
    if track <= 0 or clearance < 0 or via <= 0 or drill <= 0 or drill >= via:
        raise argparse.ArgumentTypeError(
            "priority-stage sizes require track/via/drill > 0, clearance >= 0, and drill < via"
        )
    return track, clearance, via, drill, patterns


def _align_priority_via_floors(board: Path, via_size: float,
                               via_drill: float) -> None:
    """Declare the fab-tier microvia floor used by the priority pass.

    KRT's JLC Advanced ladder can place 0.25/0.15 mm microvias while the
    source project still declares 0.30/0.10 in each netclass. KiCad then
    reports the route as a via-diameter error despite the selected Advanced
    process supporting it. Bring the output project rules and class defaults
    into line with the exact sizes passed to KRT; this records the process
    floor and lets independent KiCad DRC grade the same geometry.
    """
    project = board.with_suffix(".kicad_pro")
    if not project.is_file():
        raise RuntimeError(f"priority-net route did not write {project.name}")
    try:
        data = json.loads(project.read_text())
    except (OSError, json.JSONDecodeError) as error:
        raise RuntimeError(f"could not align microvia floors in {project}: {error}") from error
    rules = data.setdefault("board", {}).setdefault("design_settings", {}).setdefault("rules", {})
    rules["min_microvia_diameter"] = via_size
    rules["min_microvia_drill"] = via_drill
    classes = data.setdefault("net_settings", {}).get("classes", [])
    for netclass in classes:
        netclass["microvia_diameter"] = via_size
        netclass["microvia_drill"] = via_drill
    project.write_text(json.dumps(data, indent=2) + "\n")


def _load_summary(stats: Path) -> dict:
    """Read the engine's JSON summary, or explain why it could not be read."""
    if not stats.is_file():
        raise RuntimeError(f"KRT did not write a JSON report at {stats}")
    try:
        return json.loads(stats.read_text())
    except (OSError, json.JSONDecodeError) as error:
        raise RuntimeError(f"could not parse the KRT summary at {stats}: {error}") from error


def _failed_count(report: dict) -> int:
    """The summary's aggregate failure count, which may come with no net names."""
    failed = report.get("failed")
    if isinstance(failed, bool) or not isinstance(failed, (int, float)):
        return 0
    return int(failed) if failed > 0 else 0


def _failed_nets(stats: Path) -> bool:
    """Whether the engine's summary shows an open or failed connection group."""
    try:
        report = _load_summary(stats)
    except RuntimeError:
        return True
    return _failed_count(report) > 0 or any(
        report.get(key) for key in ("failed_single", "open_single", "failed_multipoint")
    )


def _failed_net_names(report: dict) -> list[str]:
    """Net names the engine identified as open, in stable first-seen order."""
    names: list[str] = []
    for key in ("failed_single", "open_single", "failed_multipoint"):
        values = report.get(key) or []
        if not isinstance(values, list):
            continue
        for value in values:
            if isinstance(value, str) and value and value not in names:
                names.append(value)
    return names


def _run_bounded(command: list[str], timeout: int) -> subprocess.CompletedProcess | None:
    """Run a router attempt with a process-tree timeout; return None on expiry."""
    process = subprocess.Popen(command, start_new_session=True)
    try:
        returncode = process.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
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
        return None
    return subprocess.CompletedProcess(command, returncode)


def _select_nets(command: list[str], source: Path, output: Path,
                 stats: Path, nets: list[str]) -> list[str]:
    """Copy a route command to operate on only `nets`, preserving exclusions."""
    selected = command.copy()
    selected[2] = str(source)
    selected[3] = str(output)
    nets_at = selected.index("--nets")
    end = next(
        (index for index in range(nets_at + 1, len(selected))
         if selected[index].startswith("--")),
        len(selected),
    )
    exclusions = [arg for arg in selected[nets_at + 1:end] if arg.startswith("!")]
    selected[nets_at + 1:end] = [*nets, *exclusions]
    if "--json-out" in selected:
        selected[selected.index("--json-out") + 1] = str(stats)
    return selected


def _board_net_names(board: Path) -> list[str]:
    """Read named board nets in KiCad order, excluding the empty net."""
    names: list[str] = []
    for match in re.finditer(r'\(net(?:\s+\d+)?\s+"((?:\\.|[^"\\])*)"\)',
                             board.read_text()):
        name = re.sub(r"\\(.)", r"\1", match.group(1))
        if name and name not in names:
            names.append(name)
    return names


def _nets_for_patterns(board: Path, patterns: list[str]) -> list[str]:
    """Resolve KRT-style positive and `!`-negative patterns for checkpointing."""
    names = _board_net_names(board)
    positive = [pattern for pattern in patterns if not pattern.startswith("!")]
    negative = [pattern[1:] for pattern in patterns if pattern.startswith("!")]
    if not positive:
        positive = ["*"]
    def matches(name: str, pattern: str) -> bool:
        # Exact bus names such as DQ[0] take precedence over fnmatch's
        # character-class interpretation of square brackets.
        return name == pattern if pattern in names else fnmatch.fnmatchcase(name, pattern)

    return [
        name for name in names
        if any(matches(name, pattern) for pattern in positive)
        and not any(matches(name, pattern) for pattern in negative)
    ]


def _checkpoint_open_nets(
    command: list[str], board: Path, stats: Path, patterns: list[str],
    requested: list[str], budget: int,
) -> set[str] | None:
    """Read retry candidates from the saved copper using KRT's checker API."""
    checker = Path(command[1]).parent / "check_connected.py"
    if budget <= 0 or not checker.is_file():
        return None
    requested_set = set(requested)
    if not requested_set.issubset(_board_net_names(board)):
        return None
    report = stats.with_name(stats.stem + ".checkpoint-open.json")
    report.unlink(missing_ok=True)
    try:
        checked = _run_bounded([
            command[0], "-c",
            """import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from check_connected import run_connectivity_check
issues = run_connectivity_check(sys.argv[2], net_patterns=sys.argv[4:])
Path(sys.argv[3]).write_text(json.dumps([issue["net_name"] for issue in issues]))
""",
            str(checker.parent), str(board), str(report), *patterns,
        ], budget)
        if checked is None or checked.returncode or not report.is_file():
            return None
        names = json.loads(report.read_text())
        if isinstance(names, list) and all(
            isinstance(name, str) and name in requested_set for name in names
        ):
            return set(names)
        return None
    except (OSError, ValueError):
        return None
    finally:
        report.unlink(missing_ok=True)


def _route_checkpoint_batches(
    command: list[str], input_board: Path, output_board: Path, stats: Path,
    batch_size: int, deadline: float, reserve_seconds: int,
) -> int:
    """Route bounded batches and keep each completed board as a resumable checkpoint.

    KRT writes the board only after a pass finishes. Batching the requested nets
    gives the adapter a durable output boundary before the entire board is
    complete; a timed-out batch leaves the preceding checkpoint intact.
    """
    patterns_at = command.index("--nets")
    patterns_end = next(
        (i for i in range(patterns_at + 1, len(command))
         if command[i].startswith("--")), len(command),
    )
    patterns = command[patterns_at + 1:patterns_end]
    board_nets = set(_board_net_names(input_board))
    nets = _nets_for_patterns(input_board, patterns)
    if not nets:
        print("error: checkpoint mode found no nets matching the requested patterns",
              file=sys.stderr)
        return 1

    batches = [nets[i:i + batch_size] for i in range(0, len(nets), batch_size)]
    current = input_board
    records: list[dict] = []
    clean = True
    stage = output_board.with_name(output_board.stem + ".checkpoint-stage.kicad_pcb")
    stage_stats = stats.with_name(stats.stem + ".checkpoint-stage.json")
    output_board.unlink(missing_ok=True)
    # The input may already contain copper resumed from a previous MCP call.
    # Preserve that snapshot before the first bounded batch: if its first KRT
    # pass times out before writing a board, returning no candidate would lose
    # the only resumable checkpoint the agent supplied.
    shutil.copyfile(input_board, output_board)
    source_project = input_board.with_suffix(".kicad_pro")
    if source_project.is_file():
        shutil.copyfile(source_project, output_board.with_suffix(".kicad_pro"))
    _carry_rules(input_board, output_board)
    stats.unlink(missing_ok=True)

    def manifest(selected_complete: bool = False, open_nets: set[str] | None = None) -> dict:
        completed_set = set(nets) if selected_complete else {
            net for item in records if item.get("result") == "complete"
            for net in item.get("nets", [])
        }
        if open_nets is not None:
            completed_set = set(nets) - open_nets
        reported_reopened = {
            name
            for item in records
            for name in ((item.get("summary", {}).get("regrade") or {}).get("broken_by_run") or [])
            if isinstance(name, str)
        }
        return {
            "checkpointed": True,
            "complete": selected_complete and set(nets) == board_nets,
            "selected_nets_complete": selected_complete,
            "batch_size": batch_size,
            "completed_batches": sum(1 for item in records if item.get("result") == "complete"),
            "saved_batches": sum(1 for item in records if item.get("checkpoint")),
            "total_batches": len(batches),
            "requested_nets": len(nets),
            "completed_nets": [net for net in nets if net in completed_set],
            "remaining_nets": [net for net in nets if net not in completed_set],
            "reported_reopened_nets": sorted(reported_reopened),
            "checked_checkpoint_nets": open_nets is not None,
            "batches": records,
        }

    for index, batch in enumerate(batches, start=1):
        remaining_batches = len(batches) - index + 1
        budget = _retry_budget_seconds(deadline, reserve_seconds)
        if budget <= 0:
            clean = False
            records.append({"batch": index, "nets": batch, "result": "no_budget"})
            break
        batch_budget = max(1, budget // remaining_batches)
        stage.unlink(missing_ok=True)
        stage_stats.unlink(missing_ok=True)
        selected = _select_nets(command, current, stage, stage_stats, batch)
        print(f"routing checkpoint batch {index}/{len(batches)} "
              f"({len(batch)} nets, {batch_budget}s): {', '.join(batch)}", flush=True)
        completed = _run_bounded(selected, batch_budget)
        record: dict = {
            "batch": index,
            "nets": batch,
            "budget_seconds": batch_budget,
            "return_code": None if completed is None else completed.returncode,
        }
        has_checkpoint = stage.is_file()
        stage_project = stage.with_suffix(".kicad_pro")
        stage_rules = stage.with_suffix(".kicad_dru")
        if has_checkpoint:
            _carry_rules(current, stage)
            shutil.copyfile(stage, output_board)
            if stage_project.is_file():
                shutil.copyfile(stage_project, output_board.with_suffix(".kicad_pro"))
            if stage_rules.is_file():
                shutil.copyfile(stage_rules, output_board.with_suffix(".kicad_dru"))
            current = output_board
            record["checkpoint"] = str(output_board)
        else:
            clean = False
            record["result"] = "timed_out_without_checkpoint" if completed is None else "no_board_written"
        if stage_stats.is_file():
            try:
                report = json.loads(stage_stats.read_text())
            except (OSError, json.JSONDecodeError):
                report = {}
                clean = False
            record["summary"] = report
            batch_failed = _failed_count(report) or any(
                report.get(key) for key in ("failed_single", "open_single", "failed_multipoint")
            )
            record["result"] = (
                "complete" if completed and completed.returncode == 0 and not batch_failed
                else "partial"
            )
            clean = clean and record["result"] == "complete"
        else:
            clean = False
            record.setdefault("result", "missing_summary")
        records.append(record)
        stats.write_text(json.dumps(manifest(), indent=2))
        stage.unlink(missing_ok=True)
        stage_project.unlink(missing_ok=True)
        stage.with_suffix(".kicad_dru").unlink(missing_ok=True)
        stage_stats.unlink(missing_ok=True)
        if completed is None or not has_checkpoint:
            break

    if not output_board.is_file():
        print("error: no completed checkpoint batch wrote a board", file=sys.stderr)
        return 1
    selected_complete = clean and len(records) == len(batches)
    final_check_failed = False
    if selected_complete:
        checker = Path(command[1]).parent / "check_connected.py"
        if checker.is_file():
            remaining = _retry_budget_seconds(deadline, 0)
            checked = _run_bounded([
                command[0], str(checker), str(output_board), "--quiet",
                "--nets", *patterns,
            ], remaining) if remaining > 0 else None
            if checked is None or checked.returncode:
                selected_complete = False
                final_check_failed = True
                print("error: checkpoint batches did not pass KRT's final connectivity check",
                      file=sys.stderr)
    open_nets = None if selected_complete else _checkpoint_open_nets(
        command, output_board, stats, patterns, nets, _retry_budget_seconds(deadline, 2),
    )
    report = manifest(selected_complete, open_nets)
    if final_check_failed and not open_nets:
        # Keep the entire selection retryable when the final check failed and
        # the checkpoint readback did not identify which nets were affected.
        report["completed_nets"] = []
        report["remaining_nets"] = nets
        report["checked_checkpoint_nets"] = False
    report["note"] = (
        "All selected nets passed their batches and final connectivity check."
        if selected_complete else
        "Last completed batch is resumable diagnostic copper, not release evidence."
    )
    stats.write_text(json.dumps(report, indent=2))
    print(f"checkpoint retained at {output_board}; "
          f"{report['saved_batches']} batches saved copper, "
          f"{report['completed_batches']}/{len(batches)} passed; "
          f"selected-net pass complete={selected_complete}; "
          f"whole-board pass complete={report['complete']}", flush=True)
    return 0 if selected_complete else 1


def _retry_budget_seconds(
    deadline: float, reserve_seconds: int, share: float = 1.0
) -> int:
    """Bound recovery and leave startup/validation time before the caller's kill."""
    remaining = max(0, int(deadline - time.monotonic()) - reserve_seconds)
    return max(0, int(remaining * share))


def _default_retry_command(
    command: list[str], source: Path, output: Path, stats: Path
) -> list[str]:
    """Retry the original full-board route with KRT's default via cost."""
    retry = command.copy()
    retry[2] = str(source)
    retry[3] = str(output)
    retry[retry.index("--json-out") + 1] = str(stats)
    return retry


def _policy_findings(report: dict, allow_via_in_pad: bool) -> list[str]:
    """Everything the engine's own summary says is wrong with the route."""
    findings: list[str] = []

    open_items = sum(
        len(report.get(key, []) or [])
        for key in ("failed_single", "open_single", "failed_multipoint")
    )
    if open_items:
        findings.append(f"{open_items} open/failed connection group(s)")
    elif failed := _failed_count(report):
        findings.append(f"{failed} failed connection(s) reported without net names")

    design_rules = report.get("design_rules") or {}
    floors = design_rules.get("board_floors") or {}
    delivered = design_rules.get("min_delivered") or {}
    below = [
        f"{key} {delivered[key]:.4f} < {floor:.4f}"
        for key, floor in floors.items()
        if key in delivered and delivered[key] < floor - 1e-9
    ]
    if below:
        findings.append("delivered below board floors: " + ", ".join(sorted(below)))

    via_in_pad = (report.get("via_in_pad") or {}).get("count", 0)
    if via_in_pad and not allow_via_in_pad:
        findings.append(f"{via_in_pad} via-in-pad site(s)")

    return findings


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input_board", type=Path)
    parser.add_argument("output_board", type=Path)
    parser.add_argument(
        "--repo", required=True, type=Path, help="KiCadRoutingTools checkout"
    )
    parser.add_argument(
        "--python",
        default=sys.executable,
        help="Python interpreter with KRT dependencies",
    )
    parser.add_argument(
        "--ordering", choices=("mps", "inside_out", "original", "bus"), default="mps"
    )
    parser.add_argument(
        "--grid-step", type=float,
        help="KRT maze-grid resolution in millimetres; changes search precision, not fabrication floors",
    )
    parser.add_argument(
        "--net-pattern", action="append", default=[],
        help="KRT net-name pattern to route; repeat to route a bounded batch",
    )
    parser.add_argument(
        "--rip-existing-net-pattern", action="append", default=[],
        help="Existing KRT net that may be rerouted if it blocks a selected net; repeat to add patterns",
    )
    parser.add_argument(
        "--diff-net-pattern", action="append", default=None,
        help="Select differential pairs independently of the full-board net pass; "
             "repeatable, primarily for resuming pair checkpoints",
    )
    parser.add_argument(
        "--priority-stage", action="append", default=[],
        help="Ordered single-ended priority stage: TRACK/CLEARANCE/VIA/DRILL=PATTERN[,PATTERN...]; repeat to establish wider escape copper before narrow nets",
    )
    parser.add_argument(
        "--priority-net-pattern", action="append", default=[],
        help="Append measured narrow-access nets as a stage using the priority size flags",
    )
    parser.add_argument(
        "--priority-track-width", type=float, default=0.0762,
        help="Track width for the priority-net stage (default: 0.0762 mm)",
    )
    parser.add_argument(
        "--priority-clearance", type=float, default=0.09,
        help="Clearance for the priority-net stage (default: 0.09 mm)",
    )
    parser.add_argument(
        "--priority-via-size", type=float, default=0.25,
        help="Via diameter for the priority-net stage (default: JLC Advanced 0.25 mm)",
    )
    parser.add_argument(
        "--priority-via-drill", type=float, default=0.15,
        help="Via drill for the priority-net stage (default: 0.15 mm)",
    )
    parser.add_argument("--stats", type=Path, help="JSON route summary output")
    parser.add_argument(
        "--wall-clock-budget-seconds",
        type=int,
        default=DEFAULT_WALL_CLOCK_BUDGET_SECONDS,
        help="total route-stage budget supplied by Synth; retries leave finalization time and share the remainder",
    )
    parser.add_argument(
        "--checkpoint-batch-size", type=int, default=0,
        help="route at most this many selected nets per KRT pass, saving the last "
        "completed board and a resumable manifest if a later batch fails",
    )
    parser.add_argument(
        "--no-write-fill", action="store_true", help="Do not write filled zone polygons"
    )
    parser.add_argument(
        "--escalation", choices=("off", "board", "fab"), default="board"
    )
    parser.add_argument(
        "--fab-tier", choices=("standard", "advanced", "auto"), default="auto"
    )
    parser.add_argument("--fab-overrides", type=Path)
    parser.add_argument("--same-net-pad-clearance", type=float, default=0.1)
    parser.add_argument(
        "--track-width", type=float,
        help="Board-wide KRT track width override; overrides assigned netclass widths",
    )
    parser.add_argument(
        "--diff-track-width", type=float, default=None,
        help="Override KRT differential-pair leg width in mm; otherwise use board rules.",
    )
    parser.add_argument(
        "--diff-clearance", type=float, default=None,
        help="Override KRT differential-pair routing clearance in mm; otherwise use board rules.",
    )
    parser.add_argument("--strict-sizes", action="store_true", default=True)
    parser.add_argument("--allow-via-in-pad", action="store_true")
    parser.add_argument(
        "--via-cost",
        type=int,
        help="engine via cost for every attempt; absent, 1000 first and the "
        "engine default on a retry",
    )
    parser.add_argument(
        "--fast",
        action="store_true",
        help="Diagnosis-speed route: hand KRT --quick 2 and make one pass at "
        "the engine's own via cost. Skips the via-cost ladder, the perimeter "
        "retry and the shipping-polish laps. KRT's level 2 also leaves the "
        "phase-3 rip-up ladder off and A* at its fixed iteration budget, so "
        "a walled net stays open and names what to fix; the extra open nets "
        "are the diagnosis. The board is for review, not for fabrication; "
        "Synth records it as review_required.",
    )
    parser.add_argument(
        "--fanout-component",
        action="append",
        default=[],
        metavar="REFDES[:METHOD[:LAYERS[:NETS]]]",
        help="Escape this package before routing. Repeatable. Synth passes the "
             "packages a board declared an `escape` block on, plus the dense grid "
             "arrays it found, minus any the board declared `escape { off }` on. "
             "METHOD and LAYERS come from that block; omitted, the defaults apply. "
             "Use qfn_stub for fine-pitch packages whose pads need short surface "
             "escapes; optional comma-separated NETS limits those stubs to named nets.",
    )
    parser.add_argument(
        "--escape-method",
        default="underpad",
        help="Escape engine for --fanout-component (KRT: channel or underpad). "
        "underpad is the one that escapes fully populated arrays.",
    )
    parser.add_argument("--escape-clearance", type=float, default=0.1)
    # Packages the design declared an escape for. A failed escape fails the
    # route either way; a declared one also may not be skipped for want of
    # via-in-pad, where a geometrically selected one is skipped with a warning.
    parser.add_argument("--escape-required", action="append", default=[])
    parser.add_argument(
        "--perimeter-component", action="append", default=[],
        help="Fine-pitch perimeter package (QFN, QFP, TSSOP) to fan out with a "
             "surface stub before routing; advisory, unlike --fanout-component.",
    )
    parser.add_argument("--escape-via-size", type=float)
    parser.add_argument("--escape-via-drill", type=float)
    parser.add_argument(
        "--escape-track-width",
        type=float,
        help="Track width for the escape (KRT: --track-width). Absent, the "
        "engine's own 0.3 mm default applies, which a fine pitch cannot take.",
    )
    # A net the design pinned to copper layers (`netclass { layers … }`),
    # routed on those layers before the general pass. Repeatable.
    parser.add_argument("--net-layers", action="append", default=[],
                        metavar="NET=LAYER[,LAYER]")
    parser.add_argument(
        "--no-bga-zones",
        action="store_true",
        help="turn off KRT's automatic BGA exclusion zones, which it also puts "
        "on some fine-pitch packages that are not BGAs; a caller asks for it per "
        "board, so a real BGA keeps its keep-out",
    )
    args = parser.parse_args()
    if any(
        not pattern or len(pattern) > 128 or any(ord(char) < 32 for char in pattern)
        for pattern in [*args.net_pattern, *(args.diff_net_pattern or []), *args.rip_existing_net_pattern,
                        *args.priority_net_pattern]
    ):
        parser.error("each net pattern must contain 1–128 printable characters")
    if any(pattern.startswith("-") for pattern in args.rip_existing_net_pattern):
        parser.error("a rip-existing pattern cannot start with a hyphen")
    postprocess_reserve_seconds = max(
        POSTPROCESS_RESERVE_MIN_SECONDS,
        (max(0, args.wall_clock_budget_seconds) * POSTPROCESS_RESERVE_PERCENT + 99)
        // 100,
    )
    route_deadline = time.monotonic() + max(0, args.wall_clock_budget_seconds)

    route = args.repo / "py_router" / "route.py"
    if not route.is_file():
        parser.error(f"KRT route.py not found under {args.repo}")
    args.output_board.parent.mkdir(parents=True, exist_ok=True)
    stats = args.stats or args.output_board.with_suffix(".krt-stats.json")
    board_to_route = args.input_board
    raised = hold_voltage_clearances(board_to_route)
    if raised:
        print("voltage rules held as net class clearances for the router: "
              + ", ".join(raised), flush=True)
    # Cleared before the escape, not just before routing: an escape that fails
    # must leave no board or summary behind for the caller to mistake for
    # this run's.
    stats.unlink(missing_ok=True)
    args.output_board.unlink(missing_ok=True)
    if args.fanout_component:
        try:
            board_to_route = _fanout(
            args.python,
            args.repo,
            args.input_board,
            args.fanout_component,
            args.escape_method,
            args.escape_clearance,
            args.escape_via_size,
            args.escape_via_drill,
            args.fab_tier,
            args.strict_sizes,
            args.escalation,
            args.fab_overrides,
            args.allow_via_in_pad,
            {r.split(":", 1)[0] for r in (args.escape_required or [])},
            args.escape_track_width,
            {spec.rpartition("=")[0] for spec in args.net_layers},
            )
        except RuntimeError as error:
            print(f"error: {error}", file=sys.stderr)
            return ESCAPE_FAILED
    if args.net_layers:
        pinned_base = [
            "--ordering", args.ordering,
            "--escalation", args.escalation,
            # The board's via-in-pad permission is for its declared escape,
            # which has already run: the pinned pass keeps its vias off pads.
            "--same-net-pad-clearance",
            str(args.same_net_pad_clearance),
            "--fab-tier", args.fab_tier,
        ]
        if args.grid_step is not None:
            pinned_base.extend(("--grid-step", str(args.grid_step)))
        if args.fab_overrides:
            pinned_base.extend(("--fab-overrides", str(args.fab_overrides)))
        if args.strict_sizes:
            pinned_base.append("--strict-sizes")
        board_to_route = _route_pinned(
            args.python, route, board_to_route, args.output_board,
            args.net_layers, pinned_base,
        )
    priority_net_names: list[str] = []
    priority_stages: list[tuple[float, float, float, float, list[str]]] = []
    if not args.fast:
        for spec in args.priority_stage:
            try:
                priority_stages.append(_parse_priority_stage(spec))
            except argparse.ArgumentTypeError as error:
                parser.error(f"invalid --priority-stage {spec!r}: {error}")
        if args.priority_net_pattern:
            priority_stages.append((
                args.priority_track_width, args.priority_clearance,
                args.priority_via_size, args.priority_via_drill,
                args.priority_net_pattern,
            ))
    if priority_stages:
        all_names = _board_net_names(board_to_route)
        all_pair_members = {
            name
            for selector in _differential_pair_selectors(board_to_route, ["*"], set())
            for pair in _differential_pair_members(board_to_route, [selector])
            for name in pair
        }
        for index, (track_width, clearance, via_size, via_drill, patterns) in enumerate(
            priority_stages, start=1
        ):
            stage_nets = sorted({
                name for name in all_names
                if any(fnmatch.fnmatchcase(name, pattern) for pattern in patterns)
            })
            if not stage_nets:
                parser.error(f"priority stage {index} did not match any board nets")
            overlap = sorted(set(stage_nets) & all_pair_members)
            if overlap:
                parser.error(
                    f"priority stage {index} must be single-ended; matched "
                    "differential-pair members: " + ", ".join(overlap)
                )
            duplicate = sorted(set(stage_nets) & set(priority_net_names))
            if duplicate:
                parser.error(
                    "a net can appear in only one priority stage: " + ", ".join(duplicate)
                )
            stage_output = args.output_board.with_name(
                f"{args.output_board.stem}.priority-stage-{index}{args.output_board.suffix}"
            )
            stage_stats = stats.with_name(f"{stats.stem}.priority-stage-{index}.json")
            priority_budget = _retry_budget_seconds(
                route_deadline, postprocess_reserve_seconds, 0.1
            )
            try:
                board_to_route = _route_priority_nets(
                    args.python, route, board_to_route, stage_output, stage_stats,
                    stage_nets, args.ordering, args.grid_step,
                    track_width, clearance, via_size, via_drill,
                    args.via_cost, args.same_net_pad_clearance, args.fab_tier,
                    args.escalation, args.fab_overrides, args.strict_sizes,
                    not args.no_write_fill, priority_budget,
                )
            except RuntimeError as error:
                print(f"error: priority stage {index}: {error}", file=sys.stderr)
                return ROUTE_FAILED
            priority_net_names.extend(stage_nets)
    differential_pairs_routed = False
    pair_selectors = _differential_pair_selectors(
        board_to_route,
        args.net_pattern if args.diff_net_pattern is None else args.diff_net_pattern,
        {spec.rpartition("=")[0] for spec in args.net_layers},
    )
    if not args.fast and pair_selectors:
        pair_budget = _retry_budget_seconds(
            route_deadline, postprocess_reserve_seconds, 0.9
        )
        pair_board = args.output_board.with_name(
            args.output_board.stem + ".diff-pairs" + args.output_board.suffix
        )
        pair_stats = stats.with_name(stats.stem + ".diff-pairs.json")
        before_pair_route = board_to_route
        board_to_route = _route_differential_pairs(
            args.python, args.repo, board_to_route, pair_board, pair_stats,
            pair_selectors, _copper_layers(board_to_route),
            "mps" if args.ordering == "bus" else args.ordering,
            args.grid_step, args.via_cost,
            args.same_net_pad_clearance, pair_budget,
            args.diff_track_width, args.diff_clearance,
            args.allow_via_in_pad,
            args.escape_via_size, args.escape_via_drill,
        )
        differential_pairs_routed = board_to_route != before_pair_route
    command = [
        args.python,
        str(route),
        str(board_to_route),
        str(args.output_board),
        "--nets",
        *(args.net_pattern or ["*"]),
        # Hands off the pinned nets: KRT reads a '!'-negated name as neither
        # routed nor a rip candidate, so the general pass cannot rip one and
        # re-route it on a layer its class rules out. One the pinned pass
        # could not finish stays open and fails the route.
        *(f"!{spec.rpartition('=')[0]}" for spec in args.net_layers),
        *(f"!{name}" for name in priority_net_names),
        "--ordering",
        args.ordering,
        "--stats",
        "--json-out",
        str(stats),
        "--escalation",
        args.escalation,
        # `requires via_in_pad` permits the declared escape, not every via the
        # general router places (#432): left at -1, it dropped 95 vias into
        # the pads of a regulator and passives on the CM4 carrier. The escape
        # stage above has the permission; the router never does.
        "--same-net-pad-clearance",
        str(args.same_net_pad_clearance),
        "--fab-tier",
        args.fab_tier,
    ]
    if args.grid_step is not None:
        command.extend(("--grid-step", str(args.grid_step)))
    if args.track_width is not None:
        command.extend(("--track-width", str(args.track_width)))
    if args.rip_existing_net_pattern:
        command.extend(("--rip-existing-nets", *args.rip_existing_net_pattern))
    if args.fab_overrides:
        command.extend(("--fab-overrides", str(args.fab_overrides)))
    if args.strict_sizes:
        command.append("--strict-sizes")
    if not args.no_write_fill:
        command.append("--write-fill")
    if args.no_bga_zones:
        command.append("--no-bga-zones")
    if args.fast:
        # `--quick 2` is KRT's seed-judge level: the main pass, without the
        # net rescue, terminal escalation, plane finalize, cleanup, smoothing
        # or final re-grade. It exists to tell a human where the congestion
        # is; the board it writes is explicitly not a shipping candidate.
        # Synth's independent checks still run on whatever copper it wrote.
        command.extend(("--quick", "2"))

    if args.checkpoint_batch_size:
        if args.checkpoint_batch_size < 1:
            parser.error("--checkpoint-batch-size must be positive")
        checkpoint_command = command.copy()
        if args.via_cost is not None:
            checkpoint_command.extend(("--via-cost", str(args.via_cost)))
        return _route_checkpoint_batches(
            checkpoint_command, board_to_route, args.output_board, stats,
            args.checkpoint_batch_size, route_deadline,
            postprocess_reserve_seconds,
        )

    # A layer change on a signal net cuts its return path and W-SYNTH-DRC-016
    # flags it, so the first attempt prices vias high and keeps nets on one
    # layer. A board that does not route that way is routed again at the
    # engine's own via cost rather than failed.
    # The summary and the board are the evidence for the attempt that wrote
    # them, so both are removed before each attempt: an attempt that writes
    # none is a failure rather than a pass on the previous attempt's output.
    # An operator's via cost replaces the ladder: every attempt uses it.
    print("running KiCadRoutingTools:", " ".join(command), flush=True)
    stats.unlink(missing_ok=True)
    args.output_board.unlink(missing_ok=True)
    # The first KRT run performs its own rip-up/retry ladder and can otherwise
    # consume the caller's entire wall-clock budget before Synth gets a chance
    # to run geometry-specific recovery. Keep a share for named perimeter
    # escapes; ordinary routes may use the full budget minus finalization time.
    initial_share = (
        1.0 if differential_pairs_routed else
        0.65 if args.perimeter_component and not args.fast else 1.0
    )
    initial_budget = _retry_budget_seconds(
        route_deadline, postprocess_reserve_seconds, initial_share
    )
    if args.fast:
        # The ladder is a shipping measure: two full routes when the first
        # leaves a net open. A diagnosis run takes the engine's single pass,
        # or the operator's explicit cost if one was given, and stops there.
        # A net this pass cannot close is reported open, which is the
        # congestion signal the fast mode exists to produce.
        via_cost = "default"
        if args.via_cost is not None:
            command.extend(("--via-cost", str(args.via_cost)))
            via_cost = str(args.via_cost)
        completed = _run_bounded(command, initial_budget) if initial_budget > 0 else None
    elif args.via_cost is not None:
        command.extend(("--via-cost", str(args.via_cost)))
        via_cost = str(args.via_cost)
        completed = _run_bounded(command, initial_budget) if initial_budget > 0 else None
    else:
        via_cost = str(KEEP_LAYER_VIA_COST)
        completed = _run_bounded(
            [*command, "--via-cost", str(KEEP_LAYER_VIA_COST)], initial_budget
        ) if initial_budget > 0 else None
    initial_timed_out = initial_budget > 0 and completed is None
    if completed is None:
        # KRT can time out before writing either artifact. Preserve a structured
        # failure so the perimeter stage and callers can distinguish this from
        # a successful route with a missing optional summary.
        print(
            f"initial KiCadRoutingTools pass exceeded its {initial_budget}s budget",
            file=sys.stderr,
            flush=True,
        )
        completed = subprocess.CompletedProcess(command, 124)
        if initial_timed_out and not stats.is_file():
            stats.write_text(json.dumps({
                "successful": 0,
                "failed": 1,
                "failed_single": [],
                "open_single": [],
                "failed_multipoint": [],
                "failure_reason": "initial_route_timeout",
            }, indent=2))
    if not args.fast and args.via_cost is None and (completed.returncode or _failed_nets(stats)):
        failed_names: list[str] = []
        try:
            failed_names = _failed_net_names(_load_summary(stats))
        except RuntimeError:
            pass

        # When KRT names the open nets, preserve the successful copper and
        # ask it to route only those nets. This keeps a retry local to the
        # congestion that caused the first pass to fail. The temporary
        # candidate is promoted only when KRT writes a fresh, clean report
        # and board. Exhausting this one bounded attempt leaves the first
        # partial board and its failure summary for the caller's checks.
        pinned_names = {spec.rpartition("=")[0] for spec in args.net_layers}
        retry_nets = [name for name in failed_names if name not in pinned_names]
        retry_result = "not_attempted"
        targeted_retry_result = "not_needed" if not retry_nets else "not_attempted"
        targeted_retry_budget = 0
        if retry_nets:
            retry_board = args.output_board.with_name(
                args.output_board.stem + ".targeted-retry" + args.output_board.suffix
            )
            retry_stats = stats.with_name(stats.stem + ".targeted-retry" + stats.suffix)
            retry_board.unlink(missing_ok=True)
            retry_stats.unlink(missing_ok=True)
            retry_command = _select_nets(
                command, args.output_board, retry_board, retry_stats, retry_nets
            )
            print(
                "retrying KiCadRoutingTools for unresolved nets:",
                ", ".join(retry_nets), flush=True,
            )
            retry_budget = _retry_budget_seconds(
                route_deadline,
                postprocess_reserve_seconds,
                TARGETED_RETRY_BUDGET_SHARE,
            )
            targeted_retry_budget = retry_budget
            try:
                targeted = (
                    _run_bounded(retry_command, retry_budget)
                    if retry_budget > 0 else None
                )
            except OSError as error:
                print(f"could not start targeted retry: {error}", file=sys.stderr)
                targeted = None
            if (
                targeted is not None
                and targeted.returncode == 0
                and retry_board.is_file()
                and retry_stats.is_file()
                and not _failed_nets(retry_stats)
            ):
                report = _load_summary(retry_stats)
                report["retry_scope"] = "unresolved_nets"
                report["retried_nets"] = retry_nets
                report["retry_budget_seconds"] = retry_budget
                report["targeted_retry_result"] = "passed"
                report["targeted_retry_budget_seconds"] = retry_budget
                stats.write_text(json.dumps(report, indent=2))
                shutil.move(retry_board, args.output_board)
                retry_stats.unlink(missing_ok=True)
                via_cost = "default"
                completed = targeted
                retry_result = "targeted_passed"
                targeted_retry_result = "passed"
            else:
                retry_board.unlink(missing_ok=True)
                retry_stats.unlink(missing_ok=True)
                targeted_retry_result = (
                    "no_budget" if retry_budget == 0 else
                    "timed_out" if targeted is None
                    else f"failed_with_exit_{targeted.returncode}"
                )

        # Give named fine-pitch perimeter packages their recovery attempt before
        # the expensive whole-board default-cost retry. The targeted retry above
        # already had its share; reserve most of the remaining budget for this
        # geometry-specific recovery and leave time for the general fallback.
        if (
            not args.fast
            and args.perimeter_component
            and (completed.returncode or _failed_nets(stats))
            and (initial_timed_out or args.output_board.is_file())
        ):
            try:
                unresolved = _failed_net_names(_load_summary(stats))
            except RuntimeError:
                unresolved = []
            pinned_names = {spec.rpartition("=")[0] for spec in args.net_layers}
            unresolved = [name for name in unresolved if name not in pinned_names]
            if not unresolved and initial_timed_out:
                unresolved = ["initial route timed out"]
            if unresolved:
                # Fan out the unrouted input: qfn_fanout is not designed to place
                # stubs alongside partial-route copper. Then make a full-board
                # default-cost attempt so already-routed nets are not omitted.
                perimeter_budget = _retry_budget_seconds(
                    route_deadline, postprocess_reserve_seconds, 0.75
                )
                fanned = _perimeter(
                    args.python, args.repo, board_to_route, args.perimeter_component,
                    args.escape_clearance, args.escape_track_width,
                    perimeter_budget,
                )
                if fanned != board_to_route:
                    retry_board = args.output_board.with_name(
                        args.output_board.stem + ".perimeter-retry" + args.output_board.suffix
                    )
                    retry_stats = stats.with_name(stats.stem + ".perimeter-retry" + stats.suffix)
                    retry_board.unlink(missing_ok=True)
                    retry_stats.unlink(missing_ok=True)
                    retry_budget = _retry_budget_seconds(
                        route_deadline, postprocess_reserve_seconds, 0.75
                    )
                    targeted = None
                    if retry_budget > 0:
                        retry_command = _default_retry_command(
                            command, fanned, retry_board, retry_stats
                        )
                        print(
                            "retrying the full board after perimeter escape for unresolved nets:",
                            ", ".join(unresolved), flush=True,
                        )
                        try:
                            targeted = _run_bounded(retry_command, retry_budget)
                        except OSError as error:
                            print(f"could not start perimeter retry: {error}", file=sys.stderr)
                    if (
                        targeted is not None
                        and targeted.returncode == 0
                        and retry_board.is_file()
                        and retry_stats.is_file()
                        and not _failed_nets(retry_stats)
                    ):
                        report = _load_summary(retry_stats)
                        report["retry_scope"] = "perimeter_full_board"
                        report["retried_nets"] = unresolved
                        report["retry_budget_seconds"] = retry_budget
                        report["retry_result"] = "passed"
                        stats.write_text(json.dumps(report, indent=2))
                        shutil.move(retry_board, args.output_board)
                        via_cost = "default"
                        completed = targeted
                        retry_result = "perimeter_passed"
                    else:
                        try:
                            report = _load_summary(stats)
                        except RuntimeError as error:
                            print(f"error: first route summary unavailable: {error}", file=sys.stderr)
                        else:
                            report["perimeter_retry_result"] = (
                                "no_budget" if retry_budget == 0 else
                                "timed_out" if targeted is None
                                else f"failed_with_exit_{targeted.returncode}"
                            )
                            report["perimeter_retry_nets"] = unresolved
                            report["perimeter_retry_budget_seconds"] = retry_budget
                            stats.write_text(json.dumps(report, indent=2))
                    retry_board.unlink(missing_ok=True)
                    retry_stats.unlink(missing_ok=True)
                    fanned.unlink(missing_ok=True)

        # Keep the historical whole-board retry at KRT's default via cost
        # as a fallback. It handles count-only summaries and non-zero exits,
        # and promotes only a fresh clean board and summary.
        fallback_share = (
            FALLBACK_BUDGET_SHARE_WITH_PERIMETER
            if args.perimeter_component and retry_nets
            else 1.0
        )
        fallback_budget = _retry_budget_seconds(
            route_deadline, postprocess_reserve_seconds, fallback_share
        )
        fallback_board = args.output_board.with_name(
            args.output_board.stem + ".default-retry" + args.output_board.suffix
        )
        fallback_stats = stats.with_name(stats.stem + ".default-retry" + stats.suffix)
        fallback_board.unlink(missing_ok=True)
        fallback_stats.unlink(missing_ok=True)
        fallback = None
        if retry_result in {"targeted_passed", "full_board_passed", "perimeter_passed"}:
            pass
        elif fallback_budget > 0:
            print(
                f"retrying the full board at KRT's default via cost "
                f"(remaining budget {fallback_budget}s)", flush=True,
            )
            try:
                fallback = _run_bounded(
                    _default_retry_command(
                        command, board_to_route, fallback_board, fallback_stats
                    ),
                    fallback_budget,
                )
            except OSError as error:
                print(f"could not start full-board retry: {error}", file=sys.stderr)
            if (
                fallback is not None
                and fallback.returncode == 0
                and fallback_board.is_file()
                and fallback_stats.is_file()
                and not _failed_nets(fallback_stats)
            ):
                report = _load_summary(fallback_stats)
                report["retry_scope"] = "full_board_default_fallback"
                report["retried_nets"] = retry_nets
                report["retry_result"] = "passed"
                report["retry_budget_seconds"] = fallback_budget
                report["targeted_retry_result"] = targeted_retry_result
                report["targeted_retry_budget_seconds"] = targeted_retry_budget
                stats.write_text(json.dumps(report, indent=2))
                shutil.move(fallback_board, args.output_board)
                fallback_stats.unlink(missing_ok=True)
                via_cost = "default"
                completed = fallback
                retry_result = "full_board_passed"
            else:
                retry_result = (
                    "timed_out" if fallback is None
                    else f"failed_with_exit_{fallback.returncode}"
                )
        else:
            retry_result = "no_budget_for_full_board_retry"
        fallback_board.unlink(missing_ok=True)
        fallback_stats.unlink(missing_ok=True)

        if retry_result not in {"full_board_passed", "targeted_passed", "perimeter_passed"}:
            try:
                report = _load_summary(stats)
            except RuntimeError as error:
                print(f"error: first route summary unavailable: {error}", file=sys.stderr)
            else:
                report["retry_scope"] = "unresolved_nets" if retry_nets else "full_board_default"
                report["retried_nets"] = retry_nets
                report["retry_result"] = retry_result
                report["retry_budget_seconds"] = fallback_budget
                report["targeted_retry_result"] = targeted_retry_result
                report["targeted_retry_budget_seconds"] = targeted_retry_budget
                stats.write_text(json.dumps(report, indent=2))
    if _failed_nets(stats):
        try:
            report = _load_summary(stats)
        except RuntimeError as error:
            print(f"error: route summary unavailable: {error}", file=sys.stderr)
            return completed.returncode or POLICY_REJECTED
        if not report.get("retry_scope"):
            report["retry_scope"] = "none"
            report["retry_result"] = "no_named_unresolved_nets"
        stats.write_text(json.dumps(report, indent=2))

    policy_ok = completed.returncode == 0
    if completed.returncode:
        print(f"error: KiCadRoutingTools exited {completed.returncode}", file=sys.stderr)

    try:
        report = _load_summary(stats)
    except RuntimeError as error:
        print(f"error: {error}", file=sys.stderr)
        return completed.returncode or POLICY_REJECTED
    # The summary records the cost that was asked for and the one the
    # surviving attempt used, beside the engine's via count (#434).
    report["requested_via_cost"] = args.via_cost
    report["via_cost"] = via_cost
    report["fast"] = bool(args.fast)
    report["quick_level"] = 2 if args.fast else 0
    stats.write_text(json.dumps(report, indent=2))

    print(
        f"KRT summary: routed={report.get('successful', '?')} "
        f"failed={report.get('failed', '?')} "
        f"vias={report.get('total_vias', '?')} "
        f"time={report.get('total_time', '?')}s",
        flush=True,
    )

    for finding in _policy_findings(report, args.allow_via_in_pad):
        print(f"error: KiCadRoutingTools policy: {finding}", file=sys.stderr)
        policy_ok = False

    if not args.output_board.is_file():
        print("error: KRT produced no output board", file=sys.stderr)
        return completed.returncode or POLICY_REJECTED
    # The checks below and Synth's own read the routed board with its rules.
    _carry_rules(board_to_route, args.output_board)
    # KRT's Advanced ladder can use 0.25/0.15 mm microvias on an 8-layer
    # board. Keep KiCad's project-wide and netclass floors consistent so DRC
    # grades the geometry against the selected fabrication process.
    if args.fab_tier == "advanced":
        _align_priority_via_floors(
            args.output_board, args.priority_via_size, args.priority_via_drill
        )

    # The engine's own connectivity checker is a useful cross-check, but a
    # missing checker must not silently skip the gate: say so instead.
    checker = args.repo / "py_router" / "check_connected.py"
    if checker.is_file():
        check_command = [
            args.python,
            str(checker),
            str(args.output_board),
            "--quiet",
        ]
        # A bounded route batch is intentionally incomplete at the board
        # level. Check only the requested nets here; Synth's downstream gate
        # still reports every net left for later batches.
        if args.net_pattern:
            check_command.extend(("--nets", *args.net_pattern))
        connected = subprocess.run(
            check_command, check=False
        )
        if connected.returncode:
            print(
                "error: KRT connectivity checker reported disconnected routes",
                file=sys.stderr,
            )
            policy_ok = False
    else:
        print(
            f"warning: {checker} is absent, so KRT's own connectivity check was "
            "skipped; connectivity is re-derived downstream",
            file=sys.stderr,
        )

    return 0 if policy_ok else (completed.returncode or POLICY_REJECTED)


if __name__ == "__main__":
    raise SystemExit(main())
