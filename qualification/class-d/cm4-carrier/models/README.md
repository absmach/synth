# 3D models not in KiCad's stock library

KiCad's own stock 3D models (resistors, capacitors, ICs, headers, the FFC connector and so on) are not vendored: the PCB refers to them through `${KICAD10_3DMODEL_DIR}`. Only the parts below, which KiCad does not ship, are in this folder, plus the whole-board `cm4_carrier.step`.

## Same_Sky_UJ2-ADH-3-TH.step

- Part: Same Sky (formerly CUI Devices) UJ2-ADH-3-TH stacked USB-A, LCSC C6731588 (J_USB1, J_USB2).
- Source: the manufacturer's 3D model download for UJ2-ADH-3-TH, https://www.sameskydevices.com/product/resource/3dmodel/uj2-adh-3-th (file `Same_Sky_UJ2-ADH-3-TH.zip`, downloaded 2026-12-01, STEP). Manufacturer terms apply; confirm them before any wider redistribution.
- Size: 3.0 MB, 10508 points, units inches. Body 16.06 mm wide, 19.43 mm deep, 17.12 mm high.
- Alignment to KiCad's `Connector_USB:USB_A_CUI_UJ2-ADH-TH_Horizontal_Stacked` footprint: `(offset (xyz 4.03 -3.5 0))` and `(rotate (xyz -90 0 90))`. This STEP is Y-up (pins at negative Y), so it needs the X rotation to stand upright. Checked by rendering the board with this model in a scratch copy, from the top and from the right and front sides: both receptacles stand on the board, the two stacked ports face off the board edge, and the body fills the footprint courtyard. The check was by eye, not measured. (An earlier revision of this file used a rotation about Z only and left the ports facing up; it was wrong.)

## UDE_RB1-125B8G1A.step

- Part: UDE RB1-125B8G1A, 1000BASE-T RJ45 magjack, LCSC C363353 (J_ETH). This is the exact board part.
- Source: the EasyEDA/LCSC 3D model for C363353 (STEP exported from Creo, contributor LCSC), fetched on 2026-12-01 with `easyeda2kicad --3d --lcsc_id=C363353` (https://github.com/uPesy/easyeda2kicad.py, v1.0.1). LCSC/EasyEDA terms apply; confirm them before any wider redistribution.
- Size: 1.9 MB, millimetres.
- Alignment to KiCad's `Connector_RJ:RJ45_UDE_RB1-125B8G1A` footprint: `(offset (xyz 6.1 -8.7 0))` and no rotation. Checked by rendering the board with this model in a scratch copy: the body fills the footprint courtyard, the opening and the yellow/green LED windows face off the board edge, and the pins go through the board. The check was by eye on top and side renders, not measured.

## Molex_47219-2001_microSD.step

- Part: Molex 47219-2001 microSD socket, LCSC C164170 (J_SD).
- Source: EasyEDA/LCSC 3D model for C164170, fetched on 2026-12-01 with `easyeda2kicad --3d --lcsc_id=C164170` (v1.0.1). LCSC/EasyEDA terms apply; confirm them before any wider redistribution. 3.7 MB, millimetres.
- Alignment to KiCad's `Connector_Card:microSD_HC_Molex_47219-2001` footprint: `(offset (xyz 0 0 0))` and `(rotate (xyz 0 0 180))`. Checked by rendering the board: the body fills the courtyard, the card notch faces the left board edge and the contact block sits over the pads. By eye, not measured.

## Hirose_DF40C-100DS-0.4V-51.step

- Part: Hirose DF40C-100DS-0.4V(51) 100-pin receptacle, LCSC C597931 (J_CM4A and J_CM4B, same model for both).
- Source: EasyEDA/LCSC 3D model for C597931, fetched on 2026-12-01 with `easyeda2kicad --3d --lcsc_id=C597931`. LCSC/EasyEDA terms apply. 8.9 MB, millimetres.
- Alignment to KiCad's `Connector_Hirose_DF40:Hirose_DF40C-100DS-0.4V_2x50_P0.4mm` footprint: no offset and no rotation. Checked by rendering the board: both connectors sit on their pad rows. By eye, not measured.

## DFN-10_PCF85063ATL.step

- Part: NXP PCF85063ATL RTC in DFN-10 2.6 x 2.6 mm, LCSC C404360 (U12).
- Source: EasyEDA/LCSC 3D model for C404360 (`DFN-10_L2.6-W2.6-H0.5-P0.50`), fetched on 2026-12-01 with `easyeda2kicad --3d --lcsc_id=C404360`. LCSC/EasyEDA terms apply. 1.8 MB, millimetres.
- Alignment to KiCad's `Package_DFN_QFN:DFN-10-1EP_2.6x2.6mm_P0.5mm_EP1.3x2.2mm` footprint: no offset and no rotation. Checked by rendering the board: the package sits on its pads. By eye, not measured.

## F1812_SMD1812P260TF.step

- Part: 1812 resettable fuse SMD1812P260TF/16, LCSC C438899 (F1). This is the exact board part.
- Source: EasyEDA/LCSC 3D model for C438899 (`F1812_L4.5-W3.2-H1.0`), fetched on 2026-12-17. LCSC/EasyEDA terms apply; confirm them before any wider redistribution. 1.3 MB, millimetres.
- Alignment to KiCad's `Fuse:Fuse_1812_4532Metric` footprint: no offset and no rotation. Checked by rendering the board: the body sits on its two pads. By eye, not measured. KiCad's own library has no model for this footprint.

## From KiCad's library, not vendored

`J_HDMI` (Molex 46765 micro HDMI), `J_BT1` (Keystone 3000) and `D_HDMI1`/`D_HDMI2` (USON-10) use KiCad's own models. Checked by rendering the board: each body sits on its pads, and the HDMI opening faces off the bottom edge. By eye, not measured.

## CM4 assembly illustration

`images/cm4-installed.png` is rendered from the committed board with the Raspberry Pi Compute Module 4 STEP model overlaid for illustration. The model comes from Raspberry Pi's official design-files page, `https://pip.raspberrypi.com/categories/1204-design-files` (archive `RP-008170-DS-1-CM4-step.zip`, downloaded 2026-12-21). It is placed at `(15.5, 29.5, 1.5) mm`, with unit scale and zero rotation. In the committed KiCad board the two receptacle centers are `(43, 33)` and `(43, 67) mm`, both at 180°; the CM4 drawing/model has matching connector datums at `(27.5, 3.5)` and `(27.5, 37.5) mm`. The translation therefore aligns both connector centers and the 34 mm spacing, while the 1.5 mm height matches Raspberry Pi's specified DF40 mating height. The model is not part of the electrical design or PCB BOM. This verifies the CAD placement against the connector geometry, not a physical fit; the board does not have holes matching the module's mounting pattern.

## Tried and rejected

- GrabCAD `L-KLS12-108-8P8C-1x1-2-YG-0-01`: a different part (no magnetics, other body and pins).
- SnapEDA `RB1-125BAG1A`: the 10/100 sibling, replaced by the exact-part model above.
- The UJ2-ADH-3-TH (C6731588) is not on EasyEDA, so its model comes from the manufacturer (above).

Not modelled, by design: the four mounting holes and the ten test points are pads or holes with no body.

The committed `cm4_carrier.kicad_pcb` names these files through `${KIPRJMOD}/../models/` with the offsets and rotations above, and KiCad's stock models through `${KICAD10_3DMODEL_DIR}`.
