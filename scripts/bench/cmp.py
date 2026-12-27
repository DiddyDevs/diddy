"""cmp.py <phase> <a> <b…>: the same steps side by side"""
import json,sys
ph,*bs=sys.argv[1:]; R=[]
for b in bs:
    d={}
    for l in open(f"/home/claude/meas/{ph}-{b}.txt"):
        if l[0]=="{": r=json.loads(l); d[r["what"]]=r
    R.append(d)
for w in R[0]:
    print(f"## {w}")
    for b,d in zip(bs,R):
        r=d.get(w)
        if r: print(f"   {b[:16]:16} "+" ".join(f"{k}={v}" for k,v in r.items() if k not in("what","polls","s","late95")))
