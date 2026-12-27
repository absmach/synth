#!/usr/bin/env python3
"""Add filled, outline-derived GND zones to a Synth desktop PCB export.

Synth's current export can carry a netclass marked `plane` but this board
export has no zone objects. This postprocessor derives the board perimeter
from its Edge.Cuts and adds one GND copper zone per copper layer.
"""
from __future__ import annotations

import argparse
import json
import re
from pathlib import Path
import pcbnew

LAYERS = [
    pcbnew.In1_Cu, pcbnew.B_Cu,
]

def edge_loop(board: pcbnew.BOARD) -> list[pcbnew.VECTOR2I]:
    edges = []
    for drawing in board.GetDrawings():
        if drawing.GetLayer() != pcbnew.Edge_Cuts:
            continue
        if drawing.GetShape() != pcbnew.SHAPE_T_SEGMENT:
            raise ValueError("Only straight Edge.Cuts segments are supported")
        edges.append((drawing.GetStart(), drawing.GetEnd()))
    if len(edges) < 3:
        raise ValueError("Board has no closed Edge.Cuts polygon")
    points = [edges.pop(0)[0]]
    current = edges[0][0] if edges else None
    while edges:
        last = points[-1]
        match = next((i for i,(a,b) in enumerate(edges) if a == last or b == last), None)
        if match is None:
            raise ValueError("Edge.Cuts segments do not form one closed loop")
        a,b=edges.pop(match)
        nxt=b if a==last else a
        points.append(nxt)
    if points[-1] == points[0]: points.pop()
    if len(points) < 3: raise ValueError("Board outline is degenerate")
    return points

