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

## Incremental routing checkpoint (2026-12-27)

The canonical release PCB is pass 51 on the revised Synth board. Passes 47-50 closed the CPU/power batch and escaped HDMI_DDC_LOW_SCL, net_355 and net_357 with 0.20/0.10 mm F.Cu-to-In1.Cu microvias. Pass 51 routed 16 additional USB VBUS, DIMM power, LAN center-tap, audio-LDO and CPU-net targets, joining all 41 in-scope multipoint pads; its KRT improvement gate records 0 lost and 16 gained nets and reduces disconnected pad joins from 144 to 113. The latest independent whole-board check is from pass 50 (100 unrouted nets, 15 disconnected GND components); a pass-51 independent refresh is pending. Stitching/re-pour and the remaining route batches are still required. All copper was routed on this same motherboard; no copper from another board was used. Routing uses 12 copper layers, 0.10 mm signal track/clearance, 0.25/0.10 mm standard vias and 0.20/0.10 mm advanced HDI microvias. Pass-51 board, project settings, design rules, KRT JSON/log and route summary are saved in `release/`.

The pass-47 independent connectivity report found 116 open nets (117 issues) and KiCad DRC found 239 unconnected items; pass 48 has not yet had a refreshed independent report. DRC has 75 violations: 10 clearance, 10 solder-mask bridge, 8 PTH-inside-courtyard, 6 invalid-outline, 3 starved-thermal and 1 courtyard-overlap errors, plus warnings. KRT reported increasing GND-pour islands in several earlier batches; the latest measured GND issue needs stitching/re-pour repair. `net_240` remains open after targeted escape/fanout attempts. CPU/PCH pin maps are synthetic; startup control, DDR4 VPP/VTT/VREF and regulator-source details, exact MicroATX hole coordinates, and safe power sequencing still need correction. This board is not yet fully routed or fabrication-ready.

The canonical KiCad board, updated process rules, current independent reports, route summaries, and 0.20 mm microvia override are saved in `release/`. Continue from that board and the open-net list in `current-routed-candidate-connectivity.txt`; do not restart from pass 99 or the original unrouted board. Route only nets still listed open, promote accepted same-board batches, then repair GND islands and remaining DRC geometry before final exports and images.

### Public CAD references checked

The USB2 stacked receptacle and USB3 stacked receptacle footprints in the local registry are the KiCad project footprints for the exact CUI UJ2-ADH-TH and Molex 48406-0001 parts. Their upstream entries also name matching 3D STEP models in KiCad Packages3D. The current machine's installed model bundle lacks those two matching STEP files, so no guessed connector solids were added. The RJ45 footprint matches the UDE RB1-125B8G1A part and its datasheet mating direction; its exact STEP model was not found in the installed bundle. The CUI audio jack uses the vendor's SJ1-3525N model already stored under `prototype/3dmodels/Connector_Audio.3dshapes/`. The local LQFP-48 codec footprint/model is from KiCad Packages3D. KiCad's library license and upstream files are documented at the source links below.

- [KiCad USB2 stacked CUI footprint](https://gitlab.com/kicad/libraries/kicad-footprints/-/blob/master/Connector_USB.pretty/USB_A_CUI_UJ2-ADH-TH_Horizontal_Stacked.kicad_mod)
- [KiCad USB3 stacked Molex footprint](https://gitlab.com/kicad/libraries/kicad-footprints/-/blob/master/Connector_USB.pretty/USB3_A_Molex_48406-0001_Horizontal_Stacked.kicad_mod)
- [KiCad Packages3D repository](https://gitlab.com/kicad/libraries/kicad-packages3D)
- [Molex 48406-0001 public model listing](https://e-nexty.dxp.nexty-ele.com/product_files/download?lc_code=ja&maker_code=MOLEX&product_file_id=5918015&product_id=6299814&product_part_number=484060001&search_log_id=7117861)
- [Molex mechanical drawing](https://www.molex.com/content/dam/molex/molex-dot-com/products/automated/en-us/salesdrawingpdf/484/48406/484060001_sd.pdf)
