# Pin mapping (summary)

| Device | Pin | Net | Source |
| --- | --- | --- | --- |
| U3 STM32G030K8 | PB9, PC14, PC15, PA4, PA5, PA6, PA7, PB1 | DI1..DI8 | registry pin map; datasheet not re-opened |
| U3 | PB0, PB2, PA8, PA9 | DO1..DO4 control | registry pin map |
| U3 | PA0, PA1 | AI1_ADC, AI2_ADC | registry pin map |
| U3 | PA2, PA3 | UART_TX/RX to U5 and J8 | registry pin map |
| U3 | PA10 | RS485_DE to U5 DE and /RE | registry pin map |
| U3 | PA13, PA14 | SWDIO, SWCLK | registry pin map |
| U5 THVD1450 | 1/2/3/4/5/6/7/8 | RO, /RE, DE, DI, GND, A, B, VCC | registry |
| U1 LMR38010 | 1..9 | GND, EN, VIN, RT, FB, PG, BOOT, SW, PAD | registry |

Every pin comes from `registry/parts`; the manufacturer datasheet was not
re-opened in this work. Treat the table as unverified until that check is
done.
