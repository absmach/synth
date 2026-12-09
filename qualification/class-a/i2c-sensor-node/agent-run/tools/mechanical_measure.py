#!/usr/bin/env python3
"""Mechanical design-review measurements (M1-M6) from an exported KiCad PCB.

Reads the routed export (export/i2c_sensor_node.kicad_pcb), measures the
outline, the M2.5 mounting holes and their screw-head clearances, the edge
connectors' mating-side geometry (J1/J3/J5) and the J4/SW1 access gaps, and
prints the numbers the bring_up.md M-table pass conditions refer to.
Stdlib only. Usage: mechanical_measure.py <board.kicad_pcb>
"""
import math
import re
import sys


def tokenize(text):
    toks, i, n = [], 0, len(text)
    while i < n:
        c = text[i]
        if c in " \t\r\n":
            i += 1
        elif c == "#":
            while i < n and text[i] != "\n":
                i += 1
        elif c in "()":
            toks.append(c)
            i += 1
        elif c == '"':
            j = i + 1
            buf = []
            while j < n and text[j] != '"':
                if text[j] == "\\" and j + 1 < n:
                    buf.append(text[j + 1])
                    j += 2
                else:
                    buf.append(text[j])
                    j += 1
            toks.append(("str", "".join(buf)))
            i = j + 1
        else:
            j = i
            while j < n and text[j] not in ' \t\r\n()"':
                j += 1
            toks.append(text[i:j])
            i = j
    return toks


def parse(toks):
    pos = 0

    def rec():
        nonlocal pos
        t = toks[pos]
        pos += 1
        if t == "(":
            out = []
            while toks[pos] != ")":
                out.append(rec())
            pos += 1
            return out
        if isinstance(t, tuple):
            return t[1]
        return t

    return rec()


def tag(node):
    return node[0] if isinstance(node, list) and node else None


def children(node, name):
    return [c for c in node[1:] if isinstance(c, list) and tag(c) == name]


def child(node, name):
    cs = children(node, name)
    return cs[0] if cs else None


def nums(node):
    return [float(x) for x in node[1:] if isinstance(x, (int, float)) or re.fullmatch(r"-?\d+(\.\d+)?", str(x))]


def pt(node):
    v = nums(node)
    return (v[0], v[1]) if len(v) >= 2 else None


def rot(p, deg):
    # KiCad rotation convention (y axis down): +angle turns local +y toward
    # board +x at 90 degrees, i.e. x' = x cos + y sin, y' = -x sin + y cos.
    # (Checked against the placement sidecar: J5 centre x=42.69 is the
    # midpoint of the 28.72..56.66 pad span at rotation 90.)
    a = math.radians(deg)
    return (p[0] * math.cos(a) + p[1] * math.sin(a), -p[0] * math.sin(a) + p[1] * math.cos(a))


def add(a, b):
    return (a[0] + b[0], a[1] + b[1])


def fp_ref(fp):
    for p in children(fp, "property"):
        if len(p) > 2 and p[1] == "Reference":
            return p[2]
    return "?"


def fp_layer(fp):
    lay = child(fp, "layer")
    return lay[1] if lay else ""


def courtyard_points(fp):
    pts = []
    for el in fp[1:]:
        if not isinstance(el, list):
            continue
        t = tag(el)
        layer = child(el, "layer")
        lname = layer[1] if layer else ""
        if "Courtyard" not in lname:
            continue
        if t in ("fp_line", "fp_rect"):
            for nm in ("start", "end"):
                c = child(el, nm)
                if c is not None:
                    pts.append(pt(c))
        elif t == "fp_circle":
            c, r = child(el, "center"), child(el, "radius")
            if c is not None and r is not None:
                cx, cy = pt(c)
                rad = nums(r)[0]
                pts += [(cx - rad, cy), (cx + rad, cy), (cx, cy - rad), (cx, cy + rad)]
    return pts


