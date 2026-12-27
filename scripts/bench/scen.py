"""scen.py <name> [what …]: whole scenarios with a server 60 ms away: login, catchup, pictures, long, send."""
import sys,os; NAME=sys.argv[1]; WHAT=sys.argv[2:] or ["login","catchup","pictures","long","send"]; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-scen","none"]
src=open("/home/claude/work/bench.py").read().split("p=start(); wait_rooms")[0]; exec(src)
import threading,ctypes,hashlib
RTT=lambda n: open("/tmp/rtt","w").write(str(n))
def calm(): s=json.load(open(PROFILE+"/settings.json")); s["reduce_motion"]=True; json.dump(s,open(PROFILE+"/settings.json","w"))
def picture(region="1280x800+0+0"):
    d=subprocess.run(["xwd","-root","-silent"],env=env,capture_output=True).stdout; return hashlib.md5(d).hexdigest()
def settled(limit,quiet=1.2):
    """Seconds until the screen stops changing."""
    t=time.time(); last=t; h=None; n=0
    while time.time()-t<limit and time.time()-last<quiet:
        x=picture(); now=time.time()
        if x!=h: h=x; last=now; n+=1
    return round((last-t)*1000),n
def reqs(o): return [l for l in open("/tmp/proxy.log").read()[o:].splitlines()]
def mark(): return os.path.getsize("/tmp/proxy.log")
calm()
if "login" in WHAT:
    RTT(60); keep=PROFILE; PROFILE=PROFILE+"-login"; shutil.rmtree(PROFILE,ignore_errors=True); os.makedirs(PROFILE); shutil.copy(keep+"/settings.json",PROFILE); env["DIDDY_PROFILE_DIR"]=PROFILE; env["DIDDY_LOG_DIR"]=PROFILE+"/logs"; LOG=PROFILE+".log"
    p=start(); time.sleep(1.5); o=mark(); t=time.time(); r=[]
    th=threading.Thread(target=lambda:r.append(cmd("login",60,homeserver=HS,user="bench",password="bench-pass"))); th.start()
    seen={}
    while time.time()-t<30:
        try: n=len(cmd("status")["rooms"])
        except Exception: n=0
        for k in (1,20,100,200):
            if n>=k and k not in seen: seen[k]=round((time.time()-t)*1000)
        if 200 in seen: break
        time.sleep(.01)
    th.join(); out("login, ms until 1/20/100/200 rooms",**{str(k):v for k,v in seen.items()},answered=bool(r)); f=cmd("frames"); out("login main thread",draw_ms=f["draw"]["total"],poll_ms=f["poll_total"],poll_max=f["poll_max"],cpu=round(cpu(p),2)); shot("scen-login")
    open(W+"/scen-login.log","w").write("\n".join(reqs(o))); time.sleep(.5); stop(p); PROFILE=keep; env["DIDDY_PROFILE_DIR"]=PROFILE; env["DIDDY_LOG_DIR"]=PROFILE+"/logs"; LOG=PROFILE+".log"
if "catchup" in WHAT:
    RTT(0); p=start(); wait_rooms(len(rooms)-5); time.sleep(4); stop(p)
    if not os.environ.get("NOSEND"):
        for i in range(800):
            u=users[1+i%4]; api(u[1],"PUT",f"/_matrix/client/v3/rooms/{Q(rooms[(i*7)%200 if (i*7)%200%5 else 1])}/send/m.room.message/c{time.time_ns()}",{"msgtype":"m.text","body":f"while you were away {i} "+"word "*(i%30)})
    RTT(60); o=mark(); t=time.time(); p=start(); 
    while not len(cmd("status")["rooms"]): time.sleep(.005)
    a=round((time.time()-t)*1000); s,n=settled(15,2.5); f=cmd("frames"); out("catch up 800 messages",list_ms=a,quiet_ms=a+s,changes=n,draws=f["draw"]["n"],draw_ms=f["draw"]["total"],poll_ms=f["poll_total"],poll_max=f["poll_max"],cpu=round(cpu(p),2)); open(W+"/scen-catchup.log","w").write("\n".join(reqs(o)))
else: RTT(60); p=start(); wait_rooms(len(rooms)-5); time.sleep(3)
focus(); cmd("frames")
if "pictures" in WHAT:
    o=mark(); t=time.time(); cmd("open_room",room_id=seed["pictures"]); s,n=settled(12); f=cmd("frames"); out("room with photos, ms until all are there",ms=round((time.time()-t)*1000)-1200,settled=s,changes=n,draw_ms=f["draw"]["total"],max=f["draw"]["max"],poll_max=f["poll_max"]); open(W+"/scen-pictures.log","w").write("\n".join(reqs(o))); shot("scen-pictures")
    xdo("mousemove",760,400); r=[]
    for k in range(5):
        xdo("click","--repeat",12,"--delay",16,4); r.append(settled(8)[0])
    out("scroll up in the photos, ms until all are there",all=r)
if "long" in WHAT:
    cmd("open_room",room_id=seed["long"]); time.sleep(2); o=mark(); cmd("frames"); xdo("mousemove",760,400); t=time.time()
    xdo("click","--repeat",600,"--delay",12,4); d=time.time()-t; f=cmd("frames"); l=reqs(o); out("wheel up for a while",s=round(d,1),pages=sum("/messages?" in x and " > " in x for x in l),draws=f["draw"]["n"],draw_ms=f["draw"]["total"],p95=f["draw"]["p95"],max=f["draw"]["max"],poll_ms=f["poll_total"],poll_max=f["poll_max"]); shot("scen-long"); open(W+"/scen-long.log","w").write("\n".join(l))
if "send" in WHAT:
    cmd("open_room",room_id=rooms[2]); time.sleep(1.5); xdo("mousemove",700,738); xdo("click",1); time.sleep(.6); r=[]
    for k in range(5):
        xdo("type","--delay","20",f"hello {k}"); time.sleep(.6); h=picture(); o=mark(); t=time.time(); xdo("key","Return")
        while picture()==h and time.time()-t<3: pass
        a=round((time.time()-t)*1000); s,_=settled(4,.8); r.append((a,s))
    out("enter: first change, last change, ms",all=r); open(W+"/scen-send.log","w").write("\n".join(reqs(o))); shot("scen-send")
RTT(0); stop(p)
