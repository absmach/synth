# Power budget (estimate)

| Rail | Source | Limit | Estimated load | Margin |
| --- | --- | --- | --- | --- |
| V24 | J1 field input | PTC 1.1 A hold | 4 outputs x 0.5 A + logic < 2.2 A trip; steady design load must stay below 1.1 A | **tight; 4 x 0.5 A simultaneous exceeds hold** |
| V5 | LMR38010 | 1 A | op-amp 50 mA, LDO input ~150 mA, LEDs < 10 mA | about 6x |
| +3V3 | LP5907 | 250 mA | MCU ~20 mA, RS-485 ~3 mA, LEDs ~10 mA | about 8x |

The output PTCs are per channel; the input PTC is shared. Four outputs at the
full 0.5 A would trip the input PTC. That is an open design finding.
