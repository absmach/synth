# PT100 4-wire RTD analog front end (SYN-363)

Status: design, placement and a FreeRouting route that **re-routes clean on
`main`**: KiCad DRC 0 errors, 0 warnings, 0 unconnected items on default
settings, regenerated on 2026-12-04, and re-routed in CI by the qualification
matrix. The board is **not fabricated and not tested on hardware**. The
SI/PI/RF review is being carried out by the designated reviewer; the automated
evidence is in this README and the open items are under Known limits and gaps.
The analog accuracy has not been measured, and several sourcing and decoupling
items are open.

Intended use: a bench or lab 4-wire PT100 front end with a USB readout. It is a
compact mixed-signal board on a single ground plane, not an instrument. Do not
use it for a product or a safety function until the review items under Known
limits and gaps are closed.

## What it is

- 4-wire PT100 input on J2 (1x4, 2.54 mm): pin 1 F+, pin 2 S+, pin 3 S-, pin 4
  F-. The force pair carries the excitation current; the sense pair reads the
  element.
- Input filter: R_S1/R_S2 1k 0.1 %, C_D 100 nF X7R across the pair, C_CM1/C_CM2
  10 nF C0G to GND, C_F 10 nF C0G on F+.
- U1 TI ADS124S08 24-bit delta-sigma ADC (VQFN-32, exposed pad) with the
  internal PGA and IDAC1. AIN0 is the force output, AIN1/AIN2 the differential
  sense input. The firmware is expected to select 1 mA excitation.
- U3 TI REF5025AIDR 2.5 V reference on REFP0/REFN0. C_RI and C_RV are 1 uF.
- U2 Raspberry Pi RP2350A (QFN-60), U4 W25Q128JVSIQ QSPI flash (SOIC-8 208 mil, registry `w25q128_flash_208mil`), Y1 ECS-120-20-33-TR
  12 MHz crystal with 33 pF C0G load caps, J3 3-pin SWD header, RUN pull-up.
- J1 USB-C receptacle (HRO TYPE-C-31-M-12), 5.1k CC1/CC2, 27R series on D+/D-,
  D1/D2 SOD-323 TVS on D+/D-. U5 TI LP5907-3.3 LDO (250 mA) makes +3V3 from
  VBUS.
- L2 600 ohm at 100 MHz ferrite bead isolates +3V3A for U1 and U3.
- Four M2.5 non-plated mounting holes at (6, 3.5), (39, 3.5), (6, 40.7) and
  (39, 40.7) mm.
- 40.0 x 44.2 mm rectangular board, 1768 mm², 4 layers, 1.586 mm declared
  stackup (1.6 mm nominal FR4). Board source `rtd_afe.synth`, placement sidecar
  `rtd_afe.placement.layout.toml` (board millimetres). The schematic has no
  sidecar; the compiler lays it out by group.

## Signal chain

J2 -> R_S1/R_S2 and the C_D/C_CM/C_F network -> U1 AIN1/AIN2. The reference is
absolute: VREF = 2.5 V from U3. The current is not used as the reference, so the
IDAC's absolute accuracy and drift limit the measurement unless the firmware
calibrates them. That trade is deliberate and is called out as an open accuracy
item under Known limits and gaps.

Nominal filter corners (this work, assuming the 2 k filter resistance dominates
the 100 to 250 ohm PT100):

| Path         | Elements                                                              | Corner         |
| ------------ | --------------------------------------------------------------------- | -------------- |
| Differential | R_S1 + R_S2 = 2 k, C_D 100 nF + C_CM1/C_CM2 in series (5 nF) = 105 nF | about 758 Hz   |
| Common mode  | R_S 1 k, C_CM 10 nF                                                   | about 15.9 kHz |

C_D is ten times each C_CM, so capacitor mismatch turns into little differential
error. C_CM and C_F are C0G; C_D is X7R because no 0603 C0G 100 nF is stocked. The `.synth` notes say "about 720 Hz"; the
difference is only the equivalent capacitance assumed there (110 nF instead of
105 nF). The ADC's digital filter and the chosen output data rate are firmware
settings and are not in this repository.

Excitation and common mode: IDAC1 sources 1 mA into AIN0/F+, through the PT100,
out of F- and through R_BIAS 1k to GND. R_BIAS lifts the RTD common mode to
about 1.0 V plus the RTD drop (about 1.1 V at 100 ohm, 1.25 V at 250 ohm). The
gain-dependent PGA common-mode limit was not re-checked against SBAS660C in this
work; see Known limits and gaps.

