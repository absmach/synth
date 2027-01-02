# Prompt

Design a 4-layer USB-C rechargeable handheld barometer for JLCPCB, Class B.

- MCU: ESP32-C3-MINI-1 module with a 3.3 V rail and the strapping pins
  (EN, GPIO2, GPIO8, GPIO9) set for SPI boot and download mode.
- Pressure: BMP280 on I2C (GPIO4 SDA, GPIO5 SCL, 4.7k pull-ups, address
  0x76).
- Display: a 4-pin header for a common 0.96 in I2C OLED module on the same
  bus, in the order GND, VCC, SCL, SDA.
- Power: USB-C sink with 5.1k CC pull-downs and ESD on D+/D-. A BQ24074
  power-path charger takes 5 V from VBUS, charges one LiPo cell on a JST PH
  connector, and feeds the system rail. An AP7361C-3.3 LDO makes 3.3 V.
- Charger settings: 500 mA USB input limit, about 300 mA charge current, no
  thermistor, and a charge LED on the CHG pin.
- Battery level: a 100k/100k divider from the cell to GPIO0 with a filter
  capacitor.
- Controls: reset, boot and one user button, with pull-ups and debounce.
- USB D+/D- go to GPIO19/GPIO18 for programming and serial.
