#!/usr/bin/env python3
"""Give every din-io footprint a 3D model and make the paths portable.

KiCad ships the MountingHole and TestPoint_Pad footprints without a model.
Use the nearest real M2.5 Wuerth spacer for the mounting holes and KiCad's
2.5 mm test-point loop for the test pads. Rewrite absolute KiCad model paths to
${KICAD10_3DMODEL_DIR} so the project moves between machines.

Run after `synth export-kicad`:

    python3 models/patch_models.py kicad/din_io.kicad_pcb
"""
import os
import pathlib
import sys

import pcbnew

MODELS = {
    "H": "${KICAD10_3DMODEL_DIR}/Mounting_Wuerth.3dshapes/"
    "Mounting_Wuerth_WA-SMSI-M2.5_H2mm_9774020151.step",
    "TP": "${KICAD10_3DMODEL_DIR}/TestPoint.3dshapes/"
    "TestPoint_Loop_D2.50mm_Drill1.0mm.step",
    "FUSE": "${KICAD10_3DMODEL_DIR}/Capacitor_SMD.3dshapes/C_1812_4532Metric.step",
}


def main(path: str) -> int:
    board = pcbnew.LoadBoard(path)
    changed = 0
    for fp in board.GetFootprints():
        ref = fp.GetReference()
        models = fp.Models()
        key = (
            "TP"
            if ref.startswith("TP")
            else "H"
            if ref.startswith("H")
            else "FUSE"
            if ref.startswith("F")
            else None
        )
        if models.size() == 0:
            if key is None:
                print(f"no model rule for {ref}", file=sys.stderr)
                return 1
            model = pcbnew.FP_3DMODEL()
            model.m_Filename = MODELS[key]
            models.push_back(model)
            changed += 1
            continue
        rebuilt = []
        for model in models:
            name = model.m_Filename
            if key is not None and (
                "MountingHole.3dshapes" in name
                or "TestPoint_Pad" in name
                or "Fuse_1812" in name
            ):
                name = MODELS[key]
                changed += 1
            else:
                name = name.replace(
                    "/usr/share/kicad/3dmodels/", "${KICAD10_3DMODEL_DIR}/"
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

    root = pathlib.Path(__file__).parent
    kicad_dir = (root / ".." / "kicad").resolve()
    kicad_models = pathlib.Path(
        os.environ.get("KICAD10_3DMODEL_DIR", "/usr/share/kicad/3dmodels")
    )
    missing = []
    for fp in board.GetFootprints():
        for model in fp.Models():
            name = model.m_Filename
            resolved = name.replace("${KICAD10_3DMODEL_DIR}", str(kicad_models))
            resolved = resolved.replace("${KIPRJMOD}", str(kicad_dir))
            if not pathlib.Path(resolved).is_file():
                missing.append((fp.GetReference(), name))
    print(f"assigned {changed} models; {len(missing)} unresolved")
    for ref, name in missing:
        print(f"  {ref}: {name}")
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
