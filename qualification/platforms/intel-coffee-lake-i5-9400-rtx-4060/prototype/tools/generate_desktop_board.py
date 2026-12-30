#!/usr/bin/env python3
"""Generate the prototype Tier-2 packages and Synth source for one mATX board.

The LGA socket's active logical contacts are an agent-authored prototype map;
the package geometry is a visual approximation. The B360 active ball numbers
come from the checked-in Intel 300-series PCH-H ballout TSV. Unmodeled contact
positions are F.Fab artwork only so they do not become phantom copper pads.
"""
from __future__ import annotations

import csv
import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent
PLATFORM = ROOT.parent
USER_ROOT = PLATFORM / "user-registry" / "prototype"
REG = USER_ROOT / "parts"
FP_ROOT = REG / "footprints"
FP_LIB = "DesktopProto"


def slug(text: str) -> str:
    out = re.sub(r"[^A-Za-z0-9]+", "_", text).strip("_")
    return out or "pin"


def write_profile(pid: str, kind: str, description: str, footprint: str,
                  width: float, height: float, active: list[tuple[str, str, str]],
                  physical_pads: list[str], mpn: str = "", *,
                  edge_mount: bool = False, mating_face: str | None = None) -> None:
    used = {number for _, number, _ in active}
    lines = [
        f'id = "{pid}"', f'kind = "{kind}"', 'version = 1',
        'lifecycle = "active"', f'description = "{description}"',
        f'kicad_footprint = "{FP_LIB}:{footprint}"',
        f'mpn = "{mpn}"' if mpn else 'mpn = "PROTOTYPE"',
        '', '[footprint_dimensions]', f'width_mm = {width}',
        f'height_mm = {height}',
        *([f'edge_mount = {str(edge_mount).lower()}'] if kind in {'connector', 'jack'} else []),
        *([f'mating_face = "{mating_face}"'] if mating_face else []),
        'courtyard_margin_mm = 0.5', '',
        '[provenance]', 'source = "authored"',
        'generator = "generate_desktop_board.py"',
        'license = "NOASSERTION"', 'reviewed_by = ""',
        'datasheet_revision = "prototype; not manufacturing-qualified"',
        '',
    ]
    for name, number, etype in active:
        caps = []
        if name.endswith("CS0N") or name.endswith("CS0"):
            caps = ['capabilities = ["spi_cs"]']
        elif name.endswith("CLK") and name.startswith("SPI"):
            caps = ['capabilities = ["spi_sck"]']
        elif name.endswith("MOSI") or name.endswith("IO0"):
            caps = ['capabilities = ["spi_mosi"]']
        elif name.endswith("MISO") or name.endswith("IO1"):
            caps = ['capabilities = ["spi_miso"]']
        elif name.endswith("IO2") or name.endswith("IO3"):
            caps = ['capabilities = ["spi_mosi", "spi_miso"]']
        elif name.startswith("IGD_DDI") and name.endswith("P"):
            caps = ['capabilities = ["diff_pair_positive"]']
        elif name.startswith("IGD_DDI") and name.endswith("N"):
            caps = ['capabilities = ["diff_pair_negative"]']
        elif name == "IGD_DDC_SCL":
            caps = ['capabilities = ["i2c_scl"]']
        elif name == "IGD_DDC_SDA":
            caps = ['capabilities = ["i2c_sda"]']
        pin_voltage = ['voltage_max_v = 3.3'] if name in {"IGD_DDC_SCL", "IGD_DDC_SDA"} else []
        lines.extend([
            '[[pins]]', f'name = "{name}"', f'number = "{number}"',
            f'electrical_type = "{etype}"', *caps, *pin_voltage, 'required = false', '',
        ])
    for number in physical_pads:
        if number in used:
            continue
        lines.extend([
            '[[pins]]', f'name = "footprint_{slug(number)}"',
            f'number = "{number}"', 'electrical_type = "passive"',
            'required = false', 'footprint_only = true', '',
        ])
    (REG / f"{pid}.synth.toml").write_text("\n".join(lines))


def footprint_text(name: str, width: float, height: float,
                   pads: list[tuple[str, float, float, float, float, str]],
                   artwork_positions: list[tuple[float, float, float]] | None = None) -> str:
    half_w, half_h = width / 2, height / 2
    x0, x1 = -half_w, half_w
    y0, y1 = -half_h, half_h
    rows = [
        f'(footprint "{name}" (version 20240108) (generator "pcbnew")',
        '  (layer "F.Cu") (attr smd)',
        '  (fp_text reference "REF**" (at 0 -1) (layer "F.Fab") (effects (font (size 1 1) (thickness 0.15))))',
        '  (fp_text value "PROTO" (at 0 1) (layer "F.Fab") (effects (font (size 1 1) (thickness 0.15))))',
        f'  (fp_rect (start {x0:.4f} {y0:.4f}) (end {x1:.4f} {y1:.4f}) (stroke (width 0.15) (type default)) (fill none) (layer "F.Fab"))',
        f'  (fp_rect (start {x0-0.5:.4f} {y0-0.5:.4f}) (end {x1+0.5:.4f} {y1+0.5:.4f}) (stroke (width 0.05) (type default)) (fill none) (layer "F.CrtYd"))',
    ]
    for number, x, y, sx, sy, shape in pads:
        rows.append(
            f'  (pad "{number}" smd {shape} (at {x:.4f} {y:.4f}) '
            f'(size {sx:.4f} {sy:.4f}) (layers "F.Cu" "F.Paste" "F.Mask"))'
        )
    for x, y, radius in artwork_positions or []:
        rows.append(
            f'  (fp_circle (center {x:.4f} {y:.4f}) '
            f'(end {x + radius:.4f} {y:.4f}) '
            '(stroke (width 0.03) (type default)) (fill none) (layer "F.Fab"))'
        )
    # Do not attach invented bodies to prototype footprints. The release PCB
    # adds only reviewed KiCad/vendor models whose package and connector match.
    rows.append(")")
    return "\n".join(rows) + "\n"


def save_fp(name: str, text: str) -> None:
    lib = FP_ROOT / f"{FP_LIB}.pretty"
    lib.mkdir(parents=True, exist_ok=True)
    (lib / f"{name}.kicad_mod").write_text(text)


def pin_array(rows: int, cols: int, pitch_x: float, pitch_y: float,
              sx: float, sy: float, prefix: str) -> list[tuple[str, float, float, float, float, str]]:
    pads = []
    for row in range(rows):
        for col in range(cols):
            number = f"{prefix}{row*cols+col+1}"
            x = (col - (cols - 1) / 2) * pitch_x
            y = (row - (rows - 1) / 2) * pitch_y
            pads.append((number, x, y, sx, sy, "rect"))
    return pads


def active_pins(names: list[str], start: int = 1,
                etype: str = "bidirectional") -> list[tuple[str, str, str]]:
    return [(name, str(start + i), etype) for i, name in enumerate(names)]


