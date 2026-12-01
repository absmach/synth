# Netlist summary

Rails: V24_IN, V24_FUSED, V24, V5, +3V3, GND.

- V24_IN: J1.1, F1.1
- V24_FUSED: F1.2, D1.anode
- V24: D1.cathode, D2.cathode, bulk caps, U1.VIN, output P-MOSFET sources,
  gate pull-ups and flyback cathodes
- V5: L1.2, buck output caps, U2.VIN/EN, U4.VDD
- +3V3: U2.VOUT, U3.VDD, U5.VCC, RS-485 TVS VCC, service headers, LEDs
- GND: field ground, all IC grounds, input dividers, output NPN emitters,
  op-amp VSS, RS-485 ground and connector returns

Signals: DI1..DI8, DO1..DO4, AI1/AI2, UART_TX/RX, RS485_A/B/DE,
SWDIO/SWCLK/NRST, LED_RUN, PG_5V, FB_5V, SW, BOOT, EN_5V, RT_5V.
The complete declaration is in `din_io.synth`.