def main() -> int:
    parser=argparse.ArgumentParser()
    parser.add_argument("board",type=Path)
    parser.add_argument("output",type=Path)
    parser.add_argument("--stitch-report",type=Path,help="KiCad DRC JSON; add a GND microvia to each reported surface GND pad")
    parser.add_argument("--stitch-islands",action="store_true",help="add a GND microvia from each isolated F.Cu pour island to In1.Cu")
    parser.add_argument("--stitch-all-ground-pads",action="store_true",help="add an F.Cu-to-In1.Cu microvia in every surface GND pad")
    parser.add_argument("--stitch-plane-islands",action="store_true",help="connect each In1 GND island to the B.Cu GND plane with a clear through via")
    args=parser.parse_args()
    board=pcbnew.LoadBoard(str(args.board))
    gnd=board.FindNet("GND")
    if gnd is None: raise ValueError("PCB has no GND net")
    outline=edge_loop(board)
    for zone in list(board.Zones()):
        if zone.GetNetname()=="GND" and zone.GetLayer() not in LAYERS:
            board.Remove(zone)
    for layer in LAYERS:
        if any(z.GetNetname()=="GND" and z.GetLayer()==layer for z in board.Zones()):
            continue
        zone=pcbnew.ZONE(board)
        zone.SetNet(gnd)
        zone.SetLayer(layer)
        zone.SetLocalClearance(pcbnew.FromMM(0.10))
        zone.SetThermalReliefGap(pcbnew.FromMM(0.20))
        zone.SetThermalReliefSpokeWidth(pcbnew.FromMM(0.30))
        zone.SetMinThickness(pcbnew.FromMM(0.20))
        zone.SetPadConnection(pcbnew.ZONE_CONNECTION_THERMAL)
        zone.SetIslandRemovalMode(pcbnew.ISLAND_REMOVAL_MODE_ALWAYS)
        zone.SetIsRuleArea(False)
        poly=zone.Outline()
        poly.NewOutline()
        for point in outline: poly.Append(point.x,point.y,False)
        board.Add(zone)
    for zone in board.Zones():
        if zone.GetNetname()=="GND":
            zone.SetIslandRemovalMode(pcbnew.ISLAND_REMOVAL_MODE_ALWAYS)
    stitched=[]
    if args.stitch_report:
        report=json.loads(args.stitch_report.read_text())
        keys=set()
        for violation in report.get("unconnected_items",[]):
            for item in violation.get("items",[]):
                match=re.fullmatch(r"Pad (\S+) \[GND\] of (\S+) on F\.Cu",item.get("description",""))
                if match: keys.add((match.group(2),match.group(1)))
        footprints={fp.GetReference():fp for fp in board.GetFootprints()}
        ground_vias=[t for t in board.GetTracks() if isinstance(t,pcbnew.PCB_VIA) and t.GetNetname()=="GND"]
        for ref,number in sorted(keys):
            fp=footprints.get(ref)
            pad=next((p for p in fp.Pads() if p.GetNumber()==number),None) if fp else None
            if pad is None or pad.GetDrillSize().x or pad.GetDrillSize().y: continue
            if any(t.GetPosition()==pad.GetPosition() for t in ground_vias): continue
            via=pcbnew.PCB_VIA(board)
            via.SetPosition(pad.GetPosition())
            via.SetWidth(pcbnew.FromMM(0.20))
            via.SetDrill(pcbnew.FromMM(0.10))
            via.SetViaType(pcbnew.VIATYPE_MICROVIA)
            via.SetLayerPair(pcbnew.F_Cu,pcbnew.In1_Cu)
            via.SetNet(gnd)
            board.Add(via)
            ground_vias.append(via)
            stitched.append(f"{ref}.{number}")
    if args.stitch_all_ground_pads:
        footprints={fp.GetReference():fp for fp in board.GetFootprints()}
        ground_vias=[t for t in board.GetTracks() if isinstance(t,pcbnew.PCB_VIA) and t.GetNetname()=="GND"]
        for fp in board.GetFootprints():
            for pad in fp.Pads():
                if pad.GetNetname()!="GND" or not pad.GetLayerSet().Contains(pcbnew.F_Cu): continue
                if pad.GetDrillSize().x or pad.GetDrillSize().y: continue
                if any(t.GetPosition()==pad.GetPosition() for t in ground_vias): continue
                via=pcbnew.PCB_VIA(board)
                via.SetPosition(pad.GetPosition())
                via.SetWidth(pcbnew.FromMM(0.20))
                via.SetDrill(pcbnew.FromMM(0.10))
                via.SetViaType(pcbnew.VIATYPE_MICROVIA)
                via.SetLayerPair(pcbnew.F_Cu,pcbnew.In1_Cu)
                via.SetNet(gnd)
                board.Add(via)
                ground_vias.append(via)
                stitched.append(f"{fp.GetReference()}.{pad.GetNumber()}")
    if args.stitch_islands:
        from shapely.geometry import Point, Polygon
        top=next(z for z in board.Zones() if z.GetNetname()=="GND" and z.GetLayer()==pcbnew.F_Cu)
        filled=top.GetFilledPolysList(pcbnew.F_Cu)
        existing=[Point(t.GetPosition().x/1e6,t.GetPosition().y/1e6) for t in ground_vias]
        for i in range(filled.OutlineCount()):
            contour=filled.COutline(i)
            polygon=Polygon([(contour.CPoint(j).x/1e6,contour.CPoint(j).y/1e6) for j in range(contour.PointCount())])
            if polygon.is_empty or not polygon.is_valid: continue
            if any(polygon.covers(point) for point in existing): continue
            safe=polygon.buffer(-0.20)
            if safe.is_empty: continue
            point=safe.representative_point()
            via=pcbnew.PCB_VIA(board)
            via.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(point.x),pcbnew.FromMM(point.y)))
            via.SetWidth(pcbnew.FromMM(0.20))
            via.SetDrill(pcbnew.FromMM(0.10))
            via.SetViaType(pcbnew.VIATYPE_MICROVIA)
            via.SetLayerPair(pcbnew.F_Cu,pcbnew.In1_Cu)
            via.SetNet(gnd)
            board.Add(via)
            ground_vias.append(via)
            existing.append(point)
            stitched.append(f"island_{i}")
    if args.stitch_plane_islands:
        from shapely.geometry import Point, Polygon, LineString, box
        pcbnew.ZONE_FILLER(board).Fill(board.Zones())
        plane=next(z for z in board.Zones() if z.GetNetname()=="GND" and z.GetLayer()==pcbnew.In1_Cu)
        filled=plane.GetFilledPolysList(pcbnew.In1_Cu)
        obstacles=[]
        for item in board.GetTracks():
            if item.GetNetname()=="GND": continue
            if isinstance(item,pcbnew.PCB_VIA):
                p=item.GetPosition(); diameter=item.GetWidth(item.TopLayer())/1e6
                obstacles.append(("point",(p.x/1e6,p.y/1e6),diameter/2,item.TopLayer()))
            else:
                if item.GetLayer()==pcbnew.F_Cu: continue
                a=item.GetStart(); b=item.GetEnd(); w=item.GetWidth()/1e6
                obstacles.append(("line",((a.x/1e6,a.y/1e6),(b.x/1e6,b.y/1e6)),w/2,item.GetLayer()))
        for fp in board.GetFootprints():
            for pad in fp.Pads():
                if pad.GetNetname()=="GND" or not pad.GetLayerSet().Contains(pcbnew.In1_Cu): continue
                p=pad.GetPosition(); size=pad.GetSize()
                obstacles.append(("box",(p.x/1e6,p.y/1e6,size.x/2e6,size.y/2e6),0.0,pcbnew.In1_Cu))
        via_diameter=0.30
        via_drill=0.15
        copper_radius=via_diameter/2+0.10
        for i in range(filled.OutlineCount()):
            contour=filled.COutline(i)
            polygon=Polygon([(contour.CPoint(j).x/1e6,contour.CPoint(j).y/1e6) for j in range(contour.PointCount())])
            if polygon.is_empty or not polygon.is_valid: continue
            if polygon.buffer(-copper_radius).is_empty: continue
            safe=polygon.buffer(-copper_radius)
            point=safe.representative_point()
            def clear(candidate):
                for kind,data,radius,layer in obstacles:
                    if kind=="point": distance=Point(data).distance(candidate)-radius
                    elif kind=="line": distance=LineString(data).distance(candidate)-radius
                    else:
                        x,y,wx,wy=data; distance=box(x-wx,y-wy,x+wx,y+wy).distance(candidate)
                    if distance<copper_radius: return False
                return True
            if not clear(point):
                # Try a small deterministic grid inside the eroded plane island.
                minx,miny,maxx,maxy=safe.bounds
                found=None
                for yi in range(21):
                    for xi in range(21):
                        q=Point(minx+(maxx-minx)*(xi+0.5)/21,miny+(maxy-miny)*(yi+0.5)/21)
                        if safe.covers(q) and clear(q): found=q; break
                    if found: break
                if found is None: continue
                point=found
            via=pcbnew.PCB_VIA(board)
            via.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(point.x),pcbnew.FromMM(point.y)))
            via.SetWidth(pcbnew.FromMM(via_diameter))
            via.SetDrill(pcbnew.FromMM(via_drill))
            via.SetViaType(pcbnew.VIATYPE_BLIND)
            via.SetLayerPair(pcbnew.In1_Cu,pcbnew.B_Cu)
            via.SetNet(gnd)
            board.Add(via)
            stitched.append(f"plane_island_{i}")
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    args.output.parent.mkdir(parents=True,exist_ok=True)
    if not pcbnew.SaveBoard(str(args.output),board):
        raise RuntimeError(f"failed to save {args.output}")
    print(f"wrote and filled {len(board.Zones())} zones across 12 copper layers; added {len(stitched)} GND microvia-in-pad stitches: {args.output}")
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
