#!/usr/bin/env python3
"""DC resistance of the routed FET-source to shunt path on SHUNT_U/V/W.

Reads kicad/bldc_power.kicad_pcb, builds a resistor network from the segments
(width x layer copper thickness, 2 oz outer / 1 oz inner), joins nodes through
vias, ties each pad to the track ends that land on it (within half its larger
side, so a 2512 shunt pad is caught), and solves the effective resistance
between Q_xL's source pads and the shunt's pad 1. Prints mOhm, watts at 10 A
and the voltage drop. Exit 1 if any phase exceeds 2 mOhm.

It also reports where the current-sense amplifier taps the net: the copper
between the tap (R_CS_x_IN pad 1) and the shunt adds to what the amplifier
reads, so the 12.9 A trip set by 5 mOhm x 40 falls to
12.9 x 5 / (5 + R_tap). Copper zones are not modelled (these nets have none).

    python3 shunt_path_check.py [path/to/board.kicad_pcb]
"""
import math
import re
import sys

import numpy as np

PCB = sys.argv[1] if len(sys.argv) > 1 else "kicad/bldc_power.kicad_pcb"
LIMIT_MOHM = 2.0
CU = {"F.Cu": 70e-6, "B.Cu": 70e-6, "In1.Cu": 35e-6, "In2.Cu": 35e-6}
RHO = 1.72e-8
R_SHUNT_MOHM = 5.0
TRIP_A = 12.9
text = open(PCB).read()


def segments(net):
    pat = (r'\(segment\s+\(start ([-\d.]+) ([-\d.]+)\)\s+\(end ([-\d.]+) ([-\d.]+)\)'
           r'\s+\(width ([\d.]+)\)\s+\(layer "([^"]+)"\)\s+\(net "([^"]*)"\)')
    return [(float(a), float(b), float(c), float(d), float(w), layer)
            for a, b, c, d, w, layer, n in re.findall(pat, text) if n == net]


def vias(net):
    pat = r'\(via\s+\(at ([-\d.]+) ([-\d.]+)\)[\s\S]*?\(net "([^"]*)"\)'
    return [(float(x), float(y)) for x, y, n in re.findall(pat, text) if n == net]


def pads(net):
    out = {}
    for fp in re.finditer(r'\(footprint "[^"]*"[\s\S]*?\n\t\)\n', text):
        blk = fp.group(0)
        ref = re.search(r'"Reference" "([^"]+)"', blk).group(1)
        at = re.search(r'\(at ([-\d.]+) ([-\d.]+)(?: ([-\d.]+))?\)', blk)
        fx, fy = float(at.group(1)), float(at.group(2))
        rot = math.radians(float(at.group(3) or 0))
        for pm in re.finditer(
                r'\(pad "([^"]*)"[\s\S]*?\(at ([-\d.]+) ([-\d.]+)(?: ([-\d.]+))?\)'
                r'[\s\S]*?\(size ([\d.]+) ([\d.]+)\)'
                r'[\s\S]*?\(net "([^"]*)"\)', blk):
            if pm.group(7) == net:
                px, py = float(pm.group(2)), float(pm.group(3))
                reach = max(float(pm.group(5)), float(pm.group(6))) / 2
                out[(ref, pm.group(1))] = (
                    fx + px * math.cos(rot) - py * math.sin(rot),
                    fy + px * math.sin(rot) + py * math.cos(rot),
                    max(reach, 0.3))
    return out


def phase_resistance(ph):
    net = f"SHUNT_{ph}"
    nodes, edges = {}, []

    def nid(x, y, layer):
        return nodes.setdefault((round(x, 2), round(y, 2), layer), len(nodes))

    for x0, y0, x1, y1, w, layer in segments(net):
        length = math.hypot(x1 - x0, y1 - y0) * 1e-3
        if length > 1e-9:
            edges.append((nid(x0, y0, layer), nid(x1, y1, layer),
                          RHO * length / (w * 1e-3 * CU[layer])))
    keys = list(nodes)
    for vx, vy in vias(net):
        near = [nodes[k] for k in keys if math.hypot(k[0] - vx, k[1] - vy) < 0.3]
        edges += [(a, b, 2e-4) for a, b in zip(near, near[1:])]
    pad_nodes = {p: [nodes[k] for k in keys if math.hypot(k[0] - x, k[1] - y) < reach]
                 for p, (x, y, reach) in pads(net).items()}
    a_nodes = sorted({i for (r, _), v in pad_nodes.items() if r.startswith(f"Q_{ph}L") for i in v})
    b_nodes = sorted({i for (r, p), v in pad_nodes.items() if r == f"R_SH_{ph}" and p == "1" for i in v})
    tap_nodes = sorted({i for (r, p), v in pad_nodes.items()
                        if r == f"R_CS_{ph}_IN" and p == "1" for i in v})
    if not a_nodes or not b_nodes:
        return None
    n = len(nodes)
    g = np.zeros((n, n))
    for a, b, r in edges + [(grp[0], i, 1e-3) for grp in (a_nodes, b_nodes) for i in grp[1:]]:
        c = 1 / max(r, 1e-6)
        g[a, a] += c; g[b, b] += c; g[a, b] -= c; g[b, a] -= c
    cur = np.zeros(n)
    cur[a_nodes[0]], sink = 1.0, b_nodes[0]
    g[sink, :] = 0; g[:, sink] = 0; g[sink, sink] = 1
    v = np.linalg.lstsq(g, cur, rcond=None)[0]
    # 1 A in, so a node's voltage is its transfer resistance to the shunt.
    tap = max(v[i] for i in tap_nodes) * 1e3 if tap_nodes else None
    return v[a_nodes[0]] * 1e3, tap  # mOhm


bad = False
for ph in "UVW":
    result = phase_resistance(ph)
    if result is None:
        print(f"SHUNT_{ph}: pads not found"); bad = True; continue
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
