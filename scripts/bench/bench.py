"""bench.py <binary> <profile> <phase>: drives one build of Diddy through the same user actions and prints timings as JSON lines."""
import json, os, re, socket, subprocess, sys, time, urllib.request, urllib.parse, statistics
BIN, PROFILE, PHASE = sys.argv[1:4]; open("/tmp/rtt","w").write("60" if PHASE=="net" else os.environ.get("RTT","0")); PORT=int(os.environ.get("BPORT","47097")); W="/home/claude/work"
seed=json.load(open(W+"/seeded.json")); rooms=seed["rooms"]; users=seed["users"]; HS="http://127.0.0.1:8108"; Q=urllib.parse.quote
env=dict(os.environ, DIDDY_PROFILE_DIR=PROFILE, DIDDY_TEST_CONTROL=str(PORT), DIDDY_LOG=os.environ.get("BLOG","warn,diddy::opening=debug"), DIDDY_LOG_DIR=PROFILE+"/logs")
def cmd(name, timeout=60, **a):
    with socket.create_connection(("127.0.0.1",PORT),timeout=timeout) as s:
        s.sendall((json.dumps({"cmd":name,**a})+"\n").encode()); return json.loads(s.makefile().readline())
LOG=PROFILE+".log"
def start():
    p=subprocess.Popen([BIN],env=env,stdout=open(LOG,"w"),stderr=subprocess.STDOUT); t=time.time()
    while time.time()-t<20:
        try: cmd("ping",5); return p
        except OSError: time.sleep(.01)
    raise SystemExit("no answer from app: "+open(LOG).read()[-2000:])
def stop(p):
    try: cmd("quit",5)
    except Exception: pass
    try: p.wait(8)
    except subprocess.TimeoutExpired: p.kill(); p.wait()
def xdo(*a): subprocess.run(["xdotool",*map(str,a)],env=env,check=False,stderr=subprocess.DEVNULL)
def api(token,method,path,body):
    r=urllib.request.Request(HS+path,json.dumps(body).encode(),{"Authorization":"Bearer "+token,"Content-Type":"application/json"},method=method); return json.load(urllib.request.urlopen(r,timeout=10))
def cpu(p):
    f=open(f"/proc/{p.pid}/stat").read().rsplit(")",1)[1].split(); return (int(f[11])+int(f[12]))/os.sysconf("SC_CLK_TCK")
def main_cpu(p): # the UI thread alone
    f=open(f"/proc/{p.pid}/task/{p.pid}/stat").read().rsplit(")",1)[1].split(); return (int(f[11])+int(f[12]))/os.sysconf("SC_CLK_TCK")
def rss(p): return int(re.search(r"VmRSS:\s+(\d+)",open(f"/proc/{p.pid}/status").read())[1])//1024
def shot(name):
    subprocess.run(f"xwd -root -silent | convert xwd:- -alpha off {W}/{name}.png",shell=True,env=env)
def out(label,**v): print(json.dumps({"what":label,**v}),flush=True)
def measure(p,label,act,settle=.4,polls=False):
    cmd("frames"); c=cpu(p); m=main_cpu(p); t=time.time(); act(); time.sleep(settle); f=cmd("frames"); d=f["draw"]
    r=dict(draws=d["n"],draw_ms=d["total"],p50=d["p50"],p95=d["p95"],max=d["max"],late95=f["dirty_to_drawn"]["p95"],poll_ms=f["poll_total"],poll_max=f["poll_max"],ui_cpu=round(main_cpu(p)-m,2),cpu=round(cpu(p)-c,2),s=round(time.time()-t,1))
    if polls: r["polls"]=f["polls"]
    out(label,**r); return r
def wait_rooms(n,limit=60):
    t=time.time()
    while time.time()-t<limit:
        s=cmd("status")
        if len(s["rooms"])>=n: return s
        time.sleep(.05)
    raise SystemExit("rooms missing: "+str(len(s["rooms"])))
