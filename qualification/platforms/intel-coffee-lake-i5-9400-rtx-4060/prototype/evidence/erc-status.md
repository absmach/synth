# KiCad ERC evidence

KiCad 10.0.9 ERC ran on `source-export.kicad_sch`, exported from the Synth source bound in `erc-evidence.json`. After the source marked the unused ATX −12 V pin J9.14 as not connected, the same marker was added to the exported schematic. The project used the package's platform-local KiCad footprint table. ERC now reports zero errors and two warnings:

- J9.14 is the standard ATX 24-pin −12 V input and is not used by this board; its explicit no-connect is supported by [Supermicro's motherboard ATX pin-definition table](https://www.supermicro.com/manuals/motherboard/H270/MNL-1914.pdf#page=51).
- `lib_symbol_mismatch`: two BSS138 instances differ from KiCad's `Transistor_FET:BSS138` symbol. Review the authored symbol pin order against the MOSFET datasheet and the part declaration.

The source, schematic, and raw ERC JSON hashes are recorded in `erc-evidence.json`. ERC has no errors, but the two warnings remain open and are not being waived.
