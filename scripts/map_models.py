#!/usr/bin/env python3
"""Copy 3D model assignments from a reference board to a new export.

usage: map_models.py <old.kicad_pcb> <new.kicad_pcb>

For every footprint Reference present in both boards, replaces the new
footprint's model list with the old footprint's (path, offset, rotation,
scale). Prints refs whose model sets changed and refs missing on either
side. Saves the new board in place. Run with KiCad's python (pcbnew).
"""
import os
import shutil
import sys
import tempfile

import pcbnew

old_path, new_path = sys.argv[1], sys.argv[2]

# pcbnew.LoadBoard resolves the project beside the board, so stage the
# reference board into the target directory under a temp name.
stage_dir = os.path.dirname(os.path.abspath(new_path))
stage_path = os.path.join(stage_dir, ".map-models-reference.tmp.kicad_pcb")
shutil.copyfile(old_path, stage_path)

def fp_models(board):
    out = {}
    for fp in board.GetFootprints():
        ref = fp.GetReference()
        out[ref] = [
            (
                m.m_Filename,
                (m.m_Offset.x, m.m_Offset.y, m.m_Offset.z),
                (m.m_Rotation.x, m.m_Rotation.y, m.m_Rotation.z),
                (m.m_Scale.x, m.m_Scale.y, m.m_Scale.z),
            )
            for m in fp.Models()
        ]
    return out

old = pcbnew.LoadBoard(stage_path)
new = pcbnew.LoadBoard(new_path)
old_m, new_m = fp_models(old), fp_models(new)

changed, missing_old, missing_new = 0, [], []
for fp in new.GetFootprints():
    ref = fp.GetReference()
    if ref not in old_m:
        missing_old.append(ref)
        continue
    want = old_m[ref]
    have = [(m.m_Filename,
             (m.m_Offset.x, m.m_Offset.y, m.m_Offset.z),
             (m.m_Rotation.x, m.m_Rotation.y, m.m_Rotation.z),
             (m.m_Scale.x, m.m_Scale.y, m.m_Scale.z)) for m in fp.Models()]
    if have != want:
        models = fp.Models()
        models.clear()
        for path, off, rot, scale in want:
            m = pcbnew.FP_3DMODEL()
            m.m_Filename = path
            m.m_Offset.x, m.m_Offset.y, m.m_Offset.z = off
            m.m_Rotation.x, m.m_Rotation.y, m.m_Rotation.z = rot
            m.m_Scale.x, m.m_Scale.y, m.m_Scale.z = scale
            models.push_back(m)
        changed += 1
for ref in old_m:
    if ref not in new_m:
        missing_new.append(ref)

new.Save(new_path)
os.remove(stage_path)
print(f"changed {changed} footprints; no old entry: {missing_old}; no new entry: {missing_new}")
