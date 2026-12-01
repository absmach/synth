# Bring-up plan (not run)

1. Inspect for solder bridges and zener/diode orientation.
2. Power J1 from a current-limited 24 V supply at 100 mA. Measure V24, V5,
   +3V3 and GND; expect 24 V, 5.0 V and 3.3 V.
3. Flash the MCU over SWD J9 and check the RUN LED.
4. Apply 24 V to DI1..DI8 in turn; read the GPIO states.
5. Load DO1..DO4 with a resistive load and check the high-side switch and
   flyback with an inductive load.
6. Inject 4 and 20 mA into AI1/AI2; measure the ADC voltage (0.5-2.5 V
   expected after the divider).
7. Test RS-485 at 9600 baud with and without the J10 termination jumper.

No step above was performed.
