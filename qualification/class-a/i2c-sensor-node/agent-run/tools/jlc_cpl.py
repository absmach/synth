#!/usr/bin/env python3
"""Turn KiCad's placement into the CPL JLCPCB assembles from.

usage: jlc_cpl.py <board.kicad_pcb> <kicad pos.csv> <out cpl.csv>

KiCad and JLCPCB's part library do not share a zero rotation or an origin
for every package. Uploaded as KiCad writes it, JLCPCB's placement preview
puts the SOIC, TSSOP and SOT-223 bodies a quarter or half turn off their pads,
the tantalum capacitor reversed, and the connectors off their pads, because a
KiCad connector's origin is pin 1 while JLCPCB places the body centre.

CORRECTIONS lists, per KiCad footprint, the rotation JLCPCB needs added and
whether the part is placed at the centre of its pads instead of the footprint
origin. The SOIC, TSSOP, SOT-223, LGA-8, CP_EIA, pin-header and JST entries
were checked against JLCPCB's placement preview (JLCDFM BOM match) for this
board on 2026-12-08 (dfm/README.md): every part's pin-1 mark on the board's
pad 1. The SOT-23, SOT-143 and USB-C entries are not used on this board; they
were checked the same way on the four-layer i2c-sensor-node of
absmach/synth#386.
"""
import csv
import math
import re
import sys

# footprint-name regex -> (degrees to add, place at pad centre)
CORRECTIONS = [
    (r"^Package_SO:(SOIC|TSSOP)-", -90, False),
    (r"^Package_TO_SOT_SMD:SOT-223", 180, False),
    (r"^Package_TO_SOT_SMD:SOT-23$", 180, False),
    (r"^Package_TO_SOT_SMD:SOT-143$", -90, False),
    (r"^Package_LGA:Bosch_LGA-8", 90, False),
    (r"^Capacitor_Tantalum_SMD:CP_EIA-", 180, False),
    (r"^Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12", 0, True),
    (r"^Connector_PinHeader_2.54mm:PinHeader_1x", 90, True),
    (r"^Connector_JST:JST_(XH|PH)_.*_Horizontal", 0, True),
]


def footprints(board):
    """ref -> (footprint name, pad-centre x, pad-centre y) in board mm."""
    # KiCad writes one token per line or several; collapse whitespace first.
    text = re.sub(r"\s+", " ", open(board).read())
    starts = [m.start() for m in re.finditer(r"\(footprint \"", text)] + [len(text)]
    out = {}
    for a, b in zip(starts, starts[1:]):
        fp = text[a:b]
        name = re.search(r'\(footprint "([^"]+)"', fp).group(1)
        ref = re.search(r'\(property "Reference" "([^"]+)"', fp).group(1)
        at = re.search(r"\(at ([-\d.]+) ([-\d.]+)(?: ([-\d.]+))?\)", fp)
        x0, y0, rot = float(at.group(1)), float(at.group(2)), float(at.group(3) or 0)
        t = math.radians(rot)
        xs, ys = [], []
        for p in re.finditer(r'\(pad "[^"]*" \w+ \w+ \(at ([-\d.]+) ([-\d.]+)', fp):
            px, py = float(p.group(1)), float(p.group(2))
            xs.append(x0 + px * math.cos(t) + py * math.sin(t))
            ys.append(y0 - px * math.sin(t) + py * math.cos(t))
        cx = (min(xs) + max(xs)) / 2 if xs else x0
        cy = (min(ys) + max(ys)) / 2 if ys else y0
        out[ref] = (name, cx, cy)
    return out


def main(board, pos, dst):
    fps = footprints(board)
    rows = list(csv.DictReader(open(pos)))
    corrected = 0
    with open(dst, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["Designator", "Val", "Package", "Mid X", "Mid Y", "Rotation", "Layer"])
        for r in rows:
            ref = r["Ref"]
            x, y, rot = float(r["PosX"]), float(r["PosY"]), float(r["Rot"])
            name, cx, cy = fps[ref]
            for pattern, add, centre in CORRECTIONS:
                if re.search(pattern, name):
                    rot = (rot + add) % 360
                    if centre:
                        # KiCad's position file has Y up: board Y negated.
                        x, y = cx, -cy
                    corrected += 1
                    break
            side = "Top" if r["Side"].lower() == "top" else "Bottom"
            w.writerow([ref, r["Val"], r["Package"], f"{x:.6f}", f"{y:.6f}", f"{rot:.6f}", side])
    print(len(rows), "placements,", corrected, "corrected for JLCPCB")


if __name__ == "__main__":
    main(*sys.argv[1:4])
