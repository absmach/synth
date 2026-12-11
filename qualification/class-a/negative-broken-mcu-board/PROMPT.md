# Prompt

Using synth mcp server write a deliberately broken two-layer board for JLCPCB
that must fail validation and name each mistake. Use a JST PH 2-pin input J1,
an AMS1117-3.3 regulator U0 and an STM32G030 MCU U1. Feed `U1.vdd` from the
regulator but leave `U1.vss` unconnected, and leave `U1.nrst` unconnected too,
which must raise E-SYNTH-CONNECT-001 for each. Declare C1 twice as a 100 nF
0603 capacitor, which must raise E-SYNTH-NAME-001, and add R1 as a generic
0603 resistor with no value, which must raise E-SYNTH-VALUE-001. Give U1 no
SWD or UART programming interface, which must raise E-SYNTH-PROG-001. Do not
fix any of the five defects.
