# E-SYNTH-DRC-033 — controlled channel has no declared fabrication stackup

An impedance-constrained channel needs the fabricator's dielectric stackup to
estimate its routed impedance and propagation delay. A layer-count default is
only an estimate and cannot qualify a channel.

Declare the copper thickness, dielectric thickness and dielectric constant for
every stackup layer, then rerun routed-copper checks. The finding names the
affected nets and endpoints and reports the routed copper length used as its
evidence. Package delay, reference-plane continuity and electromagnetic
effects remain outside this estimate and require external analysis.
