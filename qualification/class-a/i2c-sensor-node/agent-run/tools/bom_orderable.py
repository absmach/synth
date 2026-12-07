#!/usr/bin/env python3
"""bom_orderable.py <bom.csv> <sourcing.csv> <out.csv>

Join the exported per-reference BOM with the sourcing table and write one
orderable line per reference. A part with no sourced MPN is marked
`needs sourcing` rather than guessed; mounting holes and test points are
marked `mechanical` and are not assembled.
"""
import csv, re, sys

bom_path, sourcing_path, out_path = sys.argv[1:4]
sourcing = list(csv.DictReader(open(sourcing_path)))
by_value_fp = {(r["value"], r["footprint"]): r for r in sourcing}
by_value = {}
for r in sourcing:
    by_value.setdefault(r["value"], []).append(r)

# Registry-backed parts whose orderable identity is known but not carried in
# the per-reference BOM row. Values are from the reviewed registry/sourcing
# tables, never guessed here.
OVERRIDES = {
    "U2": {"manufacturer": "STMicroelectronics", "mpn": "STM32G030F6P6", "lcsc": "C529330"},
    "U4": {"manufacturer": "WCH", "mpn": "CH340C", "lcsc": "C84681"},
    "J5": {"manufacturer": "Harwin", "mpn": "M20-9991246", "lcsc": "C2840012"},
    "F1": {"manufacturer": "Littelfuse", "mpn": "1812L050/60MR", "lcsc": "C87383"},
    "F2": {"manufacturer": "Littelfuse", "mpn": "1812L050/60MR", "lcsc": "C87383"},
    "D16": {"manufacturer": "Hubei KENTO", "mpn": "KT-0603Y", "lcsc": "C2287"},
}
MECHANICAL = ("H1", "H2", "H3", "H4", "TP1", "TP2", "TP3", "TP4", "TP5", "TP6", "TP7", "TP8", "TP9")

def short_footprint(fp):
    name = fp.split(":")[-1]
    m = re.match(r"^(?:R|C|LED|Fuse)_(0402|0603|0805|1206|1210)", name)
    if m:
        return m.group(1)
    for pattern, repl in [
        (r"^CP_EIA-(\d+)", r"\1"), (r"^D_SOD-123", "SOD-123"),
        (r"CFP3_SOD-123W", "SOD-123W"), (r"^SOT-(\d+)", r"SOT-\1"),
        (r"^TSSOP-(\d+)", r"TSSOP-\1"), (r"^SOIC-(\d+)", r"SOIC-\1"),
        (r"^Bosch_LGA-(\d+)", r"LGA-\1"), (r"USB_C", "USB-C"),
        (r"JST_XH", "JST-XH"), (r"JST_PH", "JST-PH"),
        (r"PinHeader_(1x\d+)", r"PinHeader-\1"), (r"SW_SPST", "PTS645"),
        (r"^Fuse_(\d{4})_\d{4}Metric", r"\1"),
    ]:
        if re.search(pattern, name):
            return re.sub(pattern, repl, name)
    return name

rows = []
for b in csv.DictReader(open(bom_path)):
    ref, value, fp = b["refdes"], b["value"], b["kicad_footprint"]
    short = fp.split(":")[-1]
    src = by_value_fp.get((value, short))
    if src is None and len(by_value.get(value, [])) == 1:
        src = by_value[value][0]
    src = src or {}
    mpn = b.get("mpn") or src.get("mpn", "")
    lcsc = b.get("lcsc_pn") or (src.get("order_number", "") if src.get("distributor") == "LCSC" else "")
    manufacturer = src.get("manufacturer", "")
    rating = src.get("rating", "") or b.get("power", "")
    datasheet = src.get("datasheet", "")
    override = OVERRIDES.get(ref)
    if override:
        manufacturer = override["manufacturer"]
        mpn = override["mpn"]
        lcsc = override["lcsc"]
    if ref in MECHANICAL:
        status = "mechanical"
    elif mpn or lcsc:
        status = "sourced"
    else:
        status = "needs sourcing"
    rows.append({
        "Designator": ref, "Value": value, "Footprint": fp,
        "Package": short_footprint(fp), "Manufacturer": manufacturer,
        "MPN": mpn, "LCSC": lcsc, "Rating": rating,
        "Datasheet": datasheet, "Qty": "1", "Status": status,
    })

with open(out_path, "w", newline="") as f:
    w = csv.DictWriter(f, fieldnames=list(rows[0]))
    w.writeheader()
    w.writerows(rows)
print(f"{len(rows)} orderable rows, {sum(1 for r in rows if r['Status']=='needs sourcing')} need sourcing, "
      f"{sum(1 for r in rows if r['Status']=='mechanical')} mechanical")
