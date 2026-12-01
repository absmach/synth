# 3D models not in KiCad's stock library

## Same_Sky_UJ2-ADH-3-TH.step

- Part: Same Sky (formerly CUI Devices) UJ2-ADH-3-TH stacked USB-A, LCSC C6731588 (J_USB1, J_USB2).
- Source: the manufacturer's 3D model download for UJ2-ADH-3-TH, https://www.sameskydevices.com/product/resource/3dmodel/uj2-adh-3-th (file `Same_Sky_UJ2-ADH-3-TH.zip`, downloaded 2026-12-01, STEP). Manufacturer terms apply; confirm them before any wider redistribution.
- Size: 3.0 MB, 10508 points, units inches. Body 16.06 mm wide, 19.43 mm deep, 17.12 mm high.
- Alignment to KiCad's `Connector_USB:USB_A_CUI_UJ2-ADH-TH_Horizontal_Stacked` footprint: `(offset (xyz 2.5 3.5 0))` and `(rotate (xyz 0 0 270))`. Checked by rendering the board with this model in a scratch copy: both receptacles sit on their pads and shield tabs, and the openings face off the board edge. The check was by eye on a 1400 px top render; it was not measured against the courtyard.
- Not yet used by the committed `cm4_carrier.kicad_pcb`, which still names the stock placeholder path because the exporter has no custom-model path.

## UDE_RB1-125BAG1A.step

- Part used as a stand-in: UDE RB1-125BAG1A (WIZnet-branded RJ45 magjack, 10/100 Base-T) for J_ETH. The board part is the RB1-125B8G1A (LCSC C363353, 1000BASE-T). Both are UDE's RB1-125 series, and this model fills the same footprint (`Connector_RJ:RJ45_UDE_RB1-125B8G1A`): the body covers the courtyard and the contact and LED pins land in the pads. The two parts' body dimensions were not compared against a datasheet, so treat this as a visual stand-in, not the exact part.
- Source: SnapEDA, `RB1-125BAG1A--3DModel-STEP-56544.STEP`, downloaded 2026-12-01 (STEP AP214, millimetres). SnapEDA terms apply; confirm them before any wider redistribution. No GrabCAD or manufacturer STEP was found for the RB1-125B8G1A itself.
- Alignment to the KiCad footprint: `(offset (xyz 5.715 -18.3 8.0))` and `(rotate (xyz 90 0 180))`. Checked by rendering the board with this model in a scratch copy: the opening and the yellow/green LED windows face off the board edge, the body is flush with the edge and fills the courtyard. The check was by eye on top and side renders, not measured.
- Not yet used by the committed `cm4_carrier.kicad_pcb`, which still names the stock placeholder path because the exporter has no custom-model path.
- A GrabCAD file `L-KLS12-108-8P8C-1x1-2-YG-0-01` was tried and rejected: it is a different part (no magnetics, other body and pins).
