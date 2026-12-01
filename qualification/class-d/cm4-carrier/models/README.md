# 3D models not in KiCad's stock library

## Same_Sky_UJ2-ADH-3-TH.step

- Part: Same Sky (formerly CUI Devices) UJ2-ADH-3-TH stacked USB-A, LCSC C6731588 (J_USB1, J_USB2).
- Source: the manufacturer's 3D model download for UJ2-ADH-3-TH, https://www.sameskydevices.com/product/resource/3dmodel/uj2-adh-3-th (file `Same_Sky_UJ2-ADH-3-TH.zip`, downloaded 2026-12-01, STEP). Manufacturer terms apply; confirm them before any wider redistribution.
- Size: 3.0 MB, 10508 points, units inches. Body 16.06 mm wide, 19.43 mm deep, 17.12 mm high.
- Alignment to KiCad's `Connector_USB:USB_A_CUI_UJ2-ADH-TH_Horizontal_Stacked` footprint: `(offset (xyz 2.5 3.5 0))` and `(rotate (xyz 0 0 270))`. Checked by rendering the board with this model in a scratch copy: both receptacles sit on their pads and shield tabs, and the openings face off the board edge. The check was by eye on a 1400 px top render; it was not measured against the courtyard.
- Not yet used by the committed `cm4_carrier.kicad_pcb`, which still names the stock placeholder path because the exporter has no custom-model path.

## UDE_RB1-125B8G1A.step

- Part: UDE RB1-125B8G1A, 1000BASE-T RJ45 magjack, LCSC C363353 (J_ETH). This is the exact board part.
- Source: the EasyEDA/LCSC 3D model for C363353 (STEP exported from Creo, contributor LCSC), fetched on 2026-12-01 with `easyeda2kicad --3d --lcsc_id=C363353` (https://github.com/uPesy/easyeda2kicad.py, v1.0.1). LCSC/EasyEDA terms apply; confirm them before any wider redistribution.
- Size: 1.9 MB, millimetres.
- Alignment to KiCad's `Connector_RJ:RJ45_UDE_RB1-125B8G1A` footprint: `(offset (xyz 6.1 -8.7 0))` and no rotation. Checked by rendering the board with this model in a scratch copy: the body fills the footprint courtyard, the opening and the yellow/green LED windows face off the board edge, and the pins go through the board. The check was by eye on top and side renders, not measured.
- Not yet used by the committed `cm4_carrier.kicad_pcb`, which still names the stock placeholder path because the exporter has no custom-model path.

## Tried and rejected

- GrabCAD `L-KLS12-108-8P8C-1x1-2-YG-0-01`: a different part (no magnetics, other body and pins).
- SnapEDA `RB1-125BAG1A`: the 10/100 sibling, replaced by the exact-part model above.
- The UJ2-ADH-3-TH (C6731588) is not on EasyEDA, so its model comes from the manufacturer (above).