def main() -> None:
    REG.mkdir(parents=True, exist_ok=True)
    (FP_ROOT / f"{FP_LIB}.pretty").mkdir(parents=True, exist_ok=True)

    # Agent-authored logical contact map for board-level topology. Contacts
    # are assigned to functions by region; this is not Intel's private land map.
    cpu_names = []
    for lane in range(16):
        cpu_names.extend([f"PEG{lane}_TXP", f"PEG{lane}_TXN", f"PEG{lane}_RXP", f"PEG{lane}_RXN"])
    for lane in range(1):
        cpu_names.extend([f"DMI{lane}_TXP", f"DMI{lane}_TXN", f"DMI{lane}_RXP", f"DMI{lane}_RXN"])
    for ch in ("A", "B"):
        cpu_names.extend(f"DDR{ch}_DQ{i}" for i in range(64))
        for byte in range(8):
            cpu_names.extend([f"DDR{ch}_DQS{byte}P", f"DDR{ch}_DQS{byte}N"])
        cpu_names.extend(f"DDR{ch}_A{i}" for i in range(17))
        cpu_names.extend([f"DDR{ch}_BA0", f"DDR{ch}_BA1", f"DDR{ch}_BG0", f"DDR{ch}_ACTN"])
        for sig in ("CKP", "CKN", "CKE", "CSN", "ODT", "RESETN", "ALERTN", "PARITY"):
            cpu_names.append(f"DDR{ch}_{sig}")
    cpu_names += [
        "CPU_VCORE", "CPU_VCCGT", "CPU_VCCSA", "CPU_VCCIO", "CPU_VDDQ",
        "CPU_GND", "CPU_RESETN", "CPU_PWRGD", "CPU_CLKP", "CPU_CLKN",
        "SVID_CLK", "SVID_DATA", "THERMTRIPN", "PROCHOTN", "CPU_FAN_PWM",
        "CPU_FAN_TACH", "CPU_SMB_CLK", "CPU_SMB_DATA",
    ]
    # The i5-9400's integrated UHD 630 graphics exposes four display pairs.
    # These are explicit prototype contacts because the board-level contact
    # numbering is not Intel's socket land map; the pair endpoints and HDMI
    # support signals remain visible in the electrical graph.
    display_names = [
        "IGD_DDI0_D2P", "IGD_DDI0_D2N", "IGD_DDI0_D1P", "IGD_DDI0_D1N",
        "IGD_DDI0_D0P", "IGD_DDI0_D0N", "IGD_DDI0_CLKP", "IGD_DDI0_CLKN",
        "IGD_DDC_SCL", "IGD_DDC_SDA", "IGD_HPD",
    ]
    cpu_names += display_names
    def cpu_electrical_type(name: str) -> str:
        if name in {"CPU_VCORE", "CPU_VCCGT", "CPU_VCCSA", "CPU_VCCIO", "CPU_VDDQ", "CPU_GND"}:
            return "power_input"
        if name.startswith("IGD_DDI") and name.endswith("P"):
            return "differential_positive"
        if name.startswith("IGD_DDI") and name.endswith("N"):
            return "differential_negative"
        if name.startswith("IGD_DDC_") or name == "IGD_HPD":
            return "bidirectional"
        if name in {"CPU_RESETN", "CPU_PWRGD", "CPU_CLKP", "CPU_CLKN", "THERMTRIPN", "PROCHOTN"}:
            return "input"
        return "bidirectional"
    cpu_active = [(name, str(i+1), cpu_electrical_type(name)) for i, name in enumerate(cpu_names)]
    cpu_pad_count = 1151
    cpu_pad_nums = [n for _, n, _ in cpu_active] + [f"F{i}" for i in range(1, cpu_pad_count-len(cpu_active)+1)]
    # Approximate Coffee Lake socket contact field: 41 x 41 at 0.9144 mm,
    # with a central contact-free area, trimmed to 1,151 lands.
    grid = []
    for row in range(41):
        for col in range(41):
            if 9 <= row <= 31 and 9 <= col <= 31:
                continue
            grid.append((row, col))
    grid = grid[:cpu_pad_count]
    # Spread the prototype's active logical contacts across the socket field.
    # Putting all 300 active pins in the first rows creates an artificial
    # escape wall that is not a plausible LGA land assignment and is hostile to
    # routing. The active numbering remains synthetic, but this even sampling
    # gives the router realistic perimeter and interior breakout opportunities.
    # Preserve every existing active-pad coordinate so a new display port
    # cannot invalidate the already-qualified CPU escape copper. Add new
    # DDI/DDC contacts in previously unused left-edge socket positions.
    legacy_count = len(cpu_active) - len(display_names)
    active_count = len(cpu_active)
    active_indices = {
        round(i * (len(grid) - 1) / max(1, legacy_count - 1))
        for i in range(legacy_count)
    }
    remaining_indices = [i for i in range(len(grid)) if i not in active_indices]
    display_indices = sorted(
        remaining_indices,
        key=lambda i: (abs(grid[i][1] - 3), abs(grid[i][0] - 20), i),
    )[:len(display_names)]
    active_order = sorted(active_indices) + display_indices
    used_indices = set(active_order)
    distributed_grid = [grid[i] for i in active_order]
    distributed_grid.extend(grid[i] for i in range(len(grid)) if i not in used_indices)
    cpu_pads = []
    cpu_artwork = []
    for index, (row, col) in enumerate(distributed_grid):
        x = (col - 20) * 0.9144
        y = (row - 20) * 0.9144
        if index < active_count:
            number = cpu_pad_nums[index]
            cpu_pads.append((number, x, y, 0.52, 0.52, "roundrect"))
        else:
            cpu_artwork.append((x, y, 0.18))
    save_fp("LGA1151_Concept_37p5mm", footprint_text(
        "LGA1151_Concept_37p5mm", 37.5, 37.5, cpu_pads, cpu_artwork
    ))
    write_profile("intel_i5_9400_lga1151_prototype", "processor",
                  "Intel Core i5-9400 board-level prototype; active contact numbering is synthetic, socket geometry approximate, not manufacturing-qualified.",
                  "LGA1151_Concept_37p5mm", 37.5, 37.5, cpu_active, [],
                  "CM8068403875504 / SRELV")

    # B360 active signal subset retains exact signal-to-ball IDs from the
    # checked-in Intel Table 11-1 TSV; all other balls are physical-only.
    tsv = PLATFORM / "source-data" / "intel-300-series-pch-h-ballout.tsv"
    pch_rows: list[tuple[str, str, str]] = []
    # Keep the Intel signal spelling as the logical pin name. PCIe lanes are
    # numbered from 1 in this PCH ballout; the board-level aliases below are
    # numbered from 0 for compact loops. Each alias still retains the source
    # ball number in the profile description comment and package pad number.
    with tsv.open() as f:
        for row in csv.DictReader((line for line in f if not line.startswith("#")), delimiter="\t"):
            signal, ball = row["signal_name"], row["ball"]
            first = signal.split(" / ")[0].strip()
            if (re.match(r"DMI[0-3]_(TX|RX)[PN]$", first)
                    or re.match(r"PCIE(5|[1-4])_(TX|RX)[PN]$", first)
                    or first in {"SPI0_CS0#", "SPI0_CLK", "SPI0_MOSI", "SPI0_MISO", "SPI0_IO2", "SPI0_IO3"}
                    or re.match(r"USB2[PN]_(?:[1-9]|1[0-4])$", first)
                    or re.match(r"USB31_[1-6]_(?:RX|TX)[PN]$", first)
                    or first in {"HDA_BCLK", "HDA_RST#", "HDA_SDIO", "HDA_SDI1", "HDA_SDO", "HDA_SYNC"}
                    or first in {"PLTRST_CPU#", "CLKOUT_CPUPCIBCLK_P", "CLKOUT_CPUPCIBCLK_N"}
                    or (first == "VSS" and ball == "A2")
                    or (first.startswith("VCC") and ball in {"AA22", "BE48", "BC49"})):
                nm = first.replace("#", "N")
                if first == "VCCPRIM_1P05": nm = "VCC"
                if first == "VCCDSW_3P3": nm = "VCCIO"
                et = "power_input" if first.startswith("VCC") or first == "VSS" else "bidirectional"
                pch_rows.append((nm, ball, et))
            # SATA functions share BGA lands with the corresponding PCIe
            # lanes. Retain the SATA mux name on the shared physical ball.
            for alternative in signal.split(" / ")[1:]:
                alternative = alternative.strip()
                if re.match(r"SATA[0-5][A-Z]?_(TX|RX)[PN]$", alternative):
                    pch_rows.append((alternative, ball, "bidirectional"))
    # Only one representative VCC, VCCIO, VCCRTC and 12 grounds are active;
    # the footprint still carries the full sourced 645-ball geometry.
    pch_rows = [p for p in pch_rows if p[0] not in {"VCC", "VCCIO", "VCCRTC"}
                or (p[0] == "VCC" and p[1] == "AA22")
                or (p[0] == "VCCIO" and p[1] == "BE48")
                or (p[0] == "VCCRTC" and p[1] == "BC49")]
    ball_map = []
    all_balls = []
    with tsv.open() as f:
        for row in csv.DictReader((line for line in f if not line.startswith("#")), delimiter="\t"):
            all_balls.append(row["ball"])
    # Select the exact bus balls plus representative power contacts; avoid
    # duplicate VSS/VCC symbol pins. Unmodeled package positions are artwork.
    active_by_ball = {ball: (name, ball, et) for name, ball, et in pch_rows}
    pch_active = list(active_by_ball.values())
    pch_nums = all_balls
    # Coordinates follow the sourced row/column identifiers at a prototype
    # 0.65 mm pitch. The full outline is sized from the observed coordinate span.
    letters = sorted({re.fullmatch(r"([A-Z]+)(\d+)", b).group(1) for b in all_balls})
    def row_index(label: str) -> int:
        value = 0
        for ch in label:
            value = value * 26 + ord(ch) - 64
        return value
    row_ids = sorted({r for r, _ in ((re.fullmatch(r"([A-Z]+)(\d+)", b).group(1), int(re.fullmatch(r"([A-Z]+)(\d+)", b).group(2))) for b in all_balls)}, key=row_index)
    col_ids = sorted({int(re.fullmatch(r"([A-Z]+)(\d+)", b).group(2)) for b in all_balls})
    rmap = {r: i for i, r in enumerate(row_ids)}; cmap = {c: i for i, c in enumerate(col_ids)}
    bga_w, bga_h = max(20.0, (len(col_ids)-1)*0.65+1.0), max(20.0, (len(row_ids)-1)*0.65+1.0)
    active_map = {ball: name for name, ball, _ in pch_active}
    bga_pads = []
    bga_artwork = []
    for ball in all_balls:
        m = re.fullmatch(r"([A-Z]+)(\d+)", ball); row, col = m.group(1), int(m.group(2))
        x = (cmap[col] - (len(col_ids)-1)/2)*0.65
        y = (rmap[row] - (len(row_ids)-1)/2)*0.65
        if ball in active_map:
            bga_pads.append((ball, x, y, 0.34, 0.34, "roundrect"))
        else:
            bga_artwork.append((x, y, 0.10))
    save_fp("B360_FCBGA645_Prototype", footprint_text(
        "B360_FCBGA645_Prototype", bga_w, bga_h, bga_pads, bga_artwork
    ))
    write_profile("intel_b360_pch_prototype", "ic",
                  "Intel B360 PCH prototype with source-backed active ball names and ball IDs; unmodeled positions are F.Fab-only; package pitch/outline are approximate.",
                  "B360_FCBGA645_Prototype", bga_w, bga_h, pch_active, [],
                  "FH82B360")

    # Connector profiles and footprints use standard electrical pin counts
    # and board-level contact geometry, but are explicitly prototype packages.
    dimm_names = []
    for i in range(64): dimm_names.append(f"DQ{i}")
    for i in range(8): dimm_names += [f"DQS{i}P", f"DQS{i}N"]
    dimm_names += [f"A{i}" for i in range(17)] + ["BA0", "BA1", "BG0", "ACTN", "CKP", "CKN", "CKE", "CSN", "ODT", "RESETN", "ALERTN", "PARITY", "VREFCA", "VREFDQ", "VDD", "GND"]
    dimm_active = active_pins(dimm_names, etype="passive")
    dimm_all = [str(i) for i in range(1, 289)]
    dimm_pads = []
    for row in range(2):
        for col in range(144):
            idx = row*144+col+1
            dimm_pads.append((str(idx), (col-71.5)*0.9, (row-0.5)*3.8, 0.42, 1.65, "roundrect"))
    save_fp("DDR4_UDIMM_288_Concept", footprint_text("DDR4_UDIMM_288_Concept", 132, 9.0, dimm_pads))
    write_profile("ddr4_udimm_288_prototype", "connector", "288-contact DDR4 UDIMM socket prototype with 64-bit channel interface; only mapped interface contacts are symbol pins.", "DDR4_UDIMM_288_Concept", 132, 9.0, dimm_active, dimm_all)

    pcie_names = []
    for lane in range(16): pcie_names += [f"RX{lane}P", f"RX{lane}N", f"TX{lane}P", f"TX{lane}N"]
    pcie_names += ["REFCLKP", "REFCLKN", "PERSTN", "CLKREQN", "WAKE_N", "PWR12", "PWR3V3", "GND"]
    pcie_active = active_pins(pcie_names, etype="passive")
    pcie_all = [str(i) for i in range(1, 165)]
    pcie_pads = []
    for row in range(2):
        for col in range(82): pcie_pads.append((str(row*82+col+1), (col-40.5), (row-0.5)*2.54, 0.62, 1.6, "roundrect"))
    save_fp("PCIe_x16_164_Prototype", footprint_text("PCIe_x16_164_Prototype", 88, 10, pcie_pads))
    write_profile("pcie_x16_slot_prototype", "connector", "164-contact PCIe x16 graphics slot prototype; lane and sideband symbols match the board-level graph.", "PCIe_x16_164_Prototype", 88, 10, pcie_active, pcie_all)

    m2_names = [f"RX{i}{p}" for i in range(4) for p in ("P", "N")] + [f"TX{i}{p}" for i in range(4) for p in ("P", "N")] + ["REFCLKP", "REFCLKN", "PERSTN", "CLKREQN", "PEWAKE", "P3V3", "GND"]
    m2_active = active_pins(m2_names, etype="passive")
    m2_all = [str(i) for i in range(1, 76)]
    m2_pads = []
    for row in range(2):
        for col in range(37): m2_pads.append((str(row*37+col+1), (col-18)*0.5, (row-0.5)*1.5, 0.28, 0.9, "roundrect"))
    m2_pads.append(("75", 12, 0, 0.28, 0.9, "roundrect"))
    save_fp("M2_KeyM_75_Prototype", footprint_text("M2_KeyM_75_Prototype", 30, 5, m2_pads))
    write_profile("m2_key_m_nvme_prototype", "connector", "75-contact M.2 Key-M NVMe socket prototype; 4-lane PCIe and sideband map is represented.", "M2_KeyM_75_Prototype", 30, 5, m2_active, m2_all)

    # Four SATA data connectors, ATX24 and EPS8 have all pins in the graph.
    sata = [(f"p{i}", str(i), "passive") for i in range(1, 8)]
    sata_pads = [(str(i), (i-4)*1.27, 0, 0.7, 2.2, "roundrect") for i in range(1, 8)]
    save_fp("SATA_7_Prototype", footprint_text("SATA_7_Prototype", 10, 5, sata_pads))
    write_profile("sata_7pin_prototype", "connector", "7-contact SATA data receptacle prototype", "SATA_7_Prototype", 10, 5, sata, [str(i) for i in range(1, 8)])

    atx = [(f"p{i}", str(i), "passive") for i in range(1, 25)]
    atx_pads = [(str(i), ((i-1)%12-5.5)*4.2, ((i-1)//12-0.5)*4.2, 2.2, 2.2, "circle") for i in range(1, 25)]
    save_fp("ATX_24_Prototype", footprint_text("ATX_24_Prototype", 50, 12, atx_pads))
    write_profile("atx_24pin_prototype", "connector", "24-contact ATX desktop PSU connector prototype", "ATX_24_Prototype", 50, 12, atx, [str(i) for i in range(1, 25)])
    eps = [(f"p{i}", str(i), "passive") for i in range(1, 9)]
    eps_pads = [(str(i), ((i-1)%4-1.5)*4.2, ((i-1)//4-0.5)*4.2, 2.2, 2.2, "circle") for i in range(1, 9)]
    save_fp("EPS12V_8_Prototype", footprint_text("EPS12V_8_Prototype", 18, 12, eps_pads))
    write_profile("eps12v_8pin_prototype", "connector", "8-contact CPU EPS12V PSU connector prototype", "EPS12V_8_Prototype", 18, 12, eps, [str(i) for i in range(1, 9)])

    # A conceptual 6-phase CPU regulator and clock generator are distinct
    # motherboard functions; no vintage AVR/SRAM/ISA glue remains.
    vrm = [(n, str(i), t) for i, (n, t) in enumerate([
        ("VIN12", "power_input"), ("GND", "power_input"), ("VCORE", "power_output"),
        ("FB_VCORE", "input"),
        ("VCCGT", "power_output"), ("VCCSA", "power_output"), ("VCCIO", "power_output"),
        ("VDDQ", "power_output"), ("SVIDCLK", "bidirectional"), ("SVIDDATA", "bidirectional"),
        ("ENABLE", "input"), ("PGOOD", "output"),
        *[(f"PWM{i}", "output") for i in range(1, 7)]], 1)]
    vrm_pads = pin_array(3, 6, 2.0, 2.0, 0.8, 0.8, "")
    vrm_pads = [(str(i+1), x, y, sx, sy, shape) for i, (_, x, y, sx, sy, shape) in enumerate(vrm_pads)]
    save_fp("CPU_VRM_6Phase_Prototype", footprint_text("CPU_VRM_6Phase_Prototype", 13, 9, vrm_pads))
    write_profile("cpu_vrm_6phase_prototype", "ic", "Six-phase desktop CPU voltage controller topology model with SVID and six PWM outputs; power stages and compensation are prototype-level.", "CPU_VRM_6Phase_Prototype", 13, 9, vrm, [str(i) for i in range(1, len(vrm)+1)])
    stage_pins = [("VIN", "1", "power_input"), ("GND", "2", "power_input"),
                  ("VCC", "3", "power_input"), ("PWM", "4", "input"),
                  ("BOOT", "5", "passive"), ("SW", "6", "power_output")]
    stage_pads = pin_array(1, 6, 1.5, 0, 0.75, 0.75, "")
    stage_pads = [(str(i+1), x, y, sx, sy, shape) for i, (_, x, y, sx, sy, shape) in enumerate(stage_pads)]
    save_fp("CPU_DrMOS_Prototype", footprint_text("CPU_DrMOS_Prototype", 5, 3, stage_pads))
    write_profile("cpu_drmos_60a_prototype", "ic", "Desktop CPU multiphase integrated high/low-side MOSFET power-stage topology block; prototype pin model, not a selected or manufacturing-qualified MPN.", "CPU_DrMOS_Prototype", 5, 3, stage_pins, [str(i) for i in range(1, 7)])
    save_fp("CPU_VRM_Inductor_7x7_Prototype", footprint_text("CPU_VRM_Inductor_7x7_Prototype", 7, 7,
            [("1", -3.0, 0, 1.0, 2.0, "rect"), ("2", 3.0, 0, 1.0, 2.0, "rect")]))
    write_profile("cpu_vrm_inductor_0p22uh_30a_prototype", "inductor", "0.22 uH 30 A class desktop CPU VRM phase inductor footprint model; generic prototype electrical value.", "CPU_VRM_Inductor_7x7_Prototype", 7, 7,
                  [("p1", "1", "passive"), ("p2", "2", "passive")], ["1", "2"])
    clock_names = [("REF25", "1", "input"), ("CPUCLKP", "2", "output"), ("CPUCLKN", "3", "output"), ("PCIECLKP", "4", "output"), ("PCIECLKN", "5", "output"), ("PCHCLK", "6", "output"), ("VCC", "7", "power_input"), ("GND", "8", "power_input"), ("ENABLE", "9", "input")]
    clk_pads = pin_array(2, 5, 1.5, 1.5, 0.65, 0.65, "")
    clk_pads = [(str(i+1), x, y, sx, sy, shape) for i, (_, x, y, sx, sy, shape) in enumerate(clk_pads[:len(clock_names)])]
    save_fp("ClockGen_Prototype", footprint_text("ClockGen_Prototype", 8, 5, clk_pads))
    write_profile("desktop_clock_generator_prototype", "ic", "Agent-authored 25 MHz input / CPU and PCIe reference clock generator block; timing outputs are board-level topology placeholders.", "ClockGen_Prototype", 8, 5, clock_names, [str(i) for i in range(1, 10)])

    # Rear USB 3.1 Gen 1 and HD Audio use established KiCad footprints and
    # datasheet-backed logical pins, rather than generic placeholder bodies.
    usb3_pins = [
        ("vbus1", "1", "power_input"), ("d1_minus", "2", "bidirectional"),
        ("d1_plus", "3", "bidirectional"), ("gnd1", "4", "power_input"),
        ("tx1_minus", "5", "differential_negative"), ("tx1_plus", "6", "differential_positive"),
        ("gnd1_ss", "7", "power_input"), ("rx1_minus", "8", "differential_negative"),
        ("rx1_plus", "9", "differential_positive"), ("vbus2", "10", "power_input"),
        ("d2_minus", "11", "bidirectional"), ("d2_plus", "12", "bidirectional"),
        ("gnd2", "13", "power_input"), ("tx2_minus", "14", "differential_negative"),
        ("tx2_plus", "15", "differential_positive"), ("gnd2_ss", "16", "power_input"),
        ("rx2_minus", "17", "differential_negative"), ("rx2_plus", "18", "differential_positive"),
        ("shield", "SH", "ground_reference"),
    ]
    write_profile("usb3_a_molex_48406_0001_stacked", "connector",
                  "Molex 48406-0001 dual stacked USB 3.0 Type-A receptacle; standard USB 3.x pad map.",
                  "USB3_A_Molex_48406-0001_Horizontal_Stacked", 17.0, 23.0, usb3_pins,
                  [str(i) for i in range(1, 19)] + ["SH"] * 4, "48406-0001",
                  edge_mount=True, mating_face="top")
    audio_names = [
        ("DVDD", "1", "power_input"), ("GPIO0", "2", "bidirectional"),
        ("REGREF", "3", "power_output"), ("GPIO1", "4", "bidirectional"),
        ("SDATA_OUT", "5", "input"), ("BITCLK", "6", "input"),
        ("DVSS", "7", "power_input"), ("SDATA_IN", "8", "output"),
        ("DVDD_IO", "9", "power_input"), ("SYNC", "10", "input"),
        ("RESETN", "11", "input"), ("PC_BEEP", "12", "input"),
        ("SENSE_A", "13", "input"), ("LINE2_L", "14", "bidirectional"),
        ("LINE2_R", "15", "bidirectional"), ("MIC2_L", "16", "bidirectional"),
        ("MIC2_R", "17", "bidirectional"), ("CD_L", "18", "input"),
        ("CD_GND", "19", "input"), ("CD_R", "20", "input"),
        ("MIC1_L", "21", "bidirectional"), ("MIC1_R", "22", "bidirectional"),
        ("LINE1_L", "23", "bidirectional"), ("LINE1_R", "24", "bidirectional"),
        ("LDO_OUT1", "25", "power_output"), ("AVSS1", "26", "power_input"),
        ("VREF", "27", "power_output"), ("MIC1_VREF_L", "28", "power_output"),
        ("LDO_IN", "29", "power_input"), ("MIC2_VREF", "30", "power_output"),
        ("LINE2_VREF", "31", "power_output"), ("MIC1_VREF_R", "32", "power_output"),
        ("SENSE_C", "33", "input"), ("SENSE_B", "34", "input"),
        ("FRONT_L", "35", "bidirectional"), ("FRONT_R", "36", "bidirectional"),
        ("PIN37_VREF", "37", "power_output"), ("LDO_OUT2", "38", "bidirectional"),
        ("SURR_L", "39", "bidirectional"), ("JDREF", "40", "power_output"),
        ("SURR_R", "41", "bidirectional"), ("AVSS2", "42", "power_input"),
        ("CENTER", "43", "bidirectional"), ("LFE", "44", "bidirectional"),
        ("SIDE_L", "45", "bidirectional"), ("SIDE_R", "46", "bidirectional"),
        ("SPDIF_IN_EAPD", "47", "bidirectional"), ("SPDIF_OUT", "48", "output"),
    ]
    audio_art = [((i % 12 - 5.5) * 0.5, (i // 12 - 1.5) * 0.5, 0.08) for i in range(48)]
    audio_pads = []
    for edge in range(4):
        for pos in range(12):
            number = edge * 12 + pos + 1
            if edge == 0: x, y = -3.0 + pos * 0.5, -3.0
            elif edge == 1: x, y = 3.0, -3.0 + pos * 0.5
            elif edge == 2: x, y = 3.0 - pos * 0.5, 3.0
            else: x, y = -3.0, 3.0 - pos * 0.5
            audio_pads.append((str(number), x, y, 0.28, 0.75, "roundrect"))
    save_fp("ALC892_LQFP48_Prototype", footprint_text("ALC892_LQFP48_Prototype", 7, 7, audio_pads))
    write_profile("realtek_alc892_audio_codec", "ic",
                  "Realtek ALC892 7.1-channel HD Audio codec; 48-pin LQFP pin functions from datasheet.",
                  "ALC892_LQFP48_Prototype", 7, 7, audio_names, [str(i) for i in range(1, 49)], "ALC892-GR")
    jack_pins = [(name, number, "passive") for name, number in
                 (("tip", "T"), ("ring", "R"), ("sleeve", "S"), ("tip_sw", "TN"), ("ring_sw", "RN"))]
    for jack_id in ("cui_sj1_3525n_lineout", "cui_sj1_3525n_linein", "cui_sj1_3525n_mic"):
        write_profile(jack_id, "jack", "CUI SJ1-3525N 3.5 mm switched stereo audio jack.",
                      "Jack_3.5mm_CUI_SJ1-3525N_Horizontal", 14.0, 7.0, jack_pins,
                      ["R", "RN", "S", "T", "TN"], "SJ1-3525N",
                      edge_mount=True, mating_face="top")

    # Source design. Every modeled active contact is assigned to a net; unused
    # BGA and socket contacts are physical-only in their registry profiles.
    lines = [
        '// Single-board Intel i5-9400 / B360 MicroATX prototype.',
        '// Coffee Lake board-level CPU contact numbering is authored for this',
        "// electrical graph and is not Intel's land assignment. Do not build.",
        'board "i5_9400_b360_microatx_prototype" {', '  layers 8',
        '  outline 244mm x 244mm reason "desktop MicroATX prototype floorplan"',
        '  manufacturer "jlc-hdi"',
        '  // Eight-layer FR-4 HDI stack: outer signals, two references, and four inner signal/power layers.',
        '  // Dense LGA and QFN escapes use filled-and-capped 0.46/0.20mm vias from F.Cu to In1.Cu.',
        '  requires via_in_pad',
        '  stackup {',
        '    copper 0.035mm',
        '    insulator 0.10mm er 4.1 material "prepreg"',
        '    copper 0.0152mm',
        '    insulator 0.12mm er 4.1 material "prepreg"',
        '    copper 0.0152mm',
        '    insulator 0.18mm er 4.1 material "prepreg"',
        '    copper 0.0152mm',
        '    insulator 0.58mm er 4.6 material "core"',
        '    copper 0.0152mm',
        '    insulator 0.18mm er 4.1 material "prepreg"',
        '    copper 0.0152mm',
        '    insulator 0.12mm er 4.1 material "prepreg"',
        '    copper 0.0152mm',
        '    insulator 0.10mm er 4.1 material "prepreg"',
        '    copper 0.035mm',
        '  }',
        '  minimum { trace_width 0.10mm clearance 0.10mm via_diameter 0.46mm via_drill 0.20mm }',
        '  netclass "PROTO_SIG" { trace_width 0.10mm clearance 0.10mm via_diameter 0.46mm via_drill 0.20mm edge_rate medium }',
        '  netclass "PROTO_PWR" { trace_width 0.60mm clearance 0.10mm via_diameter 0.46mm via_drill 0.20mm edge_rate slow }',
        '  netclass "PROTO_GND" { trace_width 0.60mm clearance 0.10mm via_diameter 0.46mm via_drill 0.20mm edge_rate slow plane }',
        '  component U1: processor "intel_i5_9400_lga1151_prototype" value "Intel Core i5-9400 (prototype)" { escape { method underpad } placement_hint { region: centre priority: hard } }',
        '  component U2: ic "intel_b360_pch_prototype" value "Intel B360 PCH (prototype)" { escape { method underpad } placement_hint { region: bottom_right priority: hard } }',
        '  component J1: connector "ddr4_udimm_288_prototype" value "DDR4 UDIMM A" { escape { off } placement_hint { region: top_right priority: hard } }',
        '  component J2: connector "ddr4_udimm_288_prototype" value "DDR4 UDIMM B" { escape { off } placement_hint { region: right_edge priority: hard } }',
        '  component J3: connector "pcie_x16_slot_prototype" value "PCIe 3.0 x16 GPU slot" { placement_hint { edge: bottom priority: hard } }',
        '  component J4: connector "m2_key_m_nvme_prototype" value "M.2 Key-M NVMe" { placement_hint { near: "U2" priority: hard } }',
        '  component J5: connector "sata_7pin_prototype" value "SATA 0" { placement_hint { edge: right priority: hard } }',
        '  component J6: connector "sata_7pin_prototype" value "SATA 1" { placement_hint { edge: right priority: hard } }',
        '  component J7: connector "sata_7pin_prototype" value "SATA 2" { placement_hint { edge: right priority: hard } }',
        '  component J8: connector "sata_7pin_prototype" value "SATA 3" { placement_hint { edge: right priority: hard } }',
        '  component J9: connector "atx_24pin_prototype" value "ATX 24-pin" { placement_hint { edge: right priority: hard } }',
        '  component J10: connector "eps12v_8pin_prototype" value "CPU EPS12V 8-pin" { placement_hint { edge: top priority: hard } }',
        '  component U3: ic "cpu_vrm_6phase_prototype" value "Six-rail CPU VRM prototype" { placement_hint { near: "U1" priority: hard } }',
        '  component U4: ic "desktop_clock_generator_prototype" value "Desktop clock generator prototype" { placement_hint { near: "U1" priority: hard } }',
        '  component U5: memory "w25q128_flash" value "W25Q128JV BIOS SPI flash" { placement_hint { near: "U2" priority: hard } }',
        '  component J11: connector "header_1x4" value "CPU fan" { placement_hint { edge: top priority: soft } }',
        '  component J12: connector "header_2x10" value "Front panel and USB header" { placement_hint { edge: bottom priority: soft } }',
        '  component J13: connector "usb_a_stacked_cui_uj2_adh_th" value "Rear USB 2.0" { placement_hint { edge: left priority: hard } }',
        '  component J14: connector "hdmi_a_receptacle" value "Rear HDMI from UHD 630" { placement_hint { edge: left priority: hard } }',
        '  component J15: connector "rj45_ude_rb1_125b8g1a" value "Rear 1GbE MagJack" { placement_hint { edge: left priority: hard } }',
        '  component U6: ic "intel_i210_at" value "Intel I210-AT PCIe Gigabit Ethernet" { placement_hint { near: "J15" priority: hard } }',
        '  component U7: crystal "osc_smd_25mhz_sit8008ai_33s" value "I210 25 MHz reference oscillator" { placement_hint { near: "U6" priority: hard } }',
        '  component U8: memory "w25q128_flash" value "I210 configuration flash" { placement_hint { near: "U6" priority: hard } }',
        '  component U9: ic "pca9306_i2c_level_shifter" value "HDMI DDC 3V3-to-5V level translator" { placement_hint { near: "J14" priority: hard } }',
        '  component U10: ic "tps2561_usb_power_switch" value "TPS2561 dual USB current-limit switch" { escape { off } placement_hint { near: "J13" priority: hard } }',
        '  component J16: connector "usb3_a_molex_48406_0001_stacked" value "Rear dual USB 3.1 Gen 1 Type-A" { placement_hint { edge: left priority: hard } }',
        '  component U11: ic "realtek_alc892_audio_codec" value "Realtek ALC892 HD Audio codec" { placement_hint { near: "J17" priority: hard } }',
        '  component J17: jack "cui_sj1_3525n_lineout" value "Rear audio line-out / front speakers" { placement_hint { edge: left priority: hard } }',
        '  component J18: jack "cui_sj1_3525n_linein" value "Rear audio line-in" { placement_hint { edge: left priority: hard } }',
        '  component J19: jack "cui_sj1_3525n_mic" value "Rear microphone input" { placement_hint { edge: left priority: hard } }',
        '  component U12: ic "tps2561_usb_power_switch" value "TPS2561 dual USB3 port current-limit switch" { escape { off } placement_hint { near: "J16" priority: hard } }',
        *[f'  component U{12+i}: ic "cpu_drmos_60a_prototype" value "CPU VCORE phase {i+1} DrMOS power stage" {{ placement_hint {{ near: "U1" priority: soft }} }}' for i in range(1, 7)],
        '  component H1: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: top_left priority: hard } }',
        '  component H2: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: top_right priority: hard } }',
        '  component H3: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: bottom_left priority: hard } }',
        '  component H4: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: bottom_right priority: hard } }',
    ]
    # Add the local power integrity and reset/firmware support parts that a
    # desktop board needs. These are real 0603 registry footprints; their
    # values and rails are explicit in the source and BOM.
    support_parts = [
        ("C1", "capacitor", "c_generic_0603", "100nF CPU VCORE decoupler"),
        ("C2", "capacitor", "c_generic_0603", "100nF CPU VCCGT decoupler"),
        ("C3", "capacitor", "c_generic_0603", "100nF CPU VCCSA decoupler"),
        ("C4", "capacitor", "c_generic_0603", "100nF CPU VCCIO decoupler"),
        ("C5", "capacitor", "c_generic_0603", "100nF CPU VDDQ decoupler"),
        ("C6", "capacitor", "c_generic_0603", "1uF B360 PCH 3V3 decoupler"),
        ("C7", "capacitor", "c_generic_0603", "100nF B360 PCH VCCSA decoupler"),
        ("C8", "capacitor", "c_generic_0603", "100nF clock generator decoupler"),
        ("C9", "capacitor", "c_generic_0603", "100nF BIOS flash decoupler"),
        ("C10", "capacitor", "c_generic_0603", "1uF rear USB VBUS decoupler"),
        ("C11", "capacitor", "c_generic_0603", "10uF ATX 12V input bulk capacitor"),
        ("C12", "capacitor", "c_generic_0603", "1uF DDR4 1V2 bulk capacitor"),
        ("C13", "capacitor", "c_generic_0603", "1uF HDMI 5V local decoupling"),
        ("C14", "capacitor", "c_generic_0603", "100nF I210 3V3 decoupling"),
        ("C15", "capacitor", "c_generic_0603", "1uF I210 3V3 bulk decoupling"),
        ("C16", "capacitor", "c_generic_0603", "100nF I210 0V9 decoupling"),
        ("C17", "capacitor", "c_generic_0603", "100nF I210 1V5 decoupling"),
        ("C18", "capacitor", "c_generic_0603", "100nF I210 transformer-centre-tap bypass"),
        ("C19", "capacitor", "c_generic_0603", "100nF I210 oscillator decoupling"),
        ("C20", "capacitor", "c_generic_0603", "100nF HDMI DDC 3V3 translator bypass"),
        ("C21", "capacitor", "c_generic_0603", "100nF HDMI DDC 5V translator bypass"),
        ("C22", "capacitor", "c_generic_0603", "1uF second rear USB VBUS decoupling"),
        ("C23", "capacitor", "c_generic_0603", "1uF USB load-switch input bypass"),
        ("C24", "capacitor", "c_generic_0603", "100nF ALC892 digital bypass"),
        ("C25", "capacitor", "c_generic_0603", "100nF ALC892 analog supply bypass"),
        ("C26", "capacitor", "c_generic_0603", "10uF ALC892 LDO output capacitor"),
        ("C27", "capacitor", "c_generic_0603", "10uF ALC892 analog reference capacitor"),
        ("C28", "capacitor", "c_generic_0603", "1uF USB3 switch input bypass"),
        ("C29", "capacitor", "c_generic_0603", "1uF USB3 port 1 VBUS bypass"),
        ("C30", "capacitor", "c_generic_0603", "1uF USB3 port 2 VBUS bypass"),
        ("C31", "capacitor", "c_generic_0603", "10uF ALC892 second LDO output capacitor"),
        ("C32", "capacitor", "c_generic_0603", "10uF ALC892 regulator reference capacitor"),
        *[(f"C{32+i}", "capacitor", "c_samsung_cl31a226kahnnne", f"22uF CPU VCORE phase {i+1} output capacitor") for i in range(1, 7)],
        *[(f"C{38+i}", "capacitor", "c_generic_0603", f"100nF CPU VCORE phase {i+1} DrMOS bootstrap capacitor") for i in range(1, 7)],
        ("C45", "capacitor", "c_electrolytic_smd_8x10", "470uF CPU VRM 12V input bulk capacitor"),
        ("C46", "capacitor", "c_electrolytic_smd_8x10", "470uF CPU VRM 12V input bulk capacitor"),
        ("R1", "resistor", "r_generic_0603", "10k BIOS chip-select pull-up"),
        ("R2", "resistor", "r_generic_0603", "10k CPU reset pull-up"),
        ("R3", "resistor", "r_generic_0603", "2.2k HDMI DDC SCL pull-up"),
        ("R4", "resistor", "r_generic_0603", "2.2k HDMI DDC SDA pull-up"),
        ("R5", "resistor", "r_generic_0603", "6.04k I210 RSET reference resistor"),
        ("R6", "resistor", "r_generic_0603", "330R green RJ45 LED current limit"),
        ("R7", "resistor", "r_generic_0603", "330R amber RJ45 LED current limit"),
        ("R8", "resistor", "r_generic_0603", "2.2k HDMI DDC SCL 5V-side pull-up"),
        ("R9", "resistor", "r_generic_0603", "2.2k HDMI DDC SDA 5V-side pull-up"),
        ("R10", "resistor", "r_generic_0603", "24.9k dual USB current-limit set resistor"),
        ("R11", "resistor", "r_generic_0603", "24.9k USB3 dual-port current-limit set resistor"),
        ("L1", "inductor", "ferrite_bead_0603", "LAN transformer-centre-tap ferrite bead"),
        *[(f"L{i+2}", "inductor", "cpu_vrm_inductor_0p22uh_30a_prototype", f"0.22uH CPU VCORE phase {i+1} inductor") for i in range(6)],
    ]
    support_near = {
        **{f"C{i}": "U1" for i in range(1, 6)}, "C6": "U2.VCCIO", "C7": "U2.VCC",
        "C8": "U4.VCC", "C9": "U5.vcc", "C10": "J13.vbus1", "C11": "U3.VIN12",
        "C12": "J1.VDD", "C13": "J14.vcc_5v", "C14": "U6.VDD3p3_10",
        "C15": "U6.VDD3p3_27", "C16": "U6.VDD0p9_11", "C17": "U6.VDD1p5_47",
        "C18": "U6.CTOP", "C19": "U7.vcc", "C20": "U9.vref1", "C21": "U9.vref2",
        "C22": "J13.vbus2", "C23": "U10.IN1", "C24": "U11.DVDD", "C25": "U11.LDO_IN",
        "C26": "U11.LDO_OUT1", "C27": "U11.VREF", "C28": "U12.IN1",
        "C29": "J16.vbus1", "C30": "J16.vbus2", "C31": "U11.LDO_OUT2",
        "C32": "U11.REGREF", **{f"C{i}": "U1.CPU_VCORE" for i in range(33, 39)},
        **{f"C{i}": f"U{13 + i - 39}.BOOT" for i in range(39, 45)},
        "C45": "U3.VIN12", "C46": "U3.VIN12",
        "R1": "U5.cs", "R2": "U1.CPU_RESETN", "R3": "U9.scl1", "R4": "U9.sda1",
        "R5": "U6.RSET", "R6": "J15.led1_a", "R7": "J15.led2_a",
        "R8": "U9.scl2", "R9": "U9.sda2", "R10": "U10.ILM", "R11": "U12.ILM",
    }
    for ref, kind, part_id, value in support_parts:
        near = support_near.get(ref)
        hint = f' {{ placement_hint {{ near: "{near}" priority: hard }} }}' if near else ""
        lines.append(f'  component {ref}: {kind} "{part_id}" value "{value}"{hint}')
    for ref in ["D1", "D2", "D3", "D4", *[f"D{i}" for i in range(5, 13)]]:
        lines.append(f'  component {ref}: diode "esd_usb" value "5V low-capacitance ESD protection"')
    lines.append('  component F1: fuse "polyfuse_1r5a" value "USB port 1 resettable fuse"')
    lines.append('  component F2: fuse "polyfuse_1r5a" value "USB port 2 resettable fuse"')
    lines.append('  component F3: fuse "polyfuse_1r5a" value "USB3 port 1 resettable fuse"')
    lines.append('  component F4: fuse "polyfuse_1r5a" value "USB3 port 2 resettable fuse"')
    for ref in range(13, 25):
        lines.append(f'  component D{ref}: diode "esd_usb" value "USB3 low-capacitance ESD protection"')
    # DDR4 channels, one DIMM per channel.
    for ch, ref in (("A", "J1"), ("B", "J2")):
        for i in range(64): lines.append(f'  connect U1.DDR{ch}_DQ{i} -> {ref}.DQ{i}')
        for i in range(8):
            lines.append(f'  connect U1.DDR{ch}_DQS{i}P -> {ref}.DQS{i}P')
            lines.append(f'  connect U1.DDR{ch}_DQS{i}N -> {ref}.DQS{i}N')
        for i in range(17): lines.append(f'  connect U1.DDR{ch}_A{i} -> {ref}.A{i}')
        for sig in ("BA0", "BA1", "BG0", "ACTN", "CKP", "CKN", "CKE", "CSN", "ODT", "RESETN", "ALERTN", "PARITY"):
            lines.append(f'  connect U1.DDR{ch}_{sig} -> {ref}.{sig}')
    # CPU PEG x16. Slot TX/RX naming is from the endpoint's perspective.
    for lane in range(16):
        for pol in ("P", "N"):
            lines.append(f'  connect U1.PEG{lane}_TX{pol} -> J3.RX{lane}{pol}')
            lines.append(f'  connect U1.PEG{lane}_RX{pol} -> J3.TX{lane}{pol}')
    lines += [
        '  connect U1.CPU_CLKP -> U4.CPUCLKP', '  connect U1.CPU_CLKN -> U4.CPUCLKN',
        '  connect U2.CLKOUT_CPUPCIBCLK_P -> U4.PCHCLK', '  connect U4.PCIECLKP -> J3.REFCLKP',
        '  connect U4.PCIECLKN -> J3.REFCLKN', '  connect U1.CPU_RESETN -> J3.PERSTN',
        '  connect U1.CPU_RESETN -> U2.PLTRST_CPUN',
    ]
    # Source-backed B360 DMI lane 0, four PCH PCIe lanes to NVMe, and four
    # SATA ports selected from their alternate-function BGA ball names.
    for lane in range(1):
        for pol in ("P", "N"):
            lines.append(f'  connect U1.DMI{lane}_TX{pol} -> U2.DMI{lane}_RX{pol}')
            lines.append(f'  connect U1.DMI{lane}_RX{pol} -> U2.DMI{lane}_TX{pol}')
            lines.append(f'  connect U2.PCIE{lane+1}_TX{pol} -> J4.RX{lane}{pol}')
            lines.append(f'  connect U2.PCIE{lane+1}_RX{pol} -> J4.TX{lane}{pol}')
    for port, n in enumerate(("0A", "2", "3", "4")):
        jref = f"J{5+port}"
        for pol in ("P", "N"):
            lines.append(f'  connect U2.SATA{n}_TX{pol} -> {jref}.p{1 if pol == "P" else 2}')
            lines.append(f'  connect U2.SATA{n}_RX{pol} -> {jref}.p{3 if pol == "P" else 4}')
    # SPI flash and core platform management pins.
    lines += [
        '  connect U2.SPI0_CS0N -> U5.cs', '  connect U2.SPI0_CLK -> U5.clk',
        '  connect U2.SPI0_MOSI -> U5.io0', '  connect U2.SPI0_MISO -> U5.io1',
        '  connect U2.SPI0_IO2 -> U5.io2', '  connect U2.SPI0_IO3 -> U5.io3',
        '  connect U2.SPI0_CS0N -> R1.p1',
        '  connect U1.CPU_RESETN -> R2.p1',
        '  connect U1.SVID_CLK -> U3.SVIDCLK', '  connect U1.SVID_DATA -> U3.SVIDDATA',
        '  connect U3.PGOOD -> U1.CPU_PWRGD', '  connect U3.ENABLE -> J9.p16',
        '  connect U1.CPU_FAN_PWM -> J11.p1', '  connect U1.CPU_FAN_TACH -> J11.p2',
        '  connect U2.USB2P_1 -> J13.d1_plus', '  connect U2.USB2N_1 -> J13.d1_minus',
        '  connect U2.USB2P_8 -> J13.d2_plus', '  connect U2.USB2N_8 -> J13.d2_minus',
        '  connect U2.USB2P_2 -> J16.d1_plus', '  connect U2.USB2N_2 -> J16.d1_minus',
        '  connect U2.USB2P_3 -> J16.d2_plus', '  connect U2.USB2N_3 -> J16.d2_minus',
        '  connect U2.USB31_1_TXP -> J16.tx1_plus', '  connect U2.USB31_1_TXN -> J16.tx1_minus',
        '  connect U2.USB31_1_RXP -> J16.rx1_plus', '  connect U2.USB31_1_RXN -> J16.rx1_minus',
        '  connect U2.USB31_2_TXP -> J16.tx2_plus', '  connect U2.USB31_2_TXN -> J16.tx2_minus',
        '  connect U2.USB31_2_RXP -> J16.rx2_plus', '  connect U2.USB31_2_RXN -> J16.rx2_minus',
        '  connect U2.HDA_BCLK -> U11.BITCLK', '  connect U2.HDA_SYNC -> U11.SYNC',
        '  connect U2.HDA_SDO -> U11.SDATA_OUT', '  connect U11.SDATA_IN -> U2.HDA_SDIO',
        '  connect U2.HDA_RSTN -> U11.RESETN',
        '  connect U11.FRONT_L -> J17.tip', '  connect U11.FRONT_R -> J17.ring',
        '  connect U11.LINE1_L -> J18.tip', '  connect U11.LINE1_R -> J18.ring',
        '  connect U11.MIC1_L -> J19.tip', '  connect U11.MIC1_R -> J19.ring',
        '  connect U1.IGD_DDI0_D2P -> J14.d2_p', '  connect U1.IGD_DDI0_D2N -> J14.d2_n',
        '  connect U1.IGD_DDI0_D1P -> J14.d1_p', '  connect U1.IGD_DDI0_D1N -> J14.d1_n',
        '  connect U1.IGD_DDI0_D0P -> J14.d0_p', '  connect U1.IGD_DDI0_D0N -> J14.d0_n',
        '  connect U1.IGD_DDI0_CLKP -> J14.ck_p', '  connect U1.IGD_DDI0_CLKN -> J14.ck_n',
        '  connect U1.IGD_HPD -> J14.hpd',
        '  connect U6.PE_Tp -> U2.PCIE5_RXP', '  connect U6.PE_Tn -> U2.PCIE5_RXN',
        '  connect U6.PE_Rp -> U2.PCIE5_TXP', '  connect U6.PE_Rn -> U2.PCIE5_TXN',
        '  connect U6.PECLKp -> U4.PCIECLKP', '  connect U6.PECLKn -> U4.PCIECLKN',
        '  connect U6.PE_RST_N -> U2.PLTRST_CPUN',
        '  connect U6.MDI_PLUS_0_NC -> J15.td1_p', '  connect U6.MDI_MINUS_0_SFP_I2C_DATA -> J15.td1_n',
        '  connect U6.MDI_PLUS_1_SFP_I2C_CLK -> J15.td2_p', '  connect U6.MDI_MINUS_1_SRDS_SIG_DET -> J15.td2_n',
        '  connect U6.MDI_PLUS_2 -> J15.td3_p', '  connect U6.MDI_MINUS_2_SET_N -> J15.td3_n',
        '  connect U6.MDI_PLUS_3_SER_P -> J15.td4_p', '  connect U6.MDI_MINUS_3_SER_N -> J15.td4_n',
        '  connect U6.LED0 -> J15.led1_k', '  connect U6.LED1 -> J15.led2_k',
        '  connect U6.NVM_CS_N -> U8.cs', '  connect U6.NVM_SK -> U8.clk',
        '  connect U6.NVM_SI -> U8.io0', '  connect U6.NVM_SO -> U8.io1',
        '  connect U6.XTAL1 -> U7.out', '  connect U4.REF25 -> U7.out',
        '  connect U6.RSET -> R5.p1',
        '  connect J15.led1_a -> R6.p2', '  connect J15.led2_a -> R7.p2',
        '  no_connect J14.cec', '  no_connect J14.utility',
        '  no_connect U6.XTAL2', '  no_connect U6.PE_WAKE_N',
        '  no_connect U10.FAULT1', '  no_connect U10.FAULT2',
        '  no_connect U12.FAULT1', '  no_connect U12.FAULT2',
        '  no_connect U6.SMB_ALRT_N', '  no_connect U6.SDP0', '  no_connect U6.SDP1',
        '  no_connect U6.SDP2', '  no_connect U6.SDP3', '  no_connect U6.DEV_OFF_N',
        '  no_connect U7.oe', '  no_connect U8.io2', '  no_connect U8.io3',
        '  no_connect U11.MIC2_L', '  no_connect U11.MIC2_R',
        '  no_connect U11.LINE2_L', '  no_connect U11.LINE2_R',
        '  no_connect U11.SENSE_A', '  no_connect U11.SENSE_C', '  no_connect U11.SENSE_B',
        '  no_connect U11.SIDE_L', '  no_connect U11.SIDE_R',
        '  no_connect U11.SPDIF_IN_EAPD', '  no_connect U11.SPDIF_OUT',
        '  no_connect U11.GPIO0', '  no_connect U11.GPIO1', '  no_connect U11.PC_BEEP',
        '  no_connect U11.CD_L', '  no_connect U11.CD_GND', '  no_connect U11.CD_R',
        '  no_connect U11.MIC1_VREF_L', '  no_connect U11.MIC1_VREF_R',
        '  no_connect U11.MIC2_VREF', '  no_connect U11.LINE2_VREF',
        '  no_connect U11.PIN37_VREF', '  no_connect U11.JDREF',
        '  no_connect J17.tip_sw', '  no_connect J17.ring_sw',
        '  no_connect J18.tip_sw', '  no_connect J18.ring_sw',
        '  no_connect J19.tip_sw', '  no_connect J19.ring_sw',
    ]
    for ref, endpoint in (("D1", "J13.d1_plus"), ("D2", "J13.d1_minus"),
                          ("D3", "J13.d2_plus"), ("D4", "J13.d2_minus")):
        lines.append(f'  connect {endpoint} -> {ref}.io')
    for ref, endpoint in zip(range(5, 13), ("J14.d2_p", "J14.d2_n", "J14.d1_p", "J14.d1_n", "J14.d0_p", "J14.d0_n", "J14.ck_p", "J14.ck_n")):
        lines.append(f'  connect {endpoint} -> D{ref}.io')
    for ref, endpoint in zip(range(13, 25), (
            "J16.d1_plus", "J16.d1_minus", "J16.tx1_plus", "J16.tx1_minus",
            "J16.rx1_plus", "J16.rx1_minus", "J16.d2_plus", "J16.d2_minus",
            "J16.tx2_plus", "J16.tx2_minus", "J16.rx2_plus", "J16.rx2_minus")):
        lines.append(f'  connect {endpoint} -> D{ref}.io')
    # Define every PCH logical pin name from the generated registry, then
    # explicitly no-connect those unused in this first board graph.
    used_u2 = set()
    for line in lines:
        for match in re.finditer(r"U2\.([A-Za-z0-9_]+)", line): used_u2.add(match.group(1))
    used_u2.update({"VCC", "VCCIO", "VCCRTC", "VSS"})
    source_u2 = {name for name, _, _ in pch_active}
    for name in sorted(source_u2 - used_u2): lines.append(f'  no_connect U2.{name}')
    # Power components and system returns.
    pch_power = [n for n, _, t in pch_active if t == "power_input"]
    gnd_endpoints = ["U1.CPU_GND", "U3.GND", "U4.GND", "U5.gnd", "J1.GND", "J2.GND", "J3.GND", "J4.GND", "J9.p3", "J9.p5", "J9.p7", "J10.p2", "J10.p4", "J10.p6", "J10.p8"]
    gnd_endpoints += [f"C{i}.p2" for i in range(1, 39)]
    gnd_endpoints += [f"C{i}.p2" for i in range(45, 47)]
    gnd_endpoints += [f"U{i}.GND" for i in range(13, 19)]
    gnd_endpoints += [f"U2.{n}" for n in pch_power if "VSS" in n]
    gnd_endpoints += [f"D{i}.gnd" for i in range(1, 25)]
    lines.append('  net "GND" { ' + ' '.join(gnd_endpoints + ["J13.gnd1", "J13.gnd2", "J13.shield", "J14.gnd", "J14.shield", "J14.d2_shield", "J14.d1_shield", "J14.d0_shield", "J14.ck_shield", "J15.gnd", "J15.shield", "U6.GND", "U7.gnd", "U8.gnd", "U9.gnd", "U10.GND", "U10.PAD", "U11.DVSS", "U11.AVSS1", "U11.AVSS2", "J16.gnd1", "J16.gnd1_ss", "J16.gnd2", "J16.gnd2_ss", "J16.shield", "J17.sleeve", "J18.sleeve", "J19.sleeve", "U12.GND", "U12.PAD", "R5.p2", "R10.p2", "R11.p2"]) + ' }')
    lines += [
        '  net "+12V" { J9.p10 J9.p11 J9.p12 J10.p1 J10.p3 J10.p5 J10.p7 U3.VIN12 C11.p1 C45.p1 C46.p1 ' + ' '.join([f"U{i}.VIN" for i in range(13, 19)]) + ' }',
        '  net "+3V3" { J9.p1 J9.p2 U2.VCCIO U2.VCCRTC U4.ENABLE U5.vcc J4.P3V3 C6.p1 C8.p1 C9.p1 R1.p2 U6.VDD3p3_10 U6.VDD3p3_27 U6.VDD3p3_41 U6.VDD3p3_51 U6.VDD3p3_64 U7.vcc U8.vcc U9.vref1 U9.en U10.EN1 U10.EN2 U12.EN1 U12.EN2 U11.DVDD U11.DVDD_IO C14.p1 C15.p1 C19.p1 C20.p1 C24.p1 U6.LAN_PWR_GOOD R3.p2 R4.p2 R6.p1 R7.p1 L1.p1 }',
        '  net "VCORE" { U3.VCORE U3.FB_VCORE U1.CPU_VCORE C1.p1 ' + ' '.join([f"L{i+2}.p2 C{i+33}.p1" for i in range(6)]) + ' }',
        '  net "VCCGT" { U3.VCCGT U1.CPU_VCCGT C2.p1 }',
        '  net "VCCSA" { U3.VCCSA U1.CPU_VCCSA U2.VCC C3.p1 C7.p1 R2.p2 }',
        '  net "VCCIO" { U3.VCCIO U1.CPU_VCCIO C4.p1 }',
        '  net "VDDQ" { U3.VDDQ U1.CPU_VDDQ C5.p1 }',
        '  net "CPU_RESETN" { J12.p1 U1.CPU_RESETN U2.PLTRST_CPUN }',
        '  net "USB_PWR" { U10.OUT1 F1.p1 }',
        '  net "USB2_PWR" { U10.OUT2 F2.p1 }',
        '  net "USB1_VBUS" { F1.p2 J13.vbus1 C10.p1 }',
        '  net "USB2_VBUS" { F2.p2 J13.vbus2 C22.p1 }',
        '  net "USB_ILIM" { U10.ILM R10.p1 }',
        '  net "USB3_PWR" { U12.OUT1 F3.p1 }',
        '  net "USB4_PWR" { U12.OUT2 F4.p1 }',
        '  net "USB3_VBUS" { F3.p2 J16.vbus1 C29.p1 }',
        '  net "USB4_VBUS" { F4.p2 J16.vbus2 C30.p1 }',
        '  net "USB_SWITCH_IN" { J9.p4 U10.IN1 U10.IN2 U12.IN1 U12.IN2 C23.p1 C28.p1 }',
        '  net "USB3_ILIM" { U12.ILM R11.p1 }',
        '  net "+5V" { J9.p6 J9.p21 J9.p22 J9.p23 J14.vcc_5v U9.vref2 U11.LDO_IN C13.p1 C21.p1 C25.p1 R8.p2 R9.p2 ' + ' '.join([f"U{i}.VCC" for i in range(13, 19)]) + ' }',
        '  net "LAN_0V9" { U6.VDD0p9_11 U6.VDD0p9_32 U6.VDD0p9_42 U6.VDD0p9_59 U6.VDD0p9_OUT C16.p1 }',
        '  net "LAN_1V5" { U6.VDD1p5_47 U6.VDD1p5_56 U6.VDD1p5_OUT C17.p1 }',
        '  net "LAN_CT" { U6.CBOT U6.CTOP J15.ct C18.p1 L1.p2 }',
        '  net "HDMI_DDC_LOW_SCL" { U1.IGD_DDC_SCL U9.scl1 R3.p1 }',
        '  net "HDMI_DDC_LOW_SDA" { U1.IGD_DDC_SDA U9.sda1 R4.p1 }',
        '  net "HDMI_DDC_HIGH_SCL" { U9.scl2 J14.scl R8.p1 }',
        '  net "HDMI_DDC_HIGH_SDA" { U9.sda2 J14.sda R9.p1 }',
        '  net "DIMM_1V2" { J1.VDD J2.VDD C12.p1 }',
        '  net "AUDIO_LDO1" { U11.LDO_OUT1 C26.p1 }',
        '  net "AUDIO_LDO2" { U11.LDO_OUT2 C31.p1 }',
        '  net "AUDIO_VREF" { U11.VREF C27.p1 }',
        '  net "AUDIO_REGREF" { U11.REGREF C32.p1 }',
    ]
    for phase in range(1, 7):
        stage = 12 + phase
        coil = phase + 1
        bootcap = 38 + phase
        lines.extend([
            f'  connect U3.PWM{phase} -> U{stage}.PWM',
            f'  net "VRM_PHASE{phase}_BOOT" {{ U{stage}.BOOT C{bootcap}.p1 }}',
            f'  net "VRM_PHASE{phase}_SW" {{ U{stage}.SW L{coil}.p1 C{bootcap}.p2 }}',
        ])
    # Differential constraints for the high-speed board channels.
    for lane in range(16):
        lines.append(f'  diff_pair U1_PEG{lane}_TXP U1_PEG{lane}_TXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U1_PEG{lane}_RXP U1_PEG{lane}_RXN {{ impedance 85ohm max_skew 2mm }}')
    for lane in range(1):
        lines.append(f'  diff_pair U1_DMI{lane}_TXP U1_DMI{lane}_TXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U1_DMI{lane}_RXP U1_DMI{lane}_RXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U2_PCIE{lane+1}_TXP U2_PCIE{lane+1}_TXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U2_PCIE{lane+1}_RXP U2_PCIE{lane+1}_RXN {{ impedance 85ohm max_skew 2mm }}')
    for pos, neg in (("IGD_DDI0_D2P", "IGD_DDI0_D2N"), ("IGD_DDI0_D1P", "IGD_DDI0_D1N"), ("IGD_DDI0_D0P", "IGD_DDI0_D0N"), ("IGD_DDI0_CLKP", "IGD_DDI0_CLKN")):
        lines.append(f'  diff_pair U1_{pos} U1_{neg} {{ impedance 100ohm max_skew 0.15mm }}')
    lines.append('  diff_pair U2_PCIE5_TXP U2_PCIE5_TXN { impedance 85ohm max_skew 0.5mm }')
    lines.append('  diff_pair U2_PCIE5_RXP U2_PCIE5_RXN { impedance 85ohm max_skew 0.5mm }')
    for port in (1, 2):
        for direction in ("TX", "RX"):
            lines.append(f'  diff_pair U2_USB31_{port}_{direction}P U2_USB31_{port}_{direction}N {{ impedance 90ohm max_skew 0.15mm }}')
    for pos, neg in (("MDI_PLUS_0_NC", "MDI_MINUS_0_SFP_I2C_DATA"), ("MDI_PLUS_1_SFP_I2C_CLK", "MDI_MINUS_1_SRDS_SIG_DET"), ("MDI_PLUS_2", "MDI_MINUS_2_SET_N"), ("MDI_PLUS_3_SER_P", "MDI_MINUS_3_SER_N")):
        lines.append(f'  diff_pair U6_{pos} U6_{neg} {{ impedance 100ohm max_skew 0.5mm }}')
    i210_profile = tomllib.loads((Path(__file__).resolve().parents[4] / "registry/parts/ic/intel_i210_at.synth.toml").read_text())
    used_u6 = set()
    for line in lines:
        for match in re.finditer(r"U6\.([A-Za-z0-9_]+)", line): used_u6.add(match.group(1))
    for pin in i210_profile["pins"]:
        if pin["name"] not in used_u6:
            lines.append(f'  no_connect U6.{pin["name"]}')
    lines.append("}")
    # Give every modeled net an explicit route class so KRT's BGA escape
    # stage gets the intended advanced-fab 0.10/0.40 geometry. The project
    # default class is deliberately 0.127/0.46 and otherwise overrides the
    # board minimum during escape planning.
    routed_lines = []
    power_nets = {"+12V", "+3V3", "+5V", "VCORE", "VCCGT", "VCCSA", "VCCIO", "VDDQ", "DIMM_1V2", "USB_PWR", "USB2_PWR", "USB3_PWR", "USB4_PWR", "USB_SWITCH_IN", "USB1_VBUS", "USB2_VBUS", "USB3_VBUS", "USB4_VBUS", "LAN_0V9", "LAN_1V5", "LAN_CT", "AUDIO_LDO1", "AUDIO_LDO2", "AUDIO_VREF", "AUDIO_REGREF"}
    power_nets.update(f"VRM_PHASE{i}_{kind}" for i in range(1, 7) for kind in ("BOOT", "SW"))
    for line in lines:
        if line.startswith("  component "):
            ref = line.split()[1].split(":", 1)[0]
            if ref not in {"J13", "J14", "J15", "H1", "H2", "H3", "H4"}:
                line = line.replace("priority: hard", "priority: soft")
        if line.startswith("  connect "):
            line += ' class "PROTO_SIG"'
        elif line.startswith('  net "'):
            name = line.split('"', 2)[1]
            line = line.replace(' { ', f' class "{"PROTO_GND" if name == "GND" else "PROTO_PWR" if name in power_nets else "PROTO_SIG"}" {{ ', 1)
        routed_lines.append(line)
    (ROOT / "i5_9400_b360_microatx_prototype.synth").write_text("\n".join(routed_lines) + "\n")

    # Keep Synth MCP's sidecar in lockstep with the board-level placement
    # table. Explicit origins prevent the placer from trying to repack the
    # full-sized DIMM and PCIe connectors before applying a sidecar.
    placement = tomllib.loads((ROOT / "placement.toml").read_text())
    layout = ["version = 1", 'fit_sheet = false', "forced_net_labels = []", "schema_version = 2", ""]
    for part in placement["part"]:
        ref = part["ref"]
        layout.extend([
            f"[components.{ref}]",
            "dx = 0.0",
            "dy = 0.0",
            f'layer = "{part.get("side", "top")}"',
            'priority = "hard"',
            f'rotation = {part.get("rotation_deg", 0)}',
            'source = "imported"',
            f'x = {part["x_mm"]}',
            f'y = {part["y_mm"]}',
            "",
        ])
    (ROOT / "placement.layout.toml").write_text("\n".join(layout))


if __name__ == "__main__":
    main()
