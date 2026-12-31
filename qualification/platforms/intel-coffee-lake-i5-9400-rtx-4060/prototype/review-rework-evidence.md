# Desktop motherboard review evidence

## Current canonical checkpoint

The single canonical candidate is the 14-layer board and paired Synth source listed in [`manifest.toml`](manifest.toml). The source and PCB both contain 230 components; parity records 487 nets and 1,710 connected endpoints and binds exact source, PCB, and DRC SHA-256 values. The package is organized into source/placement, `kicad/`, `images/`, and `evidence/` directories.

KiCad 10.0.9 DRC was rerun with zone refill and all track errors on the exact tracked PCB after correcting the project footprint table and incrementally rerouting `HDMI_DDC_HIGH_SCL` and `PCH_PWROK`. It now reports 16 error-severity violations, 53 warnings, and three unconnected GND-zone items. The two HDMI shorts and PCH_PWROK escape findings are gone. The PCH_RTCX2 via route clears three local findings, and the PCH_SLP_S3_N route clears the remaining U2.BD49 clearance and mask findings. The report and parity files bind the current source and board hashes. Two +3V3 segments were widened to 0.10 mm and J10 EPS ground pad 2 was set to a solid zone connection; these changes removed two track-width findings and one starved-thermal finding, but three ground-zone opens and the other DRC errors remain. DRC blocks any fabrication claim.

Bounded KRT reroutes of `HDMI_DDC_HIGH_SCL`, `PCH_PWROK`, `PCH_RTCX2`, and `PCH_SLP_S3_N` were promoted after each reduced DRC errors without adding error signatures, shorts, or opens. The current routes preserve pad/net topology and the remaining DRC errors are documented in `evidence/routing-status.md`.

## Electrical and visual limits

The Synth source includes several support blocks, including the PCH primary regulators, DIMM rails and SMBus, a VCORE prototype power block, standby/control circuitry, RTC crystal, and three outward-facing audio jacks. These declarations do not establish correct CPU/PCH land maps, power capacity or sequencing, clocking, DDR4 training, HDMI/audio interface completeness, decoupling, or high-speed signal integrity. KiCad ERC was run on the exported source schematic and reports zero errors and two unresolved BSS138 symbol mismatch warnings; see [`evidence/erc-status.md`](evidence/erc-status.md). Do not connect this board to an ATX supply or describe it as bootable or fabrication-ready.

Top, bottom, and angled 3D renders were regenerated from the current accepted PCB; the top and bottom copper views are retained with them. Genuine models are used where available, and no decorative models were added for the CPU/PCH packages. These are documentation renders of a board that still fails DRC, not fabrication approval.
