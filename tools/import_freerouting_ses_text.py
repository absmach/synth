#!/usr/bin/env python3
"""Merge FreeRouting SES wire/via records into a KiCad board textually."""

from __future__ import annotations

import argparse
import re
import uuid
from pathlib import Path

NAMESPACE = uuid.UUID("5d0f0ab5-3f4e-4b86-9f6e-2c5a8f1e7a31")

# Thinnest track the fab makes. A thinner one in the SES is widened to this.
MIN_TRACK_MM = 0.127


def tokens(text: str):
    token = ""
    quoted = False
    escaped = False
    for char in text:
        if quoted:
            if escaped:
                token += char
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                quoted = False
                yield token
                token = ""
            else:
                token += char
        elif char == '"':
            if token:
                yield token
                token = ""
            quoted = True
        elif char in "()":
            if token:
                yield token
                token = ""
            yield char
        elif char.isspace():
            if token:
                yield token
                token = ""
        else:
            token += char
    if token:
        yield token


def parse(text: str):
    stack = []
    root = None
    for token in tokens(text):
        if token == "(":
            node = []
            if stack:
                stack[-1].append(node)
            stack.append(node)
        elif token == ")":
            root = stack.pop()
        else:
            stack[-1].append(token)
    return root


def children(node, name):
    return [x for x in node[1:] if isinstance(x, list) and x and x[0] == name]


def coord(value: str) -> float:
    # FreeRouting <= 2.4.1 wrote whole SES units; 2.5.0 and later can write a
    # fractional one ("80207.500000000000000000000000"), which `int()` rejects
    # outright -- the route then fails as an unparseable session rather than as
    # anything to do with the copper. A unit is 0.1 um at the `um 10`
    # resolution these sessions declare, so half a unit is 50 pm: far below
    # both KiCad's nanometre board grid and the 0.1 um `fmt` rounds to, and
    # therefore no loss of real precision.
    return float(value) / 10000.0


def xy(x: str, y: str) -> tuple[float, float]:
    return coord(x), -coord(y)


def fmt(value: float) -> str:
    return f"{value:.4f}".rstrip("0").rstrip(".")


def top_level_blocks(text: str):
    depth = 0
    quoted = False
    escaped = False
    start = None
    for index, char in enumerate(text):
        if quoted:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                quoted = False
            continue
        if char == '"':
            quoted = True
        elif char == "(":
            if depth == 1:
                start = index
            depth += 1
        elif char == ")":
            depth -= 1
            if depth == 1 and start is not None:
                yield start, index + 1, text[start : index + 1]
                start = None


def block_name(block: str) -> str:
    return block[1:].lstrip().split(None, 1)[0]


def via_size(padstack: str) -> tuple[str, str]:
    """Diameter and drill, in mm, from a KiCad via name such as `Via[0-1]_460:200_um`."""
    size = re.search(r"_(\d+(?:\.\d+)?):(\d+(?:\.\d+)?)_um", padstack)
    if size is None:
        raise SystemExit(f"error: via {padstack!r} does not state its size")
    return fmt(float(size[1]) / 1000), fmt(float(size[2]) / 1000)


def thin_track_count(ses_text: str) -> int:
    """How many tracks of a SES result are thinner than the fab makes."""
    widths = re.findall(r'\(path\s+(?:"[^"]*"|\S+)\s+(\d+(?:\.\d+)?)', ses_text)
    return sum(coord(width) < MIN_TRACK_MM for width in widths)


def block_net_code(block: str) -> str | None:
    """The net of a segment or via block, by code or by name."""
    found = re.search(r'\(net\s+(?:(\d+)|"([^"]+)")\)', block)
    return (found.group(1) or found.group(2)) if found else None


def board_net_codes(text: str) -> dict[str, str]:
    codes = {
        name: code for code, name in re.findall(r'\(net\s+(\d+)\s+"([^"]*)"\)', text)
    }
    # A board can name a net directly on its pads instead of through the
    # numeric table — that is how a previous textual merge writes it. The SES
    # names the net, so keep the name as the identifier in that case rather
    # than failing with KeyError and losing an otherwise good route.
    for name in re.findall(r'\(net\s+"([^"]+)"\)', text):
        codes.setdefault(name, name)
    return codes


