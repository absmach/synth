#!/usr/bin/env python3
"""DC resistance of the routed FET-source to shunt path on SHUNT_U/V/W.

Reads kicad/bldc_power.kicad_pcb, builds a resistor network from the segments
(width x layer copper thickness, 2 oz outer / 1 oz inner, split where another
track ends partway along one) and from the net's
filled zones (rastered on a 0.1 mm grid, each cell a square of sheet
resistance rho / thickness), joins layers through vias, makes each pad one
node that shorts the track lying on it and the zone cells under it, and solves the effective
resistance between Q_xL's source pads and the shunt's pad 1. Prints mOhm,
watts at 10 A and the voltage drop. Exit 1 if any phase exceeds 2 mOhm.

It also reports where the current-sense amplifier taps the net: the copper
between the tap (R_CS_x_IN pad 1) and the shunt adds to what the amplifier
reads, so the 12.9 A trip set by 5 mOhm x 40 falls to
12.9 x 5 / (5 + R_tap).

    python3 shunt_path_check.py [path/to/board.kicad_pcb]
"""
import math
import re
import sys

import numpy as np
from scipy.sparse import coo_matrix
from scipy.sparse.linalg import spsolve

PCB = sys.argv[1] if len(sys.argv) > 1 else "kicad/bldc_power.kicad_pcb"
LIMIT_MOHM = 2.0
CU = {"F.Cu": 70e-6, "B.Cu": 70e-6, "In1.Cu": 35e-6, "In2.Cu": 35e-6}
RHO = 1.72e-8
R_SHUNT_MOHM = 5.0
TRIP_A = 12.9
CELL_MM = 0.1
TIE_OHM = 1e-6
text = open(PCB).read()


def segments(net):
    pat = (r'\(segment\s+\(start ([-\d.]+) ([-\d.]+)\)\s+\(end ([-\d.]+) ([-\d.]+)\)'
           r'\s+\(width ([\d.]+)\)\s+\(layer "([^"]+)"\)\s+\(net "([^"]*)"\)')
    return [(float(a), float(b), float(c), float(d), float(w), layer)
            for a, b, c, d, w, layer, n in re.findall(pat, text) if n == net]


def vias(net):
    pat = r'\(via\s+\(at ([-\d.]+) ([-\d.]+)\)[\s\S]*?\(net "([^"]*)"\)'
    return [(float(x), float(y)) for x, y, n in re.findall(pat, text) if n == net]


def zones(net):
    """The net's filled copper, as (layer, [(x, y), ...]) polygons."""
    out = []
    for zm in re.finditer(r'\(zone\s[\s\S]*?(?=\n\t\(zone\s|\n\t\(embedded|\n\)\s*$)', text):
        blk = zm.group(0)
        name = re.search(r'\(net_name "([^"]*)"\)', blk) or re.search(r'\(net "([^"]*)"\)', blk)
        if not name or name.group(1) != net:
            continue
        for fp in re.finditer(r'\(filled_polygon\s+\(layer "([^"]+)"\)\s+\(pts([\s\S]*?)\)\s*\)', blk):
            pts = [(float(x), float(y)) for x, y in re.findall(r'\(xy ([-\d.]+) ([-\d.]+)\)', fp.group(2))]
            if len(pts) >= 3:
                out.append((fp.group(1), pts))
    return out


def inside(poly, xs, ys):
    """Even-odd point-in-polygon for arrays of points (KiCad's filled
    polygons are fractured: holes join the outline, so even-odd is exact)."""
    hit = np.zeros(xs.shape, dtype=bool)
    px = np.array([p[0] for p in poly]); py = np.array([p[1] for p in poly])
    qx, qy = np.roll(px, -1), np.roll(py, -1)
    for x0, y0, x1, y1 in zip(px, py, qx, qy):
        if y0 == y1:
            continue
        cross = (y0 > ys) != (y1 > ys)
        xi = x0 + (ys - y0) * (x1 - x0) / (y1 - y0)
        hit ^= cross & (xs < xi)
    return hit


