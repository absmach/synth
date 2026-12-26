# MicroATX review rework evidence

## Confirmed changes

- ATX 24-pin assignments now follow the PSU-side ATX12V mapping: +3.3 V on 1, 2, 12, 13; +5 V on 4, 6, 21–23; +12 V on 10, 11; ground on 3, 5, 7, 15, 17–19, 24; PWR_OK 8; +5VSB 9; -12 V 14; PS_ON# 16; pin 20 NC.
- EPS12V assigns pins 1, 3, 5, 7 to ground and 2, 4, 6, 8 to +12 V.
- Replaced the fake SMD ATX/EPS pad grids with KiCad's through-hole Molex Mini-Fit Jr 5566 24-way and 8-way footprints.
- Replaced the USB3 and audio placeholder land patterns with the exact KiCad THT footprints. The CUI audio jack now has all five electrical contacts (T, TN, R, RN, S) plus five non-plated locating holes, and its real KiCad STEP model is bundled in this prototype directory.
- Set the rear USB2, USB3 and RJ45 connector mating directions to the reviewed outward-facing edges. Placement fits the 158.75 mm rear I/O shield window by component extents.
- Moved the PCIe x16 connector toward the rear card-bracket edge and EPS connector toward the CPU power area. Added the MicroATX B/C/F/H/J/L/M/R/S reference set and a project-local 4 mm NPTH KiCad mounting-hole package. Exact nine-hole coordinate verification is still required before the pattern can be claimed case-compatible.

## Known electrical gaps still open

- PS_ON# and PWR_OK have named nets but no Super-I/O or equivalent startup controller. The former direct link from PS_ON# to the VRM enable was removed as electrically wrong.
- DIMM 1.2 V still has no regulator source; DDR4 VPP/VTT/VREF circuitry is absent.
- CPU and B360 land assignments remain synthetic/board-level prototype mappings. This is not a buildable or PSU-safe board.
- The system's KiCad 10 model install lacks the exact USB2, USB3, RJ45 and Mini-Fit STEP files. Their authentic 2D footprints are bundled; no generic visual substitutes are used. A genuine CUI audio STEP model is bundled. Official KiCad sources are linked below.
- The revised source validates but its first export/routing preflight found a J16.4-to-C29.1 placement overlap and four zero-clearance VRM stage pin contacts (U13/U14, U14/U15, U16/U17, U17/U18). No router run was accepted. The old routed-board evidence belongs to an earlier source snapshot. The next pass must resolve these specific geometry blockers and then reroute.

## Primary references

- [MicroATX Motherboard Interface Specification v1.2, layout and mounting geometry](https://xdevs.com/doc/_PC_HW/Form_factors/matxspe1.2.pdf)
- [ATX/PSU connector pinout example in Gigabyte GA-7A8DRH manual](https://download1.gigabyte.com/Files/Manual/networking_7a8dr_h_1001.pdf?v=3dd6c4052e46cfb27ffaf4ad50d8e3e5%3Fv%3D3dd6c4052e46cfb27ffaf4ad50d8e3e5#page=28)
- [Molex 48406-0001 USB3 drawing](https://www.molex.com/content/dam/molex/molex-dot-com/products/automated/en-us/salesdrawingpdf/484/48406/484060001_sd.pdf)
- [Same Sky UJ2-ADH-TH USB2 datasheet](https://www.cuidevices.com/product/resource/uj2-adh-th.pdf)
- [Same Sky SJ1-3525N footprint](https://www.sameskydevices.com/product/resource/pcbfootprint/sj1-3525n)
- [Same Sky SJ1-3525N 3D model](https://www.sameskydevices.com/product/resource/3dmodel/sj1-3525n)
- [KiCad Packages3D repository and CC BY-SA license](https://gitlab.com/kicad/libraries/kicad-packages3D)