import shutil
shutil.rmtree(PROFILE,ignore_errors=True); shutil.copytree(W+"/p-seed",PROFILE); time.sleep(.2)
if os.environ.get("CALM"): _s=json.load(open(PROFILE+"/settings.json")); _s["reduce_motion"]=True; json.dump(_s,open(PROFILE+"/settings.json","w"))
def focus():
    w=subprocess.run(["xdotool","search","--onlyvisible","--class","diddy"],env=env,capture_output=True,text=True).stdout.split()
    for i in w: xdo("windowmove",i,0,0); xdo("windowsize",i,1280,800); xdo("windowfocus",i)
    time.sleep(.4); xdo("key","Escape"); time.sleep(.8)
def opened(offset): # lines of diddy::opening since byte offset
    s=re.sub(r"\x1b\[[0-9;]*m","",open(LOG).read()[offset:]); return s
def ms(v): 
    m=re.match(r"([\d.]+)(ns|µs|us|ms|s)",v); return round(float(m[1])*{"ns":1e-6,"µs":1e-3,"us":1e-3,"ms":1,"s":1e3}[m[2]],1)
if PHASE=="startup":
    first=[]; lists=[]; full=[]
    for i in range(7):
        t=time.time(); p=start(); 
        while not (n:=len(cmd("status")["rooms"])): time.sleep(.005)
        lists.append(round((time.time()-t)*1000)); time.sleep(.5); first.append(cmd("frames")["started_in_ms"]); stop(p); time.sleep(.2)
    out("start: first frame ms",median=statistics.median(first),all=first); out("start: room list ms",median=statistics.median(lists),all=lists); sys.exit()
p=start(); wait_rooms(len(rooms)-5); time.sleep(3)
if PHASE=="setup": 
    cmd("open_room",room_id=rooms[2]); time.sleep(2); focus(); time.sleep(1); shot("setup-"+os.path.basename(PROFILE)); input() if sys.stdin.isatty() else None; stop(p); sys.exit()
focus(); cmd("frames")
def rooms_phase():
    targets=[r for k,r in enumerate(rooms[:8]) if k%5]+[rooms[30],rooms[31],rooms[60],rooms[61],rooms[62],rooms[90],rooms[91]]
    for lap in range(3):
        c=cpu(p); m=main_cpu(p); firsts=[]; fulls=[]; cmd("frames")
        for r in targets:
            o=os.path.getsize(LOG); cmd("open_room",room_id=r); time.sleep(.6); lines=re.findall(r"on screen after ([\d.]+\w+)",opened(o)); 
            if lines: firsts.append(ms(lines[0])); fulls.append(ms(lines[-1]))
        f=cmd("frames"); d=f["draw"]; q=lambda x:(round(statistics.median(x),1),max(x),len(x)) if x else None
        out(f"open rooms lap {lap}",first=q(firsts),full=q(fulls),draws=d["n"],draw_ms=d["total"],p95=d["p95"],max=d["max"],poll_ms=f["poll_total"],poll_max=f["poll_max"],ui_cpu=round(main_cpu(p)-m,2),cpu=round(cpu(p)-c,2))
    out("rss mb",mb=rss(p))
def net_phase():
    """With a server 60 ms away, right after a start: what waits for it."""
    r=[]
    for term in ("fox","caches","latency"):
        a=cmd("time_core",what="search",arg=term); r.append(a["ms"])
    hits=a["more"]; out("search, ms",first=r[0],later=r[1:],n=a["n"])
    r=[cmd("time_core",what="inbox")["ms"] for _ in range(3)]; out("inbox page, ms",first=r[0],later=r[1:])
    r=[cmd("time_core",what="media",arg=rooms[k])["ms"] for k in (3,4,6,3)]; out("media page, ms",all=r)
    a=cmd("time_core",what="members",arg=rooms[1]); out("members of the big room, ms",ms=a["ms"],n=a["n"])
    def opening(act):
        o=os.path.getsize(LOG); act(); time.sleep(1.1); l=re.findall(r"on screen after ([\d.]+\w+)",opened(o)); return ms(l[0]) if l else None
    r=[opening(lambda:cmd("open_room",room_id=rooms[k])) for k in range(101,113) if k%5]; out("open a room never opened, ms",median=statistics.median([x for x in r if x]),all=r)
    seen=set(); r=[]
    for room,ev in hits:
        if room in seen or room not in rooms or rooms.index(room)<113: continue
        seen.add(room); r.append(opening(lambda:cmd("open_event",room_id=room,event_id=ev)))
        if len(r)==6: break
    ok=[x for x in r if x]; out("jump to a message in another room, ms",median=statistics.median(ok) if ok else None,all=r)