def pads(net):
    out = {}
    for fp in re.finditer(r'\(footprint "[^"]*"[\s\S]*?\n\t\)\n', text):
        blk = fp.group(0)
        ref = re.search(r'"Reference" "([^"]+)"', blk).group(1)
        at = re.search(r'\(at ([-\d.]+) ([-\d.]+)(?: ([-\d.]+))?\)', blk)
        fx, fy = float(at.group(1)), float(at.group(2))
        rot = math.radians(float(at.group(3) or 0))
        # One block per pad, so a paste-only pad with no net cannot run on
        # into the next pad's net.
        for pb in re.split(r'\n\t\t(?=\(pad ")', blk)[1:]:
            pm = re.match(r'\(pad "([^"]*)"[\s\S]*?\(at ([-\d.]+) ([-\d.]+)(?: ([-\d.]+))?\)'
                          r'[\s\S]*?\(size ([\d.]+) ([\d.]+)\)', pb)
            net_m = re.search(r'\(net "([^"]*)"\)', pb)
            if not pm or not net_m or net_m.group(1) != net or '.Cu"' not in pb:
                continue
            px, py = float(pm.group(2)), float(pm.group(3))
            sx, sy = float(pm.group(5)), float(pm.group(6))
            prot = math.radians(float(pm.group(4) or 0))
            if round(math.cos(prot) ** 2) == 0:
                sx, sy = sy, sx
            out[(ref, pm.group(1))] = (
                fx + px * math.cos(rot) - py * math.sin(rot),
                fy + px * math.sin(rot) + py * math.cos(rot),
                max(max(sx, sy) / 2, 0.3), sx / 2, sy / 2)
    return out


def clip(x0, y0, x1, y1, rect):
    """The (t0, t1) part of a segment inside an axis-aligned rect, or None."""
    lo, hi = 0.0, 1.0
    for p, q in ((-(x1 - x0), x0 - rect[0]), (x1 - x0, rect[2] - x0),
                 (-(y1 - y0), y0 - rect[1]), (y1 - y0, rect[3] - y0)):
        if abs(p) < 1e-12:
            if q < 0:
                return None
            continue
        t = q / p
        if p < 0:
            lo = max(lo, t)
        else:
            hi = min(hi, t)
    return (lo, hi) if lo < hi else None


