"""net.py <name>: every request of each action, with a server 60 ms away."""
import sys; NAME=sys.argv[1]; WHICH=sys.argv[2:]; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-net","chains"]
open("/tmp/rtt","w").write("60")
src=open("/home/claude/work/bench.py").read().replace('open("/tmp/rtt","w").write("60" if PHASE=="net" else os.environ.get("RTT","0"));','')
def lines(o): return open("/tmp/proxy.log").read()[o:].splitlines()
def show(label,o,t0,limit=45):
    print(f"## {label}"); last={}; rows=[]
    for l in lines(o):
        t,c,d,rest=l.split(" ",3) if l.count(" ")>=3 else (*l.split(" ",2),""); t=float(t)
        if d==">": last[c]=len(rows); rows.append([t-t0,None,rest])
        elif c in last: rows[last.pop(c)][1]=(t-t0)
    for a,b,r in rows[:limit]:
        r=urllib.parse.unquote(r).replace("/_matrix/client/","/"); r=re.sub(r"![\w-]{20,}","!R",r)
        if "sync?" in r and "timeout=30000" in r: r="sync(long)"
        print(f"{a*1000:7.0f} {'' if b is None else round(b*1000):>6} {r[:120]}")
    if len(rows)>limit: print("   …",len(rows),"in all")
import urllib.parse,re,time,os
O=os.path.getsize("/tmp/proxy.log"); T=time.time()
exec(src)
if not WHICH or "start" in WHICH: show("start, 4 s",O,T)
def act(label,f,wait=1.5):
    if WHICH and not any(w in label for w in WHICH): return
    o=os.path.getsize("/tmp/proxy.log"); t=time.time(); f(); time.sleep(wait); show(label,o,t)
def click(x,y): xdo("mousemove",x,y); xdo("click",1)
