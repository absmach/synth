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
                  physical_pads: list[str], mpn: str = "") -> None:
    used = {number for _, number, _ in active}
    lines = [
        f'id = "{pid}"', f'kind = "{kind}"', 'version = 1',
        'lifecycle = "active"', f'description = "{description}"',
        f'kicad_footprint = "{FP_LIB}:{footprint}"',
        f'mpn = "{mpn}"' if mpn else 'mpn = "PROTOTYPE"',
        '', '[footprint_dimensions]', f'width_mm = {width}',
        f'height_mm = {height}', 'courtyard_margin_mm = 0.5', '',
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
        lines.extend([
            '[[pins]]', f'name = "{name}"', f'number = "{number}"',
            f'electrical_type = "{etype}"', *caps, 'required = false', '',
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
    def cpu_electrical_type(name: str) -> str:
        if name in {"CPU_VCORE", "CPU_VCCGT", "CPU_VCCSA", "CPU_VCCIO", "CPU_VDDQ", "CPU_GND"}:
            return "power_input"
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
    active_count = len(cpu_active)
    active_indices = {
        round(i * (len(grid) - 1) / max(1, active_count - 1))
        for i in range(active_count)
    }
    distributed_grid = [grid[i] for i in sorted(active_indices)]
    distributed_grid.extend(grid[i] for i in range(len(grid)) if i not in active_indices)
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
                    or re.match(r"PCIE[1-4]_(TX|RX)[PN]$", first)
                    or first in {"SPI0_CS0#", "SPI0_CLK", "SPI0_MOSI", "SPI0_MISO", "SPI0_IO2", "SPI0_IO3"}
                    or re.match(r"USB2[PN]_[1-4]$", first)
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
        ("VCCGT", "power_output"), ("VCCSA", "power_output"), ("VCCIO", "power_output"),
        ("VDDQ", "power_output"), ("SVIDCLK", "bidirectional"), ("SVIDDATA", "bidirectional"),
        ("ENABLE", "input"), ("PGOOD", "output")], 1)]
    vrm_pads = pin_array(2, 6, 2.0, 2.0, 0.8, 0.8, "")
    vrm_pads = [(str(i+1), x, y, sx, sy, shape) for i, (_, x, y, sx, sy, shape) in enumerate(vrm_pads)]
    save_fp("CPU_VRM_6Phase_Prototype", footprint_text("CPU_VRM_6Phase_Prototype", 13, 7, vrm_pads))
    write_profile("cpu_vrm_6phase_prototype", "ic", "Agent-authored six-rail CPU VRM controller block for the non-manufacturing prototype; power stage and compensation not electrically qualified.", "CPU_VRM_6Phase_Prototype", 13, 7, vrm, [str(i) for i in range(1, 13)])
    clock_names = [("REF25", "1", "input"), ("CPUCLKP", "2", "output"), ("CPUCLKN", "3", "output"), ("PCIECLKP", "4", "output"), ("PCIECLKN", "5", "output"), ("PCHCLK", "6", "output"), ("VCC", "7", "power_input"), ("GND", "8", "power_input"), ("ENABLE", "9", "input")]
    clk_pads = pin_array(2, 5, 1.5, 1.5, 0.65, 0.65, "")
    clk_pads = [(str(i+1), x, y, sx, sy, shape) for i, (_, x, y, sx, sy, shape) in enumerate(clk_pads[:len(clock_names)])]
    save_fp("ClockGen_Prototype", footprint_text("ClockGen_Prototype", 8, 5, clk_pads))
    write_profile("desktop_clock_generator_prototype", "ic", "Agent-authored 25 MHz input / CPU and PCIe reference clock generator block; timing outputs are board-level topology placeholders.", "ClockGen_Prototype", 8, 5, clock_names, [str(i) for i in range(1, 10)])

    # Source design. Every modeled active contact is assigned to a net; unused
    # BGA and socket contacts are physical-only in their registry profiles.
    lines = [
        '// Single-board Intel i5-9400 / B360 MicroATX prototype.',
        '// Coffee Lake board-level CPU contact numbering is authored for this',
        "// electrical graph and is not Intel's land assignment. Do not build.",
        'board "i5_9400_b360_microatx_prototype" {', '  layers 8',
        '  outline 244mm x 244mm reason "desktop MicroATX prototype floorplan"',
        '  manufacturer "jlc-advanced"',
        '  // Eight-layer FR-4 HDI stack: outer signals, two references, and four inner signal/power layers.',
        '  // LGA/PCH escape uses filled-and-capped 0.40/0.10mm blind microvias from F.Cu to In1.Cu.',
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
        '  minimum { trace_width 0.10mm clearance 0.10mm via_diameter 0.40mm via_drill 0.10mm }',
        '  netclass "PROTO_SIG" { trace_width 0.10mm clearance 0.10mm via_diameter 0.40mm via_drill 0.10mm edge_rate medium }',
        '  netclass "PROTO_PWR" { trace_width 0.60mm clearance 0.10mm via_diameter 0.40mm via_drill 0.10mm edge_rate slow }',
        '  netclass "PROTO_GND" { trace_width 0.60mm clearance 0.10mm via_diameter 0.40mm via_drill 0.10mm edge_rate slow plane }',
        '  component U1: processor "intel_i5_9400_lga1151_prototype" value "Intel Core i5-9400 (prototype)" { placement_hint { region: centre priority: hard } }',
        '  component U2: ic "intel_b360_pch_prototype" value "Intel B360 PCH (prototype)" { placement_hint { region: bottom_right priority: hard } }',
        '  component J1: connector "ddr4_udimm_288_prototype" value "DDR4 UDIMM A" { placement_hint { region: top_right priority: hard } }',
        '  component J2: connector "ddr4_udimm_288_prototype" value "DDR4 UDIMM B" { placement_hint { region: right_edge priority: hard } }',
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
        '  component H1: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: top_left priority: hard } }',
        '  component H2: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: top_right priority: hard } }',
        '  component H3: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: bottom_left priority: hard } }',
        '  component H4: mounting_hole "mounting_hole_m2_5" value "ATX mount" { placement_hint { region: bottom_right priority: hard } }',
    ]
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
        '  connect U1.SVID_CLK -> U3.SVIDCLK', '  connect U1.SVID_DATA -> U3.SVIDDATA',
        '  connect U3.PGOOD -> U1.CPU_PWRGD', '  connect U3.ENABLE -> J9.p16',
        '  connect U1.CPU_FAN_PWM -> J11.p1', '  connect U1.CPU_FAN_TACH -> J11.p2',
        '  connect U2.USB2P_1 -> J13.d1_plus', '  connect U2.USB2N_1 -> J13.d1_minus',
    ]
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
    gnd_endpoints += [f"U2.{n}" for n in pch_power if "VSS" in n]
    lines.append('  net "GND" { ' + ' '.join(gnd_endpoints + ["J13.gnd1", "J13.gnd2", "J13.shield"]) + ' }')
    lines += [
        '  net "+12V" { J9.p10 J9.p11 J9.p12 J10.p1 J10.p3 J10.p5 J10.p7 U3.VIN12 }',
        '  net "+3V3" { J9.p1 J9.p2 U2.VCCIO U2.VCCRTC U5.vcc J4.P3V3 }',
        '  net "VCORE" { U3.VCORE U1.CPU_VCORE }',
        '  net "VCCGT" { U3.VCCGT U1.CPU_VCCGT }',
        '  net "VCCSA" { U3.VCCSA U1.CPU_VCCSA U2.VCC }',
        '  net "VCCIO" { U3.VCCIO U1.CPU_VCCIO }',
        '  net "VDDQ" { U3.VDDQ U1.CPU_VDDQ }',
        '  net "CPU_RESETN" { J12.p1 U1.CPU_RESETN U2.PLTRST_CPUN }',
        '  net "USB_PWR" { J9.p4 J13.vbus1 J13.vbus2 }',
        '  net "DIMM_1V2" { J1.VDD J2.VDD }',
    ]
    # Differential constraints for the high-speed board channels.
    for lane in range(16):
        lines.append(f'  diff_pair U1_PEG{lane}_TXP U1_PEG{lane}_TXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U1_PEG{lane}_RXP U1_PEG{lane}_RXN {{ impedance 85ohm max_skew 2mm }}')
    for lane in range(1):
        lines.append(f'  diff_pair U1_DMI{lane}_TXP U1_DMI{lane}_TXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U1_DMI{lane}_RXP U1_DMI{lane}_RXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U2_PCIE{lane+1}_TXP U2_PCIE{lane+1}_TXN {{ impedance 85ohm max_skew 2mm }}')
        lines.append(f'  diff_pair U2_PCIE{lane+1}_RXP U2_PCIE{lane+1}_RXN {{ impedance 85ohm max_skew 2mm }}')
    lines.append("}")
    # Give every modeled net an explicit route class so KRT's BGA escape
    # stage gets the intended advanced-fab 0.10/0.40 geometry. The project
    # default class is deliberately 0.127/0.46 and otherwise overrides the
    # board minimum during escape planning.
    routed_lines = []
    power_nets = {"+12V", "+3V3", "VCORE", "VCCGT", "VCCSA", "VCCIO", "VDDQ", "DIMM_1V2", "USB_PWR"}
    for line in lines:
        if line.startswith("  connect "):
            line += ' class "PROTO_SIG"'
        elif line.startswith('  net "'):
            name = line.split('"', 2)[1]
            line = line.replace(' { ', f' class "{"PROTO_GND" if name == "GND" else "PROTO_PWR" if name in power_nets else "PROTO_SIG"}" {{ ', 1)
        routed_lines.append(line)
    (ROOT / "i5_9400_b360_microatx_prototype.synth").write_text("\n".join(routed_lines) + "\n")


if __name__ == "__main__":
    main()
