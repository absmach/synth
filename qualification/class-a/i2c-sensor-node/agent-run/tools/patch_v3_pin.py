#!/usr/bin/env python3
"""patch_v3_pin.py <file.kicad_sym|file.kicad_sch> [...]

The stock `Interface_USB:CH340C` symbol types V3 as a power output. On this
board VCC is 3.3 V, so V3 is tied to VCC and is not a second supply output
(the CH340C datasheet's 3.3 V connection). KiCad ERC otherwise reports a
power-output-to-power-output error against the AMS1117 output. This rewrites
only the V3 pin type to `passive`. It is a deterministic post-export patch,
applied to the committed KiCad project, like `patch_models.py`; `export/`
keeps the raw MCP output.
"""
import re
import sys

PATTERN = re.compile(
    r"(\(pin\s+)power_out(\s+line\s*\(at\s+[^)]*\)\s*\(length\s+[^)]*\)\s*"
    r"\(name\s+\"V3\")",
)

def patch(path: str) -> int:
    text = open(path).read()
    text, count = PATTERN.subn(r"\1passive\2", text)
    if count != 1:
        raise SystemExit(f"{path}: expected one CH340C V3 pin, found {count}")
    open(path, "w").write(text)
    return count

if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit(f"usage: {sys.argv[0]} <kicad_sym|kicad_sch> [...]")
    for path in sys.argv[1:]:
        patch(path)
        print(f"patched CH340C V3 pin type in {path}")
