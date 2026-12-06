import sys,math
sys.path.insert(0,__import__('os').path.dirname(__import__('os').path.abspath(__file__)))
from mindist import load,mind,pad_abs
pcb=sys.argv[1]; items=[i.split(',') for i in sys.argv[2:]]
P=load(pcb)
def achieved(cap,ic,icn,capn):
    I=P[ic];C=P[cap]
    t=[pad_abs(I,pd) for pd in I['pads'] if pd[3]==icn]; c=[pad_abs(C,pd) for pd in C['pads'] if pd[3]==capn]
    return round(min(math.dist(a,b) for a in c for b in t),2)
for cap,ic,icn,capn in items:
    a=achieved(cap,ic,icn,capn); f,_=mind(P,cap,ic,icn,capn)
    print(f"| `{cap}` to `{ic}` {icn} | {a} mm | {f} mm |")