def pad_points(fp):
    pts = []
    for pad in children(fp, "pad"):
        at = child(pad, "at")
        size = child(pad, "size")
        if at is None or size is None:
            continue
        cx, cy = pt(at)
        w, h = nums(size)[:2]
        r = nums(at)[2] if len(nums(at)) > 2 else 0.0
        for dx, dy in ((-w / 2, -h / 2), (w / 2, -h / 2), (-w / 2, h / 2), (w / 2, h / 2)):
            pts.append(add((cx, cy), rot((dx, dy), r)))
    return pts


def footprint_extent(fp):
    """(minx, miny, maxx, maxy) in board coords, courtyard preferred."""
    at = child(fp, "at")
    if at is None:
        return None
    base = pt(at)
    ang = nums(at)[2] if len(nums(at)) > 2 else 0.0
    pts = courtyard_points(fp) or pad_points(fp)
    if not pts:
        return None
    world = [add(base, rot(p, ang)) for p in pts]
    xs = [p[0] for p in world]
    ys = [p[1] for p in world]
    return (min(xs), min(ys), max(xs), max(ys))


def pads_with_drill(fp):
    out = []
    at = child(fp, "at")
    base = pt(at)
    ang = nums(at)[2] if len(nums(at)) > 2 else 0.0
    for pad in children(fp, "pad"):
        drill = child(pad, "drill")
        if drill is None:
            continue
        pat = child(pad, "at")
        centre = add(base, rot(pt(pat), ang))
        dvals = nums(drill)
        dia = dvals[0] if dvals else None
        out.append((pad[1] if len(pad) > 1 else "?", centre, dia))
    return out


def all_pads(fp):
    out = []
    at = child(fp, "at")
    base = pt(at)
    ang = nums(at)[2] if len(nums(at)) > 2 else 0.0
    for pad in children(fp, "pad"):
        pat = child(pad, "at")
        if pat is None:
            continue
        out.append((str(pad[1]) if len(pad) > 1 else "?", add(base, rot(pt(pat), ang))))
    return out


def rect_dist(pt_xy, rect):
    x, y = pt_xy
    minx, miny, maxx, maxy = rect
    dx = max(minx - x, 0, x - maxx)
    dy = max(miny - y, 0, y - maxy)
    return math.hypot(dx, dy)


def rect_gap(a, b):
    dx = max(b[0] - a[2], a[0] - b[2], 0)
    dy = max(b[1] - a[3], a[1] - b[3], 0)
    if dx == 0 and dy == 0:
        return 0.0
    return math.hypot(dx, dy)


