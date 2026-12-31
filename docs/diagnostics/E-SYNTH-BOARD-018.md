# E-SYNTH-BOARD-018 — duplicate area name

**Severity:** error
**Stage:** lowering

## What this means

Two `area` blocks have the same name. The name is how a rule of the exported
board refers to the area, so each area has its own. The first one stands and
the second is left out.

## Minimal reproduction

```synth
board "x" {
  layers 4
  area "underFPGA" { polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) limits { min_drill 0.2mm } }
  area "underFPGA" { polygon (30mm, 10mm) (40mm, 10mm) (40mm, 20mm) limits { min_drill 0.2mm } }
}
```

## Suggested fix

Give each area its own name. Two places that share limits are two areas,
each stating them:

```synth
area "underFPGA" { polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) limits { min_drill 0.2mm } }
area "underDDR" { polygon (30mm, 10mm) (40mm, 10mm) (40mm, 20mm) limits { min_drill 0.2mm } }
```

See [manufacturing limits](../manufacturing-limits.md#limits-inside-an-area).
