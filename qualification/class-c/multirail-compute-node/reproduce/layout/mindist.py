import re,math,sys,json,os
def load(pcb):
    s=open(pcb).read()
    xs=[];ys=[]
    for m in re.finditer(r'\(gr_(?:line|rect)[\s\S]*?\(layer "Edge.Cuts"\)',s):
        for q in re.finditer(r'\((?:start|end) ([\d.-]+) ([\d.-]+)\)',m.group(0)): xs.append(float(q[1]));ys.append(float(q[2]))
    OX,OY=min(xs),min(ys); P={}
    for f in re.split(r'\n\t\(footprint\s',s)[1:]:
        ref=re.search(r'"Reference"\s+"([^"]+)"',f).group(1)
        at=re.search(r'\(at ([-\d.]+) ([-\d.]+)(?: ([-\d.]+))?\)',f); X=float(at[1])-OX;Y=float(at[2])-OY;rot=float(at[3] or 0)
        pts=[]
        for blk in re.split(r'\n\t\t\((?=fp_)',f):
            if '.CrtYd"' not in blk: continue
            for m in re.finditer(r'\((?:start|end|center|xy) ([-\d.]+) ([-\d.]+)\)',blk): pts.append((float(m[1]),float(m[2])))
        cy=(min(p[0] for p in pts),min(p[1] for p in pts),max(p[0] for p in pts),max(p[1] for p in pts)) if pts else None
        pads=[]
        for p in re.finditer(r'\(pad "([^"]+)" (\w+) (\w+)\s*\(at ([-\d.]+) ([-\d.]+)[^\n]*\n(?:[^\n]*\n){0,6}?[^\n]*?\(net "([^"]*)"\)',f):
            pads.append((p[1],float(p[4]),float(p[5]),p[6]))
        # footprint-local pads are given before rotation: store local; also rotation of the footprint in file
        P[ref]=dict(X=X,Y=Y,rot=rot,cy=cy,pads=pads)
    return P
def rot(px,py,deg):
    th=math.radians(deg); return (px*math.cos(th)+py*math.sin(th), -px*math.sin(th)+py*math.cos(th))
def pad_abs(p,pad,X=None,Y=None,r=None):
    X=p['X'] if X is None else X; Y=p['Y'] if Y is None else Y; r=p['rot'] if r is None else r
    dx,dy=rot(pad[1],pad[2],r); return (X+dx,Y+dy)
def box(p,X,Y,r):
    x0,y0,x1,y1=p['cy']
    c=[rot(a,b,r) for a,b in((x0,y0),(x1,y0),(x1,y1),(x0,y1))]
    xs=[X+q[0] for q in c]; ys=[Y+q[1] for q in c]
    return (min(xs),min(ys),max(xs),max(ys))
def overlap(a,b): return a[0]<b[2] and a[2]>b[0] and a[1]<b[3] and a[3]>b[1]
def mind(P,cap,ic,ic_net,cap_net,obstacles=()):
    """minimum pad-centre distance between cap pad on cap_net and IC pads on ic_net, courtyards not overlapping (IC + obstacles)."""
    C=P[cap]; I=P[ic]
    tgt=[pad_abs(I,pd) for pd in I['pads'] if pd[3]==ic_net]
    ib=box(I,I['X'],I['Y'],I['rot']); obs=[ib]+[box(P[o],P[o]['X'],P[o]['Y'],P[o]['rot']) for o in obstacles]
    best=(9e9,None)
    for r in (0,90,180,270):
        for dx in [i*0.05 for i in range(-160,161)]:
            for dy in [j*0.05 for j in range(-160,161)]:
                X=tgt[0][0]+dx; Y=tgt[0][1]+dy
                b=box(C,X,Y,r)
                if any(overlap(b,o) for o in obs): continue
                cp=[pad_abs(C,pd,X,Y,r) for pd in C['pads'] if pd[3]==cap_net]
                d=min(math.dist(a,t) for a in cp for t in tgt)
                if d<best[0]: best=(d,(round(X,2),round(Y,2),r))
    return round(best[0],2),best[1]
if __name__=='__main__':
    pcb=sys.argv[1]; P=load(pcb)
    for spec in sys.argv[2:]:
        cap,ic,icn,capn=spec.split(',')
        print(spec,mind(P,cap,ic,icn,capn))
