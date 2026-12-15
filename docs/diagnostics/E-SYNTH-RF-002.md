# E-SYNTH-RF-002 — multiple RF feeds on one net

**Severity:** error
**Stage:** erc — rf

## What this means

An RF net is point to point: one radio's `rf_feed` pin to one antenna's, or to the connector (a u.FL, an SMA) a cable antenna attaches to. Both ends carry `rf_feed`, so that pair is the ordinary link. Two radios, or two antennas or antenna connectors, on one net bridge feeds and break the antenna/feedline impedance contract.

## Minimal reproduction

```synth
board "x" {
  component A1: antenna "ant_chip_2g4"
  component A2: antenna "ant_helical_433mhz"
  component U1: mcu "nrf52840"
  connect U1.ant -> A1.feed
  connect U1.ant -> A2.feed
}
```

## Suggested fix

Use exactly one antenna per RF feed, or pass through an RF switch or balun.
