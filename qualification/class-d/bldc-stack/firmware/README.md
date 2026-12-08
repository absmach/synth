# BLDC stack firmware (TIM1 gate drive)

`bldc_pwm.c` configures TIM1 on the STM32G030K8 control board for the IR2101 gate drivers:

- six complementary outputs, centre-aligned at 20 kHz (`ARR` 1600 at 64 MHz);
- dead time `DTG = 45`, which is 703 ns at tDTS = 15.625 ns, the value the ngspice gate model in `power/power.synth` requires (500 ns overlapped by 44 ns at the worst corner);
- `FAULT_N` on `PA6` = `TIM1_BKIN`, `BKP = 0` (active low), `BKE = 1`, `AOE = 0`: the comparator's fault forces all six outputs low in hardware and TIM1 keeps `MOE` clear until `bldc_pwm_enable()`, which refuses while `FAULT_N` is low. That is the fault latch the power board does not have;
- duty clamped to 95 %, so the low side is on for at least 2.5 us each period to recharge the bootstrap capacitors (an assumption to confirm on the bench).

`GATE_EN` (`PB9`) is a plain GPIO output; drive it low in the break interrupt before returning.

## Check

```sh
gcc -Wall -Wextra -Werror -o /tmp/t test_bldc_pwm.c bldc_pwm.c && /tmp/t
```

The host test checks the register values the code writes, not the hardware. The bit positions were written from the STM32G0 reference manual (RM0454) and are not run on a target. There is no ARM toolchain in this repository's CI, so this is not built for the MCU there.
