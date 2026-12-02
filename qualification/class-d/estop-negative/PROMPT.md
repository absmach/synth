# Prompt

Using the synth mcp server, design a 60 x 40 mm dual-channel safety monitor on
two layers. It needs two STM32G030 MCUs cross-checking each other over GPIO,
one acting as the watchdog for the other, two Omron G5V-1 signal relays driven
through MMBT3904 level shifts and SS36 flyback diodes, and the two relay
contacts wired in series to one output header. Add a 3.3 V input header,
decoupling, reset pull-ups and two mounting holes.

Then add `claim "iec61508_sil3"` to one variant and
`claim "iec61508_sil3" experimental` to another. The plain board is the
baseline. Synth must reject the unmarked claim before writing artifacts, warn
on the experimental one, and keep the experimental release untrusted. Do not
claim FMEDA, diagnostic coverage, PFH/PFD, common-cause analysis or any
certification.