## Ground

One GND plane on all four copper layers. There is no AGND/DGND split and no tie
resistor. The ADC's AVSS, AVSS_SW, REFN0, REFCOM, exposed pad, DGND pin (14) and
CLK pin (17) return to the same plane as the MCU, flash, USB and LDO. The board
was reopened with `pcbnew.LoadBoard` and asserted to have `GND` and no `AGND` or
`DGND` net. Issue
#363 asked for an AGND/DGND split; the issue owner signed off on the single
plane instead (2026-12-04). The return-via advisories on the digital nets are listed under Known limits and
gaps for the SI review.

## Placement and routing

Status: routed with KiCadRoutingTools `ebc832a` (the CI pin) on KiCad 10.0.8, Synth from
current `main` (`5ce388ff`, plus the working-tree source updates in this pass:
company, 4-layer stackup, USB class voltage, decoupling placement hints).
Default settings; the export record is `evidence.json` (verdict READY). The
previous committed route used FreeRouting 2.4.1; the route is under review by
the designated reviewer.

- Analog left, digital right, packed rather than spread. The input chain is J2
  at (14.8, 41.7) mm, the RC filter just above it and U1 at (12, 25.1) mm. The
  reference and support parts sit in the top-left: U3 at (10.5, 11.6) mm, C_RI
  at (4.8, 11.3) mm, L2 at (13, 6.5) mm, C_RO at (16, 13.6) mm and R_RST at
  (19.8, 14) mm, with R_CC2 at (21, 11.5) mm. The digital core is U2 at
  (28, 29.6) mm, U4 at (22, 19) mm and Y1 at (28, 36.3) mm. U5 is at
  (36.5, 10.5) mm and J3 at (28, 41.7) mm on the bottom edge.
- The outline is fitted to the placement: 40.0 x 44.2 mm, 1768 mm². The largest
  bare rectangle was 7 x 8 mm (56 mm²) on the earlier route (not re-measured after the C_IO, L1 and U4 moves), down from 19 x 19 mm (361 mm²) on the
  50.1 x 44.1 mm rectangle. The board is not a scaled copy: the groups were
  re-packed, so the RTD and AIN lengths changed (RTD_FP 16.51 mm, AIN1
  12.18 mm, AIN2 13.52 mm) and VREF is 37.95 mm of track on F.Cu in the current
  route, still with C_RV at REFP0.
- J2 and J3 are both at y = 41.7 mm; their bodies end about 0.71 mm from the
  bottom edge. J1's body is centred on the 40.0 mm top edge (body centre
  x = 22.55 mm), 1.27 mm from it. The sidecar pins footprint origins, which is
  how `main` reads it; J1, J2, J3 and R_DP have origins off their body centre. The extra 1 mm of height over the first compact pass gives
  U2's top-row escapes room; that is what makes the centred connector route
  without an untied GND fragment.
- The sidecar carries a plain rectangular `[[outline]]` (x 2.50..42.50,
  y -0.01..44.20); there is no notch and no post-export cut.
- U1's CLK pin (17), strapped to GND, is tied by a sidecar GND via under the
  package at (13.54, 23.65) mm; without it the pad's F.Cu fill is cut off
  between the +3V3 and RESET escapes.
- The RTD/input nets and VREF are on F.Cu only, with no layer change. QSPI is
  mostly on F.Cu, with SS/SD1/SD2 changing layer. SPI_SCK/MOSI/MISO/CS, USB_DN,
  XOUT and some ADC-control nets change layers; see the SI findings below.
- 447 track segments, 104 vias, 40 nets, 0 open. 100 vias are 0.6/0.3 mm and
  4 the compact 0.46/0.20 mm. No via sits inside a pad.
- `kicad-cli pcb drc --severity-all --refill-zones`: 0 errors, 0 warnings, 0
  unconnected items. The schematic and board carry identical connectivity, pad
  by pad. `pcbnew.LoadBoard` reopens the board and confirms one GND plane with
  no AGND or DGND net.
- Synth's signal-integrity pass, on default settings: 10 non-blocking
  `W-SYNTH-DRC-016` findings (layer changes with no ground-return via within
  0.80 mm), none on an RTD, AIN or VREF net. No parallel-run findings.