if PHASE=="net": net_phase(); stop(p); sys.exit()
if PHASE=="rooms": rooms_phase(); stop(p); sys.exit()
A=rooms[1]; B=rooms[2]
cmd("open_room",room_id=B); time.sleep(2)
def hover():
    for y in list(range(140,640,12))+list(range(640,140,-12)): xdo("mousemove",760,y); time.sleep(.012)
def side():
    for y in list(range(140,640,12))+list(range(640,140,-12)): xdo("mousemove",200,y); time.sleep(.012)
def wheel():
    xdo("mousemove",760,400)
    for b in (4,5): xdo("click","--repeat",80,"--delay",16,b)
def typing(): xdo("type","--delay","30","the quick brown fox jumps over the lazy dog while typing this")
def others(): # messages in other rooms
    for k in range(12): u=users[1+k%4]; api(u[1],"PUT",f"/_matrix/client/v3/rooms/{Q(rooms[21+k%3])}/send/m.room.message/o{time.time_ns()}",{"msgtype":"m.text","body":f"elsewhere {k}"}); time.sleep(.25)
def here():
    for k in range(6): u=users[1+k%4]; api(u[1],"PUT",f"/_matrix/client/v3/rooms/{Q(B)}/send/m.room.message/h{time.time_ns()}",{"msgtype":"m.text","body":f"right here {k}"}); time.sleep(.4)
def types_here():
    u=users[1]; api(u[1],"PUT",f"/_matrix/client/v3/rooms/{Q(B)}/typing/{Q(u[0])}",{"typing":True,"timeout":3000}); time.sleep(3.5)
xdo("mousemove",760,400); time.sleep(.5)
acts={"hover messages":hover,"hover room list":side,"scroll messages":wheel,"type 61 keys":typing,"idle 3 s":lambda:time.sleep(3),"messages elsewhere, 3 s":others,"messages here, 2.4 s":here,"someone types here, 3.5 s":types_here}
def composer(): xdo("mousemove",700,738); xdo("click",1); time.sleep(.6)
def clear(): xdo("key","ctrl+a"); xdo("key","BackSpace"); time.sleep(.3)
if PHASE=="interact":
    for n in ("hover messages","hover room list","scroll messages"): measure(p,n,acts[n])
    composer(); measure(p,"type 61 keys",typing); clear()
    for n in ("idle 3 s","messages elsewhere, 3 s","messages here, 2.4 s","someone types here, 3.5 s"): measure(p,n,acts[n])
    shot("interact-"+os.path.basename(PROFILE))
    cmd("open_room",room_id=A); time.sleep(2); measure(p,"idle 3 s, big room",acts["idle 3 s"]); composer(); measure(p,"type @ and 8 letters, big room",lambda:xdo("type","--delay","60","@person 1")); clear()
    out("rss mb",mb=rss(p)); stop(p); sys.exit()
if PHASE.startswith("prof:"):
    n=PHASE[5:]; 
    if n in("type 61 keys",): composer()
    if n=="rooms": cmd("profile"); rooms_phase()
    else: cmd("profile"); acts[n](); acts[n]() if n!="scroll messages" else None
    cmd("profile",path=PROFILE+"/prof.folded"); stop(p)
