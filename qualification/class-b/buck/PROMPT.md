# Prompt

Using synth mcp server design a four-layer 24 V in, 3.3 V out, 1 A step-down
converter for JLCPCB, about 65 x 25 mm, on a hand-pinned placement. Take a
2-pin JST XH input J1 (pin 1 +24 V, pin 2 GND) through a resettable PTC
(Ihold 1.1 A, Vmax 33 V) and an SS36 Schottky in series for reverse blocking,
then clamp the VIN node with an SMBJ30A TVS (30 V standoff, 48.4 V clamp at
12.4 A), a 47 uF 50 V electrolytic, three 10 uF 50 V X7R 1206 ceramics and a
220 nF at the regulator's VIN pin. Regulate with a TI LMR38010SDDAR (4.2 to
80 V operating, 85 V absolute maximum, 1 A, exposed pad on GND, open-drain
power-good), 800 kHz from a 33k RT resistor, a 100 nF boot capacitor, and a
UVLO divider of 1.37M over 100k (start 18.4 V, stop 16.2 V typical). Use a
6.8 uH Bourns SRN6045TA inductor and three 22 uF 25 V X5R 1206 output
capacitors. Tap the feedback divider (100k over 43.2k, 56 pF C0G
feed-forward) from the far side of the inductor, never from the switch node.
Pull power-good up to +3V3 through 100k and bring it out on J2 pin 3, with a
green fault LED lit while PG is low, and add a green power LED. Make J2 a
4-pin JST XH (pin 1 +3V3, pin 2 GND, pin 3 PG, pin 4 GND), put J1 on the left
edge and J2 on the right edge with hard hints, and put two M2.5 non-plated
mounting holes clear of the cables. Use GND pours on all four layers, 0.5 mm
power tracks with 0.2 mm clearance and 0.127 mm signals. Solder the exposed
pad to the F.Cu ground pour with a 2 x 3 array of six 0.3 mm GND vias in the
pad and declare `requires via_in_pad` with manufacturer `jlc-filled-via`.
Group the schematic by function and keep the design notes explicit.
