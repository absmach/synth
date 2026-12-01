# 3D models not in KiCad's stock library

## Same_Sky_UJ2-ADH-3-TH.step

- Part: Same Sky (formerly CUI Devices) UJ2-ADH-3-TH stacked USB-A, LCSC C6731588 (J_USB1, J_USB2).
- Source: the manufacturer's 3D model download for UJ2-ADH-3-TH, https://www.sameskydevices.com/product/resource/3dmodel/uj2-adh-3-th (file `Same_Sky_UJ2-ADH-3-TH.zip`, downloaded 2026-12-01, STEP). Manufacturer terms apply; confirm them before any wider redistribution.
- Size: 3.0 MB, 10508 points, units inches. Body 16.06 mm wide, 19.43 mm deep, 17.12 mm high.
- Alignment to KiCad's `Connector_USB:USB_A_CUI_UJ2-ADH-TH_Horizontal_Stacked` footprint: `(offset (xyz 2.5 3.5 0))` and `(rotate (xyz 0 0 270))`. Checked by rendering the board with this model in a scratch copy: both receptacles sit on their pads and shield tabs, and the openings face off the board edge. The check was by eye on a 1400 px top render; it was not measured against the courtyard.
- Not yet used by the committed `cm4_carrier.kicad_pcb`, which still names the stock placeholder path because the exporter has no custom-model path.

## Not yet available

- J_ETH, UDE RB1-125B8G1A (LCSC C363353): no STEP found. GrabCAD has no match for this part (the KLS `L-KLS12-108-8P8C` jack is a different part: no magnetics, other body and pins). EasyEDA has an OBJ mesh only. The RJ45 is pads and silkscreen only in the 3D renders until a STEP is sourced.
