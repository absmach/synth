#!/usr/bin/env python3
"""Make the board's 3D model paths portable and complete.

Run after ``synth export-kicad``:

    python3 models/patch_models.py kicad/i2c_sensor_node.kicad_pcb

* A model shipped with KiCad is rewritten from an absolute path to
  ``${KICAD10_3DMODEL_DIR}/...`` so the project is portable.
* A model KiCad does not ship (the HRO USB-C receptacle, the 1812
  polyfuse, the 1.5 mm test-point pad and the 2.5 mm mounting hole) is
  pointed at the deterministic local copy under ``models/``. The 1812
  polyfuse uses KiCad's stock 1812 (4532 metric) chip body, the same
  package outline.
  Those four files are committed beside this script.
* A footprint with no model at all gets a local fallback, so every part
  in the exported board resolves to a file.

The script exits non-zero if any model still cannot be resolved.
"""
import os
import pathlib
import sys

import pcbnew

# KiCad's 3D library does not ship these exact files. The committed copies
# are the nearest stock geometry of the same package; the board entry keeps
# its own placement and orientation.
LOCAL_MODELS = {
    "Fuse_1812_4532Metric.step": "Fuse_1812_4532Metric.step",
    "USB_C_Receptacle_HRO_TYPE-C-31-M-12.step":
        "USB_C_Receptacle_HRO_TYPE-C-31-M-12.step",
    "TestPoint_Pad_D1.5mm.step": "TestPoint_Pad_D1.5mm.step",
    "MountingHole_2.5mm.step": "MountingHole_2.5mm.step",
}

# For a footprint whose library entry carries no model at all.
FALLBACK_MODELS = {
    "H": "MountingHole_2.5mm.step",
    "TP": "TestPoint_Pad_D1.5mm.step",
}


def main(path: str) -> int:
    board = pcbnew.LoadBoard(path)
    kicad_models = pathlib.Path(
        os.environ.get("KICAD10_3DMODEL_DIR", "/usr/share/kicad/3dmodels")
    )
    kicad_dir = pathlib.Path(path).resolve().parent
    local_dir = kicad_dir.parent / "models"

    changed = 0
    for fp in board.GetFootprints():
        ref = fp.GetReference()
        models = fp.Models()
        if models.size() == 0:
            key = "TP" if ref.startswith("TP") else "H" if ref.startswith("H") else None
            fallback = FALLBACK_MODELS.get(key)
            if fallback is None:
                print(f"  {ref}: no model and no fallback", file=sys.stderr)
                continue
            model = pcbnew.FP_3DMODEL()
            model.m_Filename = "${KIPRJMOD}/../models/" + fallback
            models.push_back(model)
            changed += 1
            continue

        rebuilt = []
        for model in models:
            name = model.m_Filename
            basename = pathlib.PurePosixPath(name.replace("\\", "/")).name
            absolute = (
                name.replace("${KICAD10_3DMODEL_DIR}", str(kicad_models))
                .replace("${KICAD8_3DMODEL_DIR}", str(kicad_models))
                .replace("${KICAD9_3DMODEL_DIR}", str(kicad_models))
            )
            if basename in LOCAL_MODELS and not pathlib.Path(absolute).is_file():
                name = "${KIPRJMOD}/../models/" + LOCAL_MODELS[basename]
                changed += 1
            elif name.startswith("/usr/share/kicad/3dmodels/"):
                name = name.replace(
                    "/usr/share/kicad/3dmodels/", "${KICAD10_3DMODEL_DIR}/"
                )
                changed += 1
            elif not pathlib.Path(absolute).is_file():
                print(
                    f"  {ref}: unresolved model {name} (no local fallback)",
                    file=sys.stderr,
                )
            new_model = pcbnew.FP_3DMODEL()
            new_model.m_Filename = name
            new_model.m_Offset = model.m_Offset
            new_model.m_Scale = model.m_Scale
            new_model.m_Rotation = model.m_Rotation
            rebuilt.append(new_model)
        models.clear()
        for model in rebuilt:
            models.push_back(model)

    pcbnew.SaveBoard(path, board)

    missing = []
    for fp in board.GetFootprints():
        for model in fp.Models():
            name = model.m_Filename
            resolved = name.replace("${KICAD10_3DMODEL_DIR}", str(kicad_models))
            resolved = resolved.replace("${KIPRJMOD}", str(kicad_dir))
            if not pathlib.Path(resolved).is_file():
                missing.append((fp.GetReference(), name))
            elif not name.startswith("${"):
                missing.append((fp.GetReference(), name + " (not portable)"))
    print(f"patched {changed} model path(s); {len(missing)} unresolved")
    for ref, name in missing:
        print(f"  {ref}: {name}")
    return 1 if missing else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(f"usage: {sys.argv[0]} <board.kicad_pcb>")
    sys.exit(main(sys.argv[1]))