- Silkscreen: notable parts only (passive refdes hidden by `[labels]` sidecar entries); no DRC warning (the C_DVB label is placed inboard by the sidecar). U1 has a hard label override at (16, 30.6) mm;
  29 passives/TVS and H1/H2/H3/J1/J3 have their reference label hidden because
  the compact refdes field has no clear spot. Their refdes remain in the BOM, PnP
  and schematic.

## Checks

From the repository root, with the routing engines installed
(`scripts/setup-routing-engines.sh`):

```
cargo build -p synth-cli
target/debug/synth export-kicad qualification/class-b/rtd-afe/rtd_afe.synth \
  --out /tmp/rtd-afe/kicad --gerbers --drill --step --pnp
kicad-cli pcb drc --severity-all --refill-zones /tmp/rtd-afe/kicad/rtd_afe.kicad_pcb
kicad-cli sch erc /tmp/rtd-afe/kicad/rtd_afe.kicad_sch
```

That exports and autoroutes the board, runs DRC and ERC on the result, and the
board is reopened in pcbnew to check that it has one GND plane. The fine-pitch
return-via relaxation is opt-in (`--fine-pitch-return-via-advisory`); the
committed evidence was produced without it. The export writes the KiCad project
into `kicad/`, the manufacturing package into `fab/` and the STEP model into
`models/`, and the committed files are those outputs. The staging harness that
drove the run, and the router JAR and its JRE (git-excluded, under `tools/`),
are not committed with the package.

Current result:

| Check                                       | Result                                                                                                                  |
| ------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| KiCad DRC (errors / warnings / unconnected) | 0 / 0 / 0                                                                                                               |
| Schematic/board connectivity                | identical, 181 pads in 40 nets                                                                                          |
| pcbnew reopen                               | OK                                                                                                                      |
| Ground                                      | one GND plane; no AGND or DGND net                                                                                      |
| KiCad ERC (errors / warnings)               | 0 / 1                                                                                                                   |
| Synth routing state                         | routed, 0 open nets                                                                                                     |
| Synth release                               | `production_status: production`, `release_ready: true` (router/export gates only; not a fab approval, see `gate_scope`) |
| Synth SI findings                           | 10, none blocking (10 `W-SYNTH-DRC-016`)                                                             |
| Qualification matrix                        | `rtd-afe` row is skipped in CI (see `matrix.toml`); this KRT route passes locally                                                                                           |

The ERC warning is a library-comparison warning, not a connectivity error: the
embedded REF5025ID symbol differs from the installed library copy. KiCad's
schematic-parity check lists 78 naming and field items, none of them a
connection.

## Committed artifacts

- `kicad/`: routed PCB, schematic, symbol library, project and DRC rules.
- `fab/`: the manufacturing package -- `bom.csv`, `cpl.csv` (pick-and-place)
  and `gerbers.zip` (the Gerbers and the Excellon drill files).
- `images/`: 3D top, bottom and angled views and the schematic. The 3D views
  are rendered with `kicad-cli pcb render`, the schematic with
  `kicad-cli sch export pdf` and `pdftoppm`.
- `models/`: `rtd_afe.step`, the board STEP with 3D models, exported by `kicad-cli pcb export step --no-dnp`; the 3D views use the same models. Stock KiCad models, except the ADS124S08 and RP2350, which use the simplified models in `models/` (from datasheet dimensions, not vendor CAD), and the USB-C receptacle, which uses the GrabCAD model in `../models/` (see its README for source and offset). The STEP and the 3D images are made from a scratch copy of the board that names these models; the committed `kicad_pcb` still names KiCad's library path for the USB-C file, because the exporter has no custom-model path yet. The mounting holes have no model (the KiCad MountingHole step files are not installed).
- `rtd_afe.synth`, `rtd_afe.placement.layout.toml`: the design sources.
- `SHA256SUMS`: hashes of the artifacts.

The committed `kicad/`, `fab/`, `images/` and `models/` were regenerated from
this tree; `fab/bom.csv` carries the source pins (C_D, L1, Y1 included).

The numbers above are as those commands produce them. The qualification review
record, the raw release/DRC/ERC reports and the regeneration harness are not
committed with the package; the git history holds them. Synth's own release
record is a router/DRC gate, not a fabrication approval or a component review.

## Known limits and gaps

- No VBUS fuse, TVS or reverse-polarity protection. D1/D2 protect only D+/D-.
  CC1/CC2 have no TVS. The USB shield is tied directly to GND.
- D1/D2 are pinned to ESD5V0B03-323 (LCSC C521915) in the source; the registry
  part is generic and the BOM's `ESD` value text is a placeholder.