def content_uuid(seen: dict[str, int], *parts: object) -> uuid.UUID:
    key = "|".join(str(part) for part in parts)
    seen[key] = seen.get(key, 0) + 1
    return uuid.uuid5(NAMESPACE, f"{key}|{seen[key]}")


def route_records(ses_text: str, net_codes: dict[str, str]):
    seen: dict[str, int] = {}
    root = parse(ses_text)
    routes = next(x for x in root if isinstance(x, list) and x and x[0] == "routes")
    network = next(
        x for x in routes if isinstance(x, list) and x and x[0] == "network_out"
    )
    records = []
    for net in children(network, "net"):
        net_name = net[1]
        net_code = net_codes.get(net_name)
        if net_code is None:
            raise SystemExit(
                f"error: SES net {net_name!r} is not in the board net table"
            )
        for wire in children(net, "wire"):
            for path in children(wire, "path"):
                layer, width = path[1], fmt(max(coord(path[2]), MIN_TRACK_MM))
                points = [xy(path[i], path[i + 1]) for i in range(3, len(path), 2)]
                for first, second in zip(points, points[1:]):
                    item = content_uuid(
                        seen, "segment", layer, net_code, first, second, width
                    )
                    records.append(
                        "\t(segment\n"
                        f"\t\t(start {fmt(first[0])} {fmt(first[1])})\n"
                        f"\t\t(end {fmt(second[0])} {fmt(second[1])})\n"
                        f"\t\t(width {width})\n"
                        f'\t\t(layer "{layer}")\n'
                        f"\t\t(net {net_code})\n"
                        f'\t\t(uuid "{item}")\n'
                        "\t)\n"
                    )
        for via in children(net, "via"):
            name, x, y = via[1:4]
            diameter, drill = via_size(name)
            px, py = xy(x, y)
            item = content_uuid(seen, "via", net_code, px, py, diameter, drill)
            records.append(
                "\t(via\n"
                f"\t\t(at {fmt(px)} {fmt(py)})\n"
                f"\t\t(size {diameter})\n"
                f"\t\t(drill {drill})\n"
                '\t\t(layers "F.Cu" "B.Cu")\n'
                f"\t\t(net {net_code})\n"
                f'\t\t(uuid "{item}")\n'
                "\t)\n"
            )
    return records


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("input_board")
    parser.add_argument("input_ses")
    parser.add_argument("output_board")
    parser.add_argument(
        "--keep-existing",
        action="store_true",
        help="keep the board's own tracks and vias and add the SES records to them",
    )
    parser.add_argument(
        "--drop-net",
        action="append",
        default=[],
        help="with --keep-existing, take this net's own tracks and vias off: it was routed again",
    )
    args = parser.parse_args()

    board = Path(args.input_board).read_text()
    net_codes = board_net_codes(board)
    dropped = {net_codes[name] for name in args.drop_net if name in net_codes}
    records = route_records(Path(args.input_ses).read_text(), net_codes)
    spans = list(top_level_blocks(board))
    # Remove old route blocks while preserving every other top-level object.
    rebuilt = []
    cursor = 0
    for start, end, block in spans:
        if block_name(block) in {"segment", "via"} and (
            not args.keep_existing or block_net_code(block) in dropped
        ):
            rebuilt.append(board[cursor:start])
            cursor = end
    rebuilt.append(board[cursor:])
    without_routes = "".join(rebuilt)
    # The first zone-looking text can sit inside a footprint; only a child of
    # the board root is a real zone. Insert at the newline before it so the
    # zone keeps its leading tab and no whitespace-only line is left behind.
    zone_start = next(
        (
            start
            for start, _end, block in top_level_blocks(without_routes)
            if block_name(block) == "zone"
        ),
        None,
    )
    if zone_start is None:
        insert_at = without_routes.rfind(")")
    else:
        insert_at = without_routes.rfind("\n", 0, zone_start)
        insert_at = insert_at + 1 if insert_at >= 0 else zone_start
    prefix = without_routes[:insert_at]
    result = (
        prefix
        + ("" if prefix.endswith("\n") else "\n")
        + "".join(records)
        + without_routes[insert_at:]
    )
    Path(args.output_board).write_text(result)
    print(f"merged {len(records)} FreeRouting records")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