def phase_resistance(ph):
    net = f"SHUNT_{ph}"
    edges = []
    count = [0]

    def fresh():
        count[0] += 1
        return count[0] - 1

    points = {}  # (x, y, layer) rounded -> node

    def at(x, y, layer):
        key = (round(x, 2), round(y, 2), layer)
        if key not in points:
            points[key] = fresh()
        return points[key]

    # Each pad is one node, and its copper shorts whatever lies on it. Every
    # pad on these nets is a top-side SMD pad.
    pad_node, pad_rect = {}, {}
    for p, (x, y, _, hx, hy) in pads(net).items():
        pad_node[p] = fresh()
        pad_rect[p] = (x - hx, y - hy, x + hx, y + hy)

    segs = segments(net)
    ends = {(round(x, 2), round(y, 2), layer)
            for x0, y0, x1, y1, _, layer in segs for x, y in ((x0, y0), (x1, y1))}
    for x0, y0, x1, y1, w, layer in segs:
        dx, dy = x1 - x0, y1 - y0
        span = dx * dx + dy * dy
        if span < 1e-12:
            continue
        # Cut where another track ends partway along this one (a T junction)
        # and where it crosses a pad's edge.
        cuts = {0.0, 1.0}
        for ex, ey, elayer in ends:
            if elayer == layer:
                t = ((ex - x0) * dx + (ey - y0) * dy) / span
                if 0 < t < 1 and math.hypot(x0 + t * dx - ex, y0 + t * dy - ey) < 0.02:
                    cuts.add(t)
        on_pad = []
        if layer == "F.Cu":
            for p, rect in pad_rect.items():
                part = clip(x0, y0, x1, y1, rect)
                if part:
                    cuts.update(part)
                    on_pad.append((p, part))
        cuts = sorted(cuts)
        for t0, t1 in zip(cuts, cuts[1:]):
            if t1 - t0 < 1e-9:
                continue
            a = at(x0 + t0 * dx, y0 + t0 * dy, layer)
            b = at(x0 + t1 * dx, y0 + t1 * dy, layer)
            mid = (t0 + t1) / 2
            over = [p for p, (lo, hi) in on_pad if lo <= mid <= hi]
            if over:
                edges += [(a, pad_node[over[0]], TIE_OHM), (b, pad_node[over[0]], TIE_OHM)]
            else:
                length = math.sqrt(span) * (t1 - t0) * 1e-3
                edges.append((a, b, RHO * length / (w * 1e-3 * CU[layer])))

    # Zone copper: one node per filled cell, joined to its four neighbours by
    # one square of sheet resistance.
    cells = {}
    for layer, poly in zones(net):
        xs_, ys_ = [q[0] for q in poly], [q[1] for q in poly]
        i0, i1 = math.floor(min(xs_) / CELL_MM), math.ceil(max(xs_) / CELL_MM)
        j0, j1 = math.floor(min(ys_) / CELL_MM), math.ceil(max(ys_) / CELL_MM)
        ii, jj = np.meshgrid(np.arange(i0, i1), np.arange(j0, j1), indexing="ij")
        hit = inside(poly, (ii + 0.5) * CELL_MM, (jj + 0.5) * CELL_MM)
        for i, j in zip(ii[hit], jj[hit]):
            key = (layer, int(i), int(j))
            if key not in cells:
                cells[key] = fresh()
    for (layer, i, j), a in cells.items():
        for di, dj in ((1, 0), (0, 1)):
            b = cells.get((layer, i + di, j + dj))
            if b is not None:
                edges.append((a, b, RHO / CU[layer]))
    # A track point on a zone joins the cell under it.
    for (x, y, layer), n in list(points.items()):
        under = cells.get((layer, math.floor(x / CELL_MM), math.floor(y / CELL_MM)))
        if under is not None:
            edges.append((n, under, TIE_OHM))
    # A pad joins the F.Cu cells it covers.
    for p, (rx0, ry0, rx1, ry1) in pad_rect.items():
        for i in range(math.floor(rx0 / CELL_MM), math.ceil(rx1 / CELL_MM)):
            for j in range(math.floor(ry0 / CELL_MM), math.ceil(ry1 / CELL_MM)):
                c = cells.get(("F.Cu", i, j))
                if c is not None and rx0 <= (i + 0.5) * CELL_MM <= rx1 and ry0 <= (j + 0.5) * CELL_MM <= ry1:
                    edges.append((pad_node[p], c, TIE_OHM))
    # A via joins the track points and zone cells at its centre on each layer.
    for vx, vy in vias(net):
        v = fresh()
        edges += [(v, n, 2e-4) for (x, y, _), n in points.items() if math.hypot(x - vx, y - vy) < 0.3]
        edges += [(v, c) + (2e-4,) for (_, i, j), c in cells.items()
                  if i == math.floor(vx / CELL_MM) and j == math.floor(vy / CELL_MM)]
    # A track end that stops on a pad without crossing its edge.
    for (x, y, layer), n in list(points.items()):
        if layer == "F.Cu":
            for p, (rx0, ry0, rx1, ry1) in pad_rect.items():
                if rx0 - 0.01 <= x <= rx1 + 0.01 and ry0 - 0.01 <= y <= ry1 + 0.01:
                    edges.append((n, pad_node[p], TIE_OHM))

    a_nodes = [n for (r, _), n in pad_node.items() if r == f"Q_{ph}L"]
    b_nodes = [n for (r, q), n in pad_node.items() if r == f"R_SH_{ph}" and q == "1"]
    tap_nodes = [n for (r, q), n in pad_node.items() if r == f"R_CS_{ph}_IN" and q == "1"]
    if not a_nodes or not b_nodes:
        return None
    # The FET's source pads share one die.
    edges += [(a_nodes[0], i, TIE_OHM) for i in a_nodes[1:]]

    # Solve only the copper joined to the shunt pad: a floating island would
    # make the matrix singular, and a source pad outside it is an open path.
    adj = {}
    for a, b, _ in edges:
        adj.setdefault(a, []).append(b)
        adj.setdefault(b, []).append(a)
    sink, joined, todo = b_nodes[0], {b_nodes[0]}, [b_nodes[0]]
    while todo:
        for m in adj.get(todo.pop(), []):
            if m not in joined:
                joined.add(m)
                todo.append(m)
    if a_nodes[0] not in joined:
        return None
    keep = sorted(joined - {sink})
    index = {node: k for k, node in enumerate(keep)}
    rows, cols, vals = [], [], []
    for a, b, r in edges:
        if a not in joined:
            continue
        c = 1 / max(r, 1e-9)
        for x, y, val in ((a, a, c), (b, b, c), (a, b, -c), (b, a, -c)):
            if x != sink and y != sink:
                rows.append(index[x])
                cols.append(index[y])
                vals.append(val)
    g = coo_matrix((vals, (rows, cols)), shape=(len(keep), len(keep))).tocsc()
    cur = np.zeros(len(keep))
    cur[index[a_nodes[0]]] = 1.0
    v = dict(zip(keep, spsolve(g, cur)))
    v[sink] = 0.0
    # 1 A in, so a node's voltage is its transfer resistance to the shunt.
    tap = max(v.get(i, 0.0) for i in tap_nodes) * 1e3 if tap_nodes else None
    return v[a_nodes[0]] * 1e3, tap  # mOhm


bad = False
for ph in "UVW":
    result = phase_resistance(ph)
    if result is None:
        print(f"SHUNT_{ph}: pads not found or not connected"); bad = True; continue
    r, tap = result
    flag = "FAIL" if r > LIMIT_MOHM else "ok"
    line = f"SHUNT_{ph}: {r:.2f} mOhm  {r * 1e-3 * 100:.2f} W and {r * 10:.0f} mV at 10 A  {flag}"
    if tap is None:
        line += "  (sense tap not found)"
    else:
        trip = TRIP_A * R_SHUNT_MOHM / (R_SHUNT_MOHM + tap)
        line += f"  sense tap +{tap:.2f} mOhm, trip {trip:.1f} A"
    print(line)
    bad |= r > LIMIT_MOHM
sys.exit(1 if bad else 0)
