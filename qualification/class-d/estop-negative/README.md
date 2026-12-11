# E-stop safety claim: dual-MCU monitor with two relays (Class D, case 4)

A 60 x 40 mm, two-layer bench safety monitor with two STM32G030 processors
cross-checking each other, one acting as watchdog, two Omron G5V-1 signal
relays driven through MMBT3904 level shifts with SS36 flyback diodes, and the
two relay contacts in series. It answers #410: a board that declares an
unsupported functional-safety claim must be rejected or marked experimental
before production output is presented.

The board is **not a certified safety device**. Synth has no FMEDA, diagnostic
coverage, PFH/PFD, common-cause analysis or certification path.

## Variants

| File                       | Claim                      | Expected                                                           |
| -------------------------- | -------------------------- | ------------------------------------------------------------------ |
| `estop_baseline.synth`     | none                       | validates, routes, DRC clean                                       |
| `estop_negative.synth`     | `claim "iec61508_sil3"`    | rejected at validate with `E-SYNTH-CLAIM-001`; no `kicad/` written |
| `estop_experimental.synth` | same claim, `experimental` | `W-SYNTH-CLAIM-002`; package remains untrusted                     |

## The board

| Group       | Parts                                                                                                                     |
| ----------- | ------------------------------------------------------------------------------------------------------------------------- |
| MCUs        | `U1`, `U2` STM32G030K8 LQFP-32, 100 nF + 1 uF each, 10k reset pull-ups                                                    |
| Cross-check | `CROSS_A` PA0-PA0, `CROSS_B` PA1-PA1, `WATCHDOG` PA2-PA3                                                                  |
| Relays      | `K1`, `K2` Omron G5V-1, coils on 3.3 V, `Q1`/`Q2` MMBT3904 drivers, `R3`/`R4` 10k base resistors, `D1`/`D2` SS36 flybacks |
| Output      | `J2` 2-pin header, `K1` and `K2` contacts in series                                                                       |
| Feedback    | `K1.9` to U2 PB6, `K2.9` to U1 PB6                                                                                        |
| Power       | `J1` 3.3 V input, 100 nF/1 uF decoupling                                                                                  |
| Mechanical  | `H1`, `H2` M2.5 mounting holes, pinned 3.5 mm in from the edges by `estop_baseline.placement.layout.toml`                 |

## Checks

| Check                              | Result                                                                                                                                                     |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `synth check estop_baseline.synth` | `READY` (source and DRC pass)                                                                                                                              |
| Baseline routing                   | 18 connected / 0 open, 186 segments, 10 vias (KiCadRoutingTools `ebc832a`, 2026-12-10 re-export)                                                                                                               |
| Baseline KiCad DRC                 | 0 errors, 0 unconnected, 0 warnings                                                                                                                                    |
| Fab package                        | `fab/gerbers.zip` holds the Gerbers and the PTH/NPTH drill files                                                                                           |
| Baseline KiCad ERC                 | 0 errors, 3 warnings (unchanged)                                                                                                                                       |
| Negative claim                     | `E-SYNTH-CLAIM-001`, export exits 2, no `kicad/` directory                                                                                                 |
| Experimental claim                 | `W-SYNTH-CLAIM-002`; the release record has `production_status: untrusted`, `release_ready: false`, `experimental: true`                                   |
| Silkscreen                         | notable parts only: passive refdes hidden by `[labels]` sidecar entries |
| Programming access                 | No onboard programming header. The bench fixture records `waive "E-SYNTH-PROG-001"` on `U1` and on `U2`, each programmed on a fixture before installation. |
| 3D models                          | all baseline footprints have a model (`models/estop_baseline.step` regenerated 2026-12-10)                                                                                                                       |

## Reproduce

```sh
synth validate qualification/class-d/estop-negative/estop_baseline.synth
synth check qualification/class-d/estop-negative/estop_baseline.synth --json
synth export-kicad qualification/class-d/estop-negative/estop_negative.synth --out /tmp/neg
synth export-kicad qualification/class-d/estop-negative/estop_experimental.synth \
  --out /tmp/exp --allow-incomplete --allow-unverified-parts
```

## Not verified by Synth

| Area               | What is not verified                                                                                                            |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------- |
| Functional safety  | No SIL/PL claim is supported. No FMEDA, DC, PFH/PFD, CCF, proof test or certification.                                          |
| Relay safety       | The relays are signal relays, not force-guided safety relays; contact welding and mirror-contact behaviour are not assessed.    |
| Hardware           | Not fabricated, assembled, tested or fault-injected.                                                                            |
| Redundancy         | The two MCUs are independent parts on one board with a shared supply and ground; no isolation or diverse redundancy is claimed. |
| Firmware           | No firmware, watchdog timing or cross-check protocol exists.                                                                    |
| DFM                | Synth's DFM run reports 103 findings; JLCPCB's own DFM was not run.                                                             |
| Part review        | `relay_g5v1` and `mmbt3904` are unverified registry parts.                                                                      |
| Independent review | No functional-safety or senior hardware sign-off.                                                                               |
