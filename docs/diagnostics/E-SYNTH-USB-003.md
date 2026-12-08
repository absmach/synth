# E-SYNTH-USB-003 — too much capacitance on USB power at plug-in

**Severity:** warning
**Stage:** erc — power

## What this means

The capacitors from a USB connector's VBUS to ground add up to more than 10 µF. They all charge at once when the cable goes in. The surge can pull the host's supply down, reset other devices on it, or make the port switch off. USB 2.0 therefore limits a device to 10 µF at plug-in, unless the device limits the inrush current itself.

What is counted:

- capacitors on VBUS, and on a net behind a fuse, ferrite bead or inductor, because those do not limit the surge;
- not capacitors behind a regulator or load switch, unfitted (`dnp`) capacitors, or capacitors whose value cannot be read.

A 10 % margin lets a 100 nF bypass sit beside a 10 µF capacitor. A board that drives VBUS itself is the host side and is not checked.

## Minimal reproduction

```synth
board "usb_vbus_bulk" {
  layers 2
  component J1: connector "usb_c_receptacle"
  component C1: capacitor "c_generic_0805" value "10uF"
  component C2: capacitor "c_generic_0805" value "22uF"

  connect J1.vbus -> C1.p1
  connect J1.vbus -> C2.p1
  connect J1.gnd -> C1.p2
  connect J1.gnd -> C2.p2
}
```

## Suggested fix

Keep one 10 µF capacitor at the regulator's input, with a 100 nF bypass at the connector if wanted. Put further bulk on the regulator's output. If the input needs more than 10 µF, place a load switch with a controlled rise time between VBUS and the bulk.