def main(path):
    text = open(path).read()
    board = parse(tokenize(text))

    # Outline bbox from Edge.Cuts graphics at board level.
    xs, ys = [], []
    for el in board[1:]:
        if not isinstance(el, list) or tag(el) not in ("gr_line", "gr_rect", "gr_circle", "gr_arc", "gr_poly"):
            continue
        lay = child(el, "layer")
        if not lay or "Edge.Cuts" not in lay[1]:
            continue
        for nm in ("start", "end", "center", "mid"):
            c = child(el, nm)
            if c is not None:
                p = pt(c)
                xs.append(p[0]); ys.append(p[1])
        if tag(el) == "gr_circle":
            r = nums(child(el, "radius"))[0]
            c = pt(child(el, "center"))
            xs += [c[0] - r, c[0] + r]; ys += [c[1] - r, c[1] + r]
    ox0, ox1, oy0, oy1 = min(xs), max(xs), min(ys), max(ys)
    print(f"Outline (Edge.Cuts): x {ox0:.3f}..{ox1:.3f} (w {ox1-ox0:.3f}), "
          f"y {oy0:.3f}..{oy1:.3f} (h {oy1-oy0:.3f})")

    fps = {}
    extents = {}
    for fp in children(board, "footprint"):
        ref = fp_ref(fp)
        fps[ref] = fp
        extents[ref] = footprint_extent(fp)

    HEAD_R = 2.25  # M2.5 pan/socket head max dia 4.5 mm assumed
    for href in ("H2", "H3"):
        fp = fps[href]
        for num, centre, dia in pads_with_drill(fp):
            rx, ry = centre[0] - ox0, centre[1] - oy0
            print(f"{href} pad {num}: drill dia {dia} mm, centre rel. top-left "
                  f"({rx:.2f}, {ry:.2f}) board ({centre[0]:.2f}, {centre[1]:.2f})")
            for side in ("F.Cu", "B.Cu"):
                near = []
                for ref, ext in extents.items():
                    if ref == href or ext is None:
                        continue
                    if side not in fp_layer(fps[ref]):
                        continue
                    near.append((rect_dist(centre, ext), ref))
                near.sort()
                if not near:
                    print(f"  {side}: no footprints on this side")
                    continue
                d, ref = near[0]
                print(f"  {side}: nearest part {ref} courtyard edge {d:.2f} mm from centre; "
                      f"screw-head (r {HEAD_R}) gap {d - HEAD_R:.2f} mm")

    for ref in ("J1", "J3", "J5", "J4", "SW1"):
        fp = fps.get(ref)
        if fp is None:
            print(f"{ref}: NOT FOUND")
            continue
        ext = extents[ref]
        pads = all_pads(fp)
        near = []
        for other, oext in extents.items():
            if other == ref or oext is None or ext is None:
                continue
            near.append((rect_gap(ext, oext), other))
        near.sort()
        print(f"{ref} ({fp[1]}): courtyard x {ext[0]:.2f}..{ext[2]:.2f} y {ext[1]:.2f}..{ext[3]:.2f}; "
              f"overhang left {ox0-ext[0]:.2f} top {oy0-ext[1]:.2f} right {ext[2]-ox1:.2f} bottom {ext[3]-oy1:.2f} mm; "
              f"nearest neighbour {near[0][1]} gap {near[0][0]:.2f} mm"
              + (f", second {near[1][1]} {near[1][0]:.2f} mm" if len(near) > 1 else ""))
        if ref == "J5":
            xs5 = sorted(p[0] for _, p in pads)
            ys5 = sorted(p[1] for _, p in pads)
            print(f"  J5 pads: x span {xs5[0]:.2f}..{xs5[-1]:.2f} ({xs5[-1]-xs5[0]:.2f} mm), "
                  f"row y {ys5[0]:.2f} ({ys5[0]-oy0:.2f} mm from top edge)")

    # Insertion corridors: the rectangle from the board edge to the
    # connector front must contain no other part (the plug travels there).
    for ref in ("J1", "J3"):
        ext = extents[ref]
        pads = all_pads(fps[ref])
        pad_west = min(p[0] for _, p in pads)
        corridor = (ox0, ext[1], ext[0], ext[3])
        intruders = [o for o, e in extents.items()
                     if o != ref and e is not None
                     and not (e[2] < corridor[0] or e[0] > corridor[2]
                              or e[3] < corridor[1] or e[1] > corridor[3])]
        print(f"{ref}: pad centres x={pad_west:.2f} ({pad_west-ox0:.2f} mm from left edge), "
              f"insertion corridor x {ox0:.2f}..{ext[0]:.2f} intruders: {intruders or 'none'}")
    pads5 = all_pads(fps["J5"])
    row_y = pads5[0][1][1]
    print(f"J5: socket strip (2.54 wide on the row) top edge {row_y-1.27:.2f} = "
          f"{row_y-1.27-oy0:.2f} mm inside the top outline edge")

    # J4 <-> SW1 specifically, and SW1 actuator clearance.
    if "J4" in fps and "SW1" in fps:
        print(f"J4-SW1 courtyard gap: {rect_gap(extents['J4'], extents['SW1']):.2f} mm")
        sw = fps["SW1"]
        at = child(sw, "at")
        cen = pt(at)
        near = []
        for ref, ext in extents.items():
            if ref == "SW1" or ext is None:
                continue
            if extents["SW1"] is None:
                continue
            near.append((rect_dist(cen, ext), ref))
        near.sort()
        print(f"SW1 centre ({cen[0]:.2f}, {cen[1]:.2f}): nearest part {near[0][1]} edge "
              f"{near[0][0]:.2f} mm from centre (finger disc r=6 mm gap {near[0][0]-6.0:.2f} mm)")


if __name__ == "__main__":
    main(sys.argv[1])