- The BOM carries `dielectric`, `voltage`, `tolerance` and `power` columns from
  the source, so the C0G filter caps and the 0.1 % resistors are visible to an
  assembler. Empty cells mean the source does not declare that attribute.
- The source declares `requires via_in_pad` and the manufacturer profile
  `jlc-filled-via`. This route has no via inside a pad, but a re-route can bring
  one back, and JLCPCB has not accepted that process.
- There are no test points. The 12-pad set (rails, reference, USB and SWD) was
  tried on the earlier outline; every routing attempt left GND islands. The
  top-left area it used now holds the reference cluster.
- No VBUS current budget was measured. The LDO is 250 mA; the RP2350 datasheet
  peak plus the ADC, reference and flash is expected to be below it, but this
  was not checked against the loads.
- The reference is absolute, not ratiometric. IDAC accuracy and drift therefore
  enter the result; no calibration or IDAC accuracy check was done.
- The unused ADC analog inputs (AIN3..AIN11, AINCOM), REFP1/REFN1, the ADC GPIOs
  and pin 25 are left open. Their termination is not covered by a datasheet
  review here.
- The firmware does not exist in this repository: gain, data rate, IDAC value,
  register map, USB descriptors and calibration are all unwritten/untested.
- Synth has no free-text silkscreen primitive, so the board name and revision
  are not on the copper. Header pin functions are not labelled on the silk.
- The board is 40.0 x 44.2 mm (1768 mm²), down from the 50.1 x 44.1 mm
  rectangle and the earlier 63.1 x 51.1 mm. The floorplan packs the analog chain
  and reference at the left and the MCU/flash/crystal and USB at the right, with
  the groups interlocking vertically instead of sitting in two sparse columns.
  It is not a proven densest layout, and the route is sensitive to small
  placement changes.
- The sidecar carries a plain rectangular `[[outline]]`, not a notch; the
  exporter reproduces it without a post-export cut.
- 29 passives/TVS and H1/H2/H3/J1/J3 have their reference label hidden because
  the refdes field has no clear spot in the compact layout. The refdes are still in
  the BOM, PnP and schematic.
- RP2350 decoupling is below the recommendation. The board has four IOVDD 100 nF
  caps (C_IO1..C_IO4) for six IOVDD pins, and two DVDD caps (C_DV1, C_DV2) plus
  C_DVB bulk for three DVDD pins. Raspberry Pi's hardware design guide (section
  2.2.1) recommends one 100 nF per power pin, with pins 53/54 sharing one. Four
  more caps could not be placed without breaking routing; left for the SI/PI
  review.
- L1 is pinned to Sunlord MPL2012S3R3MHT (C98331, 0805); its DCR and saturation current are not checked against the RP2350 datasheet. The Pi-recommended Abracon AOTA-B201610S3R3-101-T (C42411119) does not fit the 0805 footprint.
- C_D is X7R 0603 (C14663), not C0G: no 0603 C0G 100 nF is stocked. A 1206 C0G part (C170182) broke routing and was reverted.
- Y1 is pinned to C2449814 (exact MPN).
- Issue #363 asked for an AGND/DGND split; this board uses one GND plane, which
  the issue owner signed off on (2026-12-04).
- No GitHub issue numbers are linked for the Synth defects listed above.
- The mounting holes leave 2.15 to 2.24 mm of material around a 2.7 mm hole, the ISO 273 fine clearance for M2.5.
  J2/J3 are about 0.71 mm from the bottom edge and J1 1.27 mm from the top.
  The enclosure and screw-head clearance are mechanical check items.
- The KiCad ERC library-name warnings remain (see above). They do not affect
  the netlist.

## Not verified

- Analog accuracy, noise, linearity, drift and the actual PT100 reading.
- The IDAC absolute accuracy/drift, PGA common-mode range at the chosen gain,
  the ADC's unused-input termination, and the RC filter against the chosen ADC
  data rate.
- The 1.1 V core regulator, the 12 MHz crystal's ESR/drive level, the flash
  QSPI timing, and the USB full-speed signal integrity.
- ESD, surge, reverse polarity and USB-C compliance.
- Mechanical fit, connector and header orientation, mounting-hole clearance.
- Any fabrication or assembly check. Nothing was sent to a fab house.
- Any part was bought or measured. Part-level registry reviews exist; the HRO
  and Tech Public datasheets were read as scans.
