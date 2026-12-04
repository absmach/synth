#!/usr/bin/env python3
"""Make 3D model paths portable and report unresolved models.

Run after `synth export-kicad`:

    python3 models/patch_models.py kicad/i2c_sensor_node.kicad_pcb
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
}


def main(path: str) -> int:
    board = pcbnew.LoadBoard(path)
    changed = 0
    for fp in board.GetFootprints():
        ref = fp.GetReference()
        models = fp.Models()
        key = "TP" if ref.startswith("TP") else "H" if ref.startswith("H") else None
        if models.size() == 0 and key is not None:
            model = pcbnew.FP_3DMODEL()
            model.m_Filename = MODELS[key]
            models.push_back(model)
            changed += 1
            continue
        rebuilt = []
        for model in models:
            name = model.m_Filename.replace(
                "/usr/share/kicad/3dmodels/", "${KICAD10_3DMODEL_DIR}/"
            )
            if name != model.m_Filename:
                changed += 1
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

    kicad_dir = pathlib.Path(path).resolve().parent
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
