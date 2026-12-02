# Prompt

Using the synth mcp server, design a 90 x 36 mm DIN-rail 24 V industrial I/O
module for JLCPCB on four layers. It needs 8 x 24 V digital inputs with a
series resistor, divider and 3.3 V clamp; 4 x 24 V high-side outputs using a
P-MOSFET, an NPN level shift, a 12 V gate zener, a 1.1 A PTC and a flyback
diode; 2 x 4-20 mA inputs using a 250 ohm 0.1 % shunt, a 5 V MCP6022 buffer
and a 2:1 divider into the MCU ADC; RS-485 with a THVD1450, a TVS array and a
selectable 120 ohm termination; an STM32G030K8 with SWD, UART, reset and
status LEDs; and six test points.

Input power is 24 V through a 33 V PTC, reverse-block SS36 and SMBJ30A clamp.
Make 5 V with an LMR38010 and 3.3 V with an LP5907. Put field terminals on
the board edges and keep the service header and LEDs reachable. Use the
registry parts where they exist and author only the datasheet-backed
D-MOSFET part. Keep the design honest: this is a Class D qualification
artefact, not a certified product. Add the board to the qualification matrix
and record the routing, DRC and fab result rather than claiming a pass.
