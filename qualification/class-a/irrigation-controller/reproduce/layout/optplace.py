import sys,math,json,os
sys.path.insert(0,__import__('os').path.dirname(__import__('os').path.abspath(__file__)))
from mindist import load,rot,pad_abs,box,overlap
PCB,W,H,JOBS,OUT=sys.argv[1],float(sys.argv[2]),float(sys.argv[3]),json.loads(sys.argv[4]),sys.argv[5]
MARGIN=0.7; GAP=0.6
P=load(PCB)
def movable(ref):
    p=P[ref]
    if not p['cy'] or ref.startswith('TP') or ref.startswith('FID') or ref.startswith('H'): return False
    w=p['cy'][2]-p['cy'][0]; h=p['cy'][3]-p['cy'][1]
    return max(w,h)<6.0 and (ref[0] in 'CRD' or ref.startswith('SW') is False and False)
pos={r:(p['X'],p['Y'],p['rot']) for r,p in P.items()}
def b_of(r,x=None,y=None,rt=None):
    X,Y,R=pos[r]; return box(P[r],X if x is None else x,Y if y is None else y,R if rt is None else rt)
bottom=lambda r: r.startswith('TP')
def blockers(boxx,ignore=()):
    out=[]
    if boxx[0]<MARGIN or boxx[1]<MARGIN or boxx[2]>W-MARGIN or boxx[3]>H-MARGIN: return None
    for r in P:
        if r in ignore or bottom(r) or not P[r]['cy']: continue
        o=b_of(r)
        if boxx[0]<o[2]+GAP and boxx[2]>o[0]-GAP and boxx[1]<o[3]+GAP and boxx[3]>o[1]-GAP: out.append(r)
    return out
def relocate(r,ignore):
    X,Y,R=pos[r]; best=None
    for rt in (R,(R+90)%360,(R+180)%360,(R+270)%360):
        for dx in [i*0.25 for i in range(-40,41)]:
            for dy in [j*0.25 for j in range(-40,41)]:
                bx=box(P[r],X+dx,Y+dy,rt)
                if blockers(bx,ignore=ignore|{r}) != []: continue
                d=math.hypot(dx,dy)
                if best is None or d<best[0]: best=(d,X+dx,Y+dy,rt)
    return best
def score(cap,x,y,rt,ic,icn,capn):
    I=P[ic]; tgt=[pad_abs(I,pd,*pos[ic]) for pd in I['pads'] if pd[3]==icn]
    C=P[cap]; cp=[pad_abs(C,pd,x,y,rt) for pd in C['pads'] if pd[3]==capn]
    return min(math.dist(a,t) for a in cp for t in tgt)
report={}; done=set()
for cap,ic,icn,capn in JOBS:
    cur=score(cap,*pos[cap],ic,icn,capn)
    I=P[ic]; tgt=[pad_abs(I,pd,*pos[ic]) for pd in I['pads'] if pd[3]==icn][0]
    best=(cur,None)
    for rt in (0,90,180,270):
        for dx in [i*0.25 for i in range(-28,29)]:
            for dy in [j*0.25 for j in range(-28,29)]:
                x=tgt[0]+dx; y=tgt[1]+dy
                s=score(cap,x,y,rt,ic,icn,capn)
                if s>=best[0]-0.05: continue
                bx=box(P[cap],x,y,rt)
                bl=blockers(bx,ignore={cap})
                if bl is None: continue
                if any(b in done or not movable(b) or b==ic for b in bl): continue
                if len(bl)>2: continue
                best=(s,(x,y,rt,bl))
    if best[1] is None:
        report[cap]=(round(cur,2),round(cur,2),'kept'); done.add(cap); continue
    s,(x,y,rt,bl)=best
    old=dict(pos); pos[cap]=(x,y,rt); ok=True
    pending=set(bl)
    for b in bl:
        pending.discard(b)
        rel=relocate(b,ignore=pending)
        if rel is None: ok=False;break
        pos[b]=(rel[1],rel[2],rel[3])
    if not ok:
        pos.clear(); pos.update(old); report[cap]=(round(cur,2),round(cur,2),'blocked'); done.add(cap); continue
    done.add(cap); report[cap]=(round(cur,2),round(s,2),'moved'+('+'+','.join(bl) if bl else ''))
changed={r:[round(v[0],2),round(v[1],2),int(v[2])] for r,v in pos.items() if (round(P[r]['X'],2),round(P[r]['Y'],2),int(P[r]['rot']))!=(round(v[0],2),round(v[1],2),int(v[2]))}
json.dump(changed,open(OUT,'w'))
for k,v in report.items(): print(k,v)
print(len(changed),'positions changed')
